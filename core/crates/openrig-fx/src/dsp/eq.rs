//! EQ family (firmware `fx_process_eq` and its helpers).
//!
//! Sub-models (fw v1.3.46; `fx.h`'s list stops at 6):
//!
//! | sub | voicing | driven by |
//! |---|---|---|
//! | 0 | 3-Band Amp Stack (classic) | p0 Bass, p1 Mid, p2 Treble, p3 Presence |
//! | 1 | Mid-Scoop Metal (classic: tighter lows, mids x 0.72) | same knobs |
//! | 2 | Warm British (classic: lower-mid punch, mids x 1.15) | same knobs |
//! | 3 | Studio Tilt (classic: wide lows, airy highs) | same knobs |
//! | 4 | 3-Band Parametric (bands 0..2; first / last may be shelves) | [`EqExtCfg`] |
//! | 5 | 10-Band Graphic, ISO 31.25 Hz .. 16 kHz, Q 1.414 | [`EqExtCfg`] gains |
//! | 6 | 10-Band Parametric; with `EQ_FLAG_PARAM5`: 5-Band Parametric | [`EqExtCfg`] |
//! | 7 | 5-Band Mesa Mark graphic, 80 / 240 / 750 / 2200 / 6600 Hz, Q 1.414; with `EQ_FLAG_PARAM5` it plays as the 5-Band Parametric (same as 6 + PARAM5) | [`EqExtCfg`] gains |
//!
//! The [`EqExtCfg`] output level applies to subs 4..7 only. The Low / High Cut ([`EqCut`], slopes
//! 6 / 12 / 18 / 24 dB/oct from [`ToneCfg`]) follow every voicing.
//!
//! The firmware keeps one coefficient set for all EQ slots (globals set by `fx_set_eq_ext` /
//! `fx_set_eq_cut` / `fx_set_tone_cfg`). Here every instance caches its own coefficients and
//! recomputes them when the settings it is handed change, after applying the firmware's set-time
//! input rules ([`EqExtCfg::sanitized`] and friends), so any input behaves as on the pedal.

// Parity: firmware literals digit for digit and its compare-and-assign clamps (no `clamp`).
#![allow(clippy::approx_constant, clippy::excessive_precision, clippy::manual_clamp)]

use crate::block::{
    BlockCtx, EqCut, EqExtCfg, FxBlock, ToneCfg, EQ_EXT_MAX_BANDS, EQ_FLAG_HIGH_SHELF, EQ_FLAG_LOW_SHELF,
    EQ_FLAG_PARAM5,
};
use crate::math::{db_to_lin_approx, f_abs, fast_exp2, Buf};

const NB: usize = EQ_EXT_MAX_BANDS;

/// Graphic EQ band centres, sub 5 (ISO octaves).
pub const ISO10_HZ: [f32; NB] = [31.25, 62.5, 125.0, 250.0, 500.0, 1000.0, 2000.0, 4000.0, 8000.0, 16000.0];
/// Mesa Mark 5-band graphic band centres, sub 7.
pub const MESA5_HZ: [f32; 5] = [80.0, 240.0, 750.0, 2200.0, 6600.0];
/// One normalised TDF-II biquad section (firmware `eq_biquad_t`).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct Biquad {
    b0: f32,
    b1: f32,
    b2: f32,
    a1: f32,
    a2: f32,
    active: bool,
}

/// sin / cos for w in [0, pi] (firmware `fast_sin_cos_pos`).
#[inline(always)]
fn fast_sin_cos_pos(w: f32) -> (f32, f32) {
    const K_PI: f32 = 3.141_592_65;
    const K_HALF_PI: f32 = 1.570_796_33;
    let mut sign_c = 1.0f32;
    let mut x = w;
    if x > K_HALF_PI {
        x = K_PI - x;
        sign_c = -1.0;
    }
    let x2 = x * x;
    let s = x * (1.0 + x2 * (-0.166_666_67 + x2 * (0.008_333_33 - x2 * 0.000_198_41)));
    let c = sign_c * (1.0 + x2 * (-0.5 + x2 * (0.041_666_67 + x2 * (-0.001_388_89 + x2 * 0.000_024_80))));
    (s, c)
}

