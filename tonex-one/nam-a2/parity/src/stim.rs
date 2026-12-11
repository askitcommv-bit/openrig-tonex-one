//! Deterministic test signals (interleaved stereo f32 at 48 kHz). Written once by `manifest`;
//! both the C reference and the Rust side read the same files.

use std::f64::consts::PI;

pub const SR: f64 = 48_000.0;

struct Lcg(u32);
impl Lcg {
    fn next(&mut self) -> f32 {
        self.0 = self.0.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        (self.0 >> 8) as f32 * (2.0 / 16_777_216.0) - 1.0
    }
}

/// Plucked-string notes (decaying harmonics, sharp attacks), gaps of near silence with a little
/// hiss, one loud chord: exercises envelopes, gates, compressors and drives. L = R.
pub fn guitar(secs: f64) -> Vec<f32> {
    let n = (secs * SR) as usize;
    let mut out = vec![0f32; n * 2];
    let notes: [(f64, f64, f64, f64); 7] = [
        (0.05, 82.41, 0.5, 0.9),
        (0.55, 110.0, 0.35, 0.6),
        (0.95, 196.0, 0.25, 0.5),
        (1.30, 329.63, 0.2, 0.4),
        (1.75, 146.83, 0.6, 0.95),
        (2.40, 659.26, 0.12, 0.3),
        (2.70, 98.0, 0.05, 0.25),
    ];
    let mut rng = Lcg(12345);
    for i in 0..n {
        let t = i as f64 / SR;
        let mut s = 0.0f64;
        for &(t0, f, amp, decay) in &notes {
            if t >= t0 {
                let dt = t - t0;
                let env = (-dt / decay).exp() * (1.0 - (-dt * 2000.0).exp());
                for h in 1..=8 {
                    let hf = f * h as f64;
                    if hf > 20_000.0 {
                        break;
                    }
                    s += amp * env * (2.0 * PI * hf * dt).sin() / (h as f64).powf(1.3)
                        * (-(dt * h as f64 * 0.8)).exp();
                }
            }
        }
        let hiss = rng.next() as f64 * 0.002;
        let v = (s * 0.5 + hiss) as f32;
        out[2 * i] = v;
        out[2 * i + 1] = v;
    }
    out
}

/// Log sine sweep 20 Hz → 20 kHz at −6 dBFS, then silence (tails). L = R.
pub fn sweep(secs: f64, tail: f64) -> Vec<f32> {
    let n = (secs * SR) as usize;
    let nt = ((secs + tail) * SR) as usize;
    let mut out = vec![0f32; nt * 2];
    let (f0, f1) = (20.0f64, 20_000.0f64);
    let k = (f1 / f0).ln();
    for i in 0..n {
        let t = i as f64 / SR;
        let ph = 2.0 * PI * f0 * secs / k * ((t / secs * k).exp() - 1.0);
        let v = (0.5 * ph.sin()) as f32;
        out[2 * i] = v;
        out[2 * i + 1] = v;
    }
    out
}

/// Decorrelated stereo: different notes left and right plus noise bursts (stereo paths, panning).
pub fn stereo(secs: f64) -> Vec<f32> {
    let g = guitar(secs);
    let n = g.len() / 2;
    let mut out = vec![0f32; n * 2];
    let mut rng = Lcg(777);
    for i in 0..n {
        let t = i as f64 / SR;
        let burst = if (t * 3.0).fract() < 0.08 { 0.25 } else { 0.0 };
        out[2 * i] = g[2 * i];
        let j = (i + 7_919) % n;
        out[2 * i + 1] = 0.7 * g[2 * j] + (rng.next() as f64 * burst) as f32;
    }
    out
}

/// Single clicks then silence: delay / reverb impulse responses and tails.
pub fn impulse(secs: f64) -> Vec<f32> {
    let n = (secs * SR) as usize;
    let mut out = vec![0f32; n * 2];
    for &t in &[0.01f64, 0.6] {
        let i = (t * SR) as usize;
        out[2 * i] = 0.8;
        out[2 * i + 1] = 0.8;
    }
    out
}

/// Loud signal (hits the ±0.999 storage ceilings and drive saturation).
pub fn hot(secs: f64) -> Vec<f32> {
    guitar(secs).into_iter().map(|x| (x * 3.0).clamp(-1.2, 1.2)).collect()
}

/// Single plucked notes walking a C-major scale over two octaves (some out-of-scale notes, a held
/// chord at the end), clean gaps between notes: pitch trackers, harmonizers, freeze. ~8.5 s, L = R.
pub fn melody() -> Vec<f32> {
    let secs = 8.5;
    let n = (secs * SR) as usize;
    let mut out = vec![0f32; n * 2];
    // semitones above E2 (82.41 Hz); 99 = rest
    let seq: [i32; 24] = [8, 10, 12, 13, 15, 17, 19, 20, 99, 20, 22, 24, 25, 27, 29, 31, 32, 99, 21, 18, 14, 11, 9, 8];
    let mut rng = Lcg(4242);
    let step = 0.28f64;
    let mut notes: Vec<(f64, f64, f64)> = Vec::new();
    for (k, &s) in seq.iter().enumerate() {
        if s != 99 {
            notes.push((0.05 + k as f64 * step, 82.41 * 2f64.powf(s as f64 / 12.0), 0.4));
        }
    }
    let t_chord = 0.05 + seq.len() as f64 * step;
    for s in [0, 7, 12, 16] {
        notes.push((t_chord, 82.41 * 2f64.powf(s as f64 / 12.0), 1.4));
    }
    for i in 0..n {
        let t = i as f64 / SR;
        let mut s = 0.0f64;
        for &(t0, f, decay) in &notes {
            if t >= t0 && t < t0 + 4.0 * decay {
                let dt = t - t0;
                let gate = if decay < 1.0 { (-(dt - step * 0.9).max(0.0) * 60.0).exp() } else { 1.0 };
                let env = (-dt / decay).exp() * (1.0 - (-dt * 2000.0).exp()) * gate;
                for h in 1..=6 {
                    let hf = f * h as f64;
                    if hf > 20_000.0 {
                        break;
                    }
                    s += 0.3 * env * (2.0 * PI * hf * dt).sin() / (h as f64).powf(1.4);
                }
            }
        }
        let v = (s * 0.6 + rng.next() as f64 * 0.0015) as f32;
        out[2 * i] = v;
        out[2 * i + 1] = v;
    }
    out
}

pub fn all() -> Vec<(&'static str, Vec<f32>)> {
    vec![
        ("guitar", guitar(3.2)),
        ("sweep", sweep(2.0, 1.0)),
        ("stereo", stereo(2.0)),
        ("impulse", impulse(2.5)),
        ("hot", hot(1.5)),
        ("melody", melody()),
        ("impulse_long", impulse(8.0)),
    ]
}
