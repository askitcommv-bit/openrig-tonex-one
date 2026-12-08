//! Cab family (firmware `cab_ir.c`, driven the way `dsp.c` drives it): zero-latency uniformly
//! partitioned FFT convolution (48-sample partitions, 128-point real FFT) of either a built-in cab
//! synthesized from a speaker model and up to two studio mics, or a user impulse response.
//!
//! # Models (`FxBlock::sub`)
//! 0 Custom IR (IR unit 1, or IR 1 + IR 2 blended when [`CAB_FLAG_DUAL_IR_MIX`] is set; with no
//! IR loaded it plays model 1), 1 Mesa Rectifier 4x12 V30, 2 Marshall 1960A 4x12 Greenback,
//! 3 Marshall 1960B 4x12 G12T-75, 4 EVH 5150 III 4x12, 5 Orange PPC412, 6 Bogner Uberkab 4x12,
//! 7 Friedman 4x12, 8 Fender '65 Twin 2x12, 9 Vox AC30 2x12 Alnico Blue, 10 Mesa 2x12 V30,
//! 11 Roland JC-120 2x12, 12 Fender '59 Bassman 4x10, 13 Fender Tweed Deluxe 1x12,
//! 14 Boutique 1x12 Creamback, 15 Ampeg SVT-810E 8x10 (bass), 16 4x10 + tweeter (bass).
//! 17+ play model 1, as on the pedal.
//!
//! # Knobs
//! `p[0]` Low Cut (0..1 Off, else 20 Hz × 2^(p·3.9069/127), up to ~300 Hz), `p[1]` High Cut
//! (126..127 Off, else 2 kHz × 2^(p·3.17/127), up to ~18 kHz), `p[2]` Level (−12..+12 dB,
//! 64 = 0 dB), `p[3]` Align delay (0..5 ms, fractional, for phase-aligning two cabs). The cut
//! slopes (6/12/18/24 dB/oct) live in [`CabMic::flags`].
//!
//! # Mics ([`CabMic`])
//! 0 Shure SM57, 1 Royer R-121, 2 Sennheiser MD421, 3 Neumann U87, 4 Sennheiser e906,
//! 5 AKG C414, 6 Shure SM7B, 7 Beyerdynamic M160. Mic 1 is always on; Mic 2 is `mic2_type`
//! 1..=8 (0 = off). Each mic has a position (cap → edge → cone), an angle (0°, 45°, 90°), a
//! distance (grille → 24" room); `mic_blend` mixes them, `mic2_phase` inverts Mic 2, `room_mix`
//! adds early reflections, and the mute flags silence either mic.
//!
//! # User IRs
//! [`CabIr::from_pcm`] (the pedal's int16 + scale format, bit-exact with the pedal) or
//! [`CabIr::from_f32`], built off the audio thread, then [`Cab::set_ir`] swaps it in on the audio
//! thread and hands back the previous one for the caller to drop elsewhere. IRs are 48 kHz
//! (resample first; [`shape_ir`] prepares a resampled WAV exactly as the ToneX app does for the
//! pedal). The pedal holds 1024 samples per unit, or 2048 ("long", CAB 1 only); openrig takes up to
//! [`CAB_MAX_IR_SAMPLES`] (1 s) with the same partitioning, so 1024 and 2048 stay bit-exact.
//!
//! The block sums the input to mono and writes the same signal to both channels, as the pedal does.

// The firmware C shape is kept on purpose (PORTING.md): literals digit for digit, if-clamps (NaN
// behaviour), index loops over parallel arrays.
#![allow(clippy::excessive_precision, clippy::approx_constant, clippy::manual_clamp, clippy::needless_range_loop)]

use std::sync::{Arc, OnceLock};

use crate::block::FxBlock;
use crate::math::Buf;

/// Pedal IR unit length (21.3 ms).
pub const CAB_IR_SAMPLES: usize = 1024;
/// Pedal long IR length (42.7 ms, CAB 1 only on the pedal).
pub const CAB_LONG_SAMPLES: usize = 2048;
/// Longest user IR openrig plays (1 s); longer input is cut here.
pub const CAB_MAX_IR_SAMPLES: usize = 48_000;
/// Model count including 0 (custom IR).
pub const CAB_NUM_MODELS: u8 = 17;
pub const MIC_COUNT: u8 = 8;

/// [`CabMic::flags`]: mute Mic 1 / IR 1.
pub const CAB_FLAG_MIC1_MUTE: u8 = 0x01;
/// [`CabMic::flags`]: mute Mic 2 / IR 2.
pub const CAB_FLAG_MIC2_MUTE: u8 = 0x02;
/// [`CabMic::flags`] bits 2..3: Low Cut slope (0 = 12 dB/oct, 1 = 6, 2 = 18, 3 = 24).
pub const CAB_FLAG_LO_SLOPE_SH: u8 = 2;
/// [`CabMic::flags`] bits 4..5: High Cut slope (same codes).
pub const CAB_FLAG_HI_SLOPE_SH: u8 = 4;
/// [`CabMic::flags`]: model 0 blends IR 1 and IR 2 with `mic_blend`, `mic2_phase` and the mutes.
pub const CAB_FLAG_DUAL_IR_MIX: u8 = 0x40;

const FFT_N: usize = 128;
const PART: usize = 48;
const BINS: usize = 65;
/// Partitions of a 1024-sample IR (22 × 48 = 1056).
const NUM_PARTS: usize = 22;
const MAX_PARTS: usize = CAB_MAX_IR_SAMPLES.div_ceil(PART);
const ALIGN_MAX: usize = 256;
const ALIGN_MASK: u32 = (ALIGN_MAX - 1) as u32;

const PI_F: f32 = 3.141_592_653_589_793_238_46;
const TWO_PI: f32 = 6.283_185_307_179_586_476_92;

type Bins = [f32; BINS];
type Ir = [f32; CAB_IR_SAMPLES];

// ------------------------------------------------------------------------------------------------
// Math helpers (cab_ir.c's own approximations)

fn cab_sin(mut x: f32) -> f32 {
    while x > PI_F {
        x -= TWO_PI;
    }
    while x < -PI_F {
        x += TWO_PI;
    }
    if x > 1.570_796_326_8 {
        x = PI_F - x;
    }
    if x < -1.570_796_326_8 {
        x = -PI_F - x;
    }
    let x2 = x * x;
    x * (1.0 - x2 * (0.166_666_67 - x2 * (0.008_333_333_8 - x2 * 0.000_198_412_7)))
}

#[inline(always)]
fn cab_cos(x: f32) -> f32 {
    cab_sin(x + 1.570_796_326_8)
}

fn cab_exp(mut x: f32) -> f32 {
    if x < -20.0 {
        return 0.0;
    }
    if x > 6.0 {
        x = 6.0;
    }
    let k = x * 1.442_695_040_888_963_4;
    let ki = if k >= 0.0 { (k + 0.5) as i32 } else { (k - 0.5) as i32 };
    let f = x - ki as f32 * 0.693_147_180_559_945_3;
    let p = 1.0 + f * (1.0 + f * (0.5 + f * (0.166_666_67 + f * 0.041_666_67)));
    p * f32::from_bits(((ki + 127) as u32) << 23)
}

#[inline(always)]
fn cab_pow2(x: f32) -> f32 {
    cab_exp(x * 0.693_147_180_559_945_3)
}

// ------------------------------------------------------------------------------------------------
// 64-point complex FFT and 128-point real FFT (bit-exact with the firmware)

struct Tables {
    tw64_re: [f32; 32],
    tw64_im: [f32; 32],
    tw128_re: [f32; 64],
    tw128_im: [f32; 64],
    bitrev64: [u8; 64],
}

fn tables() -> &'static Tables {
    static T: OnceLock<Tables> = OnceLock::new();
    T.get_or_init(|| {
        let mut t = Tables {
            tw64_re: [0.0; 32],
            tw64_im: [0.0; 32],
            tw128_re: [0.0; 64],
            tw128_im: [0.0; 64],
            bitrev64: [0; 64],
        };
        for k in 0..32 {
            let ang = TWO_PI * k as f32 * (1.0 / 64.0);
            t.tw64_re[k] = cab_cos(ang);
            t.tw64_im[k] = cab_sin(ang);
        }
        for k in 0..64 {
            let ang = TWO_PI * k as f32 * (1.0 / 128.0);
            t.tw128_re[k] = cab_cos(ang);
            t.tw128_im[k] = cab_sin(ang);
        }
        for i in 0..64u32 {
            let mut r = 0u32;
            for b in 0..6 {
                r = (r << 1) | ((i >> b) & 1);
            }
            t.bitrev64[i as usize] = r as u8;
        }
        t
    })
}