/// Band gain: 0..127 → −12..+12 dB, 64 = 0 dB.
#[inline(always)]
fn eq_cc_to_db(cc: u8) -> f32 {
    let v = cc & 0x7F;
    if v == 64 {
        return 0.0;
    }
    if v < 64 {
        (v as i32 - 64) as f32 * (12.0 / 64.0)
    } else {
        (v as i32 - 64) as f32 * (12.0 / 63.0)
    }
}

fn ext_band_count(mode: u8, ext: &EqExtCfg) -> usize {
    match mode {
        4 => 3,
        7 => 5,
        6 if ext.flags & EQ_FLAG_PARAM5 != 0 => 5,
        _ => NB,
    }
}

/// Firmware `eq_ext_update_coeffs`: the band sections and output gain of sub 4..7.
fn ext_coeffs(mode: u8, ext: &EqExtCfg, bq: &mut [Biquad; NB]) -> f32 {
    let n_bands = ext_band_count(mode, ext);
    let is_mesa = mode == 7 && ext.flags & EQ_FLAG_PARAM5 == 0;
    let is_geq = mode == 5 || is_mesa;
    let trim_db = eq_cc_to_db(ext.level_cc);
    let out_gain = if f_abs(trim_db) < 0.05 { 1.0 } else { db_to_lin_approx(trim_db) };

    for i in 0..NB {
        if i >= n_bands {
            bq[i].active = false;
            continue;
        }
        let band = &ext.bands[i];
        let gain_db = eq_cc_to_db(band.gain_cc);
        if f_abs(gain_db) < 0.05 {
            bq[i].active = false;
            continue;
        }
        let mut f0 = if is_mesa {
            MESA5_HZ[i % 5]
        } else if is_geq {
            ISO10_HZ[i]
        } else {
            20.0 * fast_exp2(band.freq_cc as f32 * (9.965_784_3 / 127.0))
        };
        if f0 < 20.0 {
            f0 = 20.0;
        }
        if f0 > 21000.0 {
            f0 = 21000.0;
        }

        let mut q = if is_geq { 1.414 } else { 0.4 * fast_exp2(band.q_cc as f32 * (4.643_856_2 / 127.0)) };
        if q < 0.4 {
            q = 0.4;
        }
        if q > 10.0 {
            q = 10.0;
        }

        // kind: 0 = Peak, 1 = Low Shelf, 2 = High Shelf
        let mut kind = 0;
        if !is_geq {
            if i == 0 && ext.flags & EQ_FLAG_LOW_SHELF != 0 {
                kind = 1;
            } else if i == n_bands - 1 && ext.flags & EQ_FLAG_HIGH_SHELF != 0 {
                kind = 2;
            }
        }

        let a = fast_exp2(gain_db * 0.083_048_2); // 10^(gain_db/40)
        let w0 = (6.283_185_3 / 48_000.0) * f0;
        let (sin_w, cos_w) = fast_sin_cos_pos(w0);
        let alpha = sin_w / (2.0 * q);

        let (b0, b1, b2, a0, a1, a2);
        if kind == 1 {
            let beta = 2.0 * fast_exp2(gain_db * 0.041_524_1) * alpha;
            b0 = a * ((a + 1.0) - (a - 1.0) * cos_w + beta);
            b1 = 2.0 * a * ((a - 1.0) - (a + 1.0) * cos_w);
            b2 = a * ((a + 1.0) - (a - 1.0) * cos_w - beta);
            a0 = (a + 1.0) + (a - 1.0) * cos_w + beta;
            a1 = -2.0 * ((a - 1.0) + (a + 1.0) * cos_w);
            a2 = (a + 1.0) + (a - 1.0) * cos_w - beta;
        } else if kind == 2 {
            let beta = 2.0 * fast_exp2(gain_db * 0.041_524_1) * alpha;
            b0 = a * ((a + 1.0) + (a - 1.0) * cos_w + beta);
            b1 = -2.0 * a * ((a - 1.0) + (a + 1.0) * cos_w);
            b2 = a * ((a + 1.0) + (a - 1.0) * cos_w - beta);
            a0 = (a + 1.0) - (a - 1.0) * cos_w + beta;
            a1 = 2.0 * ((a - 1.0) - (a + 1.0) * cos_w);
            a2 = (a + 1.0) - (a - 1.0) * cos_w - beta;
        } else {
            b0 = 1.0 + alpha * a;
            b1 = -2.0 * cos_w;
            b2 = 1.0 - alpha * a;
            a0 = 1.0 + alpha / a;
            a1 = -2.0 * cos_w;
            a2 = 1.0 - alpha / a;
        }
        let inv_a0 = 1.0 / a0;
        bq[i] = Biquad {
            b0: b0 * inv_a0,
            b1: b1 * inv_a0,
            b2: b2 * inv_a0,
            a1: a1 * inv_a0,
            a2: a2 * inv_a0,
            active: true,
        };
    }
    out_gain
}

