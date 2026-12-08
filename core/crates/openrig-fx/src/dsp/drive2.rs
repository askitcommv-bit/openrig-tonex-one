//! Boost / Fuzz family, "Drive 2" (firmware `fx_process_drive2`, `FXCAT_DRIVE2`, fw v1.3.46).
//!
//! Sub-models:
//! - 0 **RC Booster**: a clean boost with Baxandall-style one-pole shelves. p0 Gain (0..+20 dB),
//!   p1 Treble (high shelf from 2.5 kHz, ±15 dB, 64 flat), p2 Volume (0..2.2x), p3 Bass (low
//!   shelf around 120 Hz, ±15 dB, 64 flat). A soft headroom stage rounds off the loudest peaks.
//! - 1 **Fuzz Face (germanium)**, 2 **Fuzz Face (silicon)**: one high-gain stage clipping
//!   asymmetrically (rounded positive side, squared cut-off side). p0 Fuzz, p1 Bias (64 = sweet
//!   spot, lower starves it into a gated sputter), p2 Volume, p3 Input (the guitar's volume knob,
//!   audio taper: rolling it back cleans the fuzz up and brightens it).
//! - 3..7 play as the germanium Fuzz Face (the firmware runs it for anything but 0 and 2).
//!
//! Like the pedal, the block sums its input to mono and writes the same signal to both channels.
//! The RC Booster and the Fuzz Faces share the filter state (`lp`, `lp2`) with different meanings,
//! as the firmware's slot state does, so a switch between them carries it over; `env` is only
//! touched by the Fuzz Faces and keeps its value across an RC Booster stretch.

// Parity: firmware literals digit for digit.
#![allow(clippy::excessive_precision)]

use crate::block::{BlockCtx, FxBlock};
use crate::math::{db_to_lin_approx, fast_tanh, one_pole_alpha, Buf};

/// The firmware's slot state for Drive 2 (`drv_lp`, `drv_lp2`, `drv_env`).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Drive2State {
    /// RC Booster: the Bass split's low-pass. Fuzz Face: the input-loading low-pass.
    pub lp: f32,
    /// RC Booster: the Treble split's low-pass. Fuzz Face: the output low-pass.
    pub lp2: f32,
    /// Fuzz Face: the bias shift / DC blocker, measured from the resting point.
    pub env: f32,
}

#[derive(Clone, Debug, Default)]
pub struct Drive2 {
    pub st: Drive2State,
}

impl Drive2 {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn reset(&mut self) {
        self.st = Drive2State::default();
    }