fn fft64_complex(t: &Tables, re: &mut [f32; 64], im: &mut [f32; 64], inv: bool) {
    for i in 0..64 {
        let j = t.bitrev64[i] as usize;
        if i < j {
            re.swap(i, j);
            im.swap(i, j);
        }
    }
    let sign = if inv { 1.0f32 } else { -1.0 };
    let mut len = 2;
    while len <= 64 {
        let half = len >> 1;
        let step = 64 / len;
        let mut i = 0;
        while i < 64 {
            let mut tw = 0;
            for k in 0..half {
                let wr = t.tw64_re[tw];
                let wi = sign * t.tw64_im[tw];
                tw += step;
                let a = i + k;
                let b = a + half;
                let br = re[b];
                let bi = im[b];
                let tr = wr * br - wi * bi;
                let ti = wr * bi + wi * br;
                let ar = re[a];
                let ai = im[a];
                re[a] = ar + tr;
                im[a] = ai + ti;
                re[b] = ar - tr;
                im[b] = ai - ti;
            }
            i += len;
        }
        len <<= 1;
    }
}

fn rfft128_fwd(t: &Tables, x: &[f32; FFT_N], out_re: &mut Bins, out_im: &mut Bins) {
    let mut fr = [0f32; 64];
    let mut fi = [0f32; 64];
    for k in 0..64 {
        fr[k] = x[2 * k];
        fi[k] = x[2 * k + 1];
    }
    fft64_complex(t, &mut fr, &mut fi, false);

    out_re[0] = fr[0] + fi[0];
    out_im[0] = 0.0;
    out_re[64] = fr[0] - fi[0];
    out_im[64] = 0.0;

    for k in 1..32 {
        let nk = 64 - k;
        let (xr_k, xi_k) = (fr[k], fi[k]);
        let (xr_n, xi_n) = (fr[nk], fi[nk]);

        let er = 0.5 * (xr_k + xr_n);
        let ei = 0.5 * (xi_k - xi_n);
        let or_ = 0.5 * (xi_k + xi_n);
        let oi = -0.5 * (xr_k - xr_n);

        let wr = t.tw128_re[k];
        let wi = -t.tw128_im[k];
        let tr = wr * or_ - wi * oi;
        let ti = wr * oi + wi * or_;

        out_re[k] = er + tr;
        out_im[k] = ei + ti;
        out_re[nk] = er - tr;
        out_im[nk] = -(ei - ti);
    }
    out_re[32] = fr[32];
    out_im[32] = -fi[32];
}

fn rfft128_inv(t: &Tables, in_re: &Bins, in_im: &Bins, y: &mut [f32; FFT_N]) {
    let mut fr = [0f32; 64];
    let mut fi = [0f32; 64];
    fr[0] = 0.5 * (in_re[0] + in_re[64]);
    fi[0] = 0.5 * (in_re[0] - in_re[64]);

    for k in 1..32 {
        let nk = 64 - k;
        let (ar, ai) = (in_re[k], in_im[k]);
        let (br, bi) = (in_re[nk], -in_im[nk]);

        let er = 0.5 * (ar + br);
        let ei = 0.5 * (ai + bi);
        let dr = 0.5 * (ar - br);
        let di = 0.5 * (ai - bi);

        let wr = t.tw128_re[k];
        let wi = t.tw128_im[k];
        let mr = wr * dr - wi * di;
        let mi = wr * di + wi * dr;
        let tr = -mi;
        let ti = mr;

        fr[k] = er + tr;
        fi[k] = ei + ti;
        fr[nk] = er - tr;
        fi[nk] = -(ei - ti);
    }
    fr[32] = in_re[32];
    fi[32] = -in_im[32];

    fft64_complex(t, &mut fr, &mut fi, true);

    let inv_n = 1.0f32 / 64.0;
    for k in 0..64 {
        y[2 * k] = fr[k] * inv_n;
        y[2 * k + 1] = fi[k] * inv_n;
    }
}

/// Spectra of the first `n` samples of `sample` (zero past `n`) into partitions `0..h_re.len()`
/// (firmware `load_ir_partitions_range`). Allocation-free.
fn load_parts(t: &Tables, n: usize, h_re: &mut [Bins], h_im: &mut [Bins], sample: impl Fn(usize) -> f32) {
    for (p, (hr, hi)) in h_re.iter_mut().zip(h_im.iter_mut()).enumerate() {
        let mut tmp = [0f32; FFT_N];
        let base = p * PART;
        for (i, v) in tmp.iter_mut().take(PART).enumerate() {
            let idx = base + i;
            *v = if idx < n { sample(idx) } else { 0.0 };
        }
        rfft128_fwd(t, &tmp, hr, hi);
    }
}

// ------------------------------------------------------------------------------------------------
// Built-in cab + mic synthesis

fn bq_run_ir(ir: &mut Ir, b0: f32, b1: f32, b2: f32, a1: f32, a2: f32) {
    let (mut x1, mut x2, mut y1, mut y2) = (0.0f32, 0.0f32, 0.0f32, 0.0f32);
    for v in ir.iter_mut() {
        let x = *v;
        let y = b0 * x + b1 * x1 + b2 * x2 - a1 * y1 - a2 * y2;
        x2 = x1;
        x1 = x;
        y2 = y1;
        y1 = y;
        *v = y;
    }
}

fn bq_hpf_ir(ir: &mut Ir, mut fc: f32, q: f32) {
    if fc < 20.0 {
        fc = 20.0;
    }
    if fc > 18000.0 {
        fc = 18000.0;
    }
    let w = TWO_PI * fc * (1.0 / 48000.0);
    let c = cab_cos(w);
    let s = cab_sin(w);
    let al = s / (2.0 * q);
    let inv = 1.0 / (1.0 + al);
    let b0 = (1.0 + c) * 0.5 * inv;
    let b1 = -(1.0 + c) * inv;
    let a1 = -2.0 * c * inv;
    let a2 = (1.0 - al) * inv;
    bq_run_ir(ir, b0, b1, b0, a1, a2);
}

fn bq_lpf_ir(ir: &mut Ir, mut fc: f32, q: f32) {
    if fc < 200.0 {
        fc = 200.0;
    }
    if fc > 19500.0 {
        fc = 19500.0;
    }
    let w = TWO_PI * fc * (1.0 / 48000.0);
    let c = cab_cos(w);
    let s = cab_sin(w);
    let al = s / (2.0 * q);
    let inv = 1.0 / (1.0 + al);
    let b0 = (1.0 - c) * 0.5 * inv;
    let b1 = (1.0 - c) * inv;
    let a1 = -2.0 * c * inv;
    let a2 = (1.0 - al) * inv;
    bq_run_ir(ir, b0, b1, b0, a1, a2);
}

fn bq_peak_ir(ir: &mut Ir, mut fc: f32, q: f32, db: f32) {
    if db > -0.15 && db < 0.15 {
        return;
    }
    if fc < 30.0 {
        fc = 30.0;
    }
    if fc > 18000.0 {
        fc = 18000.0;
    }
    let a = cab_pow2(db * (1.0 / 12.0412));
    let w = TWO_PI * fc * (1.0 / 48000.0);
    let c = cab_cos(w);
    let s = cab_sin(w);
    let al = s / (2.0 * q);
    let inv = 1.0 / (1.0 + al / a);
    let b0 = (1.0 + al * a) * inv;
    let b1 = -2.0 * c * inv;
    let b2 = (1.0 - al * a) * inv;
    let a2 = (1.0 - al / a) * inv;
    bq_run_ir(ir, b0, b1, b2, b1, a2);
}

fn bq_lowshelf_ir(ir: &mut Ir, fc: f32, db: f32) {
    if db > -0.15 && db < 0.15 {
        return;
    }
    let a = cab_pow2(db * (1.0 / 12.0412));
    let w = TWO_PI * fc * (1.0 / 48000.0);
    let c = cab_cos(w);
    let s = cab_sin(w);
    let sq_a = cab_pow2(db * (1.0 / 24.0824));
    let beta = 1.414_213_56 * sq_a * s;
    let ap1 = a + 1.0;
    let am1 = a - 1.0;
    let inv = 1.0 / (ap1 + am1 * c + beta);
    let b0 = a * (ap1 - am1 * c + beta) * inv;
    let b1 = 2.0 * a * (am1 - ap1 * c) * inv;
    let b2 = a * (ap1 - am1 * c - beta) * inv;
    let a1 = -2.0 * (am1 + ap1 * c) * inv;
    let a2 = (ap1 + am1 * c - beta) * inv;
    bq_run_ir(ir, b0, b1, b2, a1, a2);
}

