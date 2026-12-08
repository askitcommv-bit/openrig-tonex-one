//! Filter family (firmware `fx_process_filter`): a 2-pole Chamberlin state-variable filter with a
//! soft-saturated band-pass integrator, swept by an envelope, a pedal position or an LFO.
//!
//! Sub-models (`FxBlock::sub`):
//! - 0 Auto-Wah (Env Up): louder playing opens the filter. Resonant low-pass + band-pass.
//! - 1 Funk Wah (Env Down): louder playing closes the filter. Resonant low-pass + band-pass.
//! - 2 CryBaby Manual Wah: p0 is the pedal position (heel 0 .. toe 127). Vocal band-pass.
//! - 3 Q-Tron Bandpass: envelope up, vocal band-pass.
//! - 4 LFO Auto-Filter: p0 is the LFO rate (0.25 .. 7.75 Hz). Resonant low-pass + band-pass.
//! - 5..7: no model of their own; the firmware runs them as 0 (Auto-Wah, Env Up).
//!
//! Knobs: p0 Sensitivity / Pedal / Rate, p1 Resonance, p2 Range (base frequency and sweep span),
//! p3 Mix.

use crate::block::{BlockCtx, FxBlock};
use crate::math::{f_abs, fast_exp2, fast_tanh, lfo_sin_approx, Buf};

/// The firmware's per-slot filter state (`flt_*` in `fx_slot_state_t`). Every sub-model shares
/// it, so a sub-model change keeps the envelope, the LFO phase and the filter memory.
#[derive(Clone, Debug, Default)]
pub struct Filter {
    env: f32,
    lfo_ph: u32,
    ic1_l: f32,
    ic2_l: f32,
    ic1_r: f32,
    ic2_r: f32,
}

impl Filter {
    pub fn new() -> Self {
        Self::default()
    }

    /// Back to the power-on state (firmware `fx_reset_slot_state`).
    pub fn reset(&mut self) {
        *self = Self::default();
    }

    pub fn process(&mut self, l: &mut Buf, r: &mut Buf, b: &FxBlock, _ctx: &BlockCtx) {
        let m = b.sub & 7;
        let p0 = b.p[0] as f32 * (1.0 / 127.0);
        let q_n = b.p[1] as f32 * (1.0 / 127.0);
        let rng = b.p[2] as f32 * (1.0 / 127.0);
        let mix = b.p[3] as f32 * (1.0 / 127.0);

        // Damping k = 1/Q: lower k = sharper vocal peak (0.16 .. 0.82)
        let k = 0.82 - q_n * 0.66;
        let mut env = self.env;
        let mut lph = self.lfo_ph;
        let dph = ((0.25 + p0 * 7.5) * 89_478.485) as u32;

        let (mut ic1l, mut ic2l) = (self.ic1_l, self.ic2_l);
        let (mut ic1r, mut ic2r) = (self.ic1_r, self.ic2_r);

        for i in 0..48 {
            let xl = l[i];
            let xr = r[i];
            let pk = if f_abs(xl) > f_abs(xr) { f_abs(xl) } else { f_abs(xr) };
            if pk > env {
                env += 0.045 * (pk - env);
            } else {
                env += 0.000_55 * (pk - env);
            }

            let sweep = if m == 2 {
                p0
            } else if m == 4 {
                let s = 0.5 + 0.5 * lfo_sin_approx(lph);
                lph = lph.wrapping_add(dph);
                s
            } else {
                let sens = 1.5 + p0 * 14.0;
                let mut e = env * sens;
                if e > 1.0 {
                    e = 1.0;
                }
                if m == 1 {
                    1.0 - e
                } else {
                    e
                }
            };

            // sweep 0..1 → 260 Hz × 2^(base + sweep·span), capped at 4.2 kHz
            let base_oct = 0.6 * rng;
            let span_oct = 1.6 + 1.8 * rng;
            let mut fc = 260.0 * fast_exp2(base_oct + sweep * span_oct);
            if fc > 4200.0 {
                fc = 4200.0;
            }
            #[allow(clippy::approx_constant)] // the firmware's literal, digit for digit
            let mut f = fc * (6.283_185_3 / 48_000.0);
            if f > 0.55 {
                f = 0.55;
            }

            let hpl = xl - k * ic1l - ic2l;
            ic1l = fast_tanh(ic1l + f * hpl);
            ic2l += f * ic1l;

            let hpr = xr - k * ic1r - ic2r;
            ic1r = fast_tanh(ic1r + f * hpr);
            ic2r += f * ic1r;

            let (wl, wr) = if m == 2 || m == 3 {
                (ic1l * 1.45 + ic2l * 0.25, ic1r * 1.45 + ic2r * 0.25)
            } else {
                (ic2l * 0.85 + ic1l * 0.85, ic2r * 0.85 + ic1r * 0.85)
            };

            l[i] = xl * (1.0 - mix) + wl * mix;
            r[i] = xr * (1.0 - mix) + wr * mix;
        }

        self.env = env;
        self.lfo_ph = lph;
        self.ic1_l = ic1l;
        self.ic2_l = ic2l;
        self.ic1_r = ic1r;
        self.ic2_r = ic2r;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dsp::modulation::test_util::torture;

    #[test]
    fn every_sub_stays_finite() {
        let mut f = Filter::new();
        torture(|l, r, b, ctx| f.process(l, r, b, ctx));
    }
}
