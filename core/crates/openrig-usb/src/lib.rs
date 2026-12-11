//! Hardware-agnostic USB device access for OpenRig apps, for what the OS has no class driver
//! API for: firmware loaders, vendor-specific interfaces, raw HID.
//!
//! - [`devices`] lists what's plugged in (no permission needed); [`find`] picks one by VID / PID.
//! - [`has_permission`] / [`request_permission`]: Android asks the user once per device it sees
//!   (a device that re-enumerates with another VID / PID is a new device and asks again, unless
//!   the app's manifest has a USB device filter and the user ticked "always").
//!   [`request_permission`] only shows the prompt; poll [`has_permission`] for the answer.
//! - [`open`] gives a [`Device`]: its descriptors, [`Device::claim`] an interface (`force`
//!   detaches a kernel driver such as `usbhid`), control transfers, and interrupt / bulk transfers
//!   on an endpoint.
//! - [`hid::HidDevice`] speaks HID reports over a claimed interface: output reports on the
//!   interrupt OUT endpoint, or `SET_REPORT` on the control pipe when the device has none (as
//!   hidapi does), input reports from the interrupt IN endpoint.
//!
//! Every transfer blocks up to its timeout: call from a worker thread, never the UI thread.
//!
//! Platforms: Android now (`android.hardware.usb` through JNI and the Java helper
//! `fun.askit.openrig.usb.OpenRigUsb` in `android/java/`, which the app's APK must carry). On
//! other OSes every call returns [`UsbError::Unsupported`]; a desktop backend (libusb, WinUSB) can
//! fill the same API later.

pub mod hid;

#[cfg(target_os = "android")]
pub mod android;
#[cfg(target_os = "android")]
use android as sys;

#[cfg(not(target_os = "android"))]
mod unsupported;
#[cfg(not(target_os = "android"))]
use unsupported as sys;

use std::fmt;

/// What went wrong with a USB call.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UsbError {
    /// No USB host access on this OS (yet).
    Unsupported,
    /// The device isn't plugged in (any more).
    NotFound,
    /// The user hasn't allowed this app to use the device.
    NoPermission,
    /// A transfer didn't finish within its timeout.
    Timeout,
    /// Anything else, with the OS's reason.
    Io(String),
}

impl fmt::Display for UsbError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            UsbError::Unsupported => f.write_str("USB device access isn't available on this OS"),
            UsbError::NotFound => f.write_str("the USB device isn't connected"),
            UsbError::NoPermission => f.write_str("no permission to use the USB device"),
            UsbError::Timeout => f.write_str("USB transfer timed out"),
            UsbError::Io(e) => write!(f, "USB error: {e}"),
        }
    }
}

impl std::error::Error for UsbError {}

pub type Result<T> = std::result::Result<T, UsbError>;

/// A plugged-in USB device, as listed. Reading it needs no permission.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeviceInfo {
    /// The OS's name for this device while it stays plugged in (Android: `/dev/bus/usb/001/004`).
    /// A replug or re-enumeration gives a new one.
    pub key: String,
    pub vendor_id: u16,
    pub product_id: u16,
    /// Empty when the device has no such string.
    pub manufacturer: String,
    pub product: String,
}

impl DeviceInfo {
    /// `"1FC9:0135"`.
    pub fn id_label(&self) -> String {
        format!("{:04X}:{:04X}", self.vendor_id, self.product_id)
    }
}

/// An endpoint's transfer type (USB spec `bmAttributes & 3`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TransferType {
    Control,
    Isochronous,
    Bulk,
    Interrupt,
}