/// One speaker cabinet (`cab_voice_t`).
struct CabVoice {
    hpf_hz: f32,
    res_hz: f32,
    res_db: f32,
    dip_hz: f32,
    dip_db: f32,
    mid_hz: f32,
    mid_db: f32,
    mid_q: f32,
    hi_hz: f32,
    hi_db: f32,
    lpf_hz: f32,
    r1_s: i32,
    r1_g: f32,
    r2_s: i32,
    r2_g: f32,
}

#[rustfmt::skip]
#[allow(clippy::too_many_arguments)]
const fn cv(hpf_hz: f32, res_hz: f32, res_db: f32, dip_hz: f32, dip_db: f32, mid_hz: f32, mid_db: f32,
            mid_q: f32, hi_hz: f32, hi_db: f32, lpf_hz: f32, r1_s: i32, r1_g: f32, r2_s: i32, r2_g: f32) -> CabVoice {
    CabVoice { hpf_hz, res_hz, res_db, dip_hz, dip_db, mid_hz, mid_db, mid_q, hi_hz, hi_db, lpf_hz, r1_s, r1_g, r2_s, r2_g }
}

#[rustfmt::skip]
static CAB_VOICES: [CabVoice; 16] = [
    cv(78.0, 102.0, 4.5,  520.0, -4.5, 2450.0,  5.5, 1.5, 4100.0,  2.0, 5200.0, 26, -0.09, 58,  0.06), // 1 Mesa 4x12 V30
    cv(88.0, 118.0, 3.5,  420.0, -2.5, 1620.0,  5.5, 1.3, 3200.0,  1.5, 4450.0, 22, -0.10, 51,  0.07), // 2 Marshall 4x12 Greenback
    cv(72.0,  95.0, 5.5,  950.0, -6.5, 2800.0,  1.5, 1.4, 4600.0,  5.0, 5900.0, 28, -0.08, 62,  0.06), // 3 Marshall 4x12 G12T-75
    cv(86.0, 108.0, 3.8,  600.0, -4.0, 2150.0,  5.5, 1.5, 3950.0,  3.2, 5350.0, 24, -0.09, 55,  0.06), // 4 EVH 5150 III 4x12
    cv(66.0,  88.0, 5.5,  780.0, -3.5, 1850.0,  3.8, 1.4, 3000.0, -1.5, 3950.0, 31, -0.11, 68,  0.07), // 5 Orange PPC412
    cv(74.0,  98.0, 4.8,  740.0, -5.2, 2350.0,  4.0, 1.5, 4450.0,  4.0, 5650.0, 27, -0.09, 60,  0.06), // 6 Bogner Uberkab
    cv(80.0, 106.0, 4.0,  480.0, -3.5, 1950.0,  5.0, 1.3, 3700.0,  2.2, 4950.0, 25, -0.09, 56,  0.06), // 7 Friedman 4x12
    cv(85.0, 125.0, 2.5,  650.0, -4.5, 2200.0,  1.2, 1.2, 4300.0,  5.0, 6800.0, 17,  0.10, 39, -0.08), // 8 Fender Twin 2x12
    cv(96.0, 132.0, 2.2,  550.0, -3.5, 2900.0,  6.5, 1.7, 4600.0,  3.5, 5750.0, 19,  0.10, 43, -0.07), // 9 Vox AC30 2x12
    cv(86.0, 112.0, 3.8,  540.0, -4.2, 2500.0,  5.2, 1.6, 4050.0,  2.2, 5250.0, 21, -0.09, 48,  0.06), // 10 Mesa 2x12 V30
    cv(74.0, 110.0, 1.5,  500.0, -1.5, 2400.0,  0.8, 1.0, 5400.0,  4.2, 8200.0, 15,  0.07, 35, -0.05), // 11 Roland JC-120 2x12
    cv(86.0, 122.0, 3.2,  620.0, -2.8, 1580.0,  4.2, 1.3, 3500.0,  3.0, 5600.0, 20,  0.09, 46, -0.07), // 12 Bassman 4x10
    cv(98.0, 140.0, 3.0,  460.0, -1.8, 1420.0,  5.0, 1.4, 3100.0,  2.5, 5000.0, 15,  0.11, 36, -0.08), // 13 Tweed Deluxe 1x12
    cv(84.0, 116.0, 3.5,  480.0, -3.0, 1750.0,  4.5, 1.3, 3550.0,  1.8, 4850.0, 18, -0.09, 44,  0.06), // 14 Creamback 1x12
    cv(40.0,  75.0, 5.5,  320.0, -3.0,  750.0,  4.0, 1.2, 2200.0, -2.5, 3500.0, 34, -0.07, 72,  0.05), // 15 Ampeg SVT 8x10
    cv(36.0,  58.0, 5.2,  480.0, -4.5, 1800.0,  1.5, 1.2, 4400.0,  4.8, 7800.0, 30, -0.07, 64,  0.05), // 16 4x10 + tweeter
];

/// One mic capsule (`mic_profile_t`): HPF, LPF, presence peak, body peak, max proximity boost.
struct MicProfile {
    hp_hz: f32,
    lp_hz: f32,
    pres_hz: f32,
    pres_db: f32,
    body_hz: f32,
    body_db: f32,
    prox_max_db: f32,
}

const fn mp(hp_hz: f32, lp_hz: f32, pres_hz: f32, pres_db: f32, body_hz: f32, body_db: f32, prox_max_db: f32) -> MicProfile {
    MicProfile { hp_hz, lp_hz, pres_hz, pres_db, body_hz, body_db, prox_max_db }
}

#[rustfmt::skip]
static MIC_PROFILES: [MicProfile; 8] = [
    mp(115.0, 11500.0, 3800.0,  4.5, 280.0, -1.0, 2.5), // 0 Shure SM57
    mp( 45.0,  6200.0, 2200.0, -2.5, 180.0,  3.5, 5.2), // 1 Royer R-121
    mp( 70.0, 12800.0, 4600.0,  4.0, 340.0, -2.5, 3.2), // 2 Sennheiser MD421
    mp( 42.0, 15800.0, 5500.0,  2.5, 210.0,  1.2, 2.2), // 3 Neumann U87
    mp( 90.0, 12000.0, 3200.0,  3.2, 260.0,  0.5, 2.4), // 4 Sennheiser e906
    mp( 50.0, 16800.0, 6500.0,  3.2, 200.0,  0.0, 1.8), // 5 AKG C414
    mp( 62.0,  8400.0, 2800.0,  1.2, 220.0,  2.5, 3.6), // 6 Shure SM7B
    mp( 72.0,  7800.0, 2600.0,  1.8, 230.0,  2.2, 3.0), // 7 Beyerdynamic M160
];

const ER_TAPS: [usize; 6] = [137, 229, 331, 449, 593, 761];
const ER_G: [f32; 6] = [0.28, -0.22, 0.18, -0.14, 0.11, -0.08];

/// One mic's capsule EQ, cap/edge beaming, angle, distance and room (`apply_mic_to_ir`).
fn apply_mic_to_ir(base: &Ir, out: &mut Ir, mic_type: u8, pos_cc: u8, angle: u8, dist_cc: u8, room_amt: f32) {
    let mp = &MIC_PROFILES[(mic_type & 7) as usize];
    let pos = (pos_cc & 0x7F) as f32 * (1.0 / 127.0);
    let dist = (dist_cc & 0x7F) as f32 * (1.0 / 127.0);

    let mut d_samp = (dist * 36.0 + pos * 6.0) as u32 as usize;
    if d_samp > 64 {
        d_samp = 64;
    }
    out.fill(0.0);
    out[d_samp..].copy_from_slice(&base[..CAB_IR_SAMPLES - d_samp]);

    // 1. Capsule HPF + close-mic proximity low shelf
    bq_hpf_ir(out, mp.hp_hz, 0.707);
    let prox_db = mp.prox_max_db * (1.0 - dist) * (1.0 - dist) * (if angle == 2 { 0.5 } else { 1.0 });
    if prox_db > 0.25 {
        bq_lowshelf_ir(out, 130.0, prox_db);
    }

    // 2. Presence (softens off-axis and towards the cone) and body
    let pres_scale = (1.0 - 0.55 * pos)
        * (if angle == 0 {
            1.0
        } else if angle == 1 {
            0.55
        } else {
            0.15
        });
    bq_peak_ir(out, mp.pres_hz, 1.4, mp.pres_db * pres_scale);
    bq_peak_ir(out, mp.body_hz, 1.2, mp.body_db);

    // 3. Cone beaming + angle
    let angle_mul = if angle == 0 {
        1.0
    } else if angle == 1 {
        0.66
    } else {
        0.42
    };
    let pos_mul = 1.0 - 0.60 * pos;
    let mut eff_lp = mp.lp_hz * pos_mul * angle_mul;
    if eff_lp < 1600.0 {
        eff_lp = 1600.0;
    }
    if eff_lp > 17500.0 {
        eff_lp = 17500.0;
    }
    bq_lpf_ir(out, eff_lp, 0.707);
    if angle == 2 {
        bq_lpf_ir(out, eff_lp * 1.15, 0.707);
    }

    // 4. Room early reflections (from the undelayed speaker IR)
    let er_g = 0.02 + 0.14 * dist + 0.18 * room_amt;
    if er_g > 0.015 {
        for (&off, &tg) in ER_TAPS.iter().zip(&ER_G) {
            let g = er_g * tg;
            for n in (off..CAB_IR_SAMPLES).rev() {
                out[n] += g * base[n - off];
            }
        }
    }
}

