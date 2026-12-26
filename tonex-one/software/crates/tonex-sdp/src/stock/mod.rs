//! A pedal still running IK Multimedia's own firmware, and the one command that firmware takes to
//! restart into the NXP ROM loader (SDP). With it OpenRig boots to RAM in one click, without
//! "hold a footswitch and plug the power in", and it knows which pedal it is booting.
//!
//! The command is an HDLC frame on the pedal's USB serial (CDC ACM) port; the TONEX Pedal's was
//! found in #73 (`fw/ik129_boot.py`). Nothing is written to the pedal: it restarts, and IK's
//! firmware is back at the next power-up.
//!
//! One module per OS behind `present(vid, pid)` and `send(vid, pid, frame)`:
//! - Windows: the COM port's device interface (SetupDi), DTR / RTS up, `WriteFile`.
//! - macOS: IOKit's `IOSerialBSDClient` under the USB device, `/dev/cu.*`.
//! - Linux: `/sys/class/tty/ttyACM*`, `/dev/ttyACM*`.
//! - Android: the USB host API (core `openrig-usb`): the CDC data interface's bulk OUT endpoint.

use anyhow::Result;

#[cfg(windows)]
mod windows;
#[cfg(windows)]
use windows as sys;

#[cfg(any(target_os = "linux", target_os = "macos"))]
mod tty;
#[cfg(any(target_os = "linux", target_os = "macos"))]
use tty as sys;

#[cfg(target_os = "android")]
mod android;
#[cfg(target_os = "android")]
use android as sys;

/// IK Multimedia's USB vendor ID.
pub const IK_VID: u16 = 0x1963;

/// A pedal model whose IK firmware OpenRig can switch to the loader.
#[derive(Debug)]
pub struct StockPedal {
    /// Its USB product ID under IK's firmware.
    pub pid: u16,
    /// Its USB name under OpenRig (`Board::usb_name`).
    pub name: &'static str,
    enter_loader: &'static [u8],
}

const ENTER_LOADER_IK129: [u8; 16] =
    [0x7E, 0xB9, 0x03, 0x01, 0x82, 0x03, 0x00, 0x80, 0x10, 0x01, 0xB9, 0x01, 0x01, 0xF2, 0xCB, 0x7E];

/// The ToneX One (1963:00D1) isn't here: its firmware's command hasn't been checked, so it still
/// enters the loader by its footswitch.
pub static STOCK_PEDALS: [StockPedal; 2] = [
    StockPedal { pid: 0x0068, name: "ToneX Pedal", enter_loader: &ENTER_LOADER_IK129 },
    StockPedal { pid: 0x00EB, name: "ToneX One+", enter_loader: &ENTER_LOADER_IK129 },
];

/// The first pedal plugged in that runs IK's firmware and has a known switch command. Cheap enough
/// to poll every second, but call it off the UI thread.
pub fn find() -> Option<&'static StockPedal> {
    STOCK_PEDALS.iter().find(|p| sys::present(IK_VID, p.pid))
}

/// Asks `pedal`'s IK firmware to restart into the ROM loader. Returns once the frame is sent; the
/// loader (1FC9:0135) shows up about a second later. Blocks briefly: call from a worker thread.
pub fn enter_loader(pedal: &StockPedal) -> Result<()> {
    sys::send(IK_VID, pedal.pid, pedal.enter_loader)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The frame is HDLC: flags at both ends, and its CRC-16/X.25 (low byte first) over the bytes
    /// between them checks out, so a typo can't reach a pedal.
    #[test]
    fn ik129_frame_is_well_formed_hdlc() {
        let f = &ENTER_LOADER_IK129;
        assert_eq!((f[0], f[f.len() - 1]), (0x7E, 0x7E));
        let body = &f[1..f.len() - 3];
        let mut crc: u16 = 0xFFFF;
        for &b in body {
            crc ^= u16::from(b);
            for _ in 0..8 {
                crc = if crc & 1 != 0 { (crc >> 1) ^ 0x8408 } else { crc >> 1 };
            }
        }
        let crc = !crc;
        assert_eq!([f[f.len() - 3], f[f.len() - 2]], crc.to_le_bytes());
    }
}
