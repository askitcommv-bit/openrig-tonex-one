//! Mod 2 family (firmware `fx_process_mod2`): phasers, Uni-Vibe, tremolos and a rotary speaker.
//!
//! Sub-models (`FxBlock::sub`):
//! - 0 4-Stage Phaser (Phase 90 style): ears 45° apart, p3 = feedback (0.12 .. 0.74).
//! - 1 8-Stage Phaser: ears 90° apart, p3 = feedback (0.12 .. 0.74).
//! - 2 Uni-Vibe: four staggered allpass stages, ears 45° apart, p3 = feedback (0.15 .. 0.60).
//! - 3 Optical Tremolo: p3 = stereo phase spread 0° .. 180°, rate up to 10.65 Hz.
//! - 4 Harmonic Tremolo: lows and highs (split at ~650 Hz) pulse in opposite phase, p3 = stereo
//!   phase spread 0° .. 90°, rate up to 10.65 Hz.
//! - 5 Rotary Speaker: horn Doppler on a 512-sample ring plus a drum swirl at 0.72 × the horn
//!   rate; p0 sets the horn rate (0.8 .. 8 Hz), p3 unused.
//! - 6, 7: no model of their own; the firmware runs them as 5 (Rotary Speaker).
//!
//! Knobs: p0 Rate (0.15 .. 6.65 Hz), p1 Depth, p2 Mix, p3 Feedback / Spread.
//!
//! The phaser modes share their allpass and feedback state, and the Harmonic Tremolo and the
//! Rotary share their low-pass state (the firmware keeps one set per slot), so a sub-model change
//! carries that state over exactly as the pedal does. The firmware lends the Rotary ring from a
//! two-entry pool; here every instance owns its ring.

use crate::block::{BlockCtx, FxBlock};
use crate::math::{f_to_q15, fast_tanh, lfo_sin_approx, q15_to_f, Buf};

const MOD2_BUF_LEN: usize = 512;
const MOD2_BUF_MASK: u32 = MOD2_BUF_LEN as u32 - 1;

/// Uni-Vibe: staggered optical stage offsets.
const UV_OFF: [f32; 4] = [0.00, 0.07, -0.05, 0.11];

/// One first-order allpass stage (firmware `ap1_step`).
#[inline(always)]
pub fn ap1_step(x: f32, a: f32, st: &mut f32) -> f32 {
    let y = -a * x + *st;
    *st = x + a * y;
    y
}

#[derive(Clone, Debug)]
pub struct Mod2 {
    rl: Box<[i16; MOD2_BUF_LEN]>,
    rr: Box<[i16; MOD2_BUF_LEN]>,
    wr: u32,
    phase: u32,
    phase2: u32,
    ap_l: [f32; 8],
    ap_r: [f32; 8],
    fb_l: f32,
    fb_r: f32,
    lp_l: f32,
    lp_r: f32,
}

impl Default for Mod2 {
    fn default() -> Self {
        Self::new()
    }
}

#[inline(always)]
fn tap(buf: &[i16; MOD2_BUF_LEN], idx: u32) -> f32 {
    q15_to_f(buf[(idx & MOD2_BUF_MASK) as usize])
}

impl Mod2 {
    pub fn new() -> Self {
        Self {
            rl: Box::new([0; MOD2_BUF_LEN]),
            rr: Box::new([0; MOD2_BUF_LEN]),
            wr: 0,
            phase: 0,
            phase2: 0,
            ap_l: [0.0; 8],
            ap_r: [0.0; 8],
            fb_l: 0.0,
            fb_r: 0.0,
            lp_l: 0.0,
            lp_r: 0.0,
        }
    }

    /// Back to silence: phases, filter state and the rotary ring (firmware `fx_reset_state`).
    pub fn reset(&mut self) {
        self.rl.fill(0);
        self.rr.fill(0);
        self.wr = 0;
        self.phase = 0;
        self.phase2 = 0;
        self.ap_l = [0.0; 8];
        self.ap_r = [0.0; 8];
        self.fb_l = 0.0;
        self.fb_r = 0.0;
        self.lp_l = 0.0;
        self.lp_r = 0.0;
    }

