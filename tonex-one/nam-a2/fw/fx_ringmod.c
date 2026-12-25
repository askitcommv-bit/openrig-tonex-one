/* Ring modulator, see fx_ringmod.h. No libm, no allocation. */
#include "fx_ringmod.h"
#include "dsp_math.h"
#include "tuner.h"

/* The engine always runs at 48 kHz: CODEC_OSR 2x / 4x only oversamples the converters, and the
 * codec decimates to 48 kHz before the chain (codec.c, codec_ik129.c). */
#define RM_INC_PER_HZ (4294967296.0f / 48000.0f)
#define RM_DC_R       0.998691f /* ~10 Hz high-pass at 48 kHz */

typedef struct {
    uint32_t phase;
    float inc, mix, gain;            /* smoothed */
    float xl1, yl1, xr1, yr1;        /* DC blocker on the wet input */
    uint8_t primed;
    uint16_t last_seq;
    uint32_t blocks_since_pitch;
    uint8_t tracking_valid;
} ringmod_st_t;

static ringmod_st_t g_rm[FX_ASSIGNABLE_SLOTS];

/* Parabolic sine plus one correction pass: harmonics below -55 dB. */
static inline DSP_ALWAYS_INLINE float rm_sine(uint32_t ph) {
    float x = (float)(int32_t)ph * (1.0f / 2147483648.0f);
    float y = 4.0f * x * (1.0f - f_abs(x));
    return y + 0.225f * (y * f_abs(y) - y);
}

static inline float rm_flush(float v) { return (f_abs(v) < 1e-20f || f_abs(v) > 16.0f) ? 0.0f : v; }

COLD_TEXT void ringmod_reset_slot(int sidx) {
    if (sidx < 0 || sidx >= FX_ASSIGNABLE_SLOTS) return;
    ringmod_st_t* s = &g_rm[sidx];
    s->phase = 0u;
    s->xl1 = s->yl1 = s->xr1 = s->yr1 = 0.0f;
    s->primed = 0u;
    s->last_seq = 0u;
    s->blocks_since_pitch = 0u;
    s->tracking_valid = 0u;
}

COLD_TEXT void ringmod_process(int sidx, float l[DSP_BLOCK_SIZE], float r[DSP_BLOCK_SIZE], const fx_block_t* b, const uint8_t ext[4]) {
    if (sidx < 0 || sidx >= FX_ASSIGNABLE_SLOTS || !b) return;
    ringmod_st_t *s = &g_rm[sidx];

    /* Pitch tracking: ext[2] = 0 enables tracking by default. */
    uint8_t tracking = (ext == 0 || ext[2] == 0u);
    float ratio = 0.5f;

    if (ext && ext[0] != 0u) {
        uint8_t code = ext[0] & 0x7Fu;
        if (code < 64u)
            ratio = 0.05f * fast_exp2((float)(code - 1u) * (3.321928f / 63.0f));
        else
            ratio = 0.5f * fast_exp2((float)(code - 64u) * (3.0f / 63.0f));
    }

    float manual_hz = 20.0f * fast_exp2((float)(b->p[0] & 0x7Fu) * (7.965784f / 127.0f));
    float t_hz = manual_hz;

    if (tracking) {
        const tuner_state_t* ts = tuner_state();
        tuner_track();
        if (ts && ts->seq != s->last_seq) {
            s->last_seq = ts->seq;
            if (ts->freq_hz >= 38.0f && ts->freq_hz <= 1350.0f) {
                float detected = ts->freq_hz * ratio;
                if (detected < 20.0f) detected = 20.0f;
                if (detected > 5000.0f) detected = 5000.0f;

                float glide_ms = (float)(ext ? ext[1] & 0x7Fu : 0u) * (500.0f / 127.0f);
                if (!s->tracking_valid || glide_ms <= 0.0f) {
                    s->inc = detected * RM_INC_PER_HZ;
                }
                else {
                    float elapsed_ms = (float)s->blocks_since_pitch;
                    float alpha = 1.0f - fast_exp2(-1.442695f * elapsed_ms / glide_ms);
                    s->inc += alpha * (detected * RM_INC_PER_HZ - s->inc);
                }
                s->tracking_valid = 1u;
                s->blocks_since_pitch = 0u;
            }
        }
        else if (s->blocks_since_pitch < 1000000u) {
            s->blocks_since_pitch++;
        }

        if (s->tracking_valid)
            t_hz = s->inc / RM_INC_PER_HZ;
    }
    else {
        s->tracking_valid = 0u;
        s->blocks_since_pitch = 0u;
    }

    float t_inc = t_hz * RM_INC_PER_HZ;
    float t_mix = (float)(b->p[1] & 0x7Fu) * (1.0f / 127.0f);
    int lv = (int)(b->p[2] & 0x7Fu) - 64; /* 64 steps below 0 dB, 63 above */
    float db = (float)lv * (lv < 0 ? 12.0f / 64.0f : 12.0f / 63.0f);
    /* fast_exp2 is 0.006 dB short near +12 dB, near exact at -12 dB: boost through the reciprocal. */
    float t_gain = lv > 0 ? 1.0f / db_to_lin_approx(-db) : db_to_lin_approx(db);
    if (!s->primed) {
        s->inc = t_inc; s->mix = t_mix; s->gain = t_gain; s->primed = 1u;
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

        float xl = l[i], xr = r[i];
        /* A fuzz can leave DC, which would come out as a constant carrier whistle. */
        yl1 = xl - xl1 + RM_DC_R * yl1; xl1 = xl;
        yr1 = xr - xr1 + RM_DC_R * yr1; xr1 = xr;
        l[i] = (xl + mix * (yl1 * c - xl)) * gain;
        r[i] = (xr + mix * (yr1 * c - xr)) * gain;
    }

    s->phase = ph;
    s->inc = inc; s->mix = mix; s->gain = gain;
    s->xl1 = xl1; s->xr1 = xr1;
    s->yl1 = rm_flush(yl1); s->yr1 = rm_flush(yr1);
}
