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
//! - 5 Modern Stereo Widener: independent stereo delays (2.00 .. 20.00 ms) with Butterworth LP/HP and opposite-polarity wet blend.
//! - 6 Classic Haas Widener: Haas delay on L (0.00 .. 20.00 ms), direct R, 4-way phase polarity.
//! - 7 Stereo Expander: zero-latency 2x2 M/S width matrix (0 .. 300 %).
//!
//! Knobs: p0 Rate (0.12 .. 5.62 Hz, Vibrato 0.12 .. 8.62 Hz), p1 Depth, p2 Mix, p3 Feedback.
//!
//! The firmware lends two rings from a pool to at most two Mod 1 blocks per step (a third shares
//! the second's ring); here every instance owns its rings.

use crate::block::{BlockCtx, FxBlock};
use crate::math::{f_to_q15, lfo_sin_approx, q15_to_f, Buf};

const MOD_BUF_LEN: usize = 1024;
const MOD_BUF_MASK: u32 = MOD_BUF_LEN as u32 - 1;
const V16_TWO_PI: f32 = 6.283_185_3;
const V16_INV_SR: f32 = 1.0 / 48_000.0;

#[inline(always)]
fn v16_san(x: f32) -> f32 {
    let exp = x.to_bits() & 0x7F80_0000;
    if exp == 0x7F80_0000 || exp == 0 {
        return 0.0;
    }
    if x > 32.0 {
        return 32.0;
    }
    if x < -32.0 {
        return -32.0;
    }
    x
}

#[inline(always)]
fn v16_approach(v: f32, target: f32, step: f32) -> f32 {
    let d = target - v;
    if d > step {
        v + step
    } else if d < -step {
        v - step
    } else {
        target
    }
}

#[inline(always)]
pub(crate) fn stereo_unit_cc(cc: u8) -> f32 {
    let v = cc & 0x7F;
    if v <= 64 {
        v as f32 * (0.5 / 64.0)
    } else {
        0.5 + (v - 64) as f32 * (0.5 / 63.0)
    }
}

#[inline(always)]
pub(crate) fn expander_width_cc(cc: u8) -> f32 {
    let v = cc & 0x7F;
    if v <= 42 {
        v as f32 * (1.0 / 42.0)
    } else if v <= 85 {
        1.0 + (v - 42) as f32 * (1.0 / 43.0)
    } else {
        2.0 + (v - 85) as f32 * (1.0 / 42.0)
    }
}

#[inline(always)]
pub(crate) fn stereo_hicut_eval(norm: f32) -> f32 {
    norm.clamp(0.0, 1.0).sqrt()
}

#[inline(always)]
fn v16_sin_cos_pos(w: f32) -> (f32, f32) {
    const PI: f32 = 3.141_592_7;
    const HALF_PI: f32 = 1.570_796_4;
    let (x, sign_c) = if w > HALF_PI { (PI - w, -1.0f32) } else { (w, 1.0f32) };
    let x2 = x * x;
    let s = x * (1.0 + x2 * (-0.166_666_67 + x2 * (0.008_333_33 - x2 * 0.000_198_41)));
    let c = sign_c * (1.0 + x2 * (-0.5 + x2 * (0.041_666_67 + x2 * (-0.001_388_89 + x2 * 0.000_024_8))));
    (s, c)
}

#[derive(Clone, Copy, Debug, Default)]
struct BiquadC {
    b0: f32,
    b1: f32,
    b2: f32,
    a1: f32,
    a2: f32,
}

impl BiquadC {
    #[inline(always)]
    fn butterworth(hz: f32, highpass: bool) -> Self {
        let hz = hz.clamp(10.0, 22_000.0);
        let (s, c) = v16_sin_cos_pos(V16_TWO_PI * hz * V16_INV_SR);
        let alpha = s * (1.0 / (2.0 * 0.707));
        let norm = 1.0 / (1.0 + alpha);
        let b0 = 0.5 * (if highpass { 1.0 + c } else { 1.0 - c }) * norm;
        Self {
            b0,
            b1: (if highpass { -2.0 } else { 2.0 }) * b0,
            b2: b0,
            a1: -2.0 * c * norm,
            a2: (1.0 - alpha) * norm,
        }
    }
}

#[derive(Clone, Copy, Debug, Default)]
struct BiquadSt {
    x1: f32,
    x2: f32,
    y1: f32,
    y2: f32,
}

