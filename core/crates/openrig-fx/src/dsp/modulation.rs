//! Mod 1 family (firmware `fx_process_mod`, harness family `mod`): chorus, flangers and vibrato on
//! a 1024-sample Q15 delay ring per ear.
//!
//! Sub-models (`FxBlock::sub`):
//! - 0 Stereo Chorus: 10 ms ± 5.4 ms, LFOs 180° apart, p3 = feedback (0 .. 0.25).
//! - 1 Tri-Chorus: three voices 120° apart (8.75 / 10.4 / 12.1 ms ± 4.6 ms) panned across the
//!   field, p3 unused. Voices 0 and 1 read the left ring, voice 2 the right ring.
//! - 2 Classic Flanger: 2.4 ms ± 1.9 ms, p3 = feedback (0.20 .. 0.82).
//! - 3 Jet Thru-Zero Flanger: 2.0 ms ± 1.8 ms against a fixed 95-sample reference tap, negative
//!   feedback (−0.28 .. −0.86). The "dry" part of the mix is that reference tap, not the input.
//! - 4 Pitch Vibrato: 5 ms ± 3.75 ms, LFOs 90° apart, no feedback, rate up to 8.6 Hz.
//! - 5..7: no model of their own; the firmware runs them as 0 (Stereo Chorus).
//!
//! Knobs: p0 Rate (0.12 .. 5.62 Hz, Vibrato 0.12 .. 8.62 Hz), p1 Depth, p2 Mix, p3 Feedback.
//!
//! The firmware lends two rings from a pool to at most two Mod 1 blocks per step (a third shares
//! the second's ring); here every instance owns its rings.

use crate::block::{BlockCtx, FxBlock};
use crate::math::{f_to_q15, lfo_sin_approx, q15_to_f, Buf};

const MOD_BUF_LEN: usize = 1024;
const MOD_BUF_MASK: u32 = MOD_BUF_LEN as u32 - 1;

#[derive(Clone, Debug)]
pub struct Modulation {
    ml: Box<[i16; MOD_BUF_LEN]>,
    mr: Box<[i16; MOD_BUF_LEN]>,
    wr: u32,
    phase: u32,
}

impl Default for Modulation {
    fn default() -> Self {
        Self::new()
    }
}

#[inline(always)]
fn tap(buf: &[i16; MOD_BUF_LEN], idx: u32) -> f32 {
    q15_to_f(buf[(idx & MOD_BUF_MASK) as usize])
}

impl Modulation {
    pub fn new() -> Self {
        Self { ml: Box::new([0; MOD_BUF_LEN]), mr: Box::new([0; MOD_BUF_LEN]), wr: 0, phase: 0 }
    }

    /// Back to silence: write pointer, LFO phase and both rings (firmware `fx_reset_state`; the
    /// pedal's per-slot reset leaves the shared rings as they are).
    pub fn reset(&mut self) {
        self.ml.fill(0);
        self.mr.fill(0);
        self.wr = 0;
        self.phase = 0;
    }

