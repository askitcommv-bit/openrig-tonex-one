//! The IR Reverb's impulse (SysEx 0x0F, fw `conv_rev.h`): one, in the pedal's RAM, shared by all
//! presets and separate from cabinet IRs.
use super::{pack_u32_5, read_ir_channels, TonexEvent, TonexMidi};
use anyhow::{bail, ensure, Context, Result};
use std::path::Path;
use std::time::{Duration, Instant};

const RATE: usize = 48_000;
const HEADER: [u8; 5] = [0xF0, 0x7D, 0x4E, 0x32, 0x0F];
const BEGIN: u8 = 0;
const DATA: u8 = 1;
const COMMIT: u8 = 2;
const STATUS: u8 = 3;
/// fw conv_rev.h CONV_REV_NO_CODE: booted from RAM without the engine's code.
const NO_CODE: u8 = 5;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ReverbStatus {
    pub(super) sub: u8,
    pub(super) ok: bool,
    pub state: u8,
    pub channels: u8,
    pub frames: usize,
    pub received: usize,
    pub max_frames: usize,
}

fn prepare(channels: Vec<Vec<f32>>, rate: u32, limit: usize) -> Result<Vec<Vec<f32>>> {
    ensure!(
        (8_000..=384_000).contains(&rate),
        "Unsupported reverb IR rate: {rate} Hz"
    );
    ensure!(
        (1..=4 * RATE).contains(&limit),
        "Invalid reverb memory size"
    );
    let mut output = Vec::new();
    let mut energy = 0.0_f64;
    for channel in channels {
        let mut pcm = crate::resample::resample(&channel, rate, RATE as u32, limit + 1);
        if pcm.len() > limit {
            pcm.truncate(limit);
            let fade = limit.min(RATE / 20);
            for (i, s) in pcm.iter_mut().rev().take(fade).enumerate() {
                *s *= i as f32 / (fade - 1).max(1) as f32;
            }
        }
        energy = energy.max(pcm.iter().map(|&s| f64::from(s).powi(2)).sum());
        output.push(pcm);
    }
    ensure!(
        energy.is_finite() && energy > 0.0,
        "Silent or invalid reverb IR"
    );
    let scale = energy.sqrt();
    for s in output.iter_mut().flatten() {
        *s = (f64::from(*s) / scale).clamp(-0.999, 0.999) as f32;
    }
    Ok(output)
}

fn data_packet(channel: u8, offset: usize, chunk: &[f32], ack: bool) -> Vec<u8> {
    let mut m = Vec::with_capacity(13 + chunk.len() * 4);
    m.extend(HEADER);
    m.extend([DATA, channel]);
    m.extend_from_slice(&pack_u32_5(offset as u32)[..3]);
    m.extend([chunk.len() as u8, u8::from(ack)]);
    for &s in chunk {
        let q = (s * 134_217_728.0).round() as i32;
        m.extend_from_slice(&pack_u32_5(q as u32)[..4]);
    }
    m.push(0xF7);
    m
}

impl TonexMidi {
    pub fn request_reverb_status(&mut self) -> Result<()> {
        self.output
            .send(&[0xF0, 0x7D, 0x4E, 0x32, 0x0F, STATUS, 0xF7])
    }

    fn reverb_ack(&self, sub: u8, other: &mut impl FnMut(TonexEvent)) -> Result<ReverbStatus> {
        let deadline = Instant::now() + Duration::from_secs(3);
        while let Some(timeout) = deadline.checked_duration_since(Instant::now()) {
            match self.poll_timeout(timeout) {
                Some(TonexEvent::ReverbStatus(s)) if s.sub == sub => {
                    ensure!(
                        s.state != NO_CODE,
                        "The IR Reverb runs once the firmware is installed (a RAM boot leaves its engine out)"
                    );
                    ensure!(
                        s.ok && s.state != 4,
                        "Pedal refused IR Reverb command {sub} (state {})",
                        s.state
                    );
                    return Ok(s);
                }
                Some(TonexEvent::ReverbStatus(_)) => {}
                Some(TonexEvent::PedalError { cmd: 0x0F, code }) => {
                    bail!("IR Reverb refused: {code:?}")
                }
                Some(ev) => other(ev),
                None => break,
            }
        }
        bail!("No IR Reverb reply; check USB and the firmware version")
    }