/// The synthesis scratch (firmware `g_synth_ir`, `g_mic_ir1`, `g_mic_ir2`).
struct Synth {
    ir: Ir,
    m1: Ir,
    m2: Ir,
}

/// Built-in cab `model` with mics `mic` into `s.ir` (`synthesize_cab_with_mics`, all four phases).
fn synthesize(s: &mut Synth, model: u8, mic: &CabMic) {
    // phase 0: speaker + cabinet
    let ir = &mut s.ir;
    ir.fill(0.0);
    let idx = if (1..CAB_NUM_MODELS).contains(&model) { model - 1 } else { 0 };
    let v = &CAB_VOICES[idx as usize];
    ir[0] = 1.0;
    bq_hpf_ir(ir, v.hpf_hz, 0.707);
    bq_peak_ir(ir, v.res_hz, 1.8, v.res_db);
    bq_peak_ir(ir, v.dip_hz, 1.4, v.dip_db);
    bq_peak_ir(ir, v.mid_hz, v.mid_q, v.mid_db);
    bq_peak_ir(ir, v.hi_hz, 1.8, v.hi_db);
    bq_lpf_ir(ir, v.lpf_hz, 0.707);
    bq_lpf_ir(ir, v.lpf_hz * 1.12, 0.707);
    s.m1.copy_from_slice(&ir[..]);
    for (rs, rg) in [(v.r1_s, v.r1_g), (v.r2_s, v.r2_g)] {
        if rs > 0 && rs < CAB_IR_SAMPLES as i32 {
            let rs = rs as usize;
            for n in rs..CAB_IR_SAMPLES {
                ir[n] += rg * s.m1[n - rs];
            }
        }
    }

    let room_amt = (mic.room_mix & 0x7F) as f32 * (1.0 / 127.0);
    let dual = mic.mic2_type >= 1 && mic.mic2_type <= MIC_COUNT;
    // phase 1: Mic 1
    apply_mic_to_ir(&s.ir, &mut s.m1, mic.mic1_type, mic.mic1_pos, mic.mic1_angle, mic.mic1_dist, room_amt);
    // phase 2: Mic 2
    if dual {
        apply_mic_to_ir(&s.ir, &mut s.m2, mic.mic2_type - 1, mic.mic2_pos, mic.mic2_angle, mic.mic2_dist, room_amt);
    }
    // phase 3: blend, window, trim
    let mute1 = mic.flags & CAB_FLAG_MIC1_MUTE != 0;
    let mute2 = mic.flags & CAB_FLAG_MIC2_MUTE != 0;
    let ir = &mut s.ir;
    if dual {
        let b = (mic.mic_blend & 0x7F) as f32 * (1.0 / 127.0);
        let inv = mic.mic2_phase & 1 != 0;
        let g1 = if mute1 {
            0.0
        } else if mute2 {
            1.0
        } else {
            1.0 - b
        };
        let g2 = if mute2 {
            0.0
        } else if mute1 {
            if inv {
                -1.0
            } else {
                1.0
            }
        } else if inv {
            -b
        } else {
            b
        };
        for n in 0..CAB_IR_SAMPLES {
            ir[n] = g1 * s.m1[n] + g2 * s.m2[n];
        }
    } else if mute1 {
        ir.fill(0.0);
    } else {
        ir.copy_from_slice(&s.m1);
    }
    for (n, x) in ir.iter_mut().enumerate().skip(CAB_IR_SAMPLES - 64) {
        let w = (CAB_IR_SAMPLES - 1 - n) as f32 * (1.0 / 63.0);
        *x *= w;
    }
    for x in ir.iter_mut() {
        *x *= 0.78;
    }
}

// ------------------------------------------------------------------------------------------------
// Public types

/// A cab's microphone setup (firmware `cab_mic_cfg_t`, 12 bytes, kept per cab unit and preset).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
pub struct CabMic {
    /// 0..7: SM57, R-121, MD421, U87, e906, C414, SM7B, M160.
    pub mic1_type: u8,
    /// 0..127: 0 centre of the dust cap, 64 cap edge, 127 outer cone.
    pub mic1_pos: u8,
    /// 0 straight (0°), 1 angled 45°, 2 off-axis 90°.
    pub mic1_angle: u8,
    /// 0..127: 0 on the grille, 48 ≈ 3", 96 ≈ 12", 127 room (24").
    pub mic1_dist: u8,
    /// 0 = off (single mic), 1..8 = Mic 2 is mic `mic2_type - 1`.
    pub mic2_type: u8,
    pub mic2_pos: u8,
    pub mic2_angle: u8,
    pub mic2_dist: u8,
    /// 0..127: 0 = all Mic 1 / IR 1, 64 = 50/50, 127 = all Mic 2 / IR 2.
    pub mic_blend: u8,
    /// 1 inverts Mic 2 / IR 2.
    pub mic2_phase: u8,
    /// 0..127 room early reflections.
    pub room_mix: u8,
    /// `CAB_FLAG_*`: mutes, cut slopes, dual IR mix (firmware `reserved`).
    pub flags: u8,
}

impl CabMic {
    /// CAB 1 default: SM57 cap edge, close, 0° + R-121 cone, 45°, ~2" back, 35 % blend.
    pub const CAB1_DEFAULT: CabMic = CabMic {
        mic1_type: 0,
        mic1_pos: 32,
        mic1_angle: 0,
        mic1_dist: 8,
        mic2_type: 2,
        mic2_pos: 72,
        mic2_angle: 1,
        mic2_dist: 24,
        mic_blend: 44,
        mic2_phase: 0,
        room_mix: 18,
        flags: 0,
    };
    /// CAB 2 default: MD421 close, single mic.
    pub const CAB2_DEFAULT: CabMic = CabMic {
        mic1_type: 2,
        mic1_pos: 44,
        mic1_angle: 0,
        mic1_dist: 12,
        mic2_type: 0,
        mic2_pos: 64,
        mic2_angle: 1,
        mic2_dist: 32,
        mic_blend: 48,
        mic2_phase: 0,
        room_mix: 18,
        flags: 0,
    };

    /// The pedal's default for cab unit `unit` (0 = CAB 1, otherwise CAB 2), `cab_ir_default_mic`.
    pub fn default_for(unit: usize) -> Self {
        if unit == 0 {
            Self::CAB1_DEFAULT
        } else {
            Self::CAB2_DEFAULT
        }
    }

    /// Firmware `store_mic_cfg` input rule.
    pub fn sanitized(&self) -> Self {
        let mut c = *self;
        c.mic1_type &= 7;
        c.mic1_pos &= 0x7F;
        c.mic1_angle = c.mic1_angle.min(2);
        c.mic1_dist &= 0x7F;
        c.mic2_type = c.mic2_type.min(MIC_COUNT);
        c.mic2_pos &= 0x7F;
        c.mic2_angle = c.mic2_angle.min(2);
        c.mic2_dist &= 0x7F;
        c.mic_blend &= 0x7F;
        c.mic2_phase &= 1;
        c.room_mix &= 0x7F;
        c.flags &= 0x7F;
        c
    }

    /// Low Cut slope code (0 = 12 dB/oct, 1 = 6, 2 = 18, 3 = 24).
    pub fn lo_slope(&self) -> u8 {
        (self.flags >> CAB_FLAG_LO_SLOPE_SH) & 3
    }
    /// High Cut slope code.
    pub fn hi_slope(&self) -> u8 {
        (self.flags >> CAB_FLAG_HI_SLOPE_SH) & 3
    }
    pub fn dual_ir_mix(&self) -> bool {
        self.flags & CAB_FLAG_DUAL_IR_MIX != 0
    }

    /// What the built-in synthesis depends on (sanitized, flags reduced to the mutes).
    fn synth_key(&self) -> Self {
        let mut c = self.sanitized();
        c.flags &= CAB_FLAG_MIC1_MUTE | CAB_FLAG_MIC2_MUTE;
        c
    }
}