    pub fn process(&mut self, l: &mut Buf, r: &mut Buf, b: &FxBlock, _ctx: &BlockCtx) {
        let mode = b.sub & 7;
        let rate_hz = 0.12 + (b.p[0] as f32 * ((if mode == 4 { 8.5 } else { 5.5 }) / 127.0));
        let dph = (rate_hz * 89_478.485) as u32;
        let depth = b.p[1] as f32 * (1.0 / 127.0);
        let mix = b.p[2] as f32 * (1.0 / 127.0);
        let p3 = b.p[3] as f32 * (1.0 / 127.0);

        let ml = &mut *self.ml;
        let mr = &mut *self.mr;
        let mut wr = self.wr;
        let mut ph = self.phase;

        if mode == 1 {
            // Tri-Chorus: three voices 120° apart
            let span = depth * 220.0;
            for i in 0..48 {
                let d0 = 420.0 + lfo_sin_approx(ph) * span;
                let d1 = 500.0 + lfo_sin_approx(ph.wrapping_add(0x5555_5555)) * span;
                let d2 = 580.0 + lfo_sin_approx(ph.wrapping_add(0xAAAA_AAAA)) * span;
                let i0 = d0 as u32;
                let f0 = d0 - i0 as f32;
                let i1 = d1 as u32;
                let f1 = d1 - i1 as f32;
                let i2 = d2 as u32;
                let f2 = d2 - i2 as f32;

                let v0 = tap(ml, wr.wrapping_sub(i0)) * (1.0 - f0)
                    + tap(ml, wr.wrapping_sub(i0).wrapping_sub(1)) * f0;
                let v1 = tap(ml, wr.wrapping_sub(i1)) * (1.0 - f1)
                    + tap(ml, wr.wrapping_sub(i1).wrapping_sub(1)) * f1;
                let v2 = tap(mr, wr.wrapping_sub(i2)) * (1.0 - f2)
                    + tap(mr, wr.wrapping_sub(i2).wrapping_sub(1)) * f2;

                ml[(wr & MOD_BUF_MASK) as usize] = f_to_q15(l[i]);
                mr[(wr & MOD_BUF_MASK) as usize] = f_to_q15(r[i]);

                let wl = 0.55 * v0 + 0.35 * v1 + 0.25 * v2;
                let wrs = 0.25 * v0 + 0.35 * v1 + 0.55 * v2;
                l[i] = l[i] * (1.0 - 0.45 * mix) + wl * mix;
                r[i] = r[i] * (1.0 - 0.45 * mix) + wrs * mix;
                wr = wr.wrapping_add(1);
                ph = ph.wrapping_add(dph);
            }
        } else {
            let (base_dly, mod_span, fb): (f32, f32, f32) = match mode {
                2 => (115.0, depth * 92.0, 0.20 + p3 * 0.62),
                3 => (95.0, depth * 86.0, -(0.28 + p3 * 0.58)),
                4 => (240.0, depth * 180.0, 0.0),
                _ => (480.0, depth * 260.0, p3 * 0.25),
            };
            let r_off: u32 = if mode == 4 { 0x4000_0000 } else { 0x8000_0000 };

            for i in 0..48 {
                let lfo_l = lfo_sin_approx(ph);
                let lfo_r = lfo_sin_approx(ph.wrapping_add(r_off));

                let mut dl = base_dly + lfo_l * mod_span;
                let mut dr = base_dly + lfo_r * mod_span;
                if dl < 2.0 {
                    dl = 2.0;
                }
                if dr < 2.0 {
                    dr = 2.0;
                }

                let il = dl as u32;
                let fl = dl - il as f32;
                let ir = dr as u32;
                let fr = dr - ir as f32;

                let s0l = tap(ml, wr.wrapping_sub(il));
                let s1l = tap(ml, wr.wrapping_sub(il).wrapping_sub(1));
                let wl = s0l + fl * (s1l - s0l);

                let s0r = tap(mr, wr.wrapping_sub(ir));
                let s1r = tap(mr, wr.wrapping_sub(ir).wrapping_sub(1));
                let wrs = s0r + fr * (s1r - s0r);

                ml[(wr & MOD_BUF_MASK) as usize] = f_to_q15(l[i] + wl * fb);
                mr[(wr & MOD_BUF_MASK) as usize] = f_to_q15(r[i] + wrs * fb);

                if mode == 4 {
                    l[i] = l[i] * (1.0 - mix) + wl * mix;
                    r[i] = r[i] * (1.0 - mix) + wrs * mix;
                } else if mode == 3 {
                    // thru-zero: the swept tap against a fixed reference tap at 95 samples
                    let refl = tap(ml, wr.wrapping_sub(95));
                    let refr = tap(mr, wr.wrapping_sub(95));
                    l[i] = refl * (1.0 - 0.5 * mix) - wl * 0.7 * mix;
                    r[i] = refr * (1.0 - 0.5 * mix) - wrs * 0.7 * mix;
                } else {
                    l[i] = l[i] * (1.0 - 0.5 * mix) + wl * mix;
                    r[i] = r[i] * (1.0 - 0.5 * mix) + wrs * mix;
                }
                wr = wr.wrapping_add(1);
                ph = ph.wrapping_add(dph);
            }
        }
        self.wr = wr;
        self.phase = ph;
    }
}

