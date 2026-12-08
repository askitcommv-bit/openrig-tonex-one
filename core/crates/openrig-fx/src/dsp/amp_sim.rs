//! Amp sim family (firmware `amp_sim.c`): the 16 built-in 2x-oversampled tube / solid-state amp
//! models that run in a NAM slot when its model is 1..=16 (model 0 is a NAM capture, `dsp::nam`).
//!
//! Models (`FxBlock::sub`): 1 Fender '65 Twin Reverb, 2 Fender '59 Bassman, 3 Roland JC-120,
//! 4 Dumble ODS, 5 Vox AC30 Top Boost, 6 Marshall 1959 Plexi, 7 Marshall JCM800 2203,
//! 8 Orange Rockerverb 100, 9 Mesa Dual Rectifier, 10 Mesa Mark IIC+ / V, 11 Peavey 5150,
//! 12 Soldano SLO-100, 13 Friedman BE-100, 14 Diezel VH4 Ch 3, 15 Ampeg SVT Classic (bass),
//! 16 Darkglass B7K Ultra (bass, with a clean parallel sub-low path).
//!
//! Knobs: `p[0]` Gain (preamp drive), `p[1]` Master (power-amp drive and sag, auto-levelled),
//! `p[2]` Voice / presence tilt (0 dark, 64 stock, 127 bright; ±6 dB high shelf, ∓1.5 dB low
//! shelf), `p[3]` Level (−12..+12 dB, 64 = 0 dB).
//!
//! The model sums the input to mono and writes the same signal to both channels, as the pedal
//! does. Any other model number (0, 17+) leaves the audio untouched.

// The firmware C shape is kept on purpose (PORTING.md): literals digit for digit, if-clamps (NaN
// behaviour), index loops over parallel arrays.
#![allow(clippy::excessive_precision, clippy::approx_constant, clippy::manual_clamp, clippy::needless_range_loop)]

use crate::block::FxBlock;
use crate::math::Buf;

/// Model count including 0 (NAM capture): valid amp sims are `1..AMP_NUM_MODELS`.
pub const AMP_NUM_MODELS: u8 = 17;

const AMP_PI: f32 = 3.141_592_653_589_793_238_46;
const AMP_TWO_PI: f32 = 6.283_185_307_179_586_476_92;

#[derive(Clone, Copy, Debug, Default)]
struct Bq {
    b0: f32,
    b1: f32,
    b2: f32,
    a1: f32,
    a2: f32,
    x1: f32,
    x2: f32,
    y1: f32,
    y2: f32,
}

impl Bq {
    #[inline(always)]
    fn step(&mut self, x: f32) -> f32 {
        let y = self.b0 * x + self.b1 * self.x1 + self.b2 * self.x2 - self.a1 * self.y1 - self.a2 * self.y2;
        self.x2 = self.x1;
        self.x1 = x;
        self.y2 = self.y1;
        self.y1 = y;
        y
    }

    fn set_peak(&mut self, fc: f32, q: f32, db: f32) {
        let a = amp_pow2(db * (1.0 / 12.0412));
        let w = AMP_TWO_PI * fc * (1.0 / 48000.0);
        let c = amp_cos(w);
        let s = amp_sin(w);
        let al = s / (2.0 * q);
        let inv = 1.0 / (1.0 + al / a);
        self.b0 = (1.0 + al * a) * inv;
        self.b1 = -2.0 * c * inv;
        self.b2 = (1.0 - al * a) * inv;
        self.a1 = self.b1;
        self.a2 = (1.0 - al / a) * inv;
    }