impl Default for CabMic {
    fn default() -> Self {
        Self::CAB1_DEFAULT
    }
}

/// A user impulse response prepared for [`Cab::set_ir`]: its partition spectra, computed off the
/// audio thread. Share one between cabs / units with `Arc`.
pub struct CabIr {
    len: usize,
    scale: f32,
    /// The first [`CAB_IR_SAMPLES`] raw samples (int16 values or floats), for the dual IR mix.
    head: Box<[f32]>,
    h_re: Box<[Bins]>,
    h_im: Box<[Bins]>,
}

impl std::fmt::Debug for CabIr {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CabIr").field("len", &self.len).field("scale", &self.scale).finish_non_exhaustive()
    }
}

impl CabIr {
    /// From the pedal's format: int16 samples, `sample = pcm * scale` (firmware `cab_ir_load_i16`
    /// / `cab_ir_load_long`). Bit-exact with the pedal for the same data. Samples past
    /// [`CAB_MAX_IR_SAMPLES`] are dropped. None when `scale` is not finite (the pedal refuses it).
    pub fn from_pcm(pcm: &[i16], scale: f32) -> Option<Self> {
        if !scale.is_finite() {
            return None;
        }
        let n = pcm.len().min(CAB_MAX_IR_SAMPLES);
        Some(Self::build(n, scale, |i| pcm[i] as f32))
    }

    /// From float samples at 48 kHz (firmware `cab_ir_load_float`). Non-finite samples count as 0;
    /// samples past [`CAB_MAX_IR_SAMPLES`] are dropped.
    pub fn from_f32(ir: &[f32]) -> Self {
        let n = ir.len().min(CAB_MAX_IR_SAMPLES);
        Self::build(n, 1.0, |i| if ir[i].is_finite() { ir[i] } else { 0.0 })
    }

    fn build(n: usize, scale: f32, raw: impl Fn(usize) -> f32) -> Self {
        let parts = parts_for(n);
        let mut h_re = vec![[0f32; BINS]; parts].into_boxed_slice();
        let mut h_im = vec![[0f32; BINS]; parts].into_boxed_slice();
        load_parts(tables(), n, &mut h_re, &mut h_im, |i| raw(i) * scale);
        let head = (0..n.min(CAB_IR_SAMPLES)).map(&raw).collect();
        Self { len: n, scale, head, h_re, h_im }
    }

    /// Samples in the IR.
    pub fn len(&self) -> usize {
        self.len
    }
    pub fn is_empty(&self) -> bool {
        self.len == 0
    }
    /// Longer than one pedal IR unit: plays alone (no dual mix), as a long IR does on the pedal.
    pub fn is_long(&self) -> bool {
        self.len > CAB_IR_SAMPLES
    }
    /// Convolution partitions this IR runs (48 samples each, at least 22).
    pub fn partitions(&self) -> usize {
        self.h_re.len()
    }
    /// Raw head sample `i` (0 past the end), as the dual mix reads it.
    #[inline(always)]
    fn raw(&self, i: usize) -> f32 {
        if i < self.head.len() {
            self.head[i]
        } else {
            0.0
        }
    }
}

/// Partitions for an IR of `n` samples: like the pedal's fixed layouts, never fewer than a
/// 1024-sample unit's 22, so built-in cabs and short IRs share one layout (the input history
/// survives switching between them, as on the pedal); 2048 samples → 43 (the pedal's long layout).
fn parts_for(n: usize) -> usize {
    n.div_ceil(PART).clamp(NUM_PARTS, MAX_PARTS)
}

#[derive(Clone, Copy, Debug, Default)]
struct CutBq {
    b0: f32,
    b1: f32,
    b2: f32,
    a1: f32,
    a2: f32,
    active: bool,
}

impl CutBq {
    fn design_1st(&mut self, fc: f32, hp: bool) {
        let w = TWO_PI * fc * (1.0 / 48000.0);
        let k = cab_sin(w) / (1.0 + cab_cos(w));
        let inv = 1.0 / (1.0 + k);
        self.b0 = if hp { inv } else { k * inv };
        self.b1 = if hp { -inv } else { k * inv };
        self.b2 = 0.0;
        self.a1 = (k - 1.0) * inv;
        self.a2 = 0.0;
        self.active = true;
    }

    fn design_2nd(&mut self, fc: f32, hp: bool, q: f32) {
        let w = TWO_PI * fc * (1.0 / 48000.0);
        let s = cab_sin(w);
        let c = cab_cos(w);
        let alpha = s / (2.0 * q);
        let inv = 1.0 / (1.0 + alpha);
        let k = if hp { 1.0 + c } else { 1.0 - c };
        self.b0 = 0.5 * k * inv;
        self.b1 = (if hp { -k } else { k }) * inv;
        self.b2 = self.b0;
        self.a1 = -2.0 * c * inv;
        self.a2 = (1.0 - alpha) * inv;
        self.active = true;
    }

    #[inline(always)]
    fn step(&self, z: &mut [f32; 2], x: f32) -> f32 {
        let y = self.b0 * x + z[0];
        z[0] = self.b1 * x - self.a1 * y + z[1];
        z[1] = self.b2 * x - self.a2 * y;
        y
    }
}

fn design_cut(sec: &mut [CutBq; 2], fc: f32, hp: bool, slope: u8, enable: bool) {
    sec[0].active = false;
    sec[1].active = false;
    if !enable {
        return;
    }
    match slope & 3 {
        1 => sec[0].design_1st(fc, hp),
        2 => {
            sec[0].design_2nd(fc, hp, 1.0);
            sec[1].design_1st(fc, hp);
        }
        3 => {
            sec[0].design_2nd(fc, hp, 0.541_196_1);
            sec[1].design_2nd(fc, hp, 1.306_563);
        }
        _ => sec[0].design_2nd(fc, hp, 0.707_106_8),
    }
}

/// What a block plays this step.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Source {
    Builtin(u8),
    Ir1,
    Dual,
}

/// One cab block (firmware `cab_engine_t` plus its share of the IR pool, owned).
///
/// IR units: 0 = IR 1 (what model 0 plays), 1 = IR 2 (blended in by the dual IR mix). On the pedal
/// CAB 1's IR 2 is CAB 2's IR; share the same `Arc<CabIr>` to get that.
pub struct Cab {
    t: &'static Tables,
    ir: [Option<Arc<CabIr>>; 2],

    /// Built-in cab loaded in `bi_*` (0 = none yet) and the mic setup it was synthesized with.
    bi_model: u8,
    bi_mic: CabMic,
    bi_re: Box<[Bins]>,
    bi_im: Box<[Bins]>,
    synth: Box<Synth>,

    /// Dual IR mix spectra and what they were built from (blend, phase, mute flags).
    mix_valid: bool,
    mix_key: (u8, u8, u8),
    mix_ir: Box<Ir>,
    mix_re: Box<[Bins]>,
    mix_im: Box<[Bins]>,

    /// Partitions of the input delay line in use (the pedal's layout: 22, 43 for a long IR).
    layout: usize,
    fdl_re: Box<[Bins]>,
    fdl_im: Box<[Bins]>,
    fdl_pos: usize,
    overlap: [f32; PART],
    align_buf: [f32; ALIGN_MAX],
    align_wr: u32,
    hp_bq: [CutBq; 2],
    lp_bq: [CutBq; 2],
    hp_z: [[f32; 2]; 2],
    lp_z: [[f32; 2]; 2],
    cut_p0: u8,
    cut_p1: u8,
    cut_slopes: u8,
    cut_valid: bool,
}

impl Default for Cab {
    fn default() -> Self {
        Self::new()
    }
}

impl Cab {
    /// Allocates everything the block will ever use, including a delay line for a
    /// [`CAB_MAX_IR_SAMPLES`] IR (~0.5 MB).
    pub fn new() -> Self {
        let zeros = |n: usize| vec![[0f32; BINS]; n].into_boxed_slice();
        Self {
            t: tables(),
            ir: [None, None],
            bi_model: 0,
            bi_mic: CabMic::CAB1_DEFAULT,
            bi_re: zeros(NUM_PARTS),
            bi_im: zeros(NUM_PARTS),
            synth: Box::new(Synth { ir: [0.0; CAB_IR_SAMPLES], m1: [0.0; CAB_IR_SAMPLES], m2: [0.0; CAB_IR_SAMPLES] }),
            mix_valid: false,
            mix_key: (0, 0, 0),
            mix_ir: Box::new([0.0; CAB_IR_SAMPLES]),
            mix_re: zeros(NUM_PARTS),
            mix_im: zeros(NUM_PARTS),
            layout: NUM_PARTS,
            fdl_re: zeros(MAX_PARTS),
            fdl_im: zeros(MAX_PARTS),
            fdl_pos: 0,
            overlap: [0.0; PART],
            align_buf: [0.0; ALIGN_MAX],
            align_wr: 0,
            hp_bq: [CutBq::default(); 2],
            lp_bq: [CutBq::default(); 2],
            hp_z: [[0.0; 2]; 2],
            lp_z: [[0.0; 2]; 2],
            cut_p0: 0,
            cut_p1: 0,
            cut_slopes: 0,
            cut_valid: false,
        }
    }

