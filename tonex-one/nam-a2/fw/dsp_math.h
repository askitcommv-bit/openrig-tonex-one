#ifndef TONEX_DSP_MATH_H
#define TONEX_DSP_MATH_H

/* Small float helpers shared by the effect modules (no libm on the pedal). */

#include <stdint.h>

#include "dsp_block.h"

#if defined(__GNUC__)
#define DSP_ALWAYS_INLINE __attribute__((always_inline))
#else
#define DSP_ALWAYS_INLINE
#endif

static inline DSP_ALWAYS_INLINE float f_abs(float x) { return (x < 0.0f) ? -x : x; }

/* Pade [3/2] tanh: smooth across all x with exact +-1.0f at +-2.98f (zero float32 jump,
 * near-zero slope 1.1e-5, and strictly within [-1, 1] without 1-ULP overshoot above 2.983f). */
#if defined(__arm__)
__attribute__((section(".itcm")))
#endif
static inline float fast_tanh(float x) {
    if (x > 2.98f) return 1.0f;
    if (x < -2.98f) return -1.0f;
    float x2 = x * x;
    return x * (27.0f + x2) / (27.0f + 9.0f * x2);
}

/* 2^p, ~0.003 cent error over the whole range. */
static inline float fast_exp2(float p) {
    int ip = (int)p;
    if (p < (float)ip) ip--;
    float fp = p - (float)ip;
    float m = 1.0f + fp * (0.69314718f + fp * (0.24022651f + fp * (0.05550411f + fp * 0.00961813f)));
    int exp = ip + 127;
    if (exp < 1) return 0.0f;
    if (exp > 250) exp = 250;
    union { uint32_t u; float f; } scale = { (uint32_t)exp << 23 };
    return m * scale.f;
}

/* log2(x) for x > 0, ~1e-4 error (exponent bits + 5th-order mantissa polynomial).
 * x <= 0 or denormal returns about -127.
 * The polynomial gives ln(m) for m in [1, 2), so it is scaled by log2(e): without that, the result
 * jumped by 0.31 (1.85 dB as a level) at every power of two, which made a compressor's gain
 * flicker whenever a held note's level sat near one ("fireworks" crackle, found in v1.3.8 tests). */
static inline float fast_log2(float x) {
    union { float f; uint32_t u; } v = { x };
    float e = (float)((int)((v.u >> 23) & 0xFFu) - 127);
    v.u = (v.u & 0x007FFFFFu) | 0x3F800000u;
    float m = v.f;
    float ln_m = -1.7417939f + (2.8212026f + (-1.4699568f + (0.44717955f - 0.056570851f * m) * m) * m) * m;
    return e + 1.4426950f * ln_m;
}

static inline float db_to_lin_approx(float db) { return fast_exp2(db * 0.1660964f); } /* 10^(db/20) */
static inline float lin_to_db_approx(float x)  { return 6.0205999f * fast_log2(x); }  /* 20 log10 x */

/* One-pole smoothing coefficient for a time constant in ms at 48 kHz. */
static inline float coef_ms(float ms) { return 1.0f / (1.0f + ms * 48.0f); }

/* A gain one block further on its way to `tgt` (~2.6 ms, the pace of the preset volume), ending exactly
 * on it. The caller ramps the samples in between. */
static inline float dsp_gain_step(float g, float tgt) {
    const float d = tgt - g;
    if (f_abs(d) <= 1e-5f + 1e-4f * f_abs(tgt)) return tgt;
    return g + d * ((float)DSP_BLOCK_SIZE / ((float)DSP_BLOCK_SIZE + 125.0f));
}

#endif /* TONEX_DSP_MATH_H */