impl BiquadSt {
    #[inline(always)]
    fn tick(&mut self, x: f32, c: &BiquadC) -> f32 {
        let y = v16_san(c.b0 * x + c.b1 * self.x1 + c.b2 * self.x2 - c.a1 * self.y1 - c.a2 * self.y2);
        self.x2 = self.x1;
        self.x1 = x;
        self.y2 = self.y1;
        self.y1 = y;
        y
    }
}

#[inline(always)]
fn expander_weights(w: f32) -> (f32, f32) {
    if w <= 1.0 {
        return (0.5 * (1.0 + w), 0.5 * (1.0 - w));
    }
    let ex = w - 1.0;
    let mid_g = 1.0 / (1.0 + 0.08 * ex);
    let side_g = 1.0 + 0.80 * ex;
    (0.5 * (mid_g + side_g), 0.5 * (mid_g - side_g))
}

#[derive(Clone, Debug)]
struct ModernStereo {
    wr: u32,
    inited: bool,
    tap: f32,
    depth: f32,
    low: f32,
    high: f32,
    hp_c: BiquadC,
    lp_c: BiquadC,
    lp_l: BiquadSt,
    hp_l: BiquadSt,
    lp_r: BiquadSt,
    hp_r: BiquadSt,
    buf_l: [f32; MOD_BUF_LEN],
    buf_r: [f32; MOD_BUF_LEN],
}

impl ModernStereo {
    fn new() -> Box<Self> {
        Box::new(Self {
            wr: 0,
            inited: false,
            tap: 0.0,
            depth: 0.0,
            low: 0.0,
            high: 0.0,
            hp_c: BiquadC::default(),
            lp_c: BiquadC::default(),
            lp_l: BiquadSt::default(),
            hp_l: BiquadSt::default(),
            lp_r: BiquadSt::default(),
            hp_r: BiquadSt::default(),
            buf_l: [0.0; MOD_BUF_LEN],
            buf_r: [0.0; MOD_BUF_LEN],
        })
    }

    fn reset(&mut self) {
        self.wr = 0;
        self.inited = false;
        self.tap = 0.0;
        self.depth = 0.0;
        self.low = 0.0;
        self.high = 0.0;
        self.hp_c = BiquadC::default();
        self.lp_c = BiquadC::default();
        self.lp_l = BiquadSt::default();
        self.hp_l = BiquadSt::default();
        self.lp_r = BiquadSt::default();
        self.hp_r = BiquadSt::default();
        self.buf_l.fill(0.0);
        self.buf_r.fill(0.0);
    }

    fn process(&mut self, l: &mut Buf, r: &mut Buf, b: &FxBlock) {
        let w_norm = stereo_unit_cc(b.p[0]);
        let d_tgt = stereo_unit_cc(b.p[1]);
        let lo_tgt = stereo_unit_cc(b.p[2]);
        let hi_tgt = stereo_hicut_eval(stereo_unit_cc(b.p[3]));
        let tap_tgt = 96.0 + 864.0 * w_norm;

        if !self.inited {
            self.tap = tap_tgt;
            self.depth = d_tgt;
            self.low = lo_tgt;
            self.high = hi_tgt;
            self.hp_c = BiquadC::butterworth(20.0 + 380.0 * lo_tgt, true);
            self.lp_c = BiquadC::butterworth(2000.0 + 18_000.0 * (1.0 - hi_tgt), false);
            self.inited = true;
        }

        let tap_step = ((tap_tgt - self.tap).abs() * 0.000_25).max(0.001);
        let pstep = 0.000_1;
        let pstep_blk = pstep * 48.0;
        if self.low != lo_tgt {
            self.low = v16_approach(self.low, lo_tgt, pstep_blk);
            self.hp_c = BiquadC::butterworth(20.0 + 380.0 * self.low, true);
        }
        if self.high != hi_tgt {
            self.high = v16_approach(self.high, hi_tgt, pstep_blk);
            self.lp_c = BiquadC::butterworth(2000.0 + 18_000.0 * (1.0 - self.high), false);
        }
        let mut wr = self.wr;

        for i in 0..48 {
            self.tap = v16_approach(self.tap, tap_tgt, tap_step);
            self.depth = v16_approach(self.depth, d_tgt, pstep);

            let xl = v16_san(l[i]);
            let xr = v16_san(r[i]);
            self.buf_l[wr as usize] = xl;
            self.buf_r[wr as usize] = xr;

            let whole = self.tap as u32;
            let frac = self.tap - whole as f32;
            let newer = wr.wrapping_sub(whole) & MOD_BUF_MASK;
            let older = newer.wrapping_sub(1) & MOD_BUF_MASK;
            wr = wr.wrapping_add(1) & MOD_BUF_MASK;

            let dl = (1.0 - frac) * self.buf_l[newer as usize] + frac * self.buf_l[older as usize];
            let dr = (1.0 - frac) * self.buf_r[newer as usize] + frac * self.buf_r[older as usize];

            let lp_l = self.lp_l.tick(dl, &self.lp_c);
            let wet_l = self.hp_l.tick(lp_l, &self.hp_c);
            let lp_r = self.lp_r.tick(dr, &self.lp_c);
            let wet_r = self.hp_r.tick(lp_r, &self.hp_c);

            l[i] = v16_san(xl - self.depth * wet_l);
            r[i] = v16_san(xr + self.depth * wet_r);
        }
        self.wr = wr;
    }
}

