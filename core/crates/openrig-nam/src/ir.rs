//! Pure-Rust WAV Impulse Response loader + uniformly partitioned overlap-save FFT convolver.
//!
//! Supports PCM 16-bit, 24-bit, 32-bit and IEEE float 32-bit `.wav` files (mono or stereo,
//! `WAVE_FORMAT_PCM`, `WAVE_FORMAT_IEEE_FLOAT`, and `WAVE_FORMAT_EXTENSIBLE`), automatically
//! resampled to the active audio engine sample rate. Partition size is 64 samples (1.33 ms at 48 kHz).

use std::path::Path;

/// Maximum IR duration kept (0.5 s at 48 kHz = 24,000 samples — plenty for any guitar cab IR).
const MAX_IR_SECONDS: f64 = 0.5;
/// Convolution partition block size (64 samples = 1.33 ms @ 48 kHz).
const BLOCK: usize = 64;

/// Decoded impulse response metadata + mono samples at its native sample rate.
#[derive(Debug, Clone)]
pub struct DecodedIr {
    pub samples: Vec<f32>,
    pub sample_rate: u32,
    pub channels: u16,
    pub bits_per_sample: u16,
}

impl DecodedIr {
    /// Duration of the impulse response in milliseconds.
    pub fn duration_ms(&self) -> f32 {
        if self.sample_rate == 0 {
            0.0
        } else {
            self.samples.len() as f32 * 1000.0 / self.sample_rate as f32
        }
    }

    /// Loads and decodes a `.wav` file from disk.
    pub fn load_wav(path: &Path) -> Result<Self, String> {
        let bytes = std::fs::read(path).map_err(|e| format!("could not read IR file: {e}"))?;
        Self::from_wav_bytes(&bytes)
    }

    /// Decodes a RIFF/WAVE file from memory into mono `f32` samples.
    pub fn from_wav_bytes(data: &[u8]) -> Result<Self, String> {
        if data.len() < 44 || &data[0..4] != b"RIFF" || &data[8..12] != b"WAVE" {
            return Err("not a valid RIFF/WAVE file".into());
        }

        let mut pos = 12usize;
        let mut format_tag: u16 = 0;
        let mut channels: u16 = 0;
        let mut sample_rate: u32 = 0;
        let mut bits_per_sample: u16 = 0;
        let mut pcm_data: Option<&[u8]> = None;

        while pos + 8 <= data.len() {
            let chunk_id = &data[pos..pos + 4];
            let chunk_len = u32::from_le_bytes([
                data[pos + 4],
                data[pos + 5],
                data[pos + 6],
                data[pos + 7],
            ]) as usize;
            pos += 8;
            let end = pos.saturating_add(chunk_len).min(data.len());
            let body = &data[pos..end];

            if chunk_id == b"fmt " {
                if body.len() < 16 {
                    return Err("truncated WAV fmt chunk".into());
                }
                let raw_tag = u16::from_le_bytes([body[0], body[1]]);
                channels = u16::from_le_bytes([body[2], body[3]]);
                sample_rate = u32::from_le_bytes([body[4], body[5], body[6], body[7]]);
                bits_per_sample = u16::from_le_bytes([body[14], body[15]]);
                if raw_tag == 0xFFFE && body.len() >= 40 {
                    // WAVE_FORMAT_EXTENSIBLE: SubFormat GUID first two bytes hold the actual format tag.
                    format_tag = u16::from_le_bytes([body[24], body[25]]);
                } else {
                    format_tag = raw_tag;
                }
            } else if chunk_id == b"data" {
                pcm_data = Some(body);
            }

            // RIFF chunks are word-aligned (padded to even byte boundary).
            pos = end + (chunk_len & 1);
        }

        let raw = pcm_data.ok_or_else(|| "WAV file has no data chunk".to_string())?;
        if channels == 0 || !(8_000..=384_000).contains(&sample_rate) {
            return Err(format!(
                "unsupported WAV format (channels={channels}, rate={sample_rate} Hz)"
            ));
        }

        let bytes_per_sample = (bits_per_sample / 8) as usize;
        let frame_bytes = bytes_per_sample * channels as usize;
        if frame_bytes == 0 {
            return Err("invalid WAV bit depth".into());
        }

        let max_native_frames = ((sample_rate as f64) * MAX_IR_SECONDS).ceil() as usize;
        let total_frames = (raw.len() / frame_bytes).min(max_native_frames);
        if total_frames == 0 {
            return Err("WAV IR contains zero audio frames".into());
        }

        let mut samples = Vec::with_capacity(total_frames);
        let ch = channels as usize;
        let inv_ch = 1.0 / ch as f32;

        for f in 0..total_frames {
            let base = f * frame_bytes;
            let mut sum = 0.0f32;
            for c in 0..ch {
                let s_off = base + c * bytes_per_sample;
                let sample = match (format_tag, bits_per_sample) {
                    (1, 16) => {
                        i16::from_le_bytes([raw[s_off], raw[s_off + 1]]) as f32 / 32768.0
                    }
                    (1, 24) => {
                        let v = (raw[s_off] as i32)
                            | ((raw[s_off + 1] as i32) << 8)
                            | ((raw[s_off + 2] as i32) << 16);
                        let signed = (v << 8) >> 8;
                        signed as f32 / 8_388_608.0
                    }
                    (1, 32) => {
                        i32::from_le_bytes([
                            raw[s_off],
                            raw[s_off + 1],
                            raw[s_off + 2],
                            raw[s_off + 3],
                        ]) as f32
                            / 2_147_483_648.0
                    }
                    (3, 32) => f32::from_le_bytes([
                        raw[s_off],
                        raw[s_off + 1],
                        raw[s_off + 2],
                        raw[s_off + 3],
                    ]),
                    _ => {
                        return Err(format!(
                            "unsupported WAV encoding (format={format_tag}, bits={bits_per_sample})"
                        ));
                    }
                };
                sum += if sample.is_finite() { sample } else { 0.0 };
            }
            samples.push(sum * inv_ch);
        }

        Ok(Self {
            samples,
            sample_rate,
            channels,
            bits_per_sample,
        })
    }

