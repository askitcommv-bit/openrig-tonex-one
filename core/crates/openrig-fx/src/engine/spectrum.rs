//! Zero-allocation real-time block spectrum tap + UI-side 2048-point radix-2 FFT (64 log bands,
//! 20 Hz .. 20 kHz in dBFS, matching `openrig_core::views::eq_spectrum` and ToneX One `spectrum.c`).
//!
//! Real-time contract:
//! - Audio thread captures into pre-allocated `[f32; FFT_N]` arrays and hands off via `try_lock`
//!   once every ~42.7 ms (~23.4 fps) with zero heap allocations and zero blocking.
//! - FFT & log-band binning run exclusively on the UI / driver poll thread.

use std::f32::consts::PI;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::Mutex;

use crate::math::BLOCK;

pub const FFT_N: usize = 2048;
pub const SPECTRUM_BANDS: usize = 64;
pub const FLOOR_DB: f32 = -96.0;
const SAMPLE_RATE: f32 = 48_000.0;

struct SharedFrame {
    uid: u32,
    ready: bool,
    in_pcm: [f32; FFT_N],
    out_pcm: [f32; FFT_N],
}

/// Shared lock-free target + non-blocking handoff slot owned by `ChainEngine` and `EngineHandle`.
pub struct SpectrumTap {
    target_uid: AtomicU32,
    frame: Mutex<SharedFrame>,
}

impl Default for SpectrumTap {
    fn default() -> Self {
        Self::new()
    }
}

impl SpectrumTap {
    pub fn new() -> Self {
        Self {
            target_uid: AtomicU32::new(0),
            frame: Mutex::new(SharedFrame {
                uid: 0,
                ready: false,
                in_pcm: [0.0; FFT_N],
                out_pcm: [0.0; FFT_N],
            }),
        }
    }

    pub fn set_target(&self, uid: Option<u32>) {
        self.target_uid.store(uid.unwrap_or(0), Ordering::Relaxed);
    }

    #[inline]
    pub fn target(&self) -> u32 {
        self.target_uid.load(Ordering::Relaxed)
    }

    /// Analyze and return the latest `(uid, in_db, out_db)` frame if ready (call on UI/poll thread).
    pub fn poll_bands(&self) -> Option<(u32, [f32; SPECTRUM_BANDS], [f32; SPECTRUM_BANDS])> {
        let (uid, in_pcm, out_pcm) = {
            let mut guard = self.frame.try_lock().ok()?;
            if !guard.ready {
                return None;
            }
            guard.ready = false;
            (guard.uid, guard.in_pcm, guard.out_pcm)
        };
        let in_db = analyze_64_bands(&in_pcm);
        let out_db = analyze_64_bands(&out_pcm);
        Some((uid, in_db, out_db))
    }
}

/// Audio-thread capture buffer (pre-allocated once inside `ChainEngine`).
pub struct SpectrumCapture {
    active_uid: u32,
    pos: usize,
    in_pcm: [f32; FFT_N],
    out_pcm: [f32; FFT_N],
}

impl Default for SpectrumCapture {
    fn default() -> Self {
        Self::new()
    }
}

impl SpectrumCapture {
    pub fn new() -> Self {
        Self {
            active_uid: 0,
            pos: 0,
            in_pcm: [0.0; FFT_N],
            out_pcm: [0.0; FFT_N],
        }
    }

    /// Copy the 48-sample mono input before `node` runs.
    #[inline]
    pub fn tap_in(&mut self, uid: u32, tap: &SpectrumTap, buf_l: &[f32; BLOCK], buf_r: &[f32; BLOCK]) -> bool {
        let want = tap.target();
        if want == 0 || want != uid {
            return false;
        }
        if self.active_uid != want {
            self.active_uid = want;
            self.pos = 0;
        }
        let end = (self.pos + BLOCK).min(FFT_N);
        let count = end - self.pos;
        for i in 0..count {
            self.in_pcm[self.pos + i] = 0.5 * (buf_l[i] + buf_r[i]);
        }
        true
    }

    /// Copy the 48-sample mono output after `node` runs and publish once `FFT_N` samples are full.
    #[inline]
    pub fn tap_out(&mut self, uid: u32, tap: &SpectrumTap, buf_l: &[f32; BLOCK], buf_r: &[f32; BLOCK]) {
        let end = (self.pos + BLOCK).min(FFT_N);
        let count = end - self.pos;
        for i in 0..count {
            self.out_pcm[self.pos + i] = 0.5 * (buf_l[i] + buf_r[i]);
        }
        self.pos += count;
        if self.pos >= FFT_N {
            self.pos = 0;
            if let Ok(mut guard) = tap.frame.try_lock() {
                guard.uid = uid;
                guard.in_pcm = self.in_pcm;
                guard.out_pcm = self.out_pcm;
                guard.ready = true;
            }
        }
    }
}