    fn set_lowshelf(&mut self, fc: f32, db: f32) {
        let a = amp_pow2(db * (1.0 / 12.0412));
        let sq_a = amp_pow2(db * (1.0 / 24.0824));
        let w = AMP_TWO_PI * fc * (1.0 / 48000.0);
        let c = amp_cos(w);
        let s = amp_sin(w);
        let beta = 1.414_213_56 * sq_a * s;
        let ap1 = a + 1.0;
        let am1 = a - 1.0;
        let inv = 1.0 / (ap1 + am1 * c + beta);
        self.b0 = a * (ap1 - am1 * c + beta) * inv;
        self.b1 = 2.0 * a * (am1 - ap1 * c) * inv;
        self.b2 = a * (ap1 - am1 * c - beta) * inv;
        self.a1 = -2.0 * (am1 + ap1 * c) * inv;
        self.a2 = (ap1 + am1 * c - beta) * inv;
    }

    fn set_highshelf(&mut self, fc: f32, db: f32) {
        let a = amp_pow2(db * (1.0 / 12.0412));
        let sq_a = amp_pow2(db * (1.0 / 24.0824));
        let w = AMP_TWO_PI * fc * (1.0 / 48000.0);
        let c = amp_cos(w);
        let s = amp_sin(w);
        let beta = 1.414_213_56 * sq_a * s;
        let ap1 = a + 1.0;
        let am1 = a - 1.0;
        let inv = 1.0 / (ap1 - am1 * c + beta);
        self.b0 = a * (ap1 + am1 * c + beta) * inv;
        self.b1 = -2.0 * a * (am1 + ap1 * c) * inv;
        self.b2 = a * (ap1 + am1 * c - beta) * inv;
        self.a1 = 2.0 * (am1 - ap1 * c) * inv;
        self.a2 = (ap1 - am1 * c - beta) * inv;
    }
}

/// One amp's circuit topology and voicing (`amp_voice_t`).
struct Voice {
    pre_hp_hz: f32,
    mid_boost_hz: f32,
    mid_boost_g: f32,
    gain_min: f32,
    gain_max: f32,
    asym: f32,
    stages: u8,
    /// bit 0 = modern clipper, bit 1 = parallel clean sub-lows (Darkglass).
    flags: u8,
    stage_lp_hz: f32,
    ts_lo_hz: f32,
    ts_lo_db: f32,
    ts_mid_hz: f32,
    ts_mid_db: f32,
    ts_mid_q: f32,
    ts_hi_hz: f32,
    ts_hi_db: f32,
    sag_amt: f32,
    pwr_drive: f32,
    out_trim: f32,
}

#[rustfmt::skip]
#[allow(clippy::too_many_arguments)]
const fn v(pre_hp_hz: f32, mid_boost_hz: f32, mid_boost_g: f32, gain_min: f32, gain_max: f32, asym: f32,
           stages: u8, flags: u8, stage_lp_hz: f32, ts_lo_hz: f32, ts_lo_db: f32, ts_mid_hz: f32,
           ts_mid_db: f32, ts_mid_q: f32, ts_hi_hz: f32, ts_hi_db: f32, sag_amt: f32, pwr_drive: f32,
           out_trim: f32) -> Voice {
    Voice { pre_hp_hz, mid_boost_hz, mid_boost_g, gain_min, gain_max, asym, stages, flags, stage_lp_hz,
            ts_lo_hz, ts_lo_db, ts_mid_hz, ts_mid_db, ts_mid_q, ts_hi_hz, ts_hi_db, sag_amt, pwr_drive, out_trim }
}

