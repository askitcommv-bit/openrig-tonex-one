//! The OpenRig pedals plugged in right now, one per unit, from the OS's USB device list: no MIDI
//! port is opened, so it is cheap and safe at start-up, before the window picks its pedal.
//!
//! Firmware from v1.3.74-pedal.5 puts the chip's unique ID in its USB serial
//! (`<board serial>-<16 hex chip ID>` with an optional `-U2`/`-U3` suffix, fw `usb_dev.c`),
//! the same ID PING reports (bytes
//! 26..41). Older OpenRig firmware, IK's firmware and the ROM loader carry none: such a pedal is
//! listed with `chip_uid: None` and can't be told apart from another one like it.
//!
//! - Windows: `GUID_DEVINTERFACE_USB_DEVICE` paths, `\\?\usb#vid_1209&pid_a201#<serial>#{…}`.
//! - Linux: `/sys/bus/usb/devices/*/{idVendor,idProduct,serial}`.
//! - macOS: IOKit `IOUSBHostDevice`, "USB Serial Number".
//! - Android: none (one OpenRig window there).

/// OpenRig firmware's USB ID (pid.codes 1209:A201), every pedal model.
pub const OPENRIG_VID: u16 = 0x1209;
pub const OPENRIG_PID: u16 = 0xA201;

/// One OpenRig pedal on USB.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UsbUnit {
    /// Its USB serial as the OS reports it (Windows lower-cases it in device paths).
    pub serial: String,
    /// The chip's unique ID, when its firmware puts it in the serial.
    pub chip_uid: Option<u64>,
}

/// The chip ID in an OpenRig USB serial: its one part of exactly 16 hex digits.
pub fn chip_uid_of_serial(serial: &str) -> Option<u64> {
    serial
        .split('-')
        .find(|p| p.len() == 16 && p.bytes().all(|b| b.is_ascii_hexdigit()))
        .and_then(|p| u64::from_str_radix(p, 16).ok())
}

/// The chip ID as the firmware writes it (16 upper-case hex digits): the key a window claims its
/// pedal by and names its profile folder after.
pub fn chip_uid_hex(uid: u64) -> String {
    format!("{uid:016X}")
}

/// Every OpenRig pedal plugged in, each unit once (its UAC1 and UAC2 serials share the chip ID),
/// in a stable order: by chip ID, then the ones without one. Call off the UI thread when polling.
pub fn openrig_units() -> Vec<UsbUnit> {
    dedupe(sys_serials(OPENRIG_VID, OPENRIG_PID))
}

fn dedupe(serials: Vec<String>) -> Vec<UsbUnit> {
    let mut units: Vec<UsbUnit> = Vec::new();
    for serial in serials {
        let chip_uid = chip_uid_of_serial(&serial);
        if chip_uid.is_some() && units.iter().any(|u| u.chip_uid == chip_uid) {
            continue;
        }
        units.push(UsbUnit { serial, chip_uid });
    }
    units.sort_by_key(|u| (u.chip_uid.is_none(), u.chip_uid, u.serial.clone()));
    units
}

#[cfg(windows)]
fn sys_serials(vid: u16, pid: u16) -> Vec<String> {
    use windows_sys::core::GUID;
    /// `GUID_DEVINTERFACE_USB_DEVICE`: every USB device (the composite parent, which holds the serial).
    const GUID_DEVINTERFACE_USB_DEVICE: GUID = GUID::from_u128(0xA5DC_BF10_6530_11D2_901F_00C0_4FB9_51ED);
    let id = format!("vid_{vid:04x}&pid_{pid:04x}");
    crate::setupdi::interface_paths(&GUID_DEVINTERFACE_USB_DEVICE)
        .into_iter()
        .filter_map(|p| {
            let path = String::from_utf16_lossy(&p[..p.len() - 1]);
            let mut parts = path.split('#');
            let _prefix = parts.next()?;
            (parts.next()?.to_ascii_lowercase() == id).then(|| parts.next().map(str::to_string))?
        })
        .collect()
}

#[cfg(target_os = "linux")]
fn sys_serials(vid: u16, pid: u16) -> Vec<String> {
    let read = |p: std::path::PathBuf| std::fs::read_to_string(p).ok().map(|s| s.trim().to_string());
    let Ok(dir) = std::fs::read_dir("/sys/bus/usb/devices") else { return Vec::new() };
    dir.flatten()
        .filter_map(|e| {
            let d = e.path();
            let v = u16::from_str_radix(&read(d.join("idVendor"))?, 16).ok()?;
            let p = u16::from_str_radix(&read(d.join("idProduct"))?, 16).ok()?;
            (v == vid && p == pid).then(|| read(d.join("serial")))?
        })
        .collect()
}

#[cfg(target_os = "macos")]
fn sys_serials(vid: u16, pid: u16) -> Vec<String> {
    crate::iokit::usb_serials(vid, pid)
}

#[cfg(not(any(windows, target_os = "linux", target_os = "macos")))]
fn sys_serials(_vid: u16, _pid: u16) -> Vec<String> {
    Vec::new()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_chip_id_comes_out_of_every_serial_form() {
        let uid = 0x1F48_71D7_68E2_B989;
        assert_eq!(chip_uid_of_serial("TONEX-0002-1F4871D768E2B989-U2"), Some(uid));
        assert_eq!(chip_uid_of_serial("TONEX-0002-1F4871D768E2B989"), Some(uid));
        assert_eq!(chip_uid_of_serial("tonex-0002-1f4871d768e2b989-u2"), Some(uid), "Windows paths are lower case");
        assert_eq!(chip_uid_of_serial("TONEX-0002-U2"), None, "firmware before pedal.5");
        assert_eq!(chip_uid_hex(uid), "1F4871D768E2B989");
    }

    #[test]
    fn each_unit_is_listed_once_in_a_stable_order() {
        let units = dedupe(vec![
            "TONEX-0003-00000000000000B2-U2".into(),
            "TONEX-0002-U2".into(),
            "TONEX-0003-00000000000000A1".into(),
            "TONEX-0003-00000000000000B2".into(),
        ]);
        let ids: Vec<_> = units.iter().map(|u| u.chip_uid).collect();
        assert_eq!(ids, vec![Some(0xA1), Some(0xB2), None]);
    }
}