/// Pure-Rust in-place radix-2 Cooley-Tukey FFT on `[f32; FFT_N]` real + imag arrays.
fn fft_inplace(re: &mut [f32; FFT_N], im: &mut [f32; FFT_N]) {
    // Bit-reversal permutation.
    let mut j = 0usize;
    for i in 1..FFT_N {
        let mut bit = FFT_N >> 1;
        while (j & bit) != 0 {
            j ^= bit;
            bit >>= 1;
        }
        j ^= bit;
        if i < j {
            re.swap(i, j);
            im.swap(i, j);
        }
    }

    let mut len = 2usize;
    while len <= FFT_N {
        let half = len >> 1;
        let ang = -2.0 * PI / (len as f32);
        let wlen_r = ang.cos();
        let wlen_i = ang.sin();
        let mut i = 0usize;
        while i < FFT_N {
            let mut wr = 1.0f32;
            let mut wi = 0.0f32;
            for k in 0..half {
                let u_r = re[i + k];
                let u_i = im[i + k];
                let v_r = re[i + k + half] * wr - im[i + k + half] * wi;
                let v_i = re[i + k + half] * wi + im[i + k + half] * wr;
                re[i + k] = u_r + v_r;
                im[i + k] = u_i + v_i;
                re[i + k + half] = u_r - v_r;
                im[i + k + half] = u_i - v_i;
                let next_wr = wr * wlen_r - wi * wlen_i;
                wi = wr * wlen_i + wi * wlen_r;
                wr = next_wr;
            }
            i += len;
        }
        len <<= 1;
    }
}

/// Compute 64 logarithmic bands (20 Hz .. 20 kHz) in dBFS (energy per band, Hann-windowed).
pub fn analyze_64_bands(pcm: &[f32; FFT_N]) -> [f32; SPECTRUM_BANDS] {
    let mut re = [0.0f32; FFT_N];
    let mut im = [0.0f32; FFT_N];
    let inv_n = 1.0 / (FFT_N as f32);
    // Hann window coherent gain = 0.5 -> scale by 2 / N so a 0 dBFS sine reads ~0 dBFS.
    let scale = 2.0 * inv_n;
    for i in 0..FFT_N {
        let w = 0.5 * (1.0 - (2.0 * PI * (i as f32) * inv_n).cos());
        re[i] = pcm[i] * w * scale;
    }

    fft_inplace(&mut re, &mut im);

    let half = FFT_N / 2;
    let bin_hz = SAMPLE_RATE / (FFT_N as f32);
    let mut bands = [FLOOR_DB; SPECTRUM_BANDS];

    for (k, out) in bands.iter_mut().enumerate() {
        let f_lo = 20.0 * 1000.0_f32.powf(k as f32 / SPECTRUM_BANDS as f32);
        let f_hi = 20.0 * 1000.0_f32.powf((k + 1) as f32 / SPECTRUM_BANDS as f32);
        let b_lo = ((f_lo / bin_hz).floor() as usize).clamp(1, half - 1);
        let b_hi = ((f_hi / bin_hz).ceil() as usize).clamp(b_lo + 1, half);

        let mut energy = 0.0f32;
        for b in b_lo..b_hi {
            // Each positive-frequency bin represents both +f and -f -> multiply magnitude by 2
            // (already compensated for Hann by 2/N; adding factor 2 gives peak amplitude = 1.0).
            let m2 = (re[b] * re[b] + im[b] * im[b]) * 2.0;
            energy += m2;
        }
        if energy > 1e-12 {
            *out = (10.0 * energy.log10()).clamp(FLOOR_DB, 0.0);
        }
    }
    bands
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sine_wave_peaks_in_expected_log_band() {
        let mut pcm = [0.0f32; FFT_N];
        for (i, s) in pcm.iter_mut().enumerate() {
            *s = (2.0 * PI * 1000.0 * (i as f32) / SAMPLE_RATE).sin();
        }
        let bands = analyze_64_bands(&pcm);
        let (peak_idx, &peak_db) = bands
            .iter()
            .enumerate()
            .max_by(|a, b| a.1.total_cmp(b.1))
            .unwrap();
        // 1000 Hz on log20..20000 sits at log10(1000/20)/3 * 64 = 1.69897/3 * 64 = 36.2
        assert!(
            (35..=37).contains(&peak_idx),
            "expected 1 kHz peak around band 36, got band {peak_idx} ({peak_db:.1} dB)"
        );
        assert!(peak_db > -6.0, "expected strong 0 dBFS peak, got {peak_db:.1} dB");
    }
}
