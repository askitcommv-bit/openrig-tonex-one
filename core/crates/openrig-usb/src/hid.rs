//! HID reports over a claimed USB interface, for HID devices the OS gives no report API for
//! (Android has no hidraw for apps).
//!
//! Reports carry their report ID as the first byte in both directions, as with hidapi, Windows'
//! `hid.dll` and Linux hidraw; a device without numbered reports takes and gives ID 0 there.
//!
//! - Output reports go out on the interface's interrupt OUT endpoint, or as a class `SET_REPORT`
//!   on the control pipe when it has none (the HID spec's fallback, which hidapi uses too).
//!   A report shorter than the length its descriptor declares for that ID is zero-padded to it,
//!   as Windows does.
//! - Input reports come from the interrupt IN endpoint, read into a buffer exactly the size of the
//!   largest input report the descriptor declares, so a report that fills whole packets ends the
//!   transfer without needing a zero-length packet.

use crate::{open, Device, DeviceInfo, Result, TransferType, UsbError, CLASS_HID};

const REQ_TYPE_CLASS_INTERFACE_OUT: u8 = 0x21;
const REQ_TYPE_STANDARD_INTERFACE_IN: u8 = 0x81;
const HID_SET_REPORT: u8 = 0x09;
const GET_DESCRIPTOR: u8 = 0x06;
const DESCRIPTOR_HID_REPORT: u16 = 0x22;
const REPORT_TYPE_OUTPUT: u16 = 0x02;
/// Input buffer when the report descriptor can't be read: 1 KiB of report plus its ID.
const FALLBACK_INPUT_LEN: usize = 1025;
const CONTROL_TIMEOUT_MS: u32 = 2000;

/// A HID interface of an open device, claimed for this app.
pub struct HidDevice {
    dev: Device,
    interface: u8,
    ep_in: u8,
    ep_out: Option<u8>,
    layout: ReportLayout,
    report_descriptor: Vec<u8>,
}

impl HidDevice {
    /// Opens `device` (needs permission) and claims its HID interface `interface`, or the first HID
    /// interface when `None`. A kernel driver bound to it (`usbhid`) is detached.
    pub fn open(device: &DeviceInfo, interface: Option<u8>) -> Result<Self> {
        Self::from_device(open(device)?, interface)
    }

    /// As [`Self::open`], on a device already open.
    pub fn from_device(mut dev: Device, interface: Option<u8>) -> Result<Self> {
        let iface = dev
            .interfaces()
            .iter()
            .filter(|i| i.class == CLASS_HID && i.alternate == 0)
            .find(|i| interface.is_none_or(|n| n == i.number))
            .cloned()
            .ok_or_else(|| UsbError::Io(format!("{} has no HID interface{}", dev.info().id_label(), interface.map(|n| format!(" {n}")).unwrap_or_default())))?;
        let interrupt = |inward: bool| {
            iface.endpoints.iter().find(|e| e.transfer == TransferType::Interrupt && e.is_in() == inward).map(|e| e.address)
        };
        let ep_in = interrupt(true).ok_or_else(|| UsbError::Io(format!("HID interface {} has no interrupt IN endpoint", iface.number)))?;
        let ep_out = interrupt(false);
        dev.claim(iface.number, true)?;

        let mut buf = vec![0u8; 4096];
        let report_descriptor = match dev.control_in(
            REQ_TYPE_STANDARD_INTERFACE_IN,
            GET_DESCRIPTOR,
            DESCRIPTOR_HID_REPORT << 8,
            iface.number as u16,
            &mut buf,
            CONTROL_TIMEOUT_MS,
        ) {
            Ok(n) => {
                buf.truncate(n);
                buf
            }
            Err(_) => Vec::new(),
        };
        let layout = ReportLayout::parse(&report_descriptor);
        Ok(Self { dev, interface: iface.number, ep_in, ep_out, layout, report_descriptor })
    }

    pub fn device(&self) -> &Device {
        &self.dev
    }

    pub fn interface(&self) -> u8 {
        self.interface
    }

    /// The interrupt OUT endpoint output reports use, `None` when they go by `SET_REPORT`.
    pub fn out_endpoint(&self) -> Option<u8> {
        self.ep_out
    }

    pub fn in_endpoint(&self) -> u8 {
        self.ep_in
    }