/// 1st-order Butterworth cut section (firmware `cut_design_1st`).
fn cut_design_1st(f0: f32, highpass: bool) -> Biquad {
    let (s, c) = fast_sin_cos_pos(6.283_185_3 * f0 * (1.0 / 48_000.0));
    let k = s / (1.0 + c);
    let inv = 1.0 / (1.0 + k);
    Biquad {
        b0: if highpass { inv } else { k * inv },
        b1: if highpass { -inv } else { k * inv },
        b2: 0.0,
        a1: (k - 1.0) * inv,
        a2: 0.0,
        active: true,
    }
}

/// 2nd-order cut section with quality `q` (firmware `cut_design_2nd`).
fn cut_design_2nd(f0: f32, highpass: bool, q: f32) -> Biquad {
    let (s, c) = fast_sin_cos_pos(6.283_185_3 * f0 * (1.0 / 48_000.0));
    let alpha = s / (2.0 * q);
    let inv_a0 = 1.0 / (1.0 + alpha);
    let k = if highpass { 1.0 + c } else { 1.0 - c };
    let b0 = 0.5 * k * inv_a0;
    Biquad {
        b0,
        b1: (if highpass { -k } else { k }) * inv_a0,
        b2: b0,
        a1: -2.0 * c * inv_a0,
        a2: (1.0 - alpha) * inv_a0,
        active: true,
    }
}

/// Firmware `cut_design_pair`: slope code 0 = 12, 1 = 6, 2 = 18, 3 = 24 dB/oct.
fn cut_design_pair(f0: f32, highpass: bool, slope: u8, enable: bool) -> [Biquad; 2] {
    let off = Biquad::default();
    if !enable {
        return [off, off];
    }
    match slope & 3 {
        1 => [cut_design_1st(f0, highpass), off],
        2 => [cut_design_2nd(f0, highpass, 1.0), cut_design_1st(f0, highpass)],
        3 => [cut_design_2nd(f0, highpass, 0.541_196_1), cut_design_2nd(f0, highpass, 1.306_563)],
        _ => [cut_design_2nd(f0, highpass, 0.707_106_8), off],
    }
}

/// Firmware `fx_set_eq_cut` (with the slopes `fx_set_tone_cfg` holds): `[Low Cut, High Cut]`.
fn cut_coeffs(cut: &EqCut, tone: &ToneCfg) -> [[Biquad; 2]; 2] {
    let (lo_cc, hi_cc) = (cut.lo_cc, cut.hi_cc);
    [
        cut_design_pair(20.0 * fast_exp2(lo_cc as f32 * (4.906_890_6 / 127.0)), true, tone.eq_lo_slope(), lo_cc != 0),
        cut_design_pair(1500.0 * fast_exp2(hi_cc as f32 * (3.736_965_6 / 126.0)), false, tone.eq_hi_slope(), hi_cc < 127),
    ]
}

