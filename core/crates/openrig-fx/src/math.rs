#![allow(clippy::approx_constant, clippy::excessive_precision, clippy::manual_clamp)]
//! Float helpers shared by the effect families, ported one by one from the pedal firmware's
//! `dsp_math.h` and the inline helpers at the top of `fx.c`.
//!
//! Parity rule: every helper keeps the C operation order exactly (no `mul_add`, no reassociation),
//! so the Rust port and the C reference agree to the last bit on x86-64 (SSE, no FMA).

/// Samples per processing block (1 ms at 48 kHz), the pedal's block size.
pub const BLOCK: usize = 48;
/// The engine's fixed internal sample rate.
pub const SR: f32 = 48_000.0;

/// One block of one channel.
pub type Buf = [f32; BLOCK];

#[inline(always)]
pub fn f_abs(x: f32) -> f32 {
    if x < 0.0 {
        -x
    } else {
        x
    }
}

/// Pade tanh, exact at 0 and saturating to ±1 beyond ±2.5.
#[inline(always)]
pub fn fast_tanh(x: f32) -> f32 {
    if x > 2.5 {
        return 1.0;
    }
    if x < -2.5 {
        return -1.0;
    }
    let x2 = x * x;
    x * (27.0 + x2) / (27.0 + 9.0 * x2)
}

/// 2^p, ~0.003 cent error over the whole range.
#[inline(always)]
pub fn fast_exp2(p: f32) -> f32 {
    let mut ip = p as i32;
    if p < ip as f32 {
        ip -= 1;
    }
    let fp = p - ip as f32;
    let m = 1.0 + fp * (0.693_147_18 + fp * (0.240_226_51 + fp * (0.055_504_11 + fp * 0.009_618_13)));
    let mut exp = ip + 127;
    if exp < 1 {
        return 0.0;
    }
    if exp > 250 {
        exp = 250;
    }
    m * f32::from_bits((exp as u32) << 23)
}

/// log2(x) for x > 0, ~1e-4 error. x <= 0 or denormal returns about -127.
#[inline(always)]
pub fn fast_log2(x: f32) -> f32 {
    let u = x.to_bits();
    let e = (((u >> 23) & 0xFF) as i32 - 127) as f32;
    let m = f32::from_bits((u & 0x007F_FFFF) | 0x3F80_0000);
    let ln_m = -1.741_793_9
        + (2.821_202_6 + (-1.469_956_8 + (0.447_179_55 - 0.056_570_851 * m) * m) * m) * m;
    e + 1.442_695 * ln_m
}

/// 10^(db/20)
#[inline(always)]
pub fn db_to_lin_approx(db: f32) -> f32 {
    fast_exp2(db * 0.166_096_4)
}

/// 20 log10 x
#[inline(always)]
pub fn lin_to_db_approx(x: f32) -> f32 {
    6.020_6 * fast_log2(x)
}

/// One-pole smoothing coefficient for a time constant in ms at 48 kHz.
#[inline(always)]
pub fn coef_ms(ms: f32) -> f32 {
    1.0 / (1.0 + ms * 48.0)
}

/// One-pole low-pass coefficient for a corner in Hz at 48 kHz (`fx.c` `one_pole_alpha`).
#[inline(always)]
pub fn one_pole_alpha(hz: f32) -> f32 {
    let mut w = 6.283_185_3 * hz * (1.0 / 48_000.0);
    if w < 0.0005 {
        w = 0.0005;
    }
    if w > 1.8 {
        w = 1.8;
    }
    w / (1.0 + w)
}

/// float → Q15 with the pedal's ±0.999 ceiling and truncation toward zero.
#[inline(always)]
pub fn f_to_q15(mut x: f32) -> i16 {
    if x > 0.999 {
        x = 0.999;
    }
    if x < -0.999 {
        x = -0.999;
    }
    (x * 32_760.0) as i16
}

#[inline(always)]
pub fn q15_to_f(s: i16) -> f32 {
    s as f32 * (1.0 / 32_760.0)
}

/// Half-float delay / reverb storage (fw v1.3.46+): same ±0.999 ceiling as [`f_to_q15`].
pub type Fxs = half::f16;

#[inline(always)]
pub fn fxs_ld(s: Fxs) -> f32 {
    s.to_f32()
}

#[inline(always)]
pub fn fxs_st(mut x: f32) -> Fxs {
    if x > 0.999 {
        x = 0.999;
    }
    if x < -0.999 {
        x = -0.999;
    }
    half::f16::from_f32(x)
}

/// Parabolic sine approximation in [-1, +1] from a 32-bit phase.
#[inline(always)]
pub fn lfo_sin_approx(ph: u32) -> f32 {
    let s = ph as i32;
    let x = s as f32 * (1.0 / 2_147_483_648.0);
    4.0 * x * (1.0 - f_abs(x))
}

/// 4-point Catmull-Rom reader from a circular Q15 ring.
#[inline(always)]
pub fn read_q15_catmull(buf: &[i16], mask: u32, wr: u32, d: f32) -> f32 {
    let i = d as u32;
    let t = d - i as f32;
    let y0 = q15_to_f(buf[(wr.wrapping_sub(i).wrapping_add(1) & mask) as usize]);
    let y1 = q15_to_f(buf[(wr.wrapping_sub(i) & mask) as usize]);
    let y2 = q15_to_f(buf[(wr.wrapping_sub(i).wrapping_sub(1) & mask) as usize]);
    let y3 = q15_to_f(buf[(wr.wrapping_sub(i).wrapping_sub(2) & mask) as usize]);
    let a0 = -0.5 * y0 + 1.5 * y1 - 1.5 * y2 + 0.5 * y3;
    let a1 = y0 - 2.5 * y1 + 2.0 * y2 - 0.5 * y3;
    let a2 = -0.5 * y0 + 0.5 * y2;
    ((a0 * t + a1) * t + a2) * t + y1
}

/// Flush denormals to zero on this thread (the pedal runs with FTZ on). Call once on the audio
/// thread and in tests before processing.
pub fn enable_ftz() {
    #[cfg(target_arch = "x86_64")]
    unsafe {
        #[allow(deprecated)]
        {
            use std::arch::x86_64::{_mm_getcsr, _mm_setcsr};
            // FTZ (bit 15) + DAZ (bit 6)
            _mm_setcsr(_mm_getcsr() | 0x8040);
        }
    }
    #[cfg(target_arch = "aarch64")]
    unsafe {
        let mut fpcr: u64;
        core::arch::asm!("mrs {}, fpcr", out(reg) fpcr);
        fpcr |= 1 << 24; // FZ
        core::arch::asm!("msr fpcr, {}", in(reg) fpcr);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exp2_log2_roundtrip() {
        for i in -40..40 {
            let p = i as f32 * 0.37;
            let y = fast_exp2(p);
            assert!((fast_log2(y) - p).abs() < 2e-3, "p={p}");
        }
    }

    #[test]
    fn fxs_saturates_like_q15() {
        assert_eq!(fxs_ld(fxs_st(5.0)), half::f16::from_f32(0.999).to_f32());
        assert_eq!(f_to_q15(5.0), (0.999f32 * 32760.0) as i16);
    }
}