    /// The HID report descriptor (empty when the device didn't give it).
    pub fn report_descriptor(&self) -> &[u8] {
        &self.report_descriptor
    }

    /// Report sizes the descriptor declares.
    pub fn layout(&self) -> &ReportLayout {
        &self.layout
    }

    /// Sends output report `report` (report ID first).
    pub fn write_report(&mut self, report: &[u8], timeout_ms: u32) -> Result<()> {
        let Some((&id, _)) = report.split_first() else {
            return Err(UsbError::Io("empty HID report".into()));
        };
        let mut data = report.to_vec();
        if let Some(len) = self.layout.output_len(id) {
            if data.len() < len {
                data.resize(len, 0);
            }
        }
        // Unnumbered reports travel without the 0 the caller put first.
        let wire: &[u8] = if id == 0 { &data[1..] } else { &data };
        let sent = match self.ep_out {
            Some(ep) => self.dev.write(ep, wire, timeout_ms)?,
            None => self.dev.control_out(
                REQ_TYPE_CLASS_INTERFACE_OUT,
                HID_SET_REPORT,
                (REPORT_TYPE_OUTPUT << 8) | id as u16,
                self.interface as u16,
                wire,
                timeout_ms,
            )?,
        };
        if sent != wire.len() {
            return Err(UsbError::Io(format!("HID output report: sent {sent} of {} bytes", wire.len())));
        }
        Ok(())
    }

    /// Waits up to `timeout_ms` for the next input report (report ID first; 0 when unnumbered).
    pub fn read_report(&mut self, timeout_ms: u32) -> Result<Vec<u8>> {
        let numbered = self.layout.numbered;
        let mut buf = vec![0u8; self.layout.max_input_len().unwrap_or(FALLBACK_INPUT_LEN)];
        let n = self.dev.read(self.ep_in, &mut buf, timeout_ms)?;
        buf.truncate(n);
        if !numbered && !self.layout.is_empty() {
            buf.insert(0, 0);
        }
        Ok(buf)
    }
}

/// Report lengths per report ID and direction, from a HID report descriptor. Lengths include the
/// report ID byte when the device numbers its reports.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ReportLayout {
    /// The descriptor uses report IDs.
    pub numbered: bool,
    /// `(id, bits)` per direction; id 0 when unnumbered.
    input_bits: Vec<(u8, u32)>,
    output_bits: Vec<(u8, u32)>,
    feature_bits: Vec<(u8, u32)>,
}

impl ReportLayout {
    /// Parses a report descriptor's short items (long items are skipped). An empty or unreadable
    /// descriptor gives an empty layout.
    pub fn parse(desc: &[u8]) -> Self {
        #[derive(Clone, Copy, Default)]
        struct Globals {
            size: u32,
            count: u32,
            id: u8,
        }
        let mut layout = ReportLayout::default();
        let mut g = Globals::default();
        let mut stack: Vec<Globals> = Vec::new();
        let mut i = 0;
        while i < desc.len() {
            let prefix = desc[i];
            if prefix == 0xFE {
                // Long item: 0xFE, size, tag, data.
                let size = desc.get(i + 1).copied().unwrap_or(0) as usize;
                i += 3 + size;
                continue;
            }
            let size = match prefix & 3 {
                3 => 4,
                n => n as usize,
            };
            let mut value: u32 = 0;
            for (k, b) in desc.iter().skip(i + 1).take(size).enumerate() {
                value |= (*b as u32) << (8 * k);
            }
            match prefix & 0xFC {
                0x74 => g.size = value,
                0x94 => g.count = value,
                0x84 => {
                    g.id = value as u8;
                    layout.numbered = true;
                }
                0xA4 => stack.push(g),
                0xB4 => g = stack.pop().unwrap_or_default(),
                0x80 => add(&mut layout.input_bits, g.id, g.size * g.count),
                0x90 => add(&mut layout.output_bits, g.id, g.size * g.count),
                0xB0 => add(&mut layout.feature_bits, g.id, g.size * g.count),
                _ => {}
            }
            i += 1 + size;
        }
        layout
    }

    pub fn is_empty(&self) -> bool {
        self.input_bits.is_empty() && self.output_bits.is_empty() && self.feature_bits.is_empty()
    }

    fn bytes(&self, bits: u32) -> usize {
        bits.div_ceil(8) as usize + usize::from(self.numbered)
    }