    /// Returns resampled mono samples at `target_rate` Hz (trimmed to `MAX_IR_SECONDS`).
    pub fn resampled(&self, target_rate: u32) -> Vec<f32> {
        let max_len = ((target_rate as f64) * MAX_IR_SECONDS).ceil() as usize;
        if self.sample_rate == target_rate || self.samples.len() <= 1 {
            return self.samples.iter().copied().take(max_len).collect();
        }
        let ratio = self.sample_rate as f64 / target_rate as f64;
        let out_len = (((self.samples.len() as f64) / ratio).round() as usize)
            .clamp(1, max_len);
        let mut out = Vec::with_capacity(out_len);
        for i in 0..out_len {
            let pos = i as f64 * ratio;
            let idx = (pos.floor() as usize).min(self.samples.len() - 1);
            let frac = (pos - idx as f64) as f32;
            let a = self.samples[idx];
            let b = self.samples[(idx + 1).min(self.samples.len() - 1)];
            out.push(a + (b - a) * frac);
        }
        // Preserve impulse energy across sample-rate scaling.
        let energy_scale = ratio as f32;
        for s in &mut out {
            *s *= energy_scale;
        }
        out
    }

    /// Synthesizes a smooth, musical built-in 4x12 studio cabinet IR (zero external files needed).
    pub fn builtin_4x12(sample_rate: u32) -> Self {
        let sr = sample_rate.max(8_000);
        let len = (sr as usize / 25).clamp(256, 2048); // ~40 ms impulse
        let mut ir = vec![0.0f32; len];
        // Direct speaker cone impulse + damped resonant modes + short studio room tail
        let sr_f = sr as f32;
        let mut energy = 0.0f32;
        for (i, slot) in ir.iter_mut().enumerate() {
            let t = i as f32 / sr_f;
            let env_fast = (-t * 280.0).exp();
            let env_body = (-t * 95.0).exp();
            let env_tail = (-t * 48.0).exp();
            // 110 Hz cab thump + 420 Hz warm wood + 1.8 kHz V30 bite + 3.1 kHz presence, rolled off >5.5 kHz
            let s = if i == 0 { 0.45 } else { 0.0 }
                + 0.34 * env_body * (2.0 * std::f32::consts::PI * 115.0 * t).sin()
                + 0.22 * env_body * (2.0 * std::f32::consts::PI * 410.0 * t).sin()
                + 0.28 * env_fast * (2.0 * std::f32::consts::PI * 1750.0 * t).cos()
                + 0.14 * env_fast * (2.0 * std::f32::consts::PI * 3050.0 * t).sin()
                + 0.06 * env_tail * (2.0 * std::f32::consts::PI * 780.0 * t + 0.7).sin();
            *slot = s;
            energy += s * s;
        }
        // Apply 2-pass simple 1-pole low-pass at ~5.5 kHz to eliminate fizz
        let alpha = (2.0 * std::f32::consts::PI * 5500.0 / sr_f).clamp(0.05, 0.95);
        for _ in 0..2 {
            let mut y = 0.0f32;
            for s in &mut ir {
                y += alpha * (*s - y);
                *s = y;
            }
        }
        let rms = energy.sqrt().max(1e-6);
        // Normalize to unity RMS impulse energy
        let norm = 0.85 / rms;
        for s in &mut ir {
            *s *= norm;
        }
        Self {
            samples: ir,
            sample_rate: sr,
            channels: 1,
            bits_per_sample: 32,
        }
    }
}

