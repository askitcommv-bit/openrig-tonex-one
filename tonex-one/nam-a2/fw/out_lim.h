/* Zero-latency brickwall C1 soft-knee stereo output limiter (fw/dsp.c).
 *
 * Strictly bit-linear below 0.85 * lim_ceil (~-1.41 dB below ceiling), C1-smooth hyperbolic
 * knee up to lim_ceil, instant sample-0 attack so transients never overshoot into downstream
 * hard clipping, 4.0 ms peak hold to avoid low-frequency modulation ripple, and ~65 ms release.
 *
 * Pure inline C header (verified by fw/tests/test_out_lim.c). */
#ifndef TONEX_OUT_LIM_H
#define TONEX_OUT_LIM_H

#include <stdint.h>

#define OUT_LIM_KNEE_RATIO   0.85f
#define OUT_LIM_HOLD_SAMPLES 192u      /* 4.0 ms @ 48 kHz */
#define OUT_LIM_REL_COEF     0.00032f  /* ~65 ms smooth release @ 48 kHz */

#if defined(__arm__)
#define OUT_LIM_IN_EXT_ITCM 1
#define OUT_LIM_FN static __attribute__((section(".extitcm"), noinline, optimize("Os"), unused))
#else
#define OUT_LIM_IN_EXT_ITCM 0
#define OUT_LIM_FN static inline
#endif

static inline void out_lim_reset(float *lim_g, uint16_t *lim_hold) {
    *lim_g    = 1.0f;
    *lim_hold = 0u;
}

/* Computes gain for one stereo frame with peak magnitude `am = max(|L|, |R|) >= 0`.
 * Updates `*lim_g` and `*lim_hold` in place and returns the gain to apply to L and R. */
OUT_LIM_FN float out_lim_step(float am, float lim_ceil, float *lim_g, uint16_t *lim_hold) {
    const float knee_lo = lim_ceil * OUT_LIM_KNEE_RATIO;
    float g_tgt = 1.0f;
    if (am > knee_lo) {
        const float w = lim_ceil - knee_lo;
        if (w > 0.0f) {
            const float ex  = am - knee_lo;
            const float eff = knee_lo + w * (ex / (ex + w));
            g_tgt = eff / am;
        } else {
            g_tgt = 0.0f;
        }
    }
    float g = *lim_g;
    uint16_t hold = *lim_hold;
    if (g_tgt < g) {
        g    = g_tgt;
        hold = OUT_LIM_HOLD_SAMPLES;
    } else if (g_tgt < 1.0f && g_tgt <= g * 1.002f) {
        hold = OUT_LIM_HOLD_SAMPLES;
    } else if (hold > 0u) {
        hold--;
    } else {
        g += OUT_LIM_REL_COEF * (g_tgt - g);
        if (g_tgt - g < 1.5e-4f) g = g_tgt;
    }
    *lim_g    = g;
    *lim_hold = hold;
    return g;
}

#endif /* TONEX_OUT_LIM_H */
