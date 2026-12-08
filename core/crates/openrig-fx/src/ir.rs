//! User cabinet IRs from `.wav` files: decoded, resampled to the engine's 48 kHz and shaped exactly
//! as the ToneX app shapes them for the pedal ([`dsp::cab::shape_ir`]), so the same file sounds the
//! same in every OpenRig app. Runs off the audio thread (it allocates and takes milliseconds).

use std::path::Path;
use std::sync::Arc;

use crate::dsp::cab::{shape_ir, CabIr, ShapedIr};
use crate::resample::Resampler;

/// At most this much of a file is read (1 s at 48 kHz, as the ToneX app does).
const MAX_SECONDS: f32 = 1.0;

/// A decoded, shaped user IR.
#[derive(Clone, Debug)]
pub struct UserIr {
    /// File name without extension.
    pub name: String,
    /// The file's own rate (Hz).
    pub source_rate: u32,
    pub shaped: ShapedIr,
}

impl UserIr {
    /// Reads and shapes `path`.
    pub fn load(path: &Path) -> Result<Self, String> {
        let bytes = std::fs::read(path).map_err(|e| format!("Could not read {}: {e}", path.display()))?;
        let name = path.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_else(|| "Custom IR".into());
        Self::from_wav(&bytes, name)
    }

    /// Shapes a `.wav` file's bytes.
    pub fn from_wav(bytes: &[u8], name: String) -> Result<Self, String> {
        let (mono, rate) = decode_wav(bytes)?;
        let at48 = to_48k(&mono, rate);
        let shaped = shape_ir(&at48).ok_or("The IR is silent.")?;
        Ok(Self { name, source_rate: rate, shaped })
    }

    /// What the engine's cab plays (the long version when the IR has a long tail), shareable
    /// between blocks.
    pub fn cab_ir(&self) -> Option<Arc<CabIr>> {
        let b = self.shaped.best();
        CabIr::from_pcm(&b.pcm, b.scale).map(Arc::new)
    }
}

/// Decodes a RIFF/WAVE file (16/24/32-bit PCM or 32-bit float, extensible headers too) into its
/// left (or only) channel, capped at [`MAX_SECONDS`]. Returns the samples and the rate.
pub fn decode_wav(bytes: &[u8]) -> Result<(Vec<f32>, u32), String> {
    if bytes.len() < 44 || &bytes[0..4] != b"RIFF" || &bytes[8..12] != b"WAVE" {
        return Err("Not a valid .wav file.".into());
    }
    let (mut fmt, mut channels, mut rate, mut bits) = (0u16, 0u16, 0u32, 0u16);
    let mut data: Option<&[u8]> = None;
    let mut pos = 12usize;
    let le16 = |b: &[u8], i: usize| u16::from_le_bytes([b[i], b[i + 1]]);
    let le32 = |b: &[u8], i: usize| u32::from_le_bytes([b[i], b[i + 1], b[i + 2], b[i + 3]]);
    while pos + 8 <= bytes.len() {
        let id = &bytes[pos..pos + 4];
        let size = le32(bytes, pos + 4) as usize;
        pos += 8;
        let end = pos.saturating_add(size).min(bytes.len());
        if id == b"fmt " && end - pos >= 16 {
            fmt = le16(bytes, pos);
            channels = le16(bytes, pos + 2);
            rate = le32(bytes, pos + 4);
            bits = le16(bytes, pos + 14);
            if fmt == 0xFFFE && end - pos >= 26 {
                fmt = le16(bytes, pos + 24);
            }
        } else if id == b"data" {
            data = Some(&bytes[pos..end]);
        }
        pos = end + (size & 1);
    }
    let data = data.ok_or("The .wav file has no audio data.")?;
    if channels == 0 || rate == 0 {
        return Err("The .wav file has no valid format header.".into());
    }
    if !matches!((fmt, bits), (1, 16) | (1, 24) | (1, 32) | (3, 32)) {
        return Err(format!("Unsupported .wav format ({bits}-bit, format {fmt}). Use 16/24/32-bit PCM or 32-bit float."));
    }
    let bps = bits as usize / 8;
    let frame = channels as usize * bps;
    let max = (rate as f32 * MAX_SECONDS) as usize;
    let frames = (data.len() / frame).min(max.max(1));
    if frames == 0 {
        return Err("The .wav file has no samples.".into());
    }
    let mono = (0..frames)
        .map(|f| {
            let b = &data[f * frame..];
            let s = match (fmt, bits) {
                (1, 16) => i16::from_le_bytes([b[0], b[1]]) as f32 / 32_768.0,
                (1, 24) => (((b[0] as i32) | ((b[1] as i32) << 8) | ((b[2] as i32) << 16)) << 8 >> 8) as f32 / 8_388_608.0,
                (1, 32) => i32::from_le_bytes([b[0], b[1], b[2], b[3]]) as f32 / 2_147_483_648.0,
                _ => f32::from_le_bytes([b[0], b[1], b[2], b[3]]),
            };
            if s.is_finite() { s } else { 0.0 }
        })
        .collect();
    Ok((mono, rate))
}

