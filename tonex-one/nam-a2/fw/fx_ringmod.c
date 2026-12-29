/* Ring modulator, see fx_ringmod.h. No libm, no allocation.
 * Contributed by @sleeping-curse (PR #159), hardened for COLD_TEXT, runtime
 * 12/48-sample audio mode, direct YIN pitch tracking (continuous phase, 10 ms
 * smoothing kept on Manual Frequency, live Ratio sweeps, Mix, and Level), and NaN recovery. */
#include "fx_ringmod.h"
#include "dsp_math.h"
#include "tuner.h"

#ifdef __arm__
COLD_TEXT __attribute__((flatten)) static float rm_exp2(float x) { return fast_exp2(x); }
#define fast_exp2 rm_exp2
#define db_to_lin_approx(db) rm_exp2((db) * 0.1660964f)
#endif

/* The engine always runs at 48 kHz: CODEC_OSR 2x / 4x only oversamples the converters, and the
 * codec decimates to 48 kHz before the chain (codec.c, codec_ik129.c). */
#define RM_INC_PER_HZ (4294967296.0f / 48000.0f)
#define RM_DC_R       0.998691f /* ~10 Hz high-pass at 48 kHz */

typedef struct {
    uint32_t phase;
    float    inc, mix, gain;          /* smoothed per sample */
    float    xl1, yl1, xr1, yr1;      /* DC blocker on the wet input */
    float    tracked_hz;              /* raw detected note before Ratio */
    uint16_t last_seq;
    uint8_t  primed;
    uint8_t  tracking_valid;
} ringmod_st_t;

static ringmod_st_t g_rm[FX_ASSIGNABLE_SLOTS];

/* Parabolic sine plus one correction pass: harmonics below -55 dB. */
static inline DSP_ALWAYS_INLINE float rm_sine(uint32_t ph) {
    float x = (float)(int32_t)ph * (1.0f / 2147483648.0f);
    float y = 4.0f * x * (1.0f - f_abs(x));
    return y + 0.225f * (y * f_abs(y) - y);
}

/* Rejects denormals, Inf, and NaN even under -ffast-math; clamps extreme levels instead of spiking to 0. */
static inline DSP_ALWAYS_INLINE float rm_flush(float v) {
    union { float f; uint32_t u; } bits = { .f = v };
    if ((bits.u & 0x7F800000u) == 0x7F800000u) return 0.0f;
    float a = f_abs(v);
    if (a < 1e-20f) return 0.0f;
    if (v > 16.0f) return 16.0f;
    if (v < -16.0f) return -16.0f;
    return v;
}

static inline float rm_ratio_from_ext(uint8_t raw) {
    uint8_t code = raw & 0x7Fu;
    if (code == 0u) return 0.5f;
    if (code < 64u) return 0.05f * fast_exp2((float)(code - 1u) * (3.321928f / 63.0f));
    return 0.5f * fast_exp2((float)(code - 64u) * (3.0f / 63.0f));
}

COLD_TEXT void ringmod_reset_slot(int sidx) {
    if (sidx < 0 || sidx >= FX_ASSIGNABLE_SLOTS) return;
    ringmod_st_t *s = &g_rm[sidx];
    const tuner_state_t *ts = tuner_state();
    s->phase = 0u;
    s->inc = 0.0f;
    s->mix = 0.0f;
    s->gain = 1.0f;
    s->xl1 = s->yl1 = s->xr1 = s->yr1 = 0.0f;
    s->tracked_hz = 0.0f;
    s->last_seq = ts ? ts->seq : 0u;
    s->primed = 0u;
    s->tracking_valid = 0u;
}

COLD_TEXT void ringmod_process(int sidx, float l[DSP_MAX_BLOCK_SIZE], float r[DSP_MAX_BLOCK_SIZE],
                               const fx_run_t *b, const uint8_t ext[4]) {
    if (sidx < 0 || sidx >= FX_ASSIGNABLE_SLOTS || !b) return;
    ringmod_st_t *s = &g_rm[sidx];

    /* Pitch tracking: ext[2] = 0 enables tracking by default. */
    uint8_t tracking = (ext == 0 || (ext[2] & 0x7Fu) == 0u);
    float ratio = ext ? rm_ratio_from_ext(ext[0]) : 0.5f;

    float manual_hz = 20.0f * fast_exp2(b->k[0] * (7.965784f / 127.0f));
    float t_hz = manual_hz;
    uint8_t new_pitch = 0u;

    if (tracking) {
        const tuner_state_t *ts = tuner_state();
        tuner_track();
        if (ts && ts->seq != s->last_seq) {
            s->last_seq = ts->seq;
            if (ts->freq_hz >= 38.0f && ts->freq_hz <= 1350.0f) {
                s->tracked_hz = ts->freq_hz;
                s->tracking_valid = 1u;
                new_pitch = 1u;
            }
        }
        if (s->tracking_valid) {
            float detected = s->tracked_hz * ratio;
            if (detected < 20.0f) detected = 20.0f;
            if (detected > 5000.0f) detected = 5000.0f;
            t_hz = detected;
        }
    } else {
        const tuner_state_t *ts = tuner_state();
        if (ts) s->last_seq = ts->seq;
        s->tracking_valid = 0u;
    }

    float t_inc = t_hz * RM_INC_PER_HZ;
    float t_mix = b->k[3] * (1.0f / 127.0f);
    float lv = b->k[2] - 64.0f; /* 64 steps below 0 dB, 63 above */
    float db = lv * (lv < 0.0f ? 12.0f / 64.0f : 12.0f / 63.0f);
    /* fast_exp2 is 0.006 dB short near +12 dB, near exact at -12 dB: boost through the reciprocal. */
    float t_gain = lv > 0.0f ? 1.0f / db_to_lin_approx(-db) : db_to_lin_approx(db);
    if (!s->primed) {
        s->inc = t_inc;
        s->mix = t_mix;
        s->gain = t_gain;
        s->primed = 1u;
    } else if (new_pitch) {
        /* Follow each accepted YIN estimate directly with continuous phase (no pitch glide),
         * while Manual Frequency, live Ratio sweeps, Mix, and Gain stay 10 ms smoothed. */
        s->inc = t_inc;
    }

    const float k = coef_ms(10.0f);
    uint32_t ph = s->phase;
    float inc = s->inc, mix = s->mix, gain = s->gain;
    float xl1 = s->xl1, yl1 = s->yl1, xr1 = s->xr1, yr1 = s->yr1;

    for (int i = 0; i < DSP_BLOCK_SIZE; i++) {
        inc  += k * (t_inc - inc);
        mix  += k * (t_mix - mix);
        gain += k * (t_gain - gain);
        float c = rm_sine(ph);
        ph += (uint32_t)inc;

        float xl = rm_flush(l[i]);
        float xr = rm_flush(r[i]);
        /* A fuzz can leave DC, which would come out as a constant carrier whistle. */
        yl1 = xl - xl1 + RM_DC_R * yl1; xl1 = xl;
        yr1 = xr - xr1 + RM_DC_R * yr1; xr1 = xr;
        l[i] = (xl + mix * (yl1 * c - xl)) * gain;
        r[i] = (xr + mix * (yr1 * c - xr)) * gain;
    }

    s->phase = ph;
    s->inc = inc;
    s->mix = mix;
    s->gain = gain;
    s->xl1 = rm_flush(xl1);
    s->xr1 = rm_flush(xr1);
    s->yl1 = rm_flush(yl1);
    s->yr1 = rm_flush(yr1);
}
