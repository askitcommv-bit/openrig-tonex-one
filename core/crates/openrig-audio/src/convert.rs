//! Zero-allocation hardware sample format conversion (`f32`, `i16`, `i24` packed, `i24` in 32-bit, `i32`).
//!
//! WASAPI Exclusive devices frequently expose native integer PCM formats (especially 24-bit-in-32-bit
//! on Realtek/HDA and USB Audio Class 2.0 DACs, or 16-bit/24-bit packed on USB Audio Class 1.0).
//! This module converts directly between raw hardware byte buffers and internal stereo `[f32; 2]`.

use crate::types::ChannelMix;

/// Hardware sample encoding negotiated with an audio endpoint.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SampleFormat {
    /// 32-bit IEEE 754 floating point (`-1.0 ..= 1.0`).
    F32,
    /// 16-bit signed little-endian PCM.
    I16,
    /// 24-bit signed little-endian packed PCM (3 bytes per sample).
    I24Packed,
    /// 24-bit signed PCM left-aligned in a 32-bit container (4 bytes per sample, valid bits = 24).
    /// Note: Windows WASAPI `WAVEFORMATEXTENSIBLE` with `wBitsPerSample=32, wValidBitsPerSample=24`
    /// places the 24 valid bits in the **most-significant** 24 bits (low 8 bits are zero/padding),
    /// so normalizing by `1.0 / 2^31` works identically to full 32-bit PCM!
    I24In32,
    /// 32-bit signed little-endian PCM.
    I32,
}

impl SampleFormat {
    #[inline]
    pub fn bytes_per_sample(self) -> usize {
        match self {
            SampleFormat::I16 => 2,
            SampleFormat::I24Packed => 3,
            SampleFormat::F32 | SampleFormat::I24In32 | SampleFormat::I32 => 4,
        }
    }
}

/// Complete stream format descriptor for a capture or render hardware endpoint.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StreamFormat {
    pub sample_rate: u32,
    pub channels: u16,
    pub sample_format: SampleFormat,
}

impl StreamFormat {
    #[inline]
    pub fn block_align(self) -> usize {
        self.channels as usize * self.sample_format.bytes_per_sample()
    }
}

const INV_I16: f32 = 1.0 / 32768.0;
const INV_I24: f32 = 1.0 / 8_388_608.0;
const INV_I32: f32 = 1.0 / 2_147_483_648.0;

#[inline]
fn read_sample(bytes: &[u8], fmt: SampleFormat) -> f32 {
    match fmt {
        SampleFormat::F32 => f32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]),
        SampleFormat::I16 => i16::from_le_bytes([bytes[0], bytes[1]]) as f32 * INV_I16,
        SampleFormat::I24Packed => {
            // Sign-extend 24-bit little-endian integer into i32.
            let raw = (bytes[0] as i32) | ((bytes[1] as i32) << 8) | ((bytes[2] as i32) << 16);
            let signed = (raw << 8) >> 8;
            signed as f32 * INV_I24
        }
        SampleFormat::I24In32 | SampleFormat::I32 => {
            i32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]) as f32 * INV_I32
        }
    }
}

#[inline]
fn write_sample(out: &mut [u8], val: f32, fmt: SampleFormat) {
    let clamped = val.clamp(-1.0, 1.0);
    match fmt {
        SampleFormat::F32 => {
            out[..4].copy_from_slice(&clamped.to_le_bytes());
        }
        SampleFormat::I16 => {
            let s = (clamped * 32767.0).round() as i16;
            out[..2].copy_from_slice(&s.to_le_bytes());
        }
        SampleFormat::I24Packed => {
            let s = (clamped * 8_388_607.0).round() as i32;
            let b = s.to_le_bytes();
            out[0] = b[0];
            out[1] = b[1];
            out[2] = b[2];
        }
        SampleFormat::I24In32 => {
            // 24 valid bits in MSB of 32-bit container; lowest byte = 0.
            let s = (clamped * 8_388_607.0).round() as i32;
            let shifted = s << 8;
            out[..4].copy_from_slice(&shifted.to_le_bytes());
        }
        SampleFormat::I32 => {
            let s = (clamped as f64 * 2_147_483_647.0).round() as i32;
            out[..4].copy_from_slice(&s.to_le_bytes());
        }
    }
}

