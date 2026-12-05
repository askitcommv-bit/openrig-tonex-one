//! Linux HID transport for the SDP loader over `/dev/hidraw*` (found through sysfs `HID_ID`).

use super::HidReports;
use crate::sdp::{SDP_PID, SDP_VID};
use anyhow::{anyhow, bail, Result};
use std::fs::{File, OpenOptions};
use std::io::{ErrorKind, Read, Write};
use std::os::unix::io::AsRawFd;
use std::path::{Path, PathBuf};

fn find_sdp_device_path() -> Option<PathBuf> {
    let entries = std::fs::read_dir("/sys/class/hidraw").ok()?;
    let target = format!("{:08X}:{:08X}", SDP_VID as u32, SDP_PID as u32);
    for entry in entries.flatten() {
        let name = entry.file_name();
        let uevent_path = entry.path().join("device").join("uevent");
        let Ok(text) = std::fs::read_to_string(uevent_path) else {
            continue;
        };
        let matches = text.lines().any(|line| {
            line.strip_prefix("HID_ID=")
                .map(|val| val.to_ascii_uppercase().ends_with(&target))
                .unwrap_or(false)
        });
        if matches {
            return Some(PathBuf::from("/dev").join(name));
        }
    }
    None
}

pub struct HidSdp {
    file: File,
}

impl HidSdp {
    fn open(path: &Path) -> Result<Self> {
        let file = OpenOptions::new().read(true).write(true).open(path).map_err(|e| {
            if e.kind() == ErrorKind::PermissionDenied {
                anyhow!(
                    "Permission denied opening {} for ToneX One SDP loader.\n\
                     Install the udev rule in README.md (VID 1fc9 / PID 0135, MODE=\"0666\"), \
                     reload udev, and reconnect USB-C.",
                    path.display()
                )
            } else {
                anyhow!("Failed to open ToneX One SDP HID device {}: {e}", path.display())
            }
        })?;
        Ok(Self { file })
    }

}

impl HidReports for HidSdp {
    fn write_report(&mut self, payload: &[u8]) -> Result<()> {
        self.file
            .write_all(payload)
            .map_err(|e| anyhow!("SDP hidraw write failed: {e}"))
    }

    fn read_report(&mut self, timeout_ms: u32) -> Result<Vec<u8>> {
        let mut pfd = libc::pollfd {
            fd: self.file.as_raw_fd(),
            events: libc::POLLIN,
            revents: 0,
        };
        // SAFETY: valid pollfd pointer referencing our open hidraw descriptor.
        let ready = unsafe { libc::poll(&mut pfd, 1, timeout_ms as libc::c_int) };
        if ready < 0 {
            bail!("SDP hidraw poll failed: {}", std::io::Error::last_os_error());
        }
        if ready == 0 {
            bail!("SDP hidraw read timeout");
        }
        let mut buf = vec![0u8; 65];
        let n = self
            .file
            .read(&mut buf)
            .map_err(|e| anyhow!("SDP hidraw read failed: {e}"))?;
        buf.truncate(n);
        Ok(buf)
    }
}

/// Whether a ToneX One in SDP loader mode is plugged in.
pub fn is_present() -> bool {
    find_sdp_device_path().is_some()
}

/// `None` while no loader is plugged in; otherwise the result of opening it.
pub fn open() -> Option<Result<HidSdp>> {
    find_sdp_device_path().map(|path| HidSdp::open(&path))
}