/// Real-time uniformly partitioned overlap-save FFT convolver (zero allocations in `process`).
///
/// Latency is one partition ([`IrConvolver::LATENCY`] = 64 samples). Input and output are staged
/// in fixed 64-sample arrays, so processing never touches the heap whatever the buffer size.
pub struct IrConvolver {
    fft: Fft,
    parts: Vec<Vec<Complex32>>,
    history: Vec<Vec<Complex32>>,
    head: usize,
    window: Vec<f32>,
    /// Input collected for the next partition.
    pending_in: [f32; BLOCK],
    /// Output of the last partition, read out while the next one fills.
    ready_out: [f32; BLOCK],
    /// Position in both staging arrays.
    pos: usize,
    scratch: Vec<Complex32>,
    acc: Vec<Complex32>,
    sample_rate: u32,
}

impl IrConvolver {
    /// Builds a convolver from mono IR samples already at `sample_rate` Hz.
    pub fn new(ir: &[f32], sample_rate: u32) -> Self {
        let ir = if ir.is_empty() { &[1.0f32][..] } else { ir };
        let n = 2 * BLOCK;
        let fft = Fft::new(n);
        let parts: Vec<Vec<Complex32>> = ir
            .chunks(BLOCK)
            .map(|c| {
                let mut v: Vec<Complex32> = c.iter().map(|&x| Complex32::new(x, 0.0)).collect();
                v.resize(n, Complex32::new(0.0, 0.0));
                fft.run(&mut v, false);
                v
            })
            .collect();
        let history = vec![vec![Complex32::new(0.0, 0.0); n]; parts.len()];
        Self {
            fft,
            parts,
            history,
            head: 0,
            window: vec![0.0; n],
            pending_in: [0.0; BLOCK],
            ready_out: [0.0; BLOCK],
            pos: 0,
            scratch: vec![Complex32::new(0.0, 0.0); n],
            acc: vec![Complex32::new(0.0, 0.0); n],
            sample_rate,
        }
    }

    pub fn from_decoded(decoded: &DecodedIr, target_rate: u32) -> Self {
        let resampled = decoded.resampled(target_rate);
        Self::new(&resampled, target_rate)
    }

    /// Samples of delay the convolver adds (one partition).
    pub const LATENCY: usize = BLOCK;

    pub fn sample_rate(&self) -> u32 {
        self.sample_rate
    }