    /// Firmware `cab_ir_reset`: clears the input history, the overlap, the align delay and the cut
    /// filters. The loaded IRs and built-in cab stay.
    pub fn reset(&mut self) {
        self.fdl_re[..self.layout].fill([0.0; BINS]);
        self.fdl_im[..self.layout].fill([0.0; BINS]);
        self.overlap = [0.0; PART];
        self.align_buf = [0.0; ALIGN_MAX];
        self.align_wr = 0;
        self.fdl_pos = 0;
        self.hp_z = [[0.0; 2]; 2];
        self.lp_z = [[0.0; 2]; 2];
        self.cut_valid = false;
    }

    /// Sets IR unit `unit` (0 = IR 1, 1 = IR 2) and returns the previous one, which the caller
    /// drops off the audio thread. An invalid unit hands `ir` straight back. Real-time safe.
    ///
    /// Like the pedal, loading IR 1 with a different length class than the delay line holds
    /// (1024 ↔ 2048 or longer) clears the cab's history at once, even while a built-in cab plays.
    pub fn set_ir(&mut self, unit: usize, ir: Arc<CabIr>) -> Option<Arc<CabIr>> {
        if unit > 1 {
            return Some(ir);
        }
        if unit == 0 {
            self.set_layout(ir.partitions());
        }
        self.mix_valid = false;
        self.ir[unit].replace(ir)
    }

    /// Removes IR unit `unit` and returns it for the caller to drop off the audio thread.
    /// Model 0 with no IR 1 plays model 1, as on the pedal.
    pub fn clear_ir(&mut self, unit: usize) -> Option<Arc<CabIr>> {
        if unit > 1 {
            return None;
        }
        self.mix_valid = false;
        self.ir[unit].take()
    }

    pub fn ir(&self, unit: usize) -> Option<&Arc<CabIr>> {
        self.ir.get(unit).and_then(|x| x.as_ref())
    }

    /// The pedal's `set_layout`: a different partition count clears everything.
    fn set_layout(&mut self, parts: usize) {
        if parts != self.layout {
            self.layout = parts;
            self.reset();
        }
    }

    /// Processes one block (`cab_ir_process`). `b.sub` is the model (0 custom, 1..=16 built-in),
    /// `mic` the cab's mic setup, cached. A built-in model or mic change re-synthesizes the cab in
    /// this call, allocation-free (~65 µs, worst ~95 µs on a Ryzen 9 5900X); a dual-mix blend move
    /// rebuilds the mix (~7 µs). Steady state: ~1.2 µs (1024 / 2048 samples), ~21 µs (1 s IR).
    pub fn process(&mut self, l: &mut Buf, r: &mut Buf, b: &FxBlock, mic: &CabMic) {
        let mic = mic.sanitized();
        let want = if b.sub < CAB_NUM_MODELS { b.sub } else { 1 };
        let src = match (&self.ir[0], want) {
            (Some(ir1), 0) if !ir1.is_long() && mic.dual_ir_mix() && self.ir[1].is_some() => Source::Dual,
            (Some(_), 0) => Source::Ir1,
            (None, 0) => Source::Builtin(1),
            _ => Source::Builtin(want),
        };
        let parts = match (src, &self.ir[0]) {
            (Source::Ir1, Some(ir1)) => ir1.partitions(),
            _ => NUM_PARTS,
        };
        self.set_layout(parts);

        match src {
            Source::Builtin(m) => {
                let key = mic.synth_key();
                if self.bi_model != m || self.bi_mic != key {
                    synthesize(&mut self.synth, m, &key);
                    let ir = &self.synth.ir;
                    load_parts(self.t, CAB_IR_SAMPLES, &mut self.bi_re, &mut self.bi_im, |i| ir[i]);
                    self.bi_model = m;
                    self.bi_mic = key;
                }
            }
            Source::Dual => {
                let key = (mic.mic_blend, mic.mic2_phase, mic.flags & (CAB_FLAG_MIC1_MUTE | CAB_FLAG_MIC2_MUTE));
                if !self.mix_valid || self.mix_key != key {
                    if let (Some(a), Some(c)) = (&self.ir[0], &self.ir[1]) {
                        build_dual(self.t, a, c, &mic, &mut self.mix_ir, &mut self.mix_re, &mut self.mix_im);
                    }
                    self.mix_valid = true;
                    self.mix_key = key;
                }
            }
            Source::Ir1 => {}
        }

        let (h_re, h_im): (&[Bins], &[Bins]) = match (src, &self.ir[0]) {
            (Source::Ir1, Some(ir1)) => (&ir1.h_re, &ir1.h_im),
            (Source::Dual, _) => (&self.mix_re, &self.mix_im),
            _ => (&self.bi_re, &self.bi_im),
        };

        // Convolution: this block's spectrum into the delay line, sum over partitions
        let mut time = [0f32; FFT_N];
        for i in 0..PART {
            time[i] = 0.5 * (l[i] + r[i]);
        }
        let np = self.layout.min(h_re.len()).min(h_im.len());
        if np == 0 {
            return;
        }
        let pos = self.fdl_pos.min(np - 1);
        rfft128_fwd(self.t, &time, &mut self.fdl_re[pos], &mut self.fdl_im[pos]);

        let mut acc_re = [0f32; BINS];
        let mut acc_im = [0f32; BINS];
        let mut f_idx = pos;
        for p in 0..np {
            let xr = &self.fdl_re[f_idx];
            let xi = &self.fdl_im[f_idx];
            let hr = &h_re[p];
            let hi = &h_im[p];
            for k in 0..BINS {
                let (ar, ai) = (xr[k], xi[k]);
                let (br, bi) = (hr[k], hi[k]);
                acc_re[k] += ar * br - ai * bi;
                acc_im[k] += ar * bi + ai * br;
            }
            f_idx = if f_idx == 0 { np - 1 } else { f_idx - 1 };
        }
        self.fdl_pos = if pos + 1 >= np { 0 } else { pos + 1 };

        rfft128_inv(self.t, &acc_re, &acc_im, &mut time);

        let p_lvl = b.p[2] as f32 * (1.0 / 127.0);
        let p_dly = b.p[3] as f32 * (1.0 / 127.0);
        let gain = cab_pow2((p_lvl - 0.5) * 4.0);
        let dly_s = p_dly * 240.0;

        let slopes = (mic.flags >> CAB_FLAG_LO_SLOPE_SH) & 0x0F;
        if !self.cut_valid || self.cut_p0 != b.p[0] || self.cut_p1 != b.p[1] || self.cut_slopes != slopes {
            let fc_hp = 20.0 * cab_pow2(b.p[0] as f32 * (3.9069 / 127.0));
            let fc_lp = 2000.0 * cab_pow2(b.p[1] as f32 * (3.170 / 127.0));
            design_cut(&mut self.hp_bq, fc_hp, true, slopes & 3, b.p[0] > 1);
            design_cut(&mut self.lp_bq, fc_lp, false, (slopes >> 2) & 3, b.p[1] < 126);
            self.cut_p0 = b.p[0];
            self.cut_p1 = b.p[1];
            self.cut_slopes = slopes;
            self.cut_valid = true;
        }
        let (do_hp0, do_hp1) = (self.hp_bq[0].active, self.hp_bq[1].active);
        let (do_lp0, do_lp1) = (self.lp_bq[0].active, self.lp_bq[1].active);
        let do_dly = b.p[3] > 0;

        let mut wr = self.align_wr;
        let d_int = dly_s as u32;
        let d_frc = dly_s - d_int as f32;

        for i in 0..PART {
            let mut y = time[i] + self.overlap[i];
            self.overlap[i] = time[PART + i];

            if do_hp0 {
                y = self.hp_bq[0].step(&mut self.hp_z[0], y);
                if do_hp1 {
                    y = self.hp_bq[1].step(&mut self.hp_z[1], y);
                }
            }
            if do_lp0 {
                y = self.lp_bq[0].step(&mut self.lp_z[0], y);
                if do_lp1 {
                    y = self.lp_bq[1].step(&mut self.lp_z[1], y);
                }
            }
            y *= gain;

            self.align_buf[(wr & ALIGN_MASK) as usize] = y;
            if do_dly {
                let r0 = (wr.wrapping_sub(d_int) & ALIGN_MASK) as usize;
                let r1 = (wr.wrapping_sub(d_int).wrapping_sub(1) & ALIGN_MASK) as usize;
                y = self.align_buf[r0] * (1.0 - d_frc) + self.align_buf[r1] * d_frc;
            }
            wr = wr.wrapping_add(1);

            l[i] = y;
            r[i] = y;
        }
        self.align_wr = wr;
    }
}

