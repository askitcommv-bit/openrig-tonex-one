//! Offline band-limited sample-rate conversion for short clips (cabinet IRs).
//!
//! Windowed-sinc interpolation with a Kaiser window. When downsampling, the low-pass cutoff
//! follows the *output* Nyquist so content above it is removed instead of folding back as
//! aliasing (a 96 kHz IR going to 48 kHz loses everything above ~23 kHz cleanly).
//!
//! This is for whole buffers converted once on the PC. Real-time streaming between devices uses
//! `openrig_audio`'s adaptive resampler instead.

use std::f64::consts::PI;

/// Zero crossings of the sinc kernel on each side, counted at the lower of the two rates.
/// 64 gives a transition band of about 2 kHz at 48 kHz.
const HALF_ZERO_CROSSINGS: f64 = 64.0;
/// Kaiser window shape: about 90 dB stopband attenuation.
const KAISER_BETA: f64 = 8.6;
/// Cutoff as a fraction of the lower Nyquist, leaving room for the transition band.
const ROLLOFF: f64 = 0.94;

/// Resamples `input` from `src_rate` to `dst_rate`, returning at most `max_out` samples.
/// Output sample `i` sits at the same instant as input position `i * src_rate / dst_rate`.
pub fn resample(input: &[f32], src_rate: u32, dst_rate: u32, max_out: usize) -> Vec<f32> {
    if input.is_empty() || src_rate == 0 || dst_rate == 0 {
        return Vec::new();
    }
    if src_rate == dst_rate {
        return input.iter().copied().take(max_out).collect();
    }

    let step = src_rate as f64 / dst_rate as f64; // input samples per output sample
    // Cutoff in cycles per input sample: the lower Nyquist, scaled by the rolloff.
    let cutoff = 0.5 * (dst_rate as f64 / src_rate as f64).min(1.0) * ROLLOFF;
    // Kernel half-width in input samples; it widens when downsampling.
    let half_width = HALF_ZERO_CROSSINGS / (2.0 * cutoff);
    let i0_beta = bessel_i0(KAISER_BETA);

    let out_len = ((input.len() as f64 / step).ceil() as usize).min(max_out);
    let last = input.len() as i64 - 1;
    let mut out = Vec::with_capacity(out_len);
    for i in 0..out_len {
        let t = i as f64 * step;
        let lo = ((t - half_width).ceil() as i64).max(0);
        let hi = ((t + half_width).floor() as i64).min(last);
        let mut acc = 0.0f64;
        for k in lo..=hi {
            let d = t - k as f64;
            let r = d / half_width;
            let window = bessel_i0(KAISER_BETA * (1.0 - r * r).max(0.0).sqrt()) / i0_beta;
            acc += input[k as usize] as f64 * 2.0 * cutoff * sinc(2.0 * cutoff * d) * window;
        }
        out.push(acc as f32);
    }
    out
}

fn sinc(x: f64) -> f64 {
    if x.abs() < 1e-12 {
        1.0
    } else {
        let px = PI * x;
        px.sin() / px
    }
}

/// Modified Bessel function of the first kind, order 0 (power series).
fn bessel_i0(x: f64) -> f64 {
    let q = x * x / 4.0;
    let mut term = 1.0;
    let mut sum = 1.0;
    for k in 1..64 {
        term *= q / (k as f64 * k as f64);
        sum += term;
        if term < sum * 1e-16 {
            break;
        }
    }
    sum
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sine(freq: f64, rate: u32, len: usize) -> Vec<f32> {
        (0..len).map(|n| (2.0 * PI * freq * n as f64 / rate as f64).sin() as f32).collect()
    }

    /// RMS over the middle of the buffer, away from the edges where the kernel is cut off.
    fn mid_rms(x: &[f32]) -> f64 {
        let (a, b) = (x.len() / 4, x.len() * 3 / 4);
        (x[a..b].iter().map(|&v| (v as f64).powi(2)).sum::<f64>() / (b - a) as f64).sqrt()
    }

    /// Amplitude of `freq` in `x` (single-bin DFT over the middle of the buffer).
    fn tone_amplitude(x: &[f32], freq: f64, rate: u32) -> f64 {
        let (a, b) = (x.len() / 4, x.len() * 3 / 4);
        let (mut re, mut im) = (0.0, 0.0);
        for (n, &v) in x[a..b].iter().enumerate() {
            let ph = 2.0 * PI * freq * n as f64 / rate as f64;
            re += v as f64 * ph.cos();
            im += v as f64 * ph.sin();
        }
        2.0 * (re * re + im * im).sqrt() / (b - a) as f64
    }

    fn db(x: f64) -> f64 {
        20.0 * x.max(1e-12).log10()
    }

    #[test]
    fn same_rate_is_a_copy() {
        let x = sine(1000.0, 48_000, 500);
        assert_eq!(resample(&x, 48_000, 48_000, 4096), x);
        assert_eq!(resample(&x, 48_000, 48_000, 100).len(), 100);
    }

    #[test]
    fn output_length_follows_ratio_and_cap() {
        let x = vec![0.0f32; 9600];
        assert_eq!(resample(&x, 96_000, 48_000, usize::MAX).len(), 4800);
        assert_eq!(resample(&x, 44_100, 48_000, usize::MAX).len(), 10_449);
        assert_eq!(resample(&x, 96_000, 48_000, 4096).len(), 4096);
    }

    #[test]
    fn content_above_output_nyquist_is_removed_not_aliased() {
        // 30 kHz at 96 kHz would fold to 18 kHz at 48 kHz with plain interpolation.
        for &(freq, src) in &[(30_000.0, 96_000u32), (26_000.0, 96_000), (60_000.0, 192_000), (25_000.0, 88_200)] {
            let y = resample(&sine(freq, src, 16_384), src, 48_000, usize::MAX);
            let level = db(mid_rms(&y) * 2f64.sqrt());
            assert!(level < -70.0, "{freq} Hz from {src} Hz leaked at {level:.1} dB");
        }
    }

    #[test]
    fn passband_is_kept_at_unity() {
        for &(freq, src) in &[(1_000.0, 96_000u32), (10_000.0, 96_000), (18_000.0, 96_000), (1_000.0, 44_100), (15_000.0, 44_100)] {
            let y = resample(&sine(freq, src, 16_384), src, 48_000, usize::MAX);
            let amp = tone_amplitude(&y, freq, 48_000);
            assert!((db(amp)).abs() < 0.05, "{freq} Hz from {src} Hz came out at {:.3} dB", db(amp));
        }
    }

    #[test]
    fn impulse_stays_in_place() {
        // A click at input sample 960 (10 ms at 96 kHz) must peak at output sample 480.
        let mut x = vec![0.0f32; 4096];
        x[960] = 1.0;
        let y = resample(&x, 96_000, 48_000, usize::MAX);
        let peak = y.iter().enumerate().max_by(|a, b| a.1.abs().total_cmp(&b.1.abs())).unwrap().0;
        assert_eq!(peak, 480);
    }
}