#[inline(always)]
fn run_cut(bq: &Biquad, z: &mut [f32; 2], x: &mut Buf) {
    let (mut z1, mut z2) = (z[0], z[1]);
    for v in x.iter_mut() {
        let inp = *v;
        let y = bq.b0 * inp + z1;
        z1 = bq.b1 * inp - bq.a1 * y + z2;
        z2 = bq.b2 * inp - bq.a2 * y;
        *v = y;
    }
    z[0] = z1;
    z[1] = z2;
}

/// Classic voicings' tone curve: 0 → 0.25x, 64 → ~1x, 127 → 2.5x.
#[inline(always)]
fn eq_curve(v: u8) -> f32 {
    let n = v as f32 * (1.0 / 127.0);
    if n <= 0.5 {
        0.25 + n * 1.5
    } else {
        1.0 + (n - 0.5) * 3.0
    }
}

/// The EQ's filter state (firmware `fx_slot_state_t` EQ fields). Every voicing keeps its state
/// across sub-model changes and bands turned off, as on the pedal.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct EqState {
    lo_l: f32,
    hi_l: f32,
    pres_l: f32,
    lo_r: f32,
    hi_r: f32,
    pres_r: f32,
    z1_l: [f32; NB],
    z2_l: [f32; NB],
    z1_r: [f32; NB],
    z2_r: [f32; NB],
    /// Low Cut sec0 / sec1 L / R, High Cut sec0 / sec1 L / R: TDF-II z1, z2.
    cut_z: [[f32; 2]; 8],
}

/// Cached multi-band coefficients and the settings they were made from (`mode` 0xFF = none yet,
/// like the firmware's `g_eq_cached_mode`).
#[derive(Clone, Copy, Debug)]
struct ExtCache {
    /// What the caller passed (compared as is, so an unchanged setting costs one compare).
    raw: EqExtCfg,
    mode: u8,
    /// `raw` after the firmware's input rules.
    ext: EqExtCfg,
    bq: [Biquad; NB],
    out_gain: f32,
}

impl Default for ExtCache {
    fn default() -> Self {
        let ext = EqExtCfg::default();
        Self { raw: ext, mode: 0xFF, ext, bq: [Biquad::default(); NB], out_gain: 1.0 }
    }
}

#[derive(Clone, Copy, Debug)]
struct CutCache {
    raw_cut: EqCut,
    raw_tone_flags: u8,
    bq: [[Biquad; 2]; 2],
}

#[derive(Clone, Debug, Default)]
pub struct Eq {
    pub st: EqState,
    ext: ExtCache,
    cut: Option<CutCache>,
}

impl Eq {
    pub fn new() -> Self {
        Self::default()
    }

    /// Firmware `fx_reset_slot_state` for the EQ: clears the filter state (the coefficient cache
    /// only depends on the settings, so it stays).
    pub fn reset(&mut self) {
        self.st = EqState::default();
    }