#[rustfmt::skip]
static VOICES: [Voice; 16] = [
    // 1: Fender '65 Twin Reverb
    v( 70.0, 1100.0, -0.25, 0.55,  4.2, 0.06, 1, 0, 9200.0, 115.0,  2.5,  460.0, -7.0, 0.9, 2900.0,  5.5, 0.10, 0.95, 0.62),
    // 2: Fender '59 Bassman Tweed
    v( 65.0,  680.0,  0.40, 0.95, 10.0, 0.18, 2, 0, 5200.0, 135.0,  4.5,  620.0,  2.5, 1.0, 2600.0,  1.8, 0.45, 2.20, 0.34),
    // 3: Roland JC-120 Jazz Chorus
    v( 52.0, 2000.0,  0.10, 0.55,  2.0, 0.00, 1, 0,12000.0, 100.0,  1.0,  700.0, -2.5, 0.8, 3600.0,  6.5, 0.00, 0.65, 0.72),
    // 4: Dumble Overdrive Special
    v(115.0,  780.0,  0.95, 1.35, 22.0, 0.24, 3, 0, 4400.0, 130.0,  2.0,  760.0,  6.0, 1.2, 3100.0, -1.5, 0.30, 1.85, 0.23),
    // 5: Vox AC30 Top Boost
    v(130.0, 1450.0,  0.55, 1.05, 14.5, 0.28, 2, 0, 6400.0, 120.0, -2.0,  850.0, -2.5, 1.1, 2700.0,  6.5, 0.38, 2.60, 0.28),
    // 6: Marshall 1959 Super Lead Plexi
    v(135.0, 1080.0,  0.80, 1.20, 20.0, 0.22, 3, 0, 5600.0, 125.0,  1.5, 1100.0,  5.5, 1.1, 3200.0,  3.0, 0.48, 2.90, 0.23),
    // 7: Marshall JCM800 2203
    v(175.0, 1320.0,  1.05, 1.75, 34.0, 0.24, 3, 0, 5200.0, 110.0,  0.5, 1350.0,  6.0, 1.2, 3500.0,  3.5, 0.28, 2.35, 0.19),
    // 8: Orange Rockerverb 100
    v( 95.0,  580.0,  0.85, 1.95, 40.0, 0.30, 3, 0, 3600.0, 140.0,  5.5,  420.0,  4.5, 1.0, 2800.0, -4.0, 0.40, 2.30, 0.20),
    // 9: Mesa Boogie Dual Rectifier
    v(140.0,  950.0,  0.45, 2.60, 62.0, 0.32, 4, 0, 4900.0, 105.0,  6.0,  620.0, -6.5, 1.1, 3200.0,  5.0, 0.36, 2.25, 0.15),
    // 10: Mesa Boogie Mark IIC+ / Mark V
    v(240.0, 1100.0,  1.25, 2.40, 56.0, 0.20, 4, 1, 5100.0, 110.0,  4.0,  750.0, -4.5, 1.4, 2600.0,  4.2, 0.16, 1.90, 0.17),
    // 11: Peavey 5150 / EVH 5150 III
    v(245.0, 1550.0,  1.35, 3.00, 72.0, 0.24, 4, 1, 5500.0, 115.0,  3.5, 1650.0,  5.5, 1.3, 3600.0,  4.5, 0.12, 1.85, 0.15),
    // 12: Soldano SLO-100
    v(175.0, 1120.0,  1.00, 2.35, 54.0, 0.22, 4, 0, 5600.0, 115.0,  2.5, 1050.0,  5.5, 1.1, 3000.0,  3.2, 0.24, 2.15, 0.17),
    // 13: Friedman BE-100
    v(185.0, 1180.0,  1.05, 2.15, 48.0, 0.20, 4, 0, 5300.0, 140.0,  3.5, 1200.0,  4.2, 1.1, 3400.0,  2.8, 0.28, 2.25, 0.17),
    // 14: Diezel VH4 Ch 3
    v(280.0, 1750.0,  1.30, 2.80, 64.0, 0.15, 4, 1, 5200.0, 100.0,  4.5,  500.0, -3.5, 1.3, 2300.0,  5.0, 0.08, 1.70, 0.15),
    // 15: Ampeg SVT Classic
    v( 34.0,  380.0,  0.55, 1.15, 13.0, 0.20, 2, 0, 3800.0,  80.0,  6.5,  420.0,  3.8, 1.1, 2400.0, -1.5, 0.34, 2.45, 0.32),
    // 16: Darkglass B7K Ultra
    v(220.0, 1850.0,  1.45, 2.20, 44.0, 0.26, 3, 3, 6600.0,  75.0,  5.5,  500.0, -5.0, 1.2, 3000.0,  5.5, 0.06, 1.65, 0.24),
];