    /// Length of output report `id` on the wire, report ID included.
    pub fn output_len(&self, id: u8) -> Option<usize> {
        self.output_bits.iter().find(|(i, _)| *i == id).map(|(_, b)| self.bytes(*b))
    }

    /// Length of input report `id`, report ID included.
    pub fn input_len(&self, id: u8) -> Option<usize> {
        self.input_bits.iter().find(|(i, _)| *i == id).map(|(_, b)| self.bytes(*b))
    }

    /// The largest input report, report ID included.
    pub fn max_input_len(&self) -> Option<usize> {
        self.input_bits.iter().map(|(_, b)| self.bytes(*b)).max()
    }

    /// `"in 3:5 4:65 · out 1:17 2:1025"`, for logs.
    pub fn summary(&self) -> String {
        let list = |v: &[(u8, u32)]| v.iter().map(|(id, b)| format!("{id}:{}", self.bytes(*b))).collect::<Vec<_>>().join(" ");
        let mut s = format!("in {} · out {}", list(&self.input_bits), list(&self.output_bits));
        if !self.feature_bits.is_empty() {
            s.push_str(&format!(" · feature {}", list(&self.feature_bits)));
        }
        s
    }
}

fn add(v: &mut Vec<(u8, u32)>, id: u8, bits: u32) {
    match v.iter_mut().find(|(i, _)| *i == id) {
        Some((_, b)) => *b += bits,
        None => v.push((id, bits)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The NXP i.MX RT boot ROM's SDP descriptor layout: out 1 (16 B), out 2 (1024 B),
    /// in 3 (4 B), in 4 (64 B), all 8-bit fields, vendor page.
    fn sdp_like() -> Vec<u8> {
        vec![
            0x06, 0x00, 0xFF, // Usage Page (vendor)
            0x09, 0x01, // Usage
            0xA1, 0x01, // Collection (Application)
            0x85, 0x01, 0x19, 0x01, 0x29, 0x01, 0x15, 0x00, 0x26, 0xFF, 0x00, 0x75, 0x08, 0x95, 0x10, 0x91, 0x02,
            0x85, 0x02, 0x19, 0x01, 0x29, 0x01, 0x15, 0x00, 0x26, 0xFF, 0x00, 0x75, 0x80, 0x96, 0x40, 0x00, 0x91, 0x02,
            0x85, 0x03, 0x19, 0x01, 0x29, 0x01, 0x15, 0x00, 0x26, 0xFF, 0x00, 0x75, 0x08, 0x95, 0x04, 0x81, 0x02,
            0x85, 0x04, 0x19, 0x01, 0x29, 0x01, 0x15, 0x00, 0x26, 0xFF, 0x00, 0x75, 0x08, 0x95, 0x40, 0x81, 0x02,
            0xC0, // End Collection
        ]
    }

    #[test]
    fn sizes_numbered_reports_with_their_id_byte() {
        let l = ReportLayout::parse(&sdp_like());
        assert!(l.numbered);
        assert_eq!(l.output_len(1), Some(17));
        // 0x80 bits x 64 = 8192 bits = 1024 bytes.
        assert_eq!(l.output_len(2), Some(1025));
        assert_eq!(l.input_len(3), Some(5));
        assert_eq!(l.input_len(4), Some(65));
        assert_eq!(l.max_input_len(), Some(65));
        assert_eq!(l.output_len(9), None);
        assert_eq!(l.summary(), "in 3:5 4:65 · out 1:17 2:1025");
    }

    #[test]
    fn unnumbered_reports_and_push_pop() {
        // Report Size 8, Count 8, Input; Push; Count 2, Output; Pop; Output (count 8 again).
        let d = [0x75, 0x08, 0x95, 0x08, 0x81, 0x02, 0xA4, 0x95, 0x02, 0x91, 0x02, 0xB4, 0x91, 0x02];
        let l = ReportLayout::parse(&d);
        assert!(!l.numbered);
        assert_eq!(l.input_len(0), Some(8));
        assert_eq!(l.output_len(0), Some(10));
    }

    #[test]
    fn empty_or_garbage_descriptor_gives_an_empty_layout() {
        assert!(ReportLayout::parse(&[]).is_empty());
        let l = ReportLayout::parse(&[0xFE, 0x05]);
        assert!(l.is_empty());
        assert_eq!(l.max_input_len(), None);
    }
}
