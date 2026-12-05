//! USB HID transport to the ToneX One's NXP SDP ROM loader (VID 1FC9 / PID 0135), one module per
//! OS behind the same two calls: `is_present()` and `open()`.
//! - Windows: SetupDi + hid.dll + overlapped `WriteFile` / `ReadFile`.
//! - Linux: `/dev/hidraw*` (needs the udev rule from the README).
//! - macOS: IOKit `IOHIDDevice` (vendor-page HID needs no permission prompt).

use anyhow::Result;

/// Raw HID report I/O; reports start with their report ID byte in both directions.
pub trait HidReports {
    fn write_report(&mut self, payload: &[u8]) -> Result<()>;
    fn read_report(&mut self, timeout_ms: u32) -> Result<Vec<u8>>;
}

#[cfg(windows)]
mod windows;
#[cfg(windows)]
pub use windows::{is_present, open};

#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "linux")]
pub use linux::{is_present, open};

#[cfg(target_os = "macos")]
mod macos;
#[cfg(target_os = "macos")]
pub use macos::{is_present, open};

#[cfg(not(any(windows, target_os = "linux", target_os = "macos")))]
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
#[cfg(not(any(windows, target_os = "linux", target_os = "macos")))]
pub use unsupported::{is_present, open};