/// Test helper shared by the modulation-type families (Mod 1, Mod 2, Filter).
#[cfg(test)]
pub(crate) mod test_util {
    use crate::block::{BlockCtx, FxBlock};
    use crate::math::{enable_ftz, Buf, BLOCK};

    struct Lcg(u32);
    impl Lcg {
        fn next(&mut self) -> f32 {
            self.0 = self.0.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            (self.0 >> 8) as f32 * (2.0 / 16_777_216.0) - 1.0
        }
    }

    /// Every sub-model 0..7 at every knob corner (and a long run with sub-model and knob changes)
    /// on loud decorrelated noise: the output must stay finite and bounded.
    pub fn torture(mut process: impl FnMut(&mut Buf, &mut Buf, &FxBlock, &BlockCtx)) {
        enable_ftz();
        let dry = [0f32; BLOCK];
        let ctx = BlockCtx::new(&dry);
        let mut rng = Lcg(99);
        let check = |l: &Buf, r: &Buf, what: &str| {
            for x in l.iter().chain(r.iter()) {
                assert!(x.is_finite() && x.abs() < 64.0, "{what}: {x}");
            }
        };
        for sub in 0..8u8 {
            for corner in 0..81u32 {
                let mut p = [0u8; 4];
                let mut c = corner;
                for v in &mut p {
                    *v = [0, 64, 127][(c % 3) as usize];
                    c /= 3;
                }
                let b = FxBlock::new(sub, p);
                for _ in 0..200 {
                    let mut l = [0f32; BLOCK];
                    let mut r = [0f32; BLOCK];
                    for i in 0..BLOCK {
                        l[i] = 1.5 * rng.next();
                        r[i] = 1.5 * rng.next();
                    }
                    process(&mut l, &mut r, &b, &ctx);
                    check(&l, &r, &format!("sub {sub} p {p:?}"));
                }
            }
        }
        // ~2 minutes of audio with a random sub-model / knob change every 100 ms
        let mut b = FxBlock::new(0, [64; 4]);
        for k in 0..120_000u32 {
            if k % 100 == 0 {
                let v = (rng.next() * 0.5 + 0.5) * 1023.0;
                b = FxBlock::new(
                    (v as u32 & 7) as u8,
                    [(v as u32 >> 3) as u8 & 127, (k / 100 * 37) as u8 & 127, 127, (k / 100 * 91) as u8 & 127],
                );
            }
            let mut l = [0f32; BLOCK];
            let mut r = [0f32; BLOCK];
            for i in 0..BLOCK {
                l[i] = 1.2 * rng.next();
                r[i] = 1.2 * rng.next();
            }
            process(&mut l, &mut r, &b, &ctx);
            check(&l, &r, &format!("long run block {k} {b:?}"));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::test_util::torture;
    use super::*;

    #[test]
    fn every_sub_stays_finite() {
        let mut m = Modulation::new();
        torture(|l, r, b, ctx| m.process(l, r, b, ctx));
    }

    #[test]
    fn reset_clears_the_rings() {
        let dry = [0f32; 48];
        let ctx = BlockCtx::new(&dry);
        let mut m = Modulation::new();
        let b = FxBlock::new(0, [64, 64, 127, 0]);
        let (mut l, mut r) = ([0.5f32; 48], [0.5f32; 48]);
        m.process(&mut l, &mut r, &b, &ctx);
        m.reset();
        for _ in 0..30 {
            let (mut l, mut r) = ([0f32; 48], [0f32; 48]);
            m.process(&mut l, &mut r, &b, &ctx);
            assert!(l.iter().chain(r.iter()).all(|&x| x == 0.0));
        }
    }
}