#[inline(always)]
fn amp_abs(x: f32) -> f32 {
    if x < 0.0 {
        -x
    } else {
        x
    }
}

fn amp_sin(mut x: f32) -> f32 {
    while x > AMP_PI {
        x -= AMP_TWO_PI;
    }
    while x < -AMP_PI {
        x += AMP_TWO_PI;
    }
    if x > 1.570_796_326_8 {
        x = AMP_PI - x;
    }
    if x < -1.570_796_326_8 {
        x = -AMP_PI - x;
    }
    let x2 = x * x;
    x * (1.0 - x2 * (0.166_666_67 - x2 * (0.008_333_333_8 - x2 * 0.000_198_412_7)))
}

#[inline(always)]
fn amp_cos(x: f32) -> f32 {
    amp_sin(x + 1.570_796_326_8)
}

fn amp_pow2(mut x: f32) -> f32 {
    if x < -8.0 {
        x = -8.0;
    }
    if x > 8.0 {
        x = 8.0;
    }
    let xi = if x >= 0.0 { x as i32 } else { x as i32 - 1 };
    let f = x - xi as f32;
    let p = 1.0 + f * (0.693_147_2 + f * (0.240_226_5 + f * 0.066_626_3));
    p * f32::from_bits(((xi + 127) as u32) << 23)
}

#[inline(always)]
fn one_pole_alpha(fc: f32, fs: f32) -> f32 {
    let w = AMP_TWO_PI * fc / fs;
    w / (1.0 + w)
}

/// 12AX7 triode soft clipper with asymmetric grid conduction.
#[inline(always)]
fn triode_clip(x: f32, asym: f32) -> f32 {
    let mut s = x + asym;
    if s > 3.5 {
        s = 3.5;
    }
    if s < -3.5 {
        s = -3.5;
    }
    let s2 = s * s;
    let y = s * (27.0 + s2) / (27.0 + 9.0 * s2);
    let a2 = asym * asym;
    let y0 = asym * (27.0 + a2) / (27.0 + 9.0 * a2);
    y - y0
}

/// Tighter modern high-gain / CMOS clipper (5150, Mark V, Diezel, Darkglass).
#[inline(always)]
fn modern_clip(x: f32, asym: f32) -> f32 {
    let s = (x + asym) * 1.25;
    let ax = if s < 0.0 { -s } else { s };
    let y = s / (1.0 + ax);
    let a0 = asym * 1.25;
    let aa = if a0 < 0.0 { -a0 } else { a0 };
    (y - (a0 / (1.0 + aa))) * 1.15
}

/// One amp sim block (firmware `amp_state_t`).
#[derive(Clone, Debug, Default)]
pub struct AmpSim {
    prev_in: f32,
    aa_y1: f32,
    aa_y2: f32,
    hp_x1: f32,
    hp_y1: f32,
    mid_lp1: f32,
    mid_lp2: f32,
    stg_lp: [f32; 4],
    stg_dc: [f32; 4],
    sag_env: f32,
    pwr_dc: f32,
    clean_lp1: f32,
    clean_lp2: f32,
    ts_lo: Bq,
    ts_mid: Bq,
    ts_hi: Bq,
    /// Tone stack is designed for this model / voice knob (0 = not yet, as after the firmware's memset).
    cached_model: u8,
    cached_voice: u8,
}

impl AmpSim {
    pub fn new() -> Self {
        Self::default()
    }

    /// Firmware `amp_sim_reset`: every filter state and the tone-stack cache cleared.
    pub fn reset(&mut self) {
        *self = Self::default();
    }