#[derive(Clone, Debug)]
struct ClassicStereo {
    wr: u32,
    inited: bool,
    tap: f32,
    delayed_gain: f32,
    direct_gain: f32,
    a_sign: f32,
    b_sign: f32,
    buf_l: [f32; MOD_BUF_LEN],
}

impl ClassicStereo {
    fn new() -> Box<Self> {
        Box::new(Self {
            wr: 0,
            inited: false,
            tap: 0.0,
            delayed_gain: 0.0,
            direct_gain: 0.0,
            a_sign: 1.0,
            b_sign: 1.0,
            buf_l: [0.0; MOD_BUF_LEN],
        })
    }

    fn reset(&mut self) {
        self.wr = 0;
        self.inited = false;
        self.tap = 0.0;
        self.delayed_gain = 0.0;
        self.direct_gain = 0.0;
        self.a_sign = 1.0;
        self.b_sign = 1.0;
        self.buf_l.fill(0.0);
    }

    fn process(&mut self, l: &mut Buf, r: &mut Buf, b: &FxBlock) {
        let w_norm = stereo_unit_cc(b.p[0]);
        let pol = (((b.p[1] & 0x7F) as u32 * 3 + 63) / 127).min(3);
        let del_tgt = stereo_unit_cc(b.p[2]);
        let dir_tgt = stereo_unit_cc(b.p[3]);
        let tap_tgt = 960.0 * w_norm;
        let a_sign_tgt = if (pol & 1) != 0 { -1.0f32 } else { 1.0f32 };
        let b_sign_tgt = if (pol & 2) != 0 { -1.0f32 } else { 1.0f32 };

        if !self.inited {
            self.tap = tap_tgt;
            self.delayed_gain = del_tgt;
            self.direct_gain = dir_tgt;
            self.a_sign = a_sign_tgt;
            self.b_sign = b_sign_tgt;
            self.inited = true;
        }

        let tap_step = ((tap_tgt - self.tap).abs() * 0.000_25).max(0.001);
        let pstep = 0.000_1;
        let sign_step = 1.0f32 / 240.0f32;
        let mut wr = self.wr;

        for i in 0..48 {
            self.tap = v16_approach(self.tap, tap_tgt, tap_step);
            self.delayed_gain = v16_approach(self.delayed_gain, del_tgt, pstep);
            self.direct_gain = v16_approach(self.direct_gain, dir_tgt, pstep);
            self.a_sign = v16_approach(self.a_sign, a_sign_tgt, sign_step);
            self.b_sign = v16_approach(self.b_sign, b_sign_tgt, sign_step);

            let xl = v16_san(l[i]);
            let xr = v16_san(r[i]);
            self.buf_l[wr as usize] = xl;

            let whole = self.tap as u32;
            let frac = self.tap - whole as f32;
            let newer = wr.wrapping_sub(whole) & MOD_BUF_MASK;
            let older = newer.wrapping_sub(1) & MOD_BUF_MASK;
            wr = wr.wrapping_add(1) & MOD_BUF_MASK;

            let dl = (1.0 - frac) * self.buf_l[newer as usize] + frac * self.buf_l[older as usize];
            l[i] = v16_san(2.0 * self.delayed_gain * self.a_sign * dl);
            r[i] = v16_san(2.0 * self.direct_gain * self.b_sign * xr);
        }
        self.wr = wr;
    }
}

