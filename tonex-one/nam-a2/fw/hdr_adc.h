/* Dual-ADC HDR input stitcher for ToneX One (fw v1.3.56).
 *
 * The ToneX One's AK4619VN digitizes the single 1/4" guitar input through two parallel analog
 * paths:
 *   - ADC1L (high-gain, low-noise): +21.54 dB (11.944x) hotter than ADC1R, delivering ~123 dB
 *     dynamic range on quiet passages and sustain tails, but hard-clipping above ~0.95 FS on
 *     hot humbuckers.
 *   - ADC1R (low-gain, high-headroom): full ~+12 dBu instrument headroom matching standard
 *     DAW / HX Stomp / NAM input calibration, with ~18 dB higher quantization/analog noise floor.
 *
 * Empirically measured on live ToneX One hardware (simultaneous 24-bit raw ADC1L / ADC1R capture):
 *   - Polarity: +1 (in-phase)
 *   - Gain ratio G = ADC1L / ADC1R: 11.944 (+21.543 dB, flat to +/-0.01 dB across 70 Hz..3 kHz)
 *   - TDM128 RX alignment: SAI1 delivers ADC1L exactly 1 sample behind ADC1R (0.999 samples @
 *     1.5..3 kHz), so delaying ADC1R by 1 sample aligns both paths to < 0.01 samples (+14 dB tighter
 *     phase match on high-frequency transients).
 *   - Linearity: ADC1L stays linear within +/-0.05 dB up to 0.95 FS, clipping cleanly above 0.95.
 *
 * Prior to v1.3.56, dsp.c averaged 0.5 * (hw_l + hw_r), injecting ~+16.2 dB of unintended gain
 * and passing ADC1L's hard-clipped peaks straight into the rig even with zero blocks active.
 *
 * This module stitches both channels seamlessly onto the true ADC1R (0 dB reference) scale:
 *   - Below HDR_ADC_LO (0.40): 100% normalized ADC1L (ultra-low noise floor, full sustain).
 *   - Above HDR_ADC_HI (0.75): 100% 1-sample-aligned ADC1R (full analog headroom, zero clipping).
 *   - Between 0.40 and 0.75 (well inside ADC1L's linear region): C1 smoothstep crossfade driven
 *     by a zero-attack, ~42 ms-release peak envelope of max(|L|, G * |R|), clamped to
 *     HDR_ADC_ENV_CAP so loud transients switch on sample 0, avoid zero-crossing chatter, and let
 *     the 10 ms input DC blocker settle before blending back into ADC1L on note decay.
 *
 * Pure inline C header (zero OCRAM bloat, verified by fw/tests/test_hdr_adc.c). */
#ifndef TONEX_HDR_ADC_H
#define TONEX_HDR_ADC_H

#include <stdint.h>

/* Measured hardware analog ratio G = ADC1L / ADC1R and relative polarity (+1.0f or -1.0f).
 * Both ADC1L and ADC1R share the AK4619VN Reg 0x04 gain step, so G is invariant across all
 * Input Trim analog preamp steps (-6..+9 dB). */
#ifndef HDR_ADC_GAIN
#define HDR_ADC_GAIN     11.944f        /* +21.543 dB measured on live ToneX One */
#endif
#ifndef HDR_ADC_POLARITY
#define HDR_ADC_POLARITY 1.0f           /* +1.0f in-phase */
#endif

#define HDR_ADC_INV_GAIN (1.0f / HDR_ADC_GAIN)
#define HDR_ADC_LO       0.40f          /* 100% normalized ADC1L below this peak level */
#define HDR_ADC_HI       0.75f          /* 100% aligned ADC1R above this peak level (well below 0.95 clip) */
#define HDR_ADC_ENV_CAP  1.50f          /* caps release hold to ~29 ms after a full-scale transient */
#define HDR_ADC_RELEASE  0.9995f        /* exp(-1/(0.042*48000)) -> ~42 ms time constant */

typedef struct {
    float env;
    float r_prev; /* 1-sample delay aligns ADC1R with ADC1L from SAI1 TDM128 RX */
} hdr_adc_t;

static inline void hdr_adc_reset(hdr_adc_t *s) {
    s->env = 0.0f;
    s->r_prev = 0.0f;
}

static inline float hdr_adc_step_cfg(hdr_adc_t *s, float l, float r_in,
                                     float gain, float inv_gain, float polarity) {
    float r = s->r_prev;
    s->r_prev = r_in;

    float al = (l < 0.0f) ? -l : l;
    float ar = (r < 0.0f) ? -r : r;
    float ar_scaled = ar * gain;
    float m = (al > ar_scaled) ? al : ar_scaled;

    float env = s->env * HDR_ADC_RELEASE;
    if (m > env) env = m;
    if (env > HDR_ADC_ENV_CAP) env = HDR_ADC_ENV_CAP;
    else if (env < 1e-7f) env = 0.0f;
    s->env = env;

    float l_norm = (polarity * l) * inv_gain;
    if (env <= HDR_ADC_LO) return l_norm;
    if (env >= HDR_ADC_HI) return r;

    float t = (env - HDR_ADC_LO) * (1.0f / (HDR_ADC_HI - HDR_ADC_LO));
    float w = t * t * (3.0f - 2.0f * t);
    return l_norm + w * (r - l_norm);
}

static inline float hdr_adc_step(hdr_adc_t *s, float l, float r_in) {
    return hdr_adc_step_cfg(s, l, r_in, HDR_ADC_GAIN, HDR_ADC_INV_GAIN, HDR_ADC_POLARITY);
}

#endif /* TONEX_HDR_ADC_H */