    /// Processes one block (`amp_sim_process`). `b.sub` is the amp model 1..=16.
    pub fn process(&mut self, l: &mut Buf, r: &mut Buf, b: &FxBlock) {
        let model = b.sub;
        if !(1..AMP_NUM_MODELS).contains(&model) {
            return;
        }
        let v = &VOICES[(model - 1) as usize];
        let st = self;

        if st.cached_model != model || st.cached_voice != b.p[2] {
            let voice_db = (b.p[2] as f32 - 64.0) * (6.0 / 64.0);
            st.ts_lo.set_lowshelf(v.ts_lo_hz, v.ts_lo_db - voice_db * 0.25);
            st.ts_mid.set_peak(v.ts_mid_hz, v.ts_mid_q, v.ts_mid_db);
            st.ts_hi.set_highshelf(v.ts_hi_hz, v.ts_hi_db + voice_db);
            st.cached_model = model;
            st.cached_voice = b.p[2];
        }

        let p_gain = b.p[0] as f32 * (1.0 / 127.0);
        let p_master = b.p[1] as f32 * (1.0 / 127.0);
        let p_lvl = b.p[3] as f32 * (1.0 / 127.0);

        let pre_g = v.gain_min + (v.gain_max - v.gain_min) * (p_gain * p_gain * 0.72 + p_gain * 0.28);
        let pwr_g = 0.65 + p_master * v.pwr_drive;
        let pwr_comp = 1.0 / (0.82 + 0.55 * p_master * v.pwr_drive * 0.5);
        let out_lvl = v.out_trim * pwr_comp * amp_pow2((p_lvl - 0.5) * 4.0);

        let fs_os = 96000.0f32;
        let a_hp = 1.0 - one_pole_alpha(v.pre_hp_hz, fs_os);
        let a_m_hi = one_pole_alpha(v.mid_boost_hz * 1.6, fs_os);
        let a_m_lo = one_pole_alpha(v.mid_boost_hz * 0.55, fs_os);
        let a_stg = one_pole_alpha(v.stage_lp_hz, fs_os);
        let a_aa = one_pole_alpha(18500.0, fs_os);
        let a_sub = one_pole_alpha(230.0, 48000.0);

        let n_stg = (v.stages as usize).min(4);
        let is_modern = v.flags & 1 != 0;
        let is_b7k = v.flags & 2 != 0;
        let g_first = if n_stg <= 1 {
            pre_g
        } else if n_stg == 2 {
            0.55 * pre_g
        } else {
            0.34 * pre_g
        };
        let g_next = if n_stg <= 2 {
            2.15
        } else if n_stg == 3 {
            2.45
        } else {
            2.65
        };

        let mut prev_in = st.prev_in;
        let mut sag = st.sag_env;

        for i in 0..48 {
            let cur_in = 0.5 * (l[i] + r[i]);
            let os_in = [0.5 * (prev_in + cur_in), cur_in];
            prev_in = cur_in;

            let mut y_os = 0.0f32;
            for &x in &os_in {
                // 1. Pre-gain coupling HPF
                let hp = a_hp * (st.hp_y1 + x - st.hp_x1);
                st.hp_x1 = x;
                st.hp_y1 = hp;

                // 2. Pre-distortion mid-focus voicing
                st.mid_lp1 += a_m_hi * (hp - st.mid_lp1);
                st.mid_lp2 += a_m_lo * (st.mid_lp1 - st.mid_lp2);
                let mid_bp = st.mid_lp1 - st.mid_lp2;
                let mut s = hp + v.mid_boost_g * mid_bp;

                // 3. Cascaded preamp stages, inter-stage Miller LPF and DC block
                s *= g_first;
                for stg in 0..n_stg {
                    if stg > 0 {
                        s *= g_next;
                    }
                    let bias = if stg & 1 != 0 { -v.asym } else { v.asym };
                    s = if is_modern { modern_clip(s, bias) } else { triode_clip(s, bias) };
                    st.stg_lp[stg] += a_stg * (s - st.stg_lp[stg]);
                    s = st.stg_lp[stg];
                    st.stg_dc[stg] += 0.002 * (s - st.stg_dc[stg]);
                    s -= st.stg_dc[stg];
                }

                // 4. Push-pull power amp with rectifier sag
                let ax = amp_abs(s);
                let sag_coeff = if ax > sag { 0.0018 } else { 0.000_18 };
                sag += sag_coeff * (ax - sag);
                let rail_drop = 1.0 / (1.0 + v.sag_amt * p_master * sag * 2.2);
                let mut pwr = triode_clip(s * pwr_g * rail_drop, 0.04);
                st.pwr_dc += 0.0015 * (pwr - st.pwr_dc);
                pwr -= st.pwr_dc;

                // 5. 2-pole anti-aliasing LPF at 18.5 kHz
                st.aa_y1 += a_aa * (pwr - st.aa_y1);
                st.aa_y2 += a_aa * (st.aa_y1 - st.aa_y2);
                y_os = st.aa_y2;
            }

            // 6. Darkglass parallel clean sub-lows
            if is_b7k {
                st.clean_lp1 += a_sub * (cur_in - st.clean_lp1);
                st.clean_lp2 += a_sub * (st.clean_lp1 - st.clean_lp2);
                y_os = y_os * 0.72 + st.clean_lp2 * 2.2;
            }

            // 7. 3-band tone stack at 48 kHz
            let mut toned = st.ts_lo.step(y_os);
            toned = st.ts_mid.step(toned);
            toned = st.ts_hi.step(toned);

            let out = toned * out_lvl;
            l[i] = out;
            r[i] = out;
        }

        st.prev_in = prev_in;
        st.sag_env = sag;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn invalid_models_pass_through() {
        let mut a = AmpSim::new();
        for m in [0u8, 17, 200] {
            let mut l = [0.25f32; 48];
            let mut r = [-0.5f32; 48];
            a.process(&mut l, &mut r, &FxBlock::new(m, [64; 4]));
            assert!(l.iter().all(|&x| x == 0.25) && r.iter().all(|&x| x == -0.5));
        }
    }

    #[test]
    fn every_model_is_finite_and_mono() {
        crate::math::enable_ftz();
        for m in 1..AMP_NUM_MODELS {
            let mut a = AmpSim::new();
            for k in 0..200 {
                let mut l = [0f32; 48];
                let mut r = [0f32; 48];
                for i in 0..48 {
                    let t = (k * 48 + i) as f32;
                    l[i] = 0.8 * (t * 0.031).sin();
                    r[i] = 0.6 * (t * 0.017).sin();
                }
                a.process(&mut l, &mut r, &FxBlock::new(m, [127, 127, 127, 127]));
                assert!(l.iter().all(|x| x.is_finite()), "model {m}");
                assert_eq!(l, r);
            }
        }
    }

    /// Cost per 48-sample block, release build: `cargo test -p openrig-fx --release -- --ignored --nocapture`.
    #[test]
    #[ignore]
    fn bench_amp_sim() {
        crate::math::enable_ftz();
        let n = 20_000;
        for m in [1u8, 9, 16] {
            let mut a = AmpSim::new();
            let mut l = [0f32; 48];
            let mut r = [0f32; 48];
            let t0 = std::time::Instant::now();
            for k in 0..n {
                for i in 0..48 {
                    l[i] = 0.5 * ((k * 48 + i) as f32 * 0.02).sin();
                    r[i] = l[i];
                }
                a.process(&mut l, &mut r, &FxBlock::new(m, [100, 64, 64, 64]));
            }
            let us = t0.elapsed().as_secs_f64() * 1e6 / n as f64;
            println!("amp_sim model {m:2}: {us:.2} us/block ({:.2} % of a 1 ms block)", us / 10.0);
            std::hint::black_box(&l);
        }
    }
}