/// IR 1 + IR 2 blended in the time domain over 1024 samples, then partitioned
/// (`cab_ir_load_dual_i16`; IR 2 longer than 1024 contributes its first 1024 samples, as on the pedal).
fn build_dual(t: &Tables, a: &CabIr, c: &CabIr, mic: &CabMic, ir: &mut Ir, re: &mut [Bins], im: &mut [Bins]) {
    let b_cc = mic.mic_blend & 0x7F;
    let b = if b_cc == 64 { 0.5 } else { b_cc as f32 * (1.0 / 127.0) };
    let mut w1 = if mic.flags & CAB_FLAG_MIC1_MUTE != 0 { 0.0 } else { 1.0 - b };
    let mut w2 = if mic.flags & CAB_FLAG_MIC2_MUTE != 0 { 0.0 } else { b };
    if mic.mic2_phase & 1 != 0 {
        w2 = -w2;
    }
    w1 *= a.scale;
    w2 *= c.scale;
    for (i, x) in ir.iter_mut().enumerate() {
        *x = a.raw(i) * w1 + c.raw(i) * w2;
    }
    load_parts(t, CAB_IR_SAMPLES, re, im, |i| ir[i]);
}

// ------------------------------------------------------------------------------------------------
// IR shaping (ToneX app `pod-midi::tonex::shape_ir` / `extract_wav_ir_full`, after resampling)

/// An IR cut by the length rule below with a 32-sample fade-out, RMS-normalized to 0.85 (custom IRs
/// then sit at the built-in cabs' level) and packed as int16 + peak scale.
#[derive(Clone, Debug, PartialEq)]
pub struct ShapedPcm {
    pub pcm: Vec<i16>,
    pub scale: f32,
}

/// A user IR shaped exactly as the ToneX app shapes it for the pedal.
#[derive(Clone, Debug, PartialEq)]
pub struct ShapedIr {
    /// Always: the 1024-sample version.
    pub short: ShapedPcm,
    /// The 2048-sample version, when cutting at 1024 would drop more than −35 dB of the energy.
    pub long: Option<ShapedPcm>,
}

impl ShapedIr {
    /// What the pedal plays on CAB 1: the long version when there is one.
    pub fn best(&self) -> &ShapedPcm {
        self.long.as_ref().unwrap_or(&self.short)
    }
}

/// An IR counts as long when cutting it at 1024 samples drops more than this much of its energy.
const LONG_IR_TAIL_DB: f32 = -35.0;

/// Shapes a 48 kHz IR (already resampled) exactly as the ToneX app does before uploading to the
/// pedal: trims leading silence, then builds the 1024-sample version and, for IRs that ring past
/// 1024 samples, the 2048-sample one. None when the IR is silent. Off the audio thread.
pub fn shape_ir(samples_48k: &[f32]) -> Option<ShapedIr> {
    let raw_peak = samples_48k.iter().fold(0.0f32, |m, &x| m.max(x.abs()));
    if raw_peak < 1e-7 {
        return None;
    }
    let thresh = raw_peak * 1e-4;
    let first_nz = samples_48k.iter().position(|&x| x.abs() >= thresh).unwrap_or(0);
    let start = if first_nz > 8 { first_nz - 4 } else { 0 };
    let src = &samples_48k[start.min(samples_48k.len())..];

    let short = shape_ir_len(src, CAB_IR_SAMPLES);
    let head: f32 = src.iter().take(CAB_IR_SAMPLES).map(|&x| x * x).sum();
    let tail: f32 = src.iter().skip(CAB_IR_SAMPLES).take(CAB_LONG_SAMPLES - CAB_IR_SAMPLES).map(|&x| x * x).sum();
    let is_long = tail > (head + tail) * 10f32.powf(LONG_IR_TAIL_DB / 10.0);
    let long = is_long.then(|| shape_ir_len(src, CAB_LONG_SAMPLES));
    Some(ShapedIr { short, long })
}

