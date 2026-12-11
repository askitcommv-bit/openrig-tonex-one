//! Android HID transport for the SDP loader, over the USB host API (core `openrig-usb`).
//!
//! Android gives apps no hidraw, so the app claims the loader's HID interface itself (detaching
//! the kernel's `usbhid`) and moves reports with USB transfers: output reports by `SET_REPORT` on
//! the control pipe (or the interrupt OUT endpoint if the ROM has one), input reports from the
//! interrupt IN endpoint.
//!
//! Permission: each time the pedal enters the loader it is a new USB device to Android, which asks
//! the user before an app may open it. The APK's device filter for 1FC9:0135 makes Android offer
//! "Open OpenRig for ToneX One?" when the loader appears; OK there grants it (and "Always open"
//! for every later time). If no permission has come after [`ATTACH_GRACE`] (the app has no filter,
//! or the user dismissed that dialog), `open` asks with `UsbManager.requestPermission` once per
//! device.

use super::HidReports;
use crate::{SDP_PID, SDP_VID};
use anyhow::{anyhow, Result};
use openrig_usb::hid::HidDevice;
use openrig_usb::UsbError;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;
use std::time::{Duration, Instant};

/// How long to leave Android's own plug-in dialog to grant permission before asking ourselves.
pub const ATTACH_GRACE: Duration = Duration::from_millis(2500);
/// Long enough for the ROM to answer JUMP, short enough not to matter if it already left.
const AFTER_JUMP_READ_MS: u32 = 250;
const WRITE_TIMEOUT_MS: u32 = 2000;

static WAITING: AtomicBool = AtomicBool::new(false);

/// The loader device we've seen without permission: its key, when first seen, whether we asked.
static PENDING: Mutex<Option<(String, Instant, bool)>> = Mutex::new(None);

pub struct HidSdp {
    hid: HidDevice,
}

impl HidReports for HidSdp {
    fn write_report(&mut self, payload: &[u8]) -> Result<()> {
        self.hid.write_report(payload, WRITE_TIMEOUT_MS).map_err(|e| match e {
            UsbError::Timeout => anyhow!("SDP HID write timeout"),
            e => anyhow!("SDP HID write failed: {e}"),
        })
    }

    fn read_report(&mut self, timeout_ms: u32) -> Result<Vec<u8>> {
        self.hid.read_report(timeout_ms).map_err(|e| match e {
            UsbError::Timeout => anyhow!("SDP HID read timeout"),
            e => anyhow!("SDP HID read failed: {e}"),
        })
    }

    fn after_jump(&mut self) {
        // Android polls nothing on a claimed interface: without this read the ROM keeps waiting to
        // hand over its HAB report and never jumps (seen on the tablet: the loader stayed on the bus).
        let _ = self.hid.read_report(AFTER_JUMP_READ_MS);
    }

    fn describe(&self) -> String {
        format!(
            "Android USB {} iface {} · in 0x{:02X} · out {} · reports {}",
            self.hid.device().info().key,
            self.hid.interface(),
            self.hid.in_endpoint(),
            self.hid.out_endpoint().map(|e| format!("0x{e:02X}")).unwrap_or_else(|| "SET_REPORT".into()),
            if self.hid.layout().is_empty() { "unknown (no report descriptor)".into() } else { self.hid.layout().summary() },
        )
    }
}

/// Whether a ToneX One in SDP loader mode is plugged in (no permission needed to see it).
pub fn is_present() -> bool {
    openrig_usb::find(SDP_VID, SDP_PID).is_some()
}

/// Whether the loader is plugged in and Android is waiting for the user to allow us.
pub fn waiting_for_permission() -> bool {
    WAITING.load(Ordering::Relaxed)
}

/// `None` while no loader is plugged in; otherwise the result of opening it. Without permission
/// yet, an error (and [`waiting_for_permission`] turns true) while the prompt is up.
pub fn open() -> Option<Result<HidSdp>> {
    let Some(dev) = openrig_usb::find(SDP_VID, SDP_PID) else {
        WAITING.store(false, Ordering::Relaxed);
        return None;
    };
    if !openrig_usb::has_permission(&dev) {
        WAITING.store(true, Ordering::Relaxed);
        let mut pending = PENDING.lock().unwrap_or_else(|e| e.into_inner());
        if pending.as_ref().is_none_or(|(key, _, _)| *key != dev.key) {
            *pending = Some((dev.key.clone(), Instant::now(), false));
        }
        if let Some((_, seen, asked)) = pending.as_mut() {
            if !*asked && seen.elapsed() >= ATTACH_GRACE {
                *asked = true;
                if let Err(e) = openrig_usb::request_permission(&dev) {
                    return Some(Err(anyhow!("Couldn't ask Android for USB permission: {e}")));
                }
            }
        }
        return Some(Err(anyhow!("Waiting for USB permission for the ToneX One loader ({})", dev.id_label())));
    }
    WAITING.store(false, Ordering::Relaxed);
    Some(
        HidDevice::open(&dev, None)
            .map(|hid| HidSdp { hid })
            .map_err(|e| anyhow!("Failed to open the ToneX One SDP loader over USB: {e}")),
    )
}