    pub fn reset(&mut self) {
        for h in &mut self.history {
            h.fill(Complex32::new(0.0, 0.0));
        }
        self.head = 0;
        self.window.fill(0.0);
        self.pending_in = [0.0; BLOCK];
        self.ready_out = [0.0; BLOCK];
        self.pos = 0;
    }

    fn run_block(&mut self) {
        let n = 2 * BLOCK;
        self.window.copy_within(BLOCK.., 0);
        self.window[BLOCK..].copy_from_slice(&self.pending_in);

        self.head = (self.head + self.history.len() - 1) % self.history.len();
        let slot = &mut self.history[self.head];
        for (s, &x) in slot.iter_mut().zip(&self.window) {
            *s = Complex32::new(x, 0.0);
        }
        self.fft.run(slot, false);

        self.acc.fill(Complex32::new(0.0, 0.0));
        let len = self.history.len();
        for (k, part) in self.parts.iter().enumerate() {
            let x = &self.history[(self.head + k) % len];
            for ((a, h), xi) in self.acc.iter_mut().zip(part).zip(x) {
                *a += h * xi;
            }
        }
        self.scratch.copy_from_slice(&self.acc);
        self.fft.run(&mut self.scratch, true);
        let scale = 1.0 / n as f32;
        for (o, c) in self.ready_out.iter_mut().zip(&self.scratch[BLOCK..]) {
            *o = c.re * scale;
        }
    }

    /// Processes mono samples in place (allocation-free).
    pub fn process_in_place(&mut self, buf: &mut [f32]) {
        for x in buf.iter_mut() {
            let p = self.pos;
            self.pending_in[p] = *x;
            *x = self.ready_out[p];
            if p + 1 == BLOCK {
                self.pos = 0;
                self.run_block();
            } else {
                self.pos = p + 1;
            }
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
struct Complex32 {
    re: f32,
    im: f32,
}

impl Complex32 {
    #[inline]
    const fn new(re: f32, im: f32) -> Self {
        Self { re, im }
    }
}

impl std::ops::Mul for Complex32 {
    type Output = Complex32;
    #[inline]
    fn mul(self, o: Complex32) -> Complex32 {
        Complex32::new(self.re * o.re - self.im * o.im, self.re * o.im + self.im * o.re)
    }
}

impl std::ops::Mul<&Complex32> for &Complex32 {
    type Output = Complex32;
    #[inline]
    fn mul(self, o: &Complex32) -> Complex32 {
        *self * *o
    }
}

impl std::ops::AddAssign for Complex32 {
    #[inline]
    fn add_assign(&mut self, o: Complex32) {
        self.re += o.re;
        self.im += o.im;
    }
}

struct Fft {
    n: usize,
    twiddles: Vec<Complex32>,
}

impl Fft {
    fn new(n: usize) -> Self {
        assert!(n.is_power_of_two());
        let twiddles = (0..n / 2)
            .map(|k| {
                let a = -2.0 * std::f64::consts::PI * k as f64 / n as f64;
                Complex32::new(a.cos() as f32, a.sin() as f32)
            })
            .collect();
        Self { n, twiddles }
    }

    fn run(&self, x: &mut [Complex32], inverse: bool) {
        let n = self.n;
        let bits = n.trailing_zeros();
        for i in 0..n {
            let j = i.reverse_bits() >> (usize::BITS - bits);
            if j > i {
                x.swap(i, j);
            }
        }
        let mut len = 2;
        while len <= n {
            let step = n / len;
            for start in (0..n).step_by(len) {
                for k in 0..len / 2 {
                    let mut w = self.twiddles[k * step];
                    if inverse {
                        w.im = -w.im;
                    }
                    let (a, b) = (x[start + k], x[start + k + len / 2] * w);
                    x[start + k] = Complex32::new(a.re + b.re, a.im + b.im);
                    x[start + k + len / 2] = Complex32::new(a.re - b.re, a.im - b.im);
                }
            }
            len *= 2;
        }
    }
}