/// Decodes `frames` from a raw interleaved hardware capture buffer and **appends** stereo `[f32; 2]`
/// samples into `out` (zero allocation when `out` has pre-reserved capacity).
///
/// - Mono devices (`channels == 1`) are duplicated to `[s, s]`.
/// - Multi-channel interfaces (`channels >= 2`) read channels 0 & 1 (`[ch0, ch1]`).
pub fn decode_capture_append(raw: &[u8], frames: usize, fmt: StreamFormat, out: &mut Vec<[f32; 2]>) {
    decode_capture_mapped(raw, frames, fmt, 1, out);
}

pub(crate) fn decode_capture_mapped(raw: &[u8], frames: usize, fmt: StreamFormat, right: usize, out: &mut Vec<[f32; 2]>) {
    let ch = fmt.channels as usize;
    if ch == 0 || frames == 0 {
        return;
    }
    let bps = fmt.sample_format.bytes_per_sample();
    let stride = ch * bps;
    let max_frames = (raw.len() / stride).min(frames);
    out.reserve(max_frames);

    for f in 0..max_frames {
        let base = f * stride;
        let l = read_sample(&raw[base..base + bps], fmt.sample_format);
        let r = if right < ch {
            let offset = base + right * bps;
            read_sample(&raw[offset..offset + bps], fmt.sample_format)
        } else {
            l
        };
        out.push([l, r]);
    }
}

/// Convenience wrapper that clears `out` before decoding.
pub fn decode_capture_buffer(raw: &[u8], frames: usize, fmt: StreamFormat, out: &mut Vec<[f32; 2]>) {
    out.clear();
    decode_capture_append(raw, frames, fmt, out);
}

/// Transparent soft-clipping safety limiter above `0.90` linear so high monitor boost
/// (`+12 .. +24 dB`) sounds loud and musical on PC speakers/headphones without harsh hard-clipping.
#[inline]
pub(crate) fn soft_limit(x: f32) -> f32 {
    if !x.is_finite() {
        return 0.0;
    }
    let a = x.abs();
    if a <= 0.90 {
        x
    } else {
        let excess = (a - 0.90) / 0.10;
        x.signum() * (0.90 + 0.10 * excess.tanh())
    }
}

/// Encodes stereo `[f32; 2]` frames into a raw interleaved hardware render buffer,
/// applying `mix`, linear `gain`, and transparent soft-limiting. Returns the peak absolute
/// sample level of the rendered block.
///
/// - Mono outputs (`channels == 1`) receive `0.5 * (L + R)`.
/// - Multi-channel outputs (`channels > 2`) write channels 0 & 1 and zero the remaining channels.
pub fn encode_render_buffer(
    frames: &[[f32; 2]],
    fmt: StreamFormat,
    mix: ChannelMix,
    gain: f32,
    raw_out: &mut [u8],
) -> f32 {
    let ch = fmt.channels as usize;
    if ch == 0 || frames.is_empty() {
        return 0.0;
    }
    let bps = fmt.sample_format.bytes_per_sample();
    let stride = ch * bps;
    let n = (raw_out.len() / stride).min(frames.len());
    let mut peak = 0.0f32;

    for (f, &src) in frames[..n].iter().enumerate() {
        let mixed = mix.apply(src);
        let l = soft_limit(mixed[0] * gain);
        let r = soft_limit(mixed[1] * gain);
        peak = peak.max(l.abs()).max(r.abs());

        let base = f * stride;
        if ch == 1 {
            write_sample(&mut raw_out[base..base + bps], 0.5 * (l + r), fmt.sample_format);
        } else {
            write_sample(&mut raw_out[base..base + bps], l, fmt.sample_format);
            write_sample(
                &mut raw_out[base + bps..base + 2 * bps],
                r,
                fmt.sample_format,
            );
            // Zero any extra channels on multi-channel interfaces (e.g. 4ch/8ch DACs).
            if ch > 2 {
                raw_out[base + 2 * bps..base + stride].fill(0);
            }
        }
    }
    peak
}

/// Converts gain in decibels to linear multiplier (`0.0 dB` -> `1.0`, supports up to `+24.0 dB` boost).
#[inline]
pub fn db_to_linear(db: f32) -> f32 {
    if db.is_nan() {
        return 0.0;
    }
    let clamped = db.clamp(-60.0, 24.0);
    if clamped <= -59.9 {
        0.0
    } else {
        10.0f32.powf(clamped / 20.0)
    }
}