    /// Run on a transfer worker. Keep unrelated events for normal editor dispatch.
    pub fn upload_reverb_ir(
        &mut self,
        path: &Path,
        mut other: impl FnMut(TonexEvent),
    ) -> Result<ReverbStatus> {
        let (channels, rate) = read_ir_channels(path, 2, 4 * 384_000 + 1)?;
        self.request_reverb_status()?;
        let limit = self.reverb_ack(STATUS, &mut other)?.max_frames;
        let pcm = prepare(channels, rate, limit)?;
        let frames = pcm[0].len();
        let mut begin = HEADER.to_vec();
        begin.extend([BEGIN, pcm.len() as u8]);
        begin.extend_from_slice(&pack_u32_5(frames as u32)[..3]);
        begin.push(0xF7);
        self.output.send(&begin)?;
        self.reverb_ack(BEGIN, &mut other)?;
        for (ch, samples) in pcm.iter().enumerate() {
            for (i, chunk) in samples.chunks(64).enumerate() {
                let end = i * 64 + chunk.len();
                let ack = i % 16 == 15 || end == frames;
                self.output.send(&data_packet(ch as u8, i * 64, chunk, ack))?;
                if ack {
                    let status = self.reverb_ack(DATA, &mut other).context("Sending IR samples")?;
                    ensure!(status.received == ch * frames + end, "Incomplete reverb IR transfer");
                }
            }
        }
        self.output.send(&[0xF0, 0x7D, 0x4E, 0x32, 0x0F, COMMIT, 0xF7])?;
        let status = self.wait_ready(COMMIT, &mut other)?;
        ensure!(
            status.frames == frames && status.channels as usize == pcm.len(),
            "Reverb IR size mismatch"
        );
        Ok(status)
    }

    fn wait_ready(&mut self, sub: u8, other: &mut impl FnMut(TonexEvent)) -> Result<ReverbStatus> {
        let mut status = self.reverb_ack(sub, other)?;
        let deadline = Instant::now() + Duration::from_secs(10);
        while status.state == 2 && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(100));
            self.request_reverb_status()?;
            status = self.reverb_ack(STATUS, other)?;
        }
        ensure!(status.state == 3, "Reverb IR did not become ready");
        Ok(status)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tonex::{parse_incoming, unpack_u32_7};

    #[test]
    fn reverb_stereo_preserves_balance_and_fades_only_when_truncated() {
        let pcm = prepare(vec![vec![0., 3., 4.], vec![0., -1.5, 2.]], 48_000, 3).unwrap();
        assert_eq!(pcm, [vec![0., 0.6, 0.8], vec![0., -0.3, 0.4]]);
        let cut = prepare(vec![vec![1.; 5]], 48_000, 4).unwrap();
        assert_eq!(cut[0].len(), 4);
        assert_eq!(cut[0][3], 0.);
        assert!(prepare(vec![vec![0.; 5]], 48_000, 5).is_err());
    }

    #[test]
    fn reverb_packets_carry_signed_pcm_and_full_offsets() {
        let m = data_packet(1, 131_073, &[-0.5, 0., 0.25], true);
        assert_eq!(&m[5..12], &[1, 1, 1, 0, 8, 3, 1]);
        assert!(m[1..m.len() - 1].iter().all(|&b| b < 128));
        assert_eq!(unpack_u32_7(&m[12..16]), 0x0C00_0000);
        assert_eq!(unpack_u32_7(&m[20..24]), 0x0200_0000);
        let reply = [
            0xF0, 0x7D, 0x4E, 0x32, 0x3E, 3, 1, 3, 2, 1, 0, 8, 2, 0, 16, 0, 92, 11, 0xF7,
        ];
        let Some(TonexEvent::ReverbStatus(s)) = parse_incoming(&reply) else {
            panic!()
        };
        assert_eq!(
            (s.frames, s.received, s.max_frames),
            (131_073, 262_146, 192_000)
        );
        assert!(parse_incoming(&reply[..17]).is_none());
    }
}