    /// One 48-sample block. `ext` drives subs 4..7; `cut` and `tone`'s EQ cut slopes apply to every
    /// sub. Coefficients are recomputed only when one of them (or the sub) changes.
    #[allow(clippy::too_many_arguments)]
    pub fn process(
        &mut self,
        l: &mut Buf,
        r: &mut Buf,
        b: &FxBlock,
        ext: &EqExtCfg,
        cut: EqCut,
        tone: &ToneCfg,
        _ctx: &BlockCtx,
    ) {
        let m = b.sub & 7;
        let cuts = self.cut_bq(cut, tone);

        if (4..=7).contains(&m) {
            self.refresh_ext(m, ext);
            let (c, st) = (&self.ext, &mut self.st);
            let n_bands = ext_band_count(m, &c.ext);
            for band in 0..n_bands {
                let q = &c.bq[band];
                if !q.active {
                    continue;
                }
                let (b0, b1, b2, a1, a2) = (q.b0, q.b1, q.b2, q.a1, q.a2);
                let (mut z1l, mut z2l) = (st.z1_l[band], st.z2_l[band]);
                let (mut z1r, mut z2r) = (st.z1_r[band], st.z2_r[band]);
                for i in 0..l.len() {
                    let xl = l[i];
                    let yl = b0 * xl + z1l;
                    z1l = b1 * xl - a1 * yl + z2l;
                    z2l = b2 * xl - a2 * yl;
                    l[i] = yl;

                    let xr = r[i];
                    let yr = b0 * xr + z1r;
                    z1r = b1 * xr - a1 * yr + z2r;
                    z2r = b2 * xr - a2 * yr;
                    r[i] = yr;
                }
                st.z1_l[band] = z1l;
                st.z2_l[band] = z2l;
                st.z1_r[band] = z1r;
                st.z2_r[band] = z2r;
            }
            let og = c.out_gain;
            if og != 1.0 {
                for i in 0..l.len() {
                    l[i] *= og;
                    r[i] *= og;
                }
            }
            apply_cuts(&mut self.st, &cuts, l, r);
            return;
        }

        let g_bass = eq_curve(b.p[0]);
        let mut g_mid = eq_curve(b.p[1]);
        let g_treb = eq_curve(b.p[2]);
        let g_pres = 0.5 + (b.p[3] as f32 * (1.5 / 127.0));

        // voicing crossovers
        let (mut c_lo, mut c_hi, mut c_pr) = (0.0233f32, 0.2800f32, 0.4500f32);
        if m == 1 {
            // Modern Metal: tighter low (120 Hz), deeper mid scoop (750 Hz), crisp top
            (c_lo, c_hi, c_pr) = (0.0160, 0.2200, 0.5000);
            g_mid *= 0.72;
        } else if m == 2 {
            // Warm British: lower-mid punch (250 Hz .. 2.2 kHz)
            (c_lo, c_hi, c_pr) = (0.0320, 0.3200, 0.4000);
            g_mid *= 1.15;
        } else if m == 3 {
            // Studio Tilt: wide gentle lows + sparkling highs
            (c_lo, c_hi, c_pr) = (0.0450, 0.3600, 0.5500);
        }

        let st = &mut self.st;
        let (mut lo_l, mut hi_l, mut pr_l) = (st.lo_l, st.hi_l, st.pres_l);
        let (mut lo_r, mut hi_r, mut pr_r) = (st.lo_r, st.hi_r, st.pres_r);
        for i in 0..l.len() {
            let xl = l[i];
            lo_l += c_lo * (xl - lo_l);
            hi_l += c_hi * (xl - hi_l);
            let yl = lo_l * g_bass + (hi_l - lo_l) * g_mid + (xl - hi_l) * g_treb;
            pr_l += c_pr * (yl - pr_l);
            l[i] = pr_l + (yl - pr_l) * g_pres;

            let xr = r[i];
            lo_r += c_lo * (xr - lo_r);
            hi_r += c_hi * (xr - hi_r);
            let yr = lo_r * g_bass + (hi_r - lo_r) * g_mid + (xr - hi_r) * g_treb;
            pr_r += c_pr * (yr - pr_r);
            r[i] = pr_r + (yr - pr_r) * g_pres;
        }
        st.lo_l = lo_l;
        st.hi_l = hi_l;
        st.pres_l = pr_l;
        st.lo_r = lo_r;
        st.hi_r = hi_r;
        st.pres_r = pr_r;
        apply_cuts(st, &cuts, l, r);
    }

    /// Recomputes the multi-band coefficients for sub `m` when `ext` or the sub changed.
    fn refresh_ext(&mut self, m: u8, ext: &EqExtCfg) {
        let c = &mut self.ext;
        if c.mode != m || c.raw != *ext {
            c.raw = *ext;
            c.mode = m;
            c.ext = ext.sanitized();
            c.out_gain = ext_coeffs(m, &c.ext, &mut c.bq);
        }
    }