    pub fn process(&mut self, l: &mut Buf, r: &mut Buf, b: &FxBlock, _ctx: &BlockCtx) {
        let mode = b.sub & 7;
        let rate_hz =
            0.15 + (b.p[0] as f32 * ((if mode == 3 || mode == 4 { 10.5 } else { 6.5 }) / 127.0));
        let dph = (rate_hz * 89_478.485) as u32;
        let depth = b.p[1] as f32 * (1.0 / 127.0);
        let mix = b.p[2] as f32 * (1.0 / 127.0);
        let p3 = b.p[3] as f32 * (1.0 / 127.0);

        let mut ph = self.phase;

        if mode <= 2 {
            let stages = if mode == 1 { 8 } else { 4 };
            let fb = if mode == 2 { 0.15 + p3 * 0.45 } else { 0.12 + p3 * 0.62 };
            let r_off: u32 = if mode == 1 { 0x4000_0000 } else { 0x2000_0000 };
            let mut fbl = self.fb_l;
            let mut fbr = self.fb_r;
            for i in 0..48 {
                let s_l = 0.5 + 0.5 * lfo_sin_approx(ph);
                let s_r = 0.5 + 0.5 * lfo_sin_approx(ph.wrapping_add(r_off));
                // allpass coefficient swept in 0.32 .. 0.94
                let al = 0.20 + (0.12 + 0.62 * depth * s_l);
                let ar = 0.20 + (0.12 + 0.62 * depth * s_r);

                let xl = l[i];
                let xr = r[i];
                let mut yl = xl + fbl * fb;
                let mut yr = xr + fbr * fb;
                if mode == 2 {
                    for (k, off) in UV_OFF.iter().enumerate() {
                        let kl = (al + off).clamp(0.05, 0.96);
                        let kr = (ar + off).clamp(0.05, 0.96);
                        yl = ap1_step(yl, kl, &mut self.ap_l[k]);
                        yr = ap1_step(yr, kr, &mut self.ap_r[k]);
                    }
                } else {
                    for k in 0..stages {
                        yl = ap1_step(yl, al, &mut self.ap_l[k]);
                        yr = ap1_step(yr, ar, &mut self.ap_r[k]);
                    }
                }
                fbl = fast_tanh(yl);
                fbr = fast_tanh(yr);
                l[i] = xl * (1.0 - 0.5 * mix) + yl * 0.65 * mix;
                r[i] = xr * (1.0 - 0.5 * mix) + yr * 0.65 * mix;
                ph = ph.wrapping_add(dph);
            }
            self.fb_l = fbl;
            self.fb_r = fbr;
        } else if mode == 3 {
            // Optical Tremolo, p3 = stereo phase spread 0°..180°
            let spread = (p3 * 2_147_483_648.0) as u32;
            for i in 0..48 {
                let ll = 0.5 + 0.5 * lfo_sin_approx(ph);
                let lr = 0.5 + 0.5 * lfo_sin_approx(ph.wrapping_add(spread));
                l[i] *= 1.0 - depth * mix * (1.0 - ll);
                r[i] *= 1.0 - depth * mix * (1.0 - lr);
                ph = ph.wrapping_add(dph);
            }
        } else if mode == 4 {
            // Harmonic Tremolo: lows and highs in opposite phase
            let mut lpl = self.lp_l;
            let mut lpr = self.lp_r;
            let spread = (p3 * 1_073_741_824.0) as u32;
            for i in 0..48 {
                let xl = l[i];
                let xr = r[i];
                lpl += 0.085 * (xl - lpl);
                lpr += 0.085 * (xr - lpr);
                let hil = xl - lpl;
                let hir = xr - lpr;

                let al = 0.5 + 0.5 * lfo_sin_approx(ph);
                let ar = 0.5 + 0.5 * lfo_sin_approx(ph.wrapping_add(spread));
                let d = depth * mix;
                l[i] = lpl * (1.0 - d * (1.0 - al)) + hil * (1.0 - d * al);
                r[i] = lpr * (1.0 - d * (1.0 - ar)) + hir * (1.0 - d * ar);
                ph = ph.wrapping_add(dph);
            }
            self.lp_l = lpl;
            self.lp_r = lpr;
        } else {
            // Rotary Speaker: horn Doppler + drum swirl
            let rl = &mut *self.rl;
            let rr = &mut *self.rr;
            let mut wr = self.wr;
            let mut ph2 = self.phase2;
            let dph_horn = ((0.8 + (b.p[0] as f32 * (7.2 / 127.0))) * 89_478.485) as u32;
            let dph_drum = (dph_horn as f32 * 0.72) as u32;
            let mut lpl = self.lp_l;
            let mut lpr = self.lp_r;
            for i in 0..48 {
                let sl = lfo_sin_approx(ph);
                let sr = lfo_sin_approx(ph.wrapping_add(0x4000_0000));
                let sd = lfo_sin_approx(ph2);

                let dl = 48.0 + sl * (28.0 * depth);
                let dr = 48.0 + sr * (28.0 * depth);
                let il = dl as u32;
                let fl = dl - il as f32;
                let ir = dr as u32;
                let fr = dr - ir as f32;

                let hl = tap(rl, wr.wrapping_sub(il)) * (1.0 - fl)
                    + tap(rl, wr.wrapping_sub(il).wrapping_sub(1)) * fl;
                let hr = tap(rr, wr.wrapping_sub(ir)) * (1.0 - fr)
                    + tap(rr, wr.wrapping_sub(ir).wrapping_sub(1)) * fr;

                rl[(wr & MOD2_BUF_MASK) as usize] = f_to_q15(l[i]);
                rr[(wr & MOD2_BUF_MASK) as usize] = f_to_q15(r[i]);

                lpl += 0.095 * (hl - lpl);
                lpr += 0.095 * (hr - lpr);
                let horn_l = (hl - lpl) * (0.65 + 0.35 * depth * sl);
                let horn_r = (hr - lpr) * (0.65 + 0.35 * depth * sr);
                let drum_l = lpl * (0.80 + 0.20 * depth * sd);
                let drum_r = lpr * (0.80 - 0.20 * depth * sd);

                l[i] = l[i] * (1.0 - mix) + (horn_l + drum_l) * mix;
                r[i] = r[i] * (1.0 - mix) + (horn_r + drum_r) * mix;
                wr = wr.wrapping_add(1);
                ph = ph.wrapping_add(dph_horn);
                ph2 = ph2.wrapping_add(dph_drum);
            }
            self.wr = wr;
            self.phase2 = ph2;
            self.lp_l = lpl;
            self.lp_r = lpr;
        }

        self.phase = ph;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dsp::modulation::test_util::torture;

    #[test]
    fn every_sub_stays_finite() {
        let mut m = Mod2::new();
        torture(|l, r, b, ctx| m.process(l, r, b, ctx));
    }

    #[test]
    fn reset_clears_everything() {
        let dry = [0f32; 48];
        let ctx = BlockCtx::new(&dry);
        let mut m = Mod2::new();
        for sub in 0..6 {
            let b = FxBlock::new(sub, [64, 100, 127, 100]);
            let (mut l, mut r) = ([0.5f32; 48], [-0.5f32; 48]);
            m.process(&mut l, &mut r, &b, &ctx);
        }
        m.reset();
        for sub in 0..6 {
            let b = FxBlock::new(sub, [64, 100, 127, 100]);
            let (mut l, mut r) = ([0f32; 48], [0f32; 48]);
            m.process(&mut l, &mut r, &b, &ctx);
            assert!(l.iter().chain(r.iter()).all(|&x| x == 0.0), "sub {sub}");
        }
    }
}