    pub fn process(&mut self, l: &mut Buf, r: &mut Buf, b: &FxBlock, _ctx: &BlockCtx) {
        let p0 = b.p[0] as f32 * (1.0 / 127.0);
        let p1 = b.p[1] as f32 * (1.0 / 127.0);
        let lvl = b.p[2] as f32 * (2.2 / 127.0);
        let p3 = b.p[3] as f32 * (1.0 / 127.0);
        let mode = b.sub & 7;
        let st = &mut self.st;

        if mode == 0 {
            // RC Booster: one-pole splits, so each tone knob at 64 leaves the signal untouched.
            const A_BASS: f32 = 0.0154650; // one_pole_alpha(120)
            const A_TREB: f32 = 0.2465620; // one_pole_alpha(2500)
            let gb = db_to_lin_approx((b.p[3] as f32 - 64.0) * (15.0 / 63.0)) - 1.0;
            let gt = db_to_lin_approx((b.p[1] as f32 - 64.0) * (15.0 / 63.0)) - 1.0;
            let gain = 1.0 + 9.0 * p0 * p0;
            const HEAD: f32 = 1.6;
            const INV_HEAD: f32 = 1.0 / 1.6;
            let (mut lb, mut lt) = (st.lp, st.lp2);
            for i in 0..l.len() {
                let x = 0.5 * (l[i] + r[i]);
                lb += A_BASS * (x - lb);
                lt += A_TREB * (x - lt);
                let y = (x + gb * lb + gt * (x - lt)) * gain;
                let out = HEAD * fast_tanh(y * INV_HEAD) * lvl;
                l[i] = out;
                r[i] = out;
            }
            st.lp = lb;
            st.lp2 = lt;
            return;
        }

        // Fuzz Face.
        let si = mode == 2;
        let in_gain = p3 * p3 * p3; // audio-taper guitar volume
        let gain = if si { 12.0 + 260.0 * p0 * p0 } else { 6.0 + 120.0 * p0 * p0 };
        let off = (p1 - 0.5) * if si { 1.8 } else { 1.6 }; // resting point
        let neg_c: f32 = if si { 0.45 } else { 0.42 }; // the cut-off side clips here
        let inv_neg = 1.0 / neg_c;
        let shift = 0.35 + 0.5 * p0; // bias shift with the signal
        let a_in = one_pole_alpha((if si { 6500.0 } else { 4800.0 }) - 2200.0 * p0 + 4000.0 * (1.0 - p3));
        let a_out: f32 = if si { 0.4953949 } else { 0.4229787 }; // one_pole_alpha(7.5k / 5.6k)
        const A_DC: f32 = 0.0020901; // one_pole_alpha(16)
        let out_g = lvl * 0.8;
        // The DC the stage sits at with no signal: only the signal's own DC shifts the bias.
        let y_rest = if off >= 0.0 { off / (1.0 + off) } else { -neg_c * fast_tanh(-off * inv_neg) };

        let (mut lin, mut lout, mut env) = (st.lp, st.lp2, st.env);
        for i in 0..l.len() {
            let x = 0.5 * (l[i] + r[i]) * in_gain;
            lin += a_in * (x - lin);
            let v = lin * gain + off - shift * env;
            let y = if v >= 0.0 { v / (1.0 + v) } else { -neg_c * fast_tanh(-v * inv_neg) };
            let d = y - y_rest; // 0 at rest, so a fresh block starts without a thump
            env += A_DC * (d - env);
            let ac = d - env;
            lout += a_out * (ac - lout);
            l[i] = lout * out_g;
            r[i] = lout * out_g;
        }
        st.lp = lin;
        st.lp2 = lout;
        st.env = env;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::math::BLOCK;

    fn sine(k: usize, f: f32, a: f32) -> Buf {
        std::array::from_fn(|i| a * (std::f32::consts::TAU * f * (k * BLOCK + i) as f32 / 48_000.0).sin())
    }

    fn rms_out(sub: u8, p: [u8; 4], f: f32, a: f32) -> f32 {
        let mut d = Drive2::new();
        let b = FxBlock::new(sub, p);
        let silence = [0.0; BLOCK];
        let (mut s, mut n) = (0.0f64, 0);
        for k in 0..400 {
            let (mut l, mut r) = (sine(k, f, a), sine(k, f, a));
            d.process(&mut l, &mut r, &b, &BlockCtx::new(&silence));
            assert_eq!(l, r, "mono to both sides");
            if k >= 200 {
                s += l.iter().map(|x| (*x as f64).powi(2)).sum::<f64>();
                n += BLOCK;
            }
        }
        (s / n as f64).sqrt() as f32
    }

    #[test]
    fn rc_is_flat_at_noon_and_gain_adds_20_db() {
        let unity = rms_out(0, [0, 64, 58, 64], 440.0, 0.05) / (0.05 / 2f32.sqrt());
        assert!((20.0 * unity.log10()).abs() < 0.2, "Volume ~58 is unity ({unity})");
        let lo = rms_out(0, [0, 64, 64, 64], 440.0, 0.01);
        let hi = rms_out(0, [127, 64, 64, 64], 440.0, 0.01);
        assert!((20.0 * (hi / lo).log10() - 20.0).abs() < 0.3);
    }

    #[test]
    fn fuzz_starts_silent_and_input_zero_is_silence() {
        for sub in 1..=2 {
            let mut d = Drive2::new();
            let silence = [0.0; BLOCK];
            let (mut l, mut r) = ([0.0; BLOCK], [0.0; BLOCK]);
            d.process(&mut l, &mut r, &FxBlock::new(sub, [127, 0, 127, 127]), &BlockCtx::new(&silence));
            assert!(l.iter().all(|x| *x == 0.0), "no thump on a fresh block");
            assert_eq!(rms_out(sub, [127, 64, 127, 0], 220.0, 0.5), 0.0);
        }
    }
}
