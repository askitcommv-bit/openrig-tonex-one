//! What each OS provides to the worker: the radio, scanning, and connections. The worker (in
//! `mod.rs`) holds the policy; a platform only does what it's told and reports what happens.

use super::{Adapter, Permission, Route};
use std::sync::Arc;

/// What a platform reports, from any thread.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(not(feature = "bluetooth"), allow(dead_code))]
pub(crate) enum PlatformEvent {
    /// An advertisement of the BLE-MIDI service (or a device already connected to the OS that
    /// has it). `name` may be empty.
    Seen { id: String, name: String, rssi: i16 },
    /// A connect finished: the device's ports are in the OS port list now (`ports`: their keys).
    Connected { id: String, name: String, route: Route, ports: Vec<String> },
    /// A connected device went away (its ports are gone).
    Dropped { id: String, why: String },
    /// A connect attempt failed.
    Failed { id: String, error: String },
    /// Live signal strength (dBm) of a connected device.
    #[cfg_attr(not(target_os = "android"), allow(dead_code))]
    Rssi { id: String, rssi: i16 },
    /// The OS stopped the scan by itself (`Some(why)` on an error).
    ScanStopped(Option<String>),
}

pub(crate) type PlatformTx = Arc<dyn Fn(PlatformEvent) + Send + Sync>;

/// One OS's Bluetooth. Called only from the worker thread; nothing here may block for long (a
/// connect runs on its own thread or the OS's queue and reports back through the [`PlatformTx`]).
pub(crate) trait Platform: Send {
    fn adapter(&mut self) -> Adapter;
    fn permission(&mut self) -> Permission {
        Permission::Granted
    }
    fn request_permission(&mut self) -> Result<(), String> {
        Ok(())
    }
    fn turn_on(&mut self) -> Result<(), String>;
    /// Scans until [`stop_scan`](Self::stop_scan), reporting [`PlatformEvent::Seen`].
    fn start_scan(&mut self) -> Result<(), String>;
    fn stop_scan(&mut self);
    /// `true` where a remembered device is best connected when it is seen advertising (desktop);
    /// `false` where connecting by id works any time (Android).
    fn connect_needs_sighting(&self) -> bool {
        true
    }
    /// Starts connecting; the outcome comes as [`PlatformEvent::Connected`] or `Failed`.
    fn connect(&mut self, id: &str, name: &str, low_latency: bool);
    /// Drops the link or cancels the attempt (no event needed).
    fn disconnect(&mut self, id: &str);
    /// Called on every worker tick (about 10 times a second), for platforms that poll.
    fn tick(&mut self) {}
    /// Closes everything without waiting on the OS.
    fn shutdown(&mut self) {}
}

/// No Bluetooth LE MIDI on this OS or in this build.
pub(crate) struct Unsupported;

impl Platform for Unsupported {
    fn adapter(&mut self) -> Adapter {
        Adapter::Unsupported
    }
    fn turn_on(&mut self) -> Result<(), String> {
        Err("not supported in this build".into())
    }
    fn start_scan(&mut self) -> Result<(), String> {
        Err("not supported in this build".into())
    }
    fn stop_scan(&mut self) {}
    fn connect(&mut self, _: &str, _: &str, _: bool) {}
    fn disconnect(&mut self, _: &str) {}
}

/// This OS's platform.
#[allow(unreachable_code)]
pub(crate) fn make(tx: PlatformTx, raw_profiles: Vec<super::RawGattProfile>) -> Box<dyn Platform> {
    let _ = (&tx, &raw_profiles);
    #[cfg(all(feature = "bluetooth", windows))]
    return Box::new(super::windows::WinRt::new(tx, raw_profiles));
    #[cfg(all(feature = "bluetooth", target_os = "android"))]
    return Box::new(super::android_platform::AndroidBt::new(tx));
    Box::new(Unsupported)
}