/// `x` at `rate` → 48 kHz, latency removed (the IR keeps its timing), tail flushed.
pub fn to_48k(x: &[f32], rate: u32) -> Vec<f32> {
    const OUT: u32 = crate::resample::ENGINE_RATE;
    if rate == OUT {
        return x.to_vec();
    }
    let want = (x.len() as u64 * OUT as u64).div_ceil(rate.max(1) as u64) as usize;
    let mut r = Resampler::<1>::new(rate, OUT, 4096);
    let lag = r.latency_output_samples().round() as usize;
    let mut out = Vec::with_capacity(want + lag + 64);
    let mut buf = [[0f32; 1]; 1024];
    let zeros = vec![[0f32; 1]; 1024];
    let input: Vec<[f32; 1]> = x.iter().map(|&s| [s]).collect();
    let mut fed = 0usize;
    // Feed the IR, then silence until the filter has given back everything plus its lag.
    while out.len() < want + lag {
        let chunk: &[[f32; 1]] = if fed < input.len() { &input[fed..(fed + 1024).min(input.len())] } else { &zeros };
        let (used, made) = r.process(chunk, &mut buf);
        if fed < input.len() {
            fed += used;
        }
        out.extend(buf[..made].iter().map(|f| f[0]));
        if used == 0 && made == 0 {
            break;
        }
    }
    out.drain(..lag.min(out.len()));
    out.truncate(want);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn wav(rate: u32, samples: &[i16]) -> Vec<u8> {
        let mut w = Vec::new();
        let data_len = (samples.len() * 2) as u32;
        w.extend_from_slice(b"RIFF");
        w.extend_from_slice(&(36 + data_len).to_le_bytes());
        w.extend_from_slice(b"WAVEfmt ");
        w.extend_from_slice(&16u32.to_le_bytes());
        w.extend_from_slice(&1u16.to_le_bytes());
        w.extend_from_slice(&1u16.to_le_bytes());
        w.extend_from_slice(&rate.to_le_bytes());
        w.extend_from_slice(&(rate * 2).to_le_bytes());
        w.extend_from_slice(&2u16.to_le_bytes());
        w.extend_from_slice(&16u16.to_le_bytes());
        w.extend_from_slice(b"data");
        w.extend_from_slice(&data_len.to_le_bytes());
        for s in samples {
            w.extend_from_slice(&s.to_le_bytes());
        }
        w
    }

    /// A decaying click: an IR-like shape.
    fn click(n: usize) -> Vec<i16> {
        (0..n).map(|i| ((-(i as f32) / 60.0).exp() * 30_000.0 * if i % 2 == 0 { 1.0 } else { -0.6 }) as i16).collect()
    }

    #[test]
    fn a_48k_ir_is_shaped_like_the_pedal() {
        let ir = UserIr::from_wav(&wav(48_000, &click(2000)), "t".into()).unwrap();
        assert_eq!(ir.source_rate, 48_000);
        assert_eq!(ir.shaped.short.pcm.len(), crate::dsp::cab::CAB_IR_SAMPLES);
        assert!(ir.cab_ir().is_some());
    }

    #[test]
    fn a_44k1_ir_keeps_its_timing_and_length() {
        let mut s = vec![0i16; 4410];
        s[100] = 30_000;
        let (mono, rate) = decode_wav(&wav(44_100, &s)).unwrap();
        let y = to_48k(&mono, rate);
        assert_eq!(y.len(), 4800);
        let peak = y.iter().enumerate().max_by(|a, b| a.1.abs().total_cmp(&b.1.abs())).unwrap().0;
        // 100 samples at 44.1 kHz = 108.8 at 48 kHz.
        assert!((108..=110).contains(&peak), "{peak}");
    }

    #[test]
    fn junk_and_silence_are_refused() {
        assert!(UserIr::from_wav(b"not a wav file at all, clearly not one....", "x".into()).is_err());
        assert!(UserIr::from_wav(&wav(48_000, &[0; 500]), "x".into()).is_err());
    }
}