impl TransferType {
    pub fn from_attributes(attributes: u8) -> Self {
        match attributes & 3 {
            0 => TransferType::Control,
            1 => TransferType::Isochronous,
            2 => TransferType::Bulk,
            _ => TransferType::Interrupt,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Endpoint {
    /// With the direction bit: `0x81` is endpoint 1 IN.
    pub address: u8,
    pub transfer: TransferType,
    pub max_packet: u16,
}

impl Endpoint {
    pub fn is_in(&self) -> bool {
        self.address & 0x80 != 0
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Interface {
    pub number: u8,
    pub alternate: u8,
    pub class: u8,
    pub subclass: u8,
    pub protocol: u8,
    pub endpoints: Vec<Endpoint>,
}

/// USB class code of HID interfaces.
pub const CLASS_HID: u8 = 0x03;

/// Every plugged-in device. Empty (not an error) when nothing is plugged in.
pub fn devices() -> Result<Vec<DeviceInfo>> {
    sys::devices()
}

/// The first plugged-in device with this VID / PID.
pub fn find(vendor_id: u16, product_id: u16) -> Option<DeviceInfo> {
    devices().ok()?.into_iter().find(|d| d.vendor_id == vendor_id && d.product_id == product_id)
}

/// Whether this app may open the device now.
pub fn has_permission(device: &DeviceInfo) -> bool {
    sys::has_permission(&device.key)
}

/// Shows the OS's permission prompt for the device and returns at once. Poll [`has_permission`]
/// for the answer. Asking again while a prompt is up shows no second one on Android.
pub fn request_permission(device: &DeviceInfo) -> Result<()> {
    sys::request_permission(&device.key)
}

/// Opens the device (needs permission). Closed when the [`Device`] drops.
pub fn open(device: &DeviceInfo) -> Result<Device> {
    let conn = sys::open(&device.key)?;
    let interfaces = conn.interfaces()?;
    Ok(Device { info: device.clone(), conn, interfaces, claimed: Vec::new() })
}

/// An open device. Interfaces it claimed are released, and the device closed, on drop.
pub struct Device {
    info: DeviceInfo,
    conn: sys::Connection,
    interfaces: Vec<Interface>,
    claimed: Vec<u8>,
}

impl Device {
    pub fn info(&self) -> &DeviceInfo {
        &self.info
    }

    /// Its interfaces (every alternate setting) and their endpoints.
    pub fn interfaces(&self) -> &[Interface] {
        &self.interfaces
    }

    /// The raw device + configuration descriptors as the OS read them at enumeration.
    pub fn raw_descriptors(&self) -> Result<Vec<u8>> {
        self.conn.raw_descriptors()
    }

    /// Claims interface `number` for this app. `force` detaches a kernel driver bound to it.
    pub fn claim(&mut self, number: u8, force: bool) -> Result<()> {
        self.conn.claim(number, force)?;
        if !self.claimed.contains(&number) {
            self.claimed.push(number);
        }
        Ok(())
    }

    pub fn release(&mut self, number: u8) {
        if let Some(i) = self.claimed.iter().position(|&n| n == number) {
            self.claimed.remove(i);
            self.conn.release(number);
        }
    }

    /// A control transfer reading into `buf` (`request_type` has the IN bit `0x80`). Returns the
    /// byte count received.
    pub fn control_in(&mut self, request_type: u8, request: u8, value: u16, index: u16, buf: &mut [u8], timeout_ms: u32) -> Result<usize> {
        debug_assert!(request_type & 0x80 != 0, "control_in needs an IN request type");
        self.conn.control(request_type, request, value, index, ControlData::In(buf), timeout_ms)
    }

    /// A control transfer sending `data` (`request_type` without the IN bit). Returns the byte
    /// count sent.
    pub fn control_out(&mut self, request_type: u8, request: u8, value: u16, index: u16, data: &[u8], timeout_ms: u32) -> Result<usize> {
        debug_assert!(request_type & 0x80 == 0, "control_out needs an OUT request type");
        self.conn.control(request_type, request, value, index, ControlData::Out(data), timeout_ms)
    }

    /// Reads from an interrupt or bulk IN endpoint (`0x81`…). Returns when a short packet ends the
    /// transfer or `buf` is full; [`UsbError::Timeout`] when nothing came in time.
    pub fn read(&mut self, endpoint: u8, buf: &mut [u8], timeout_ms: u32) -> Result<usize> {
        self.conn.transfer(endpoint, TransferData::In(buf), timeout_ms)
    }

    /// Writes to an interrupt or bulk OUT endpoint (`0x01`…).
    pub fn write(&mut self, endpoint: u8, data: &[u8], timeout_ms: u32) -> Result<usize> {
        self.conn.transfer(endpoint, TransferData::Out(data), timeout_ms)
    }
}

impl Drop for Device {
    fn drop(&mut self) {
        for n in std::mem::take(&mut self.claimed) {
            self.conn.release(n);
        }
        self.conn.close();
    }
}

/// A control transfer's data stage.
#[cfg_attr(not(target_os = "android"), allow(dead_code))]
pub(crate) enum ControlData<'a> {
    In(&'a mut [u8]),
    Out(&'a [u8]),
}

/// An endpoint transfer's buffer.
#[cfg_attr(not(target_os = "android"), allow(dead_code))]
pub(crate) enum TransferData<'a> {
    In(&'a mut [u8]),
    Out(&'a [u8]),
}

/// Parses `"addr:attributes:max_packet"` triples and interface lines the platform layers share
/// (`number\talternate\tclass\tsubclass\tprotocol\tep,ep,…`).
#[cfg_attr(not(target_os = "android"), allow(dead_code))]
pub(crate) fn parse_interface_line(line: &str) -> Option<Interface> {
    let mut f = line.split('\t');
    let mut num = || f.next()?.trim().parse::<u8>().ok();
    let (number, alternate, class, subclass, protocol) = (num()?, num()?, num()?, num()?, num()?);
    let endpoints = f
        .next()
        .unwrap_or("")
        .split(',')
        .filter(|s| !s.is_empty())
        .filter_map(|e| {
            let mut p = e.split(':');
            let address = p.next()?.parse::<u8>().ok()?;
            let attributes = p.next()?.parse::<u8>().ok()?;
            let max_packet = p.next()?.parse::<u16>().ok()?;
            Some(Endpoint { address, transfer: TransferType::from_attributes(attributes), max_packet })
        })
        .collect();
    Some(Interface { number, alternate, class, subclass, protocol, endpoints })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_an_interface_line_with_endpoints() {
        let i = parse_interface_line("0\t0\t3\t0\t0\t129:3:64,1:3:64").unwrap();
        assert_eq!((i.number, i.alternate, i.class), (0, 0, CLASS_HID));
        assert_eq!(i.endpoints.len(), 2);
        assert_eq!(i.endpoints[0], Endpoint { address: 0x81, transfer: TransferType::Interrupt, max_packet: 64 });
        assert!(i.endpoints[0].is_in() && !i.endpoints[1].is_in());
    }

    #[test]
    fn parses_an_interface_line_without_endpoints() {
        let i = parse_interface_line("2\t1\t1\t2\t0\t").unwrap();
        assert_eq!((i.number, i.alternate, i.class, i.subclass), (2, 1, 1, 2));
        assert!(i.endpoints.is_empty());
        assert!(parse_interface_line("x").is_none());
    }

    #[test]
    fn unsupported_os_says_so() {
        #[cfg(not(target_os = "android"))]
        {
            assert_eq!(devices(), Err(UsbError::Unsupported));
            assert!(find(0x1FC9, 0x0135).is_none());
        }
    }
}
