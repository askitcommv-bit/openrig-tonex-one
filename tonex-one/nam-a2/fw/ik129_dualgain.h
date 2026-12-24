/* TONEX Pedal (ik129): merges the PCM1863's two copies of the guitar input.
 *
 * The codec sends the same signal twice: left = low gain (full headroom), right = high gain (lower
 * noise, clips on hard playing). hdr_adc.h already joins such a pair on the ToneX One, so it does the
 * work here too. The output stays on the low-gain scale: the level does not change, only the noise.
 *
 * The gain between the channels was measured on ONE Pedal (board without 0x2C): 10.95x, +20.8 dB, no
 * lag. Other board revisions may differ, so the gain is measured from the playing: half a second of
 * samples where the high-gain channel is well above its noise and not within 50 ms of clipping (the
 * DC blocker in front needs that to settle). Until then, or if the channels do not match, the output is the low-gain channel alone.
 *
 * No hardware access: host-tested by fw/tests/test_ik129_dualgain.c. */
#ifndef TONEX_IK129_DUALGAIN_H
#define TONEX_IK129_DUALGAIN_H

#include "hdr_adc.h"

#ifndef IK129_DG_CAL_SAMPLES
#define IK129_DG_CAL_SAMPLES 24000u  /* 0.5 s of usable samples at 48 kHz */
#endif
#define IK129_DG_CAL_MIN     0.10f   /* high-gain channel: usable from here up to HDR_ADC_LO */
#ifndef IK129_DG_CAL_HOLDOFF
#define IK129_DG_CAL_HOLDOFF 2400u   /* 50 ms pause after it was above HDR_ADC_HI */
#endif
#define IK129_PAD_PRE        3.981f  /* the input pad: 12 dB in both channels (PCM1863 PGA 0xE8) */
#define IK129_DG_GAIN_MIN    5.0f    /* +14 dB */
#define IK129_DG_GAIN_MAX    20.0f   /* +26 dB */
#define IK129_DG_CORR2_MIN   0.99f   /* squared correlation of the two channels */

typedef struct {
    hdr_adc_t hdr;
    float    gain, inv_gain;      /* 0 until measured; the pad is the same in both channels */
    float    s_ll, s_lh, s_hh;
    uint32_t cal_n, holdoff;
} ik129_dualgain_t;

static inline void ik129_dualgain_reset(ik129_dualgain_t *s) {
    hdr_adc_reset(&s->hdr);
    s->gain = s->inv_gain = 0.0f;
    s->s_ll = s->s_lh = s->s_hh = 0.0f;
    s->cal_n = s->holdoff = 0u;
}

#if defined(__GNUC__)
static __attribute__((noinline, unused)) void ik129_dualgain_calibrate(ik129_dualgain_t *s, float lo, float hi) {
#else
static inline void ik129_dualgain_calibrate(ik129_dualgain_t *s, float lo, float hi) {
#endif
    float ah = ((hi < 0.0f) ? -hi : hi) * s->hdr.pre_pad;
    if (ah > HDR_ADC_HI) { s->holdoff = IK129_DG_CAL_HOLDOFF; return; }
    if (s->holdoff) { s->holdoff--; return; }
    if (ah < IK129_DG_CAL_MIN || ah > HDR_ADC_LO) return;
    s->s_ll += lo * lo;
    s->s_lh += lo * hi;
    s->s_hh += hi * hi;
    if (++s->cal_n < IK129_DG_CAL_SAMPLES) return;

    /* least squares: hi = gain * lo */
    if (s->s_lh > 0.0f && s->s_lh * s->s_lh > IK129_DG_CORR2_MIN * s->s_ll * s->s_hh &&
        s->s_lh >= IK129_DG_GAIN_MIN * s->s_ll && s->s_lh <= IK129_DG_GAIN_MAX * s->s_ll) {
        s->gain = s->s_lh / s->s_ll;
        s->inv_gain = 1.0f / s->gain;
        s->hdr.env = HDR_ADC_ENV_CAP;  /* start on the low-gain side and fade over from there */
    }
    s->s_ll = s->s_lh = s->s_hh = 0.0f;
    s->cal_n = 0u;
}

/* One frame in (both -1..+1), the merged sample out with zero added delay, on the low-gain scale. */
#if defined(__GNUC__)
static inline __attribute__((always_inline)) float ik129_dualgain_step(ik129_dualgain_t *s, float lo, float hi) {
#else
static inline float ik129_dualgain_step(ik129_dualgain_t *s, float lo, float hi) {
#endif
    if (s->gain == 0.0f) {
        ik129_dualgain_calibrate(s, lo, hi);
        return lo;
    }
    if (s->holdoff > 0u) {
        /* Stay strictly on the low-gain channel during a PGA transition holdoff and
         * fade back smoothly afterward with zero crossover glitch. */
        s->hdr.env = HDR_ADC_ENV_CAP;
        s->holdoff--;
        return lo;
    }
    return hdr_adc_step_aligned(&s->hdr, hi, lo, s->gain, s->inv_gain, 1.0f);
}

#endif /* TONEX_IK129_DUALGAIN_H */