#[derive(Clone, Debug, Default)]
struct StereoExpander {
    inited: bool,
    width: f32,
    wa: f32,
    wb: f32,
}

impl StereoExpander {
    fn reset(&mut self) {
        *self = Self::default();
    }

    fn process(&mut self, l: &mut Buf, r: &mut Buf, b: &FxBlock) {
        let w_tgt = expander_width_cc(b.p[0]);

        if !self.inited {
            self.width = w_tgt;
            let (wa, wb) = expander_weights(w_tgt);
            self.wa = wa;
            self.wb = wb;
            self.inited = true;
        }

        let wstep = 0.002;

        for i in 0..48 {
            if self.width != w_tgt {
                self.width = v16_approach(self.width, w_tgt, wstep);
                let (wa, wb) = expander_weights(self.width);
                self.wa = wa;
                self.wb = wb;
            }

            let xl = v16_san(l[i]);
            let xr = v16_san(r[i]);
            l[i] = v16_san(self.wa * xl + self.wb * xr);
            r[i] = v16_san(self.wa * xr + self.wb * xl);
        }
    }
}

#[derive(Clone, Debug)]
pub struct Modulation {
    ml: Box<[i16; MOD_BUF_LEN]>,
    mr: Box<[i16; MOD_BUF_LEN]>,
    wr: u32,
    phase: u32,
    last_sub: u8,
    modern: Box<ModernStereo>,
    classic: Box<ClassicStereo>,
    expander: StereoExpander,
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
        Self {
            ml: Box::new([0; MOD_BUF_LEN]),
            mr: Box::new([0; MOD_BUF_LEN]),
            wr: 0,
            phase: 0,
            last_sub: u8::MAX,
            modern: ModernStereo::new(),
            classic: ClassicStereo::new(),
            expander: StereoExpander::default(),
        }
    }

    /// Back to silence: write pointer, LFO phase and both rings (firmware `fx_reset_state`; the
    /// pedal's per-slot reset leaves the shared rings as they are).
    pub fn reset(&mut self) {
        self.ml.fill(0);
        self.mr.fill(0);
        self.wr = 0;
        self.phase = 0;
        self.last_sub = u8::MAX;
        self.modern.reset();
        self.classic.reset();
        self.expander.reset();
    }

    pub fn process(&mut self, l: &mut Buf, r: &mut Buf, b: &FxBlock, _ctx: &BlockCtx) {
        let mode = b.sub & 7;
        if self.last_sub != mode {
            match mode {
                5 => self.modern.reset(),
                6 => self.classic.reset(),
                7 => self.expander.reset(),
                _ => {}
            }
            self.last_sub = mode;
        }
        match mode {
            5 => {
                self.modern.process(l, r, b);
                return;
            }
            6 => {
                self.classic.process(l, r, b);
                return;
            }
            7 => {
                self.expander.process(l, r, b);
                return;
            }
            _ => {}
        }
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

    #[test]
    fn stereo_expanders_physics() {
        let dry = [0f32; 48];
        let ctx = BlockCtx::new(&dry);
        let mut m = Modulation::new();

        // Modern Stereo Widener: exact mono-sum cancellation + non-zero stereo side energy
        let b = FxBlock::new(5, [127, 127, 64, 64]);
        let mut max_mono_err = 0.0f32;
        let mut side_energy = 0.0f32;
        for blk in 0..60 {
            let mut l = [0f32; 48];
            let mut r = [0f32; 48];
            let mut inp = [0f32; 48];
            for i in 0..48 {
                let n = blk * 48 + i;
                let x = 0.5 * (2.0 * std::f32::consts::PI * 440.0 * n as f32 / 48_000.0).sin();
                inp[i] = x;
                l[i] = x;
                r[i] = x;
            }
            m.process(&mut l, &mut r, &b, &ctx);
            if blk >= 25 {
                for i in 0..48 {
                    max_mono_err = max_mono_err.max((0.5 * (l[i] + r[i]) - inp[i]).abs());
                    let s = 0.5 * (l[i] - r[i]);
                    side_energy += s * s;
                }
            }
        }
        assert!(max_mono_err < 1e-5, "mono err {max_mono_err}");
        assert!(side_energy > 1.0, "side energy {side_energy}");

        // Modern Stereo Widener unity dry path when Depth = 0
        m.reset();
        let b0 = FxBlock::new(5, [64, 0, 64, 64]);
        let (mut l, mut r) = ([0.5f32; 48], [0.5f32; 48]);
        m.process(&mut l, &mut r, &b0, &ctx);
        assert!((l[47] - 0.5).abs() < 1e-5);
        assert!((r[47] - 0.5).abs() < 1e-5);

        // Classic Haas Widener: 4-way phase polarity & unity at Delayed/Direct 50%
        for (pol_cc, sa, sb) in [(0u8, 1.0f32, 1.0f32), (42, -1.0, 1.0), (85, 1.0, -1.0), (127, -1.0, -1.0)] {
            m.reset();
            let bc = FxBlock::new(6, [0, pol_cc, 64, 64]);
            let (mut l, mut r) = ([0.5f32; 48], [0.5f32; 48]);
            for _ in 0..4 {
                l = [0.5; 48];
                r = [0.5; 48];
                m.process(&mut l, &mut r, &bc, &ctx);
            }
            assert!((l[47] - 0.5 * sa).abs() < 1e-5);
            assert!((r[47] - 0.5 * sb).abs() < 1e-5);
        }

        // Stereo Expander: exact zero-latency M/S matrix weights
        for (w_cc, ea, eb) in [
            (0u8, 0.5f32, 0.5f32),
            (21, 0.75, 0.25),
            (42, 1.0, 0.0),
            (85, 0.5 * (1.0 / 1.08 + 1.80), 0.5 * (1.0 / 1.08 - 1.80)),
            (127, 0.5 * (1.0 / 1.16 + 2.60), 0.5 * (1.0 / 1.16 - 2.60)),
        ] {
            m.reset();
            let be = FxBlock::new(7, [w_cc, 0, 0, 0]);
            let mut l = [0f32; 48];
            let mut r = [0f32; 48];
            l[0] = 1.0;
            m.process(&mut l, &mut r, &be, &ctx);
            assert!((l[0] - ea).abs() < 1e-5, "w_cc={w_cc} got {} exp {ea}", l[0]);
            assert!((r[0] - eb).abs() < 1e-5, "w_cc={w_cc} got {} exp {eb}", r[0]);
            assert_eq!(l[1], 0.0);
        }
    }

    #[test]
    fn stereo_expanders_c_vs_rust_parity() {
        const N: usize = 1440;
        let cases: [(u8, [u8; 4]); 3] = [
            (5, [100, 80, 52, 74]),
            (6, [96, 42, 72, 58]),
            (7, [96, 0, 0, 0]),
        ];

        let mut rust_out: Vec<(u8, Vec<(f32, f32)>)> = Vec::with_capacity(4);
        for (sub, p0) in cases {
            let mut m = Modulation::new();
            let dry = [0f32; 48];
            let ctx = BlockCtx::new(&dry);

            let mut l = vec![0f32; N];
            let mut r = vec![0f32; N];
            for i in 0..N {
                let t = i as f32 / 48_000.0;
                l[i] = 0.45 * (2.0 * 3.141_592_7 * 311.0 * t).sin()
                    + 0.25 * (2.0 * 3.141_592_7 * 1730.0 * t).sin()
                    + if i == 17 { 0.5 } else { 0.0 };
                r[i] = 0.40 * (2.0 * 3.141_592_7 * 311.0 * t + 0.55).sin()
                    + 0.20 * (2.0 * 3.141_592_7 * 2640.0 * t).sin()
                    + if i == 29 { -0.4 } else { 0.0 };
            }
            let b1 = FxBlock::new(sub, p0);
            let mut p2 = p0;
            p2[0] = if p2[0] > 64 { p2[0] - 40 } else { p2[0] + 40 };
            if sub == 5 {
                p2[2] = 90;
                p2[3] = 30;
            }
            let b2 = FxBlock::new(sub, p2);
            for blk in 0..(N / 48) {
                let off = blk * 48;
                let mut bl = [0f32; 48];
                let mut br = [0f32; 48];
                bl.copy_from_slice(&l[off..off + 48]);
                br.copy_from_slice(&r[off..off + 48]);
                m.process(&mut bl, &mut br, if blk < (N / 96) { &b1 } else { &b2 }, &ctx);
                l[off..off + 48].copy_from_slice(&bl);
                r[off..off + 48].copy_from_slice(&br);
            }
            assert!(l.iter().chain(r.iter()).all(|x| x.is_finite()));
            rust_out.push((sub, l.into_iter().zip(r).collect()));
        }

        // Case 8: Attack Doubler (FXCAT_EXT sub 7) with clean sidechain bursts
        {
            const DN: usize = 9600;
            let mut ext = crate::dsp::ext::Ext::new();
            let mut l = vec![0f32; DN];
            let mut r = vec![0f32; DN];
            let mut sc = vec![0f32; DN];
            for burst in 0..2usize {
                let s0 = 480 + burst * 6000;
                for k in 0..3200usize {
                    let i = s0 + k;
                    if i >= DN {
                        break;
                    }
                    let t = k as f32 / 48_000.0;
                    let env = (-t / 0.045).exp();
                    let pick = 0.25 * (-t / 0.002).exp() * ((k as f32 * 1.73).sin());
                    let body = 0.20 * (2.0 * 3.141_592_7 * 146.83 * t).sin() * env;
                    let x = pick + body;
                    sc[i] = x;
                    let d = (x * 4.0).tanh() * 0.45;
                    l[i] = d;
                    r[i] = d;
                }
            }
            let b = FxBlock::new(7, [22, 94, 0, 0]);
            for blk in 0..(DN / 48) {
                let off = blk * 48;
                let mut bl = [0f32; 48];
                let mut br = [0f32; 48];
                let mut bdry = [0f32; 48];
                bl.copy_from_slice(&l[off..off + 48]);
                br.copy_from_slice(&r[off..off + 48]);
                bdry.copy_from_slice(&sc[off..off + 48]);
                let ctx = BlockCtx::new(&bdry);
                ext.process(&mut bl, &mut br, &b, &ctx);
                l[off..off + 48].copy_from_slice(&bl);
                r[off..off + 48].copy_from_slice(&br);
            }
            assert!(l.iter().chain(r.iter()).all(|x| x.is_finite()));
            rust_out.push((8, l.into_iter().zip(r).collect()));
        }

        if let Ok(path) = std::env::var("OPENRIG_STEREO_C_PARITY") {
            let text = std::fs::read_to_string(&path).expect("read C parity dump");
            let mut lines = text.lines();
            for (sub, frames) in &rust_out {
                let hdr = lines.next().expect("CASE header");
                let mut parts = hdr.split_whitespace();
                assert_eq!(parts.next(), Some("CASE"));
                assert_eq!(parts.next().unwrap().parse::<u8>().unwrap(), *sub);
                assert_eq!(parts.next().unwrap().parse::<usize>().unwrap(), frames.len());
                let mut max_err = 0.0f32;
                for (i, &(rl, rr)) in frames.iter().enumerate() {
                    let row = lines.next().expect("sample line");
                    let mut sp = row.split_whitespace();
                    let cl = f32::from_bits(u32::from_str_radix(sp.next().unwrap(), 16).unwrap());
                    let cr = f32::from_bits(u32::from_str_radix(sp.next().unwrap(), 16).unwrap());
                    let el = (rl - cl).abs();
                    let er = (rr - cr).abs();
                    max_err = max_err.max(el).max(er);
                    assert!(
                        el <= 1e-5 && er <= 1e-5,
                        "sub {sub} frame {i}: Rust=({rl},{rr}) C=({cl},{cr}) err=({el},{er})"
                    );
                }
                let dbfs = if max_err == 0.0 { -200.0 } else { 20.0 * max_err.log10() };
                eprintln!("C-vs-Rust parity sub {sub}: max_err={max_err:.3e} ({dbfs:.1} dBFS)");
            }
        }
    }

    #[test]
    fn sub_switch_resets_stereo_engines() {
        let mut m = Modulation::new();
        let dry = [0.0f32; 48];
        let ctx = BlockCtx::new(&dry);
        let b_mod = FxBlock::new(5, [127, 64, 64, 64]);
        let b_cho = FxBlock::new(0, [28, 52, 48, 24]);
        let mut l = [0.5f32; 48];
        let mut r = [0.5f32; 48];
        m.process(&mut l, &mut r, &b_mod, &ctx);
        assert!(m.modern.inited);
        m.process(&mut l, &mut r, &b_cho, &ctx);
        let mut zl = [0.0f32; 48];
        let mut zr = [0.0f32; 48];
        m.process(&mut zl, &mut zr, &b_mod, &ctx);
        assert!(zl.iter().chain(zr.iter()).all(|&x| x == 0.0), "stale stereo ring must not replay after sub switch");
    }
}
