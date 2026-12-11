//! USB HID transport to the ToneX One's NXP SDP ROM loader (VID 1FC9 / PID 0135), one module per
//! OS behind the same calls: `is_present()`, `open()` and `waiting_for_permission()`.
//! - Windows: SetupDi + hid.dll + overlapped `WriteFile` / `ReadFile`.
//! - Linux: `/dev/hidraw*` (needs the udev rule from the README).
//! - macOS: IOKit `IOHIDDevice` (vendor-page HID needs no permission prompt).
//! - Android: the USB host API through core's `openrig-usb` (HID reports over the claimed
//!   interface), after Android's per-device USB permission prompt.

use anyhow::Result;

/// Raw HID report I/O; reports start with their report ID byte in both directions.
pub trait HidReports {
    fn write_report(&mut self, payload: &[u8]) -> Result<()>;
    fn read_report(&mut self, timeout_ms: u32) -> Result<Vec<u8>>;
    /// How the device was reached, for logs; empty when there's nothing worth saying.
    fn describe(&self) -> String {
        String::new()
    }
    /// Runs right after JUMP. The ROM queues its HAB-mode report on the interrupt IN endpoint and
    /// only jumps once the host has taken it. OS HID drivers poll that endpoint on their own;
    /// a transport that doesn't must collect it here. Errors don't matter: the device is leaving.
    fn after_jump(&mut self) {}
}

#[cfg(windows)]
mod windows;
#[cfg(windows)]
pub use windows::{is_present, open, HidSdp};

#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "linux")]
pub use linux::{is_present, open, HidSdp};

#[cfg(target_os = "macos")]
mod macos;
#[cfg(target_os = "macos")]
pub use macos::{is_present, open, HidSdp};

#[cfg(target_os = "android")]
mod android;
#[cfg(target_os = "android")]
pub use android::{is_present, open, waiting_for_permission, HidSdp};

/// Desktop OSes open the loader without asking the user.
#[cfg(not(target_os = "android"))]
pub fn waiting_for_permission() -> bool {
    false
}

#[cfg(not(any(windows, target_os = "linux", target_os = "macos", target_os = "android")))]
mod unsupported {
    use super::HidReports;
    use anyhow::{anyhow, Result};

    pub enum HidSdp {}

    impl HidReports for HidSdp {
        fn write_report(&mut self, _: &[u8]) -> Result<()> {
            match *self {}
        }
        fn read_report(&mut self, _: u32) -> Result<Vec<u8>> {
            match *self {}
        }
    }

    pub fn is_present() -> bool {
        false
    }

    pub fn open() -> Option<Result<HidSdp>> {
        Some(Err(anyhow!("The built-in SDP loader isn't available on this operating system")))
    }
}
#[cfg(not(any(windows, target_os = "linux", target_os = "macos", target_os = "android")))]
pub use unsupported::{is_present, open, HidSdp};