/// Cuts `src` to `n` samples with a 32-sample fade-out, RMS-normalizes to 0.85 and packs it as
/// int16 + peak scale (`pod-midi::tonex::shape_ir`). Any `n` up to [`CAB_MAX_IR_SAMPLES`] works,
/// for IRs longer than the pedal holds.
pub fn shape_ir_len(src: &[f32], n: usize) -> ShapedPcm {
    let mut ir: Vec<f32> = (0..n).map(|i| src.get(i).copied().unwrap_or(0.0)).collect();
    for i in n.saturating_sub(32)..n {
        ir[i] *= (n - 1 - i) as f32 / 31.0;
    }
    let energy: f32 = ir.iter().map(|&x| x * x).sum();
    if energy > 1e-12 {
        let norm = 0.85 / energy.sqrt();
        for x in &mut ir {
            *x *= norm;
        }
    }
    let peak = ir.iter().fold(0.0f32, |m, &x| m.max(x.abs())).max(1e-6);
    let inv_scale = 32767.0 / peak;
    let pcm = ir.iter().map(|&x| (x * inv_scale).round().clamp(-32767.0, 32767.0) as i16).collect();
    ShapedPcm { pcm, scale: peak / 32767.0 }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn decaying_noise(n: usize, seed: u32, tau: f32) -> Vec<f32> {
        let mut s = seed;
        (0..n)
            .map(|i| {
                s = s.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                let u = (s >> 8) as f32 * (2.0 / 16_777_216.0) - 1.0;
                u * (-(i as f32) / tau).exp()
            })
            .collect()
    }

    fn run(cab: &mut Cab, input: &[f32], b: &FxBlock, mic: &CabMic) -> Vec<f32> {
        let mut out = Vec::with_capacity(input.len());
        for c in input.as_chunks::<48>().0 {
            let mut l: Buf = *c;
            let mut r = l;
            cab.process(&mut l, &mut r, b, mic);
            assert_eq!(l, r);
            out.extend_from_slice(&l);
        }
        out
    }

    /// A user IR longer than the pedal holds goes through the same partitioned convolution.
    /// Against ideal (f64 direct) convolution it carries the firmware's own error floor: the FFT
    /// twiddles come from `cab_sin`'s 7th-order polynomial (error up to 1.6e-4), so the pedal's
    /// convolution sits about 64 dB below the signal, for 1024-sample IRs too.
    #[test]
    fn long_user_ir_matches_direct_convolution() {
        crate::math::enable_ftz();
        let h = decaying_noise(9000, 7, 2500.0);
        let x = decaying_noise(48 * 400, 99, 1e9);
        let mut cab = Cab::new();
        cab.set_ir(0, Arc::new(CabIr::from_f32(&h)));
        // Low Cut / High Cut off, 0 dB, no align delay
        let y = run(&mut cab, &x, &FxBlock::new(0, [0, 127, 64, 0]), &CabMic::default());
        let gain = cab_pow2((64.0 * (1.0f32 / 127.0) - 0.5) * 4.0) as f64;
        let mut worst = 0.0f64;
        let mut peak = 0.0f64;
        for n in 0..x.len() {
            let mut s = 0.0f64;
            for k in 0..h.len().min(n + 1) {
                s += h[k] as f64 * x[n - k] as f64;
            }
            s *= gain;
            peak = peak.max(s.abs());
            worst = worst.max((s - y[n] as f64).abs());
        }
        let db = 20.0 * (worst / peak).log10();
        assert!(db < -55.0, "worst {db:.1} dB re peak");
    }

    /// The long path reduces to the pedal's: a 2048-sample IR zero-padded to 6000 samples plays
    /// exactly what the 2048-sample (pedal long layout) IR plays.
    #[test]
    fn zero_padded_long_ir_is_bit_exact_with_pedal_long() {
        crate::math::enable_ftz();
        let h = decaying_noise(2048, 21, 500.0);
        let mut padded = h.clone();
        padded.resize(6000, 0.0);
        let x = decaying_noise(48 * 300, 5, 1e9);
        let b = FxBlock::new(0, [30, 100, 70, 9]);
        let mut a = Cab::new();
        a.set_ir(0, Arc::new(CabIr::from_f32(&h)));
        let mut c = Cab::new();
        c.set_ir(0, Arc::new(CabIr::from_f32(&padded)));
        assert_eq!(c.ir(0).unwrap().partitions(), 125);
        let ya = run(&mut a, &x, &b, &CabMic::default());
        let yc = run(&mut c, &x, &b, &CabMic::default());
        assert!(ya.iter().zip(&yc).all(|(p, q)| p == q));
    }

    #[test]
    fn set_ir_hands_back_the_old_one() {
        let mut cab = Cab::new();
        let a = Arc::new(CabIr::from_pcm(&[100; 1024], 1e-4).unwrap());
        let b = Arc::new(CabIr::from_pcm(&[200; 2048], 1e-4).unwrap());
        assert!(cab.set_ir(0, a.clone()).is_none());
        let old = cab.set_ir(0, b.clone()).unwrap();
        assert!(Arc::ptr_eq(&old, &a));
        assert!(Arc::ptr_eq(&cab.set_ir(5, a.clone()).unwrap(), &a));
        assert!(Arc::ptr_eq(&cab.clear_ir(0).unwrap(), &b));
        assert!(CabIr::from_pcm(&[1; 4], f32::NAN).is_none());
        assert_eq!(CabIr::from_f32(&vec![0.1; 100_000]).len(), CAB_MAX_IR_SAMPLES);
        assert_eq!(b.partitions(), 43);
        assert_eq!(a.partitions(), 22);
    }

    #[test]
    fn every_model_and_mic_is_finite() {
        crate::math::enable_ftz();
        let x = decaying_noise(48 * 50, 3, 1e9);
        for m in 0..=CAB_NUM_MODELS {
            for t in 0..8 {
                let mic = CabMic { mic1_type: t, mic2_type: (t + 3) % 9, ..CabMic::default() };
                let mut cab = Cab::new();
                let y = run(&mut cab, &x, &FxBlock::new(m, [36, 98, 64, 20]), &mic);
                assert!(y.iter().all(|v| v.is_finite()));
                assert!(y.iter().any(|&v| v != 0.0));
            }
        }
    }

    /// `pod-midi::tonex::shape_ir` + the shaping half of `extract_wav_ir_full`, copied verbatim
    /// (the reference `shape_ir` / `shape_ir_len` must match bit for bit).
    mod pod_midi_ref {
        pub const CAB_IR_SAMPLES: usize = 1024;
        pub const CAB_IR_LONG_SAMPLES: usize = 2048;
        const LONG_IR_TAIL_DB: f32 = -35.0;

        pub fn shape_ir(src: &[f32], n: usize) -> (Vec<i16>, f32) {
            let mut ir: Vec<f32> = (0..n).map(|i| src.get(i).copied().unwrap_or(0.0)).collect();
            for i in (n - 32)..n {
                ir[i] *= (n - 1 - i) as f32 / 31.0;
            }
            let energy: f32 = ir.iter().map(|&x| x * x).sum();
            if energy > 1e-12 {
                let norm = 0.85 / energy.sqrt();
                for x in &mut ir {
                    *x *= norm;
                }
            }
            let peak = ir.iter().fold(0.0f32, |m, &x| m.max(x.abs())).max(1e-6);
            let inv_scale = 32767.0 / peak;
            let pcm = ir.iter().map(|&x| (x * inv_scale).round().clamp(-32767.0, 32767.0) as i16).collect();
            (pcm, peak / 32767.0)
        }

        #[allow(clippy::type_complexity)]
        pub fn extract(resampled: &[f32]) -> Option<(Vec<i16>, f32, Option<(Vec<i16>, f32)>)> {
            let raw_peak = resampled.iter().fold(0.0f32, |m, &x| m.max(x.abs()));
            if raw_peak < 1e-7 {
                return None;
            }
            let thresh = raw_peak * 1e-4;
            let first_nz = resampled.iter().position(|&x| x.abs() >= thresh).unwrap_or(0);
            let start = if first_nz > 8 { first_nz - 4 } else { 0 };
            let src = &resampled[start.min(resampled.len())..];
            let (short_vec, short_scale) = shape_ir(src, CAB_IR_SAMPLES);
            let head: f32 = src.iter().take(CAB_IR_SAMPLES).map(|&x| x * x).sum();
            let tail: f32 = src.iter().skip(CAB_IR_SAMPLES).take(CAB_IR_LONG_SAMPLES - CAB_IR_SAMPLES).map(|&x| x * x).sum();
            let is_long = tail > (head + tail) * 10f32.powf(LONG_IR_TAIL_DB / 10.0);
            let long = is_long.then(|| shape_ir(src, CAB_IR_LONG_SAMPLES));
            Some((short_vec, short_scale, long))
        }
    }

    #[test]
    fn shape_ir_matches_pod_midi() {
        // leading silence, a close-mic IR (short), a roomy one (long), an IR shorter than 1024
        let mut close = vec![0.0f32; 37];
        close.extend(decaying_noise(4096, 11, 60.0));
        let mut room = vec![0.0f32; 5];
        room.extend(decaying_noise(4096, 12, 720.0));
        let tiny = decaying_noise(300, 13, 40.0);
        let mut longs = 0;
        for src in [&close, &room, &tiny] {
            let got = shape_ir(src).unwrap();
            let (pcm, scale, long) = pod_midi_ref::extract(src).unwrap();
            assert_eq!(got.short.pcm, pcm);
            assert_eq!(got.short.scale.to_bits(), scale.to_bits());
            assert_eq!(got.long.as_ref().map(|l| (&l.pcm, l.scale.to_bits())), long.as_ref().map(|l| (&l.0, l.1.to_bits())));
            longs += got.long.is_some() as usize;
        }
        assert_eq!(longs, 1, "only the roomy IR rings past 1024 samples");
        assert!(shape_ir(&[0.0; 500]).is_none());
    }

    /// Cost per 48-sample block, release build:
    /// `cargo test -p openrig-fx --release -- --ignored --nocapture bench_cab`.
    #[test]
    #[ignore]
    fn bench_cab() {
        crate::math::enable_ftz();
        let x = decaying_noise(48 * 64, 5, 1e9);
        let mic = CabMic::default();
        let time = |cab: &mut Cab, b: &FxBlock, n: usize| {
            let t0 = std::time::Instant::now();
            for k in 0..n {
                let c = &x[(k % 64) * 48..(k % 64 + 1) * 48];
                let mut l: Buf = c.try_into().unwrap();
                let mut r = l;
                cab.process(&mut l, &mut r, b, &mic);
                std::hint::black_box(&l);
            }
            t0.elapsed().as_secs_f64() * 1e6 / n as f64
        };
        let report = |what: &str, us: f64| println!("cab {what:<34} {us:8.2} us/block ({:.2} % of a 1 ms block)", us / 10.0);

        let blk = FxBlock::new(1, [36, 98, 64, 20]);
        let mut cab = Cab::new();
        time(&mut cab, &blk, 100);
        report("built-in (1024, 22 partitions)", time(&mut cab, &blk, 20_000));
        for (n, what) in [(1024usize, "user IR 1024 (22)"), (2048, "user IR 2048 (43)"), (CAB_MAX_IR_SAMPLES, "user IR 1 s (1000)")] {
            let mut cab = Cab::new();
            cab.set_ir(0, Arc::new(CabIr::from_f32(&decaying_noise(n, 9, n as f32 / 4.0))));
            let b = FxBlock::new(0, [36, 98, 64, 20]);
            time(&mut cab, &b, 100);
            report(what, time(&mut cab, &b, if n > 4096 { 2_000 } else { 20_000 }));
        }
        // rebuild spikes: a model change (built-in synthesis) and a blend move (dual IR mix)
        let mut cab = Cab::new();
        let mut worst = 0.0f64;
        let mut total = 0.0;
        for k in 0..400u32 {
            let b = FxBlock::new((k % 16) as u8 + 1, [36, 98, 64, 20]);
            let us = time(&mut cab, &b, 1);
            worst = worst.max(us);
            total += us;
        }
        report("model change, mean (synthesis)", total / 400.0);
        report("model change, worst", worst);
        let mut cab = Cab::new();
        cab.set_ir(0, Arc::new(CabIr::from_f32(&decaying_noise(1024, 1, 200.0))));
        cab.set_ir(1, Arc::new(CabIr::from_f32(&decaying_noise(1024, 2, 200.0))));
        let mut total = 0.0;
        for k in 0..400u32 {
            let m = CabMic { mic_blend: (k % 127) as u8, flags: CAB_FLAG_DUAL_IR_MIX, ..mic };
            let t0 = std::time::Instant::now();
            let mut l: Buf = x[..48].try_into().unwrap();
            let mut r = l;
            cab.process(&mut l, &mut r, &FxBlock::new(0, [36, 98, 64, 20]), &m);
            total += t0.elapsed().as_secs_f64() * 1e6;
        }
        report("dual IR blend move, mean", total / 400.0);
    }
}
