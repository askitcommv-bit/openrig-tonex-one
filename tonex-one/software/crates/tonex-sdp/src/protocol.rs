//! NXP i.MX RT106x Serial Download Protocol (SDP) commands, written once over any HID transport.
//!
//! Reports: ID 1 = 16-byte command, ID 2 = 1024-byte data chunk (both host → device); input
//! reports carry the report ID first, then the 4-byte HAB / status word.

use super::transport::HidReports;
use anyhow::{anyhow, Result};
use std::time::Duration;

const REPORT_COMMAND: u8 = 0x01;
const REPORT_DATA: u8 = 0x02;
const DATA_CHUNK: usize = 1024;

const CMD_WRITE_FILE: u8 = 0x04;
const CMD_ERROR_STATUS: u8 = 0x05;
const CMD_JUMP_ADDRESS: u8 = 0x0B;

pub struct Sdp<T: HidReports> {
    hid: T,
}

impl<T: HidReports> Sdp<T> {
    pub fn new(hid: T) -> Self {
        Self { hid }
    }

    /// How the transport reached the loader, for logs (empty on desktop).
    pub fn describe(&self) -> String {
        self.hid.describe()
    }

    fn send_cmd(&mut self, cmd16: [u8; 16]) -> Result<()> {
        let mut rep = [0u8; 17];
        rep[0] = REPORT_COMMAND;
        rep[1..17].copy_from_slice(&cmd16);
        self.hid.write_report(&rep)
    }

    /// ERROR_STATUS: returns the HAB status word (`0x56787856` on open chips).
    pub fn read_status(&mut self) -> Result<u32> {
        let mut cmd = [0u8; 16];
        cmd[0] = CMD_ERROR_STATUS;
        cmd[1] = CMD_ERROR_STATUS;
        self.send_cmd(cmd)?;
        let hab = self.hid.read_report(2000)?;
        let _st = self.hid.read_report(2000)?;
        if hab.len() < 5 {
            return Err(anyhow!("Short HAB response from SDP ({} bytes)", hab.len()));
        }
        Ok(u32::from_le_bytes([hab[1], hab[2], hab[3], hab[4]]))
    }

    /// WRITE_FILE: streams `data` to RAM at `addr` in 1 KiB data reports.
    pub fn write_file(&mut self, addr: u32, data: &[u8], on_sent: impl Fn(usize)) -> Result<()> {
        let mut cmd = [0u8; 16];
        cmd[0] = CMD_WRITE_FILE;
        cmd[1] = CMD_WRITE_FILE;
        cmd[2..6].copy_from_slice(&addr.to_be_bytes());
        cmd[6] = 0; // format = 0
        cmd[7..11].copy_from_slice(&(data.len() as u32).to_be_bytes());
        self.send_cmd(cmd)?;

        let mut rep = [0u8; 1 + DATA_CHUNK];
        rep[0] = REPORT_DATA;
        let mut sent = 0usize;
        for chunk in data.chunks(DATA_CHUNK) {
            rep[1..1 + chunk.len()].copy_from_slice(chunk);
            if chunk.len() < DATA_CHUNK {
                rep[1 + chunk.len()..].fill(0);
            }
            self.hid.write_report(&rep)?;
            sent += chunk.len();
            if sent.is_multiple_of(8 * 1024) || sent == data.len() {
                on_sent(sent);
            }
        }
        let _hab = self.hid.read_report(3000)?;
        let _st = self.hid.read_report(3000)?;
        Ok(())
    }

    /// JUMP_ADDRESS: starts the image whose IVT is at `addr`.
    pub fn jump_and_run(&mut self, addr: u32) -> Result<()> {
        let mut cmd = [0u8; 16];
        cmd[0] = CMD_JUMP_ADDRESS;
        cmd[1] = CMD_JUMP_ADDRESS;
        cmd[2..6].copy_from_slice(&addr.to_be_bytes());
        self.send_cmd(cmd)?;
        // The ROM jumps to the IVT entry and drops USB HID. Desktop transports issue no post-jump
        // read (one could wedge on HID teardown); a raw USB transport collects the ROM's last report.
        self.hid.after_jump();
        std::thread::sleep(Duration::from_millis(80));
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::VecDeque;

    /// Records what the protocol writes and replays canned input reports.
    struct Fake {
        written: Vec<Vec<u8>>,
        replies: VecDeque<Vec<u8>>,
    }

    impl HidReports for Fake {
        fn write_report(&mut self, payload: &[u8]) -> Result<()> {
            self.written.push(payload.to_vec());
            Ok(())
        }
        fn read_report(&mut self, _timeout_ms: u32) -> Result<Vec<u8>> {
            self.replies.pop_front().ok_or_else(|| anyhow!("no reply"))
        }
    }

    fn fake(replies: &[&[u8]]) -> Sdp<Fake> {
        Sdp::new(Fake { written: Vec::new(), replies: replies.iter().map(|r| r.to_vec()).collect() })
    }

    #[test]
    fn status_reads_the_hab_word() {
        let mut sdp = fake(&[&[3, 0x56, 0x78, 0x78, 0x56], &[4, 0xF0, 0xF0, 0xF0, 0xF0]]);
        assert_eq!(sdp.read_status().unwrap(), 0x5678_7856);
        assert_eq!(sdp.hid.written, vec![{
            let mut r = vec![0u8; 17];
            r[0] = 1;
            r[1] = 5;
            r[2] = 5;
            r
        }]);
    }

    #[test]
    fn write_file_chunks_and_pads_the_last_report() {
        let mut sdp = fake(&[&[3, 0, 0, 0, 0], &[4, 0, 0, 0, 0]]);
        let data: Vec<u8> = (0..1500u32).map(|i| i as u8).collect();
        sdp.write_file(0x2022_0000, &data, |_| {}).unwrap();
        let w = &sdp.hid.written;
        assert_eq!(w.len(), 3);
        assert_eq!(&w[0][..12], &[1, 4, 4, 0x20, 0x22, 0, 0, 0, 0, 0, 0x05, 0xDC]);
        assert_eq!((w[1].len(), w[1][0], w[1][1], w[1][1024]), (1025, 2, 0, data[1023]));
        assert_eq!((w[2].len(), w[2][1], w[2][476], w[2][477]), (1025, data[1024], data[1499], 0));
    }

    #[test]
    fn jump_sends_the_address_big_endian() {
        let mut sdp = fake(&[]);
        sdp.jump_and_run(0x2022_0000).unwrap();
        assert_eq!(&sdp.hid.written[0][..6], &[1, 0x0B, 0x0B, 0x20, 0x22, 0x00]);
    }
}