    /// The Low / High Cut sections, recomputed when the cut or the slopes changed.
    fn cut_bq(&mut self, cut: EqCut, tone: &ToneCfg) -> [[Biquad; 2]; 2] {
        match &self.cut {
            Some(c) if c.raw_cut == cut && c.raw_tone_flags == tone.flags => c.bq,
            _ => {
                let bq = cut_coeffs(&cut.sanitized(), &tone.sanitized());
                self.cut = Some(CutCache { raw_cut: cut, raw_tone_flags: tone.flags, bq });
                bq
            }
        }
    }
}

/// Firmware `eq_apply_cuts`.
#[inline(always)]
fn apply_cuts(st: &mut EqState, cuts: &[[Biquad; 2]; 2], l: &mut Buf, r: &mut Buf) {
    for (k, pair) in cuts.iter().enumerate() {
        for (s, bq) in pair.iter().enumerate() {
            if !bq.active {
                continue;
            }
            let zi = (k * 2 + s) * 2;
            run_cut(bq, &mut st.cut_z[zi], l);
            run_cut(bq, &mut st.cut_z[zi + 1], r);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::block::EqBand;

    fn noise(seed: &mut u32) -> Buf {
        let mut b = [0.0; 48];
        for x in b.iter_mut() {
            *seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            *x = (*seed >> 8) as f32 * (2.0 / 16_777_216.0) - 1.0;
        }
        b
    }

    fn render(eq: &mut Eq, sub: u8, ext: &EqExtCfg, cut: EqCut, tone: &ToneCfg, seed: &mut u32) -> Buf {
        let dry = [0.0; 48];
        let mut l = noise(seed);
        let mut r = l;
        eq.process(&mut l, &mut r, &FxBlock::new(sub, [64; 4]), ext, cut, tone, &BlockCtx::new(&dry));
        assert_eq!(l, r);
        l
    }

    #[test]
    fn flat_ext_is_transparent() {
        let mut eq = Eq::new();
        let mut s = 1;
        let mut s2 = 1;
        for sub in 4..8 {
            let y = render(&mut eq, sub, &EqExtCfg::default(), EqCut::default(), &ToneCfg::default(), &mut s);
            assert_eq!(y, noise(&mut s2), "sub {sub}");
        }
    }

    #[test]
    fn cache_follows_settings() {
        // An instance whose settings change mid-run must match one that had them from the start
        // (a flat config runs no section, so the state is still zero at the change).
        let mut ext = EqExtCfg::default();
        ext.bands[3] = EqBand { freq_cc: 70, gain_cc: 100, q_cc: 90 };
        ext.bands[0].gain_cc = 20;
        ext.flags |= EQ_FLAG_LOW_SHELF;
        let cut = EqCut { lo_cc: 40, hi_cc: 60 };
        let tone = ToneCfg { flags: (3 << 2) | (2 << 4), ..ToneCfg::default() };
        let (mut a, mut b) = (Eq::new(), Eq::new());
        let (mut sa, mut sb) = (7, 7);
        render(&mut a, 6, &EqExtCfg::default(), EqCut::default(), &ToneCfg::default(), &mut sa);
        noise(&mut sb);
        for _ in 0..50 {
            assert_eq!(render(&mut a, 6, &ext, cut, &tone, &mut sa), render(&mut b, 6, &ext, cut, &tone, &mut sb));
        }
        assert_eq!(a.ext.bq, b.ext.bq);
    }

    #[test]
    fn invalid_ext_plays_default() {
        let mut bad = EqExtCfg::default();
        bad.bands[2].gain_cc = 127;
        bad.flags = 0; // no VALID flag
        assert_eq!(EqExtCfg::sanitized(&bad), EqExtCfg::default());
        let mut hi = EqExtCfg::default();
        hi.bands[1].gain_cc = 64 | 0x80;
        assert_eq!(EqExtCfg::sanitized(&hi), EqExtCfg::default());
    }

    #[test]
    fn sin_cos_matches_libm_closely() {
        for i in 0..=100 {
            let w = i as f32 * (3.141_592_6 / 100.0);
            let (s, c) = fast_sin_cos_pos(w);
            assert!((s - w.sin()).abs() < 2e-4 && (c - w.cos()).abs() < 5e-5, "w={w}");
        }
    }
}
