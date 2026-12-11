//! Discovery ([`Driver`]) and live device connection ([`Session`]) traits.

use std::sync::Arc;

use anyhow::Result;
use serde::{Deserialize, Serialize};

use crate::caps::Capabilities;
use crate::cmd::{DeviceCommand, DeviceEvent};
use crate::maintenance::Maintenance;
use crate::preset::{PresetBlob, RigSnapshot, Translation};
use crate::state::RigState;

/// Callback invoked by a session's I/O thread to wake the UI (e.g. `egui::Context::request_repaint`).
pub type WakeFn = Arc<dyn Fn() + Send + Sync>;

/// No-op waker for headless tests and CLI tools.
pub fn noop_wake() -> WakeFn {
    Arc::new(|| {})
}

/// Static identity of a compiled-in driver. Cheap to construct, performs zero I/O.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DriverInfo {
    /// Stable lowercase slug, e.g. `"standalone"`, `"tonex-one"`, `"pod-hd-pro"`.
    /// Used to key data directories, per-device locks, and library preset ownership.
    pub id: &'static str,
    /// User-facing name, e.g. `"Standalone"`, `"ToneX One"`, `"POD HD Pro"`.
    pub display_name: &'static str,
    /// Manufacturer / origin label, e.g. `"OpenRig"`, `"IK Multimedia"`, `"Line 6"`.
    pub vendor: &'static str,
    /// `true` only for the virtual Standalone fallback driver (always available when no hardware
    /// is connected or chosen).
    pub is_fallback: bool,
    /// Whether [`Driver::demo_state`] returns a populated snapshot for CI / screenshots.
    pub supports_offline_demo: bool,
}

/// Summary of one connected USB device in a [`PortSnapshot`].
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct UsbDeviceInfo {
    pub vid: u16,
    pub pid: u16,
    pub serial: Option<String>,
    pub product: Option<String>,
    pub manufacturer: Option<String>,
    /// OS-specific stable port/bus path fallback when no serial is present.
    pub path: String,
}

/// One OS-wide enumeration of attached USB, MIDI, and audio ports.
///
/// Captured once per scan on a background thread and handed read-only to every registered driver,
/// so probing scales cleanly and two drivers never fight over port enumeration.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PortSnapshot {
    pub usb: Vec<UsbDeviceInfo>,
    pub midi_in: Vec<String>,
    pub midi_out: Vec<String>,
    pub audio_devices: Vec<String>,
}

/// A concrete device instance discovered by [`Driver::probe`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Candidate {
    /// Matches [`DriverInfo::id`].
    pub driver_id: String,
    /// Stable identifier for per-device single-instance claiming (e.g. USB serial or port path).
    pub instance_key: String,
    /// Human-readable label shown in the picker and top-bar switcher.
    pub label: String,
    /// Optional secondary detail, e.g. `"USB MIDI · Port 2"` or `"PC Audio Engine"`.
    pub detail: Option<String>,
    /// `true` for virtual/software targets such as Standalone.
    pub is_virtual: bool,
}

impl Candidate {
    /// Cross-process lock key uniquely identifying this physical or virtual instance.
    pub fn claim_key(&self) -> String {
        format!("{}:{}", self.driver_id, self.instance_key)
    }
}

/// One kind of supported device (or the Standalone virtual rig).
///
/// Implementations live in `drivers/<id>/` and depend on `openrig-device` only (never `egui`).
pub trait Driver: Send + Sync + 'static {
    /// Static metadata for this driver.
    fn info(&self) -> DriverInfo;

    /// Inspect a shared [`PortSnapshot`] and return any matching devices.
    ///
    /// Always called on a background worker thread, never on the UI thread.
    fn probe(&self, ports: &PortSnapshot) -> Vec<Candidate>;

    /// Open a live [`Session`] for a discovered [`Candidate`].
    ///
    /// Always called on a background worker thread. The returned session owns its own I/O thread
    /// and invokes `wake()` whenever new [`DeviceEvent`]s arrive.
    fn connect(&self, candidate: &Candidate, wake: WakeFn) -> Result<Box<dyn Session>>;

    /// Optional offline snapshot for headless rendering tests and documentation screenshots.
    fn demo_state(&self) -> Option<(Capabilities, RigState)> {
        None
    }
}

/// One active connection to a hardware pedal or the Standalone audio engine.
pub trait Session: Send {
    /// Live feature capabilities of this connected session (may depend on detected firmware).
    ///
    /// Every `false` / `None` capability is completely hidden by the UI.
    fn capabilities(&self) -> &Capabilities;

    /// Last known device state. **Must never block.**
    fn state(&self) -> &RigState;

    /// Queue a command to the device I/O thread. **Must never block.**
    fn send(&mut self, cmd: DeviceCommand) -> Result<()>;

    /// Drain the next event from the device I/O thread, if any. **Must never block.**
    fn poll(&mut self) -> Option<DeviceEvent>;

    /// Shut down the session cleanly.
    ///
    /// **Must complete within [`crate::SHUTDOWN_BUDGET`] (400 ms)** and detach any blocking
    /// WinMM/USB handle drops onto a background thread.
    fn close(self: Box<Self>);

    /// Optional long-running maintenance operations (firmware update, RAM boot, flash backup).
    ///
    /// Returning `None` (or an empty job list) hides the Maintenance / Firmware UI completely.
    fn maintenance(&mut self) -> Option<&mut dyn Maintenance> {
        None
    }

    /// Export a slot's native lossless preset bytes for disk storage / backups.
    fn export_preset(&self, _slot: u16) -> Option<PresetBlob> {
        None
    }

    /// Translate a device-neutral [`RigSnapshot`] (from another driver) onto this device,
    /// returning the adapted state and an explicit list of any losses/clamps.
    fn import_snapshot(&self, _snapshot: &RigSnapshot) -> Option<Translation> {
        None
    }
}
