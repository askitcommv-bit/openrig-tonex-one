/* Clean-room MIT Spring Reverb tank DSP (v1.6, #76). */
#include "fx_spring.h"
#include "dsp_math.h"
#include <stddef.h>

extern void *memset(void *dst, int c, size_t n);

/* 6 dispersion allpass lengths (0.65 .. 1.40 ms @ 48 kHz; sum = 292 floats). */
#define SP_D0 31u
#define SP_D1 37u
#define SP_D2 43u
#define SP_D3 53u
#define SP_D4 61u
#define SP_D5 67u
#define SP_DISP_TOTAL (SP_D0 + SP_D1 + SP_D2 + SP_D3 + SP_D4 + SP_D5)

/* 3 inharmonic modulated spring delay line lengths (~29.0, 37.0, 46.9 ms @ 48 kHz). */
#define SP_MOD_PAD 32u
#define SP_L0 1391u
#define SP_L1 1777u
#define SP_L2 2251u
#define SP_MEM_TOTAL (SP_DISP_TOTAL + (SP_L0 + SP_MOD_PAD) + (SP_L1 + SP_MOD_PAD) + (SP_L2 + SP_MOD_PAD))

typedef char spring_mem_check[(SP_MEM_TOTAL <= SPRING_MEM_NEED) ? 1 : -1];

EXT_ITCM_RO static const uint16_t k_disp_len[SPRING_N_DISP] = {
    SP_D0, SP_D1, SP_D2, SP_D3, SP_D4, SP_D5
};
EXT_ITCM_RO static const uint16_t k_disp_off[SPRING_N_DISP] = {
    0u, SP_D0, SP_D0 + SP_D1, SP_D0 + SP_D1 + SP_D2,
    SP_D0 + SP_D1 + SP_D2 + SP_D3, SP_D0 + SP_D1 + SP_D2 + SP_D3 + SP_D4
};
EXT_ITCM_RO static const float k_disp_g[SPRING_N_DISP] = {
    0.62f, 0.65f, 0.68f, 0.70f, 0.72f, 0.66f
};

EXT_ITCM_RO static const uint16_t k_line_len[SPRING_N_LINES] = {
    SP_L0, SP_L1, SP_L2
};
EXT_ITCM_RO static const uint16_t k_line_cap[SPRING_N_LINES] = {
    SP_L0 + SP_MOD_PAD, SP_L1 + SP_MOD_PAD, SP_L2 + SP_MOD_PAD
};
EXT_ITCM_RO static const uint16_t k_line_off[SPRING_N_LINES] = {
    SP_DISP_TOTAL,
    SP_DISP_TOTAL + (SP_L0 + SP_MOD_PAD),
    SP_DISP_TOTAL + (SP_L0 + SP_MOD_PAD) + (SP_L1 + SP_MOD_PAD)
};
/* Slow, slightly detuned LFO increments (0.31, 0.43, 0.59 Hz @ 48 kHz -> phase * 89478.485). */
EXT_ITCM_RO static const uint32_t k_lfo_inc[SPRING_N_LINES] = {
    27738u, 38476u, 52792u
};

static inline float sp_clamp(float x) {
    if (x > 2.5f) return 2.5f;
    if (x < -2.5f) return -2.5f;
    return x;
}

static inline float sp_lfo_sin(uint32_t ph) {
    float x = (float)(int32_t)ph * (1.0f / 2147483648.0f);
    return 4.0f * x * (1.0f - ((x < 0.0f) ? -x : x));
}

COLD_TEXT void spring_reset(spring_state_t *s, float *mem) {
    if (!s) return;
    memset(s, 0, sizeof(*s));
    s->lfo_ph[1] = 0x55555555u;
    s->lfo_ph[2] = 0xAAAAAAAAu;
    if (mem) {
        memset(mem, 0, (size_t)SPRING_MEM_NEED * sizeof(float));
    }
}

/* Fixed 2.1 kHz metallic spring resonance (bandpass-ish biquad, Q=2.4 @ 48 kHz):
 *   w0 = 2*pi*2100/48000 = 0.274889, cos = 0.962455, sin = 0.271440, alpha = sin/(2*2.4) = 0.056550
 *   a0 = 1.056550, b0 = alpha/a0, b2 = -alpha/a0, a1 = -2*cos/a0, a2 = (1-alpha)/a0 */
#define SP_RES_B0   0.053523f
#define SP_RES_A1 (-1.821882f)
#define SP_RES_A2   0.892954f

EXT_ITCM void spring_block(spring_state_t *s, float *mem, const float in[DSP_BLOCK_SIZE],
                           float out_l[DSP_BLOCK_SIZE], float out_r[DSP_BLOCK_SIZE],
                           float decay_n, float tone_n, float dwell_n) {
    if (!s || !mem) return;
    if (decay_n < 0.0f) decay_n = 0.0f;
    if (decay_n > 1.0f) decay_n = 1.0f;
    if (tone_n < 0.0f) tone_n = 0.0f;
    if (tone_n > 1.0f) tone_n = 1.0f;
    if (dwell_n < 0.0f) dwell_n = 0.0f;
    if (dwell_n > 1.0f) dwell_n = 1.0f;

    /* Per-spring feedback bounded strictly below unity even at 100% Decay for full stability. */
    float fb = 0.42f + 0.44f * decay_n; /* 0.42 .. 0.86 */
    /* Metallic tank LP: tone_n = 0 bright (4.2 kHz), tone_n = 1 darker/warmer (1.6 kHz). */
    float lp_c = 0.42f - 0.24f * tone_n;
    /* ~180 Hz 1-pole HP keeps low-end mud out of the spring tank. */
    const float hp_a = 0.9767f;
    /* ~2.1 kHz spring-coil resonance scaled by dwell and tone. */
    float res_mix = (0.14f + 0.20f * dwell_n) * (1.0f - 0.45f * tone_n);
    /* Transducer drive (subtle asymmetric splash). */
    float drv = 1.0f + 0.75f * dwell_n;

    for (int i = 0; i < DSP_BLOCK_SIZE; i++) {
        /* Asymmetric soft-clip transducer drive for authentic pick splash. */
        float xd = in[i] * drv;
        float x = fast_tanh(xd + 0.14f * xd * xd * (xd >= 0.0f ? 1.0f : -0.5f));

        /* 6 cascaded short dispersion allpass filters (surf "drip"). */
        for (uint32_t k = 0; k < SPRING_N_DISP; k++) {
            float *buf = mem + k_disp_off[k];
            uint32_t idx = s->disp_idx[k];
            uint32_t len = k_disp_len[k];
            float g = k_disp_g[k];
            float d = buf[idx];
            float w = sp_clamp(x + g * d);
            buf[idx] = w;
            x = d - g * w;
            if (++idx >= len) idx = 0u;
            s->disp_idx[k] = (uint16_t)idx;
        }

        /* 3 modulated inharmonic spring delay lines with metallic bandpass voicing. */
        float y_s[SPRING_N_LINES];
        float y_out[SPRING_N_LINES];
        for (uint32_t k = 0; k < SPRING_N_LINES; k++) {
            float *buf = mem + k_line_off[k];
            uint32_t cap = k_line_cap[k];
            uint32_t idx = s->line_idx[k];
            uint32_t ph = s->lfo_ph[k] + k_lfo_inc[k];
            s->lfo_ph[k] = ph;

            float dly = (float)k_line_len[k] + 8.5f * sp_lfo_sin(ph);
            uint32_t di = (uint32_t)dly;
            float fr = dly - (float)di;
            uint32_t r0 = (idx >= di) ? (idx - di) : (idx + cap - di);
            uint32_t r1 = (r0 == 0u) ? (cap - 1u) : (r0 - 1u);
            float rd = buf[r0] * (1.0f - fr) + buf[r1] * fr;

            /* 1-pole HP (~180 Hz) */
            float hp = hp_a * (s->hp_y[k] + rd - s->hp_x[k]);
            s->hp_x[k] = rd;
            s->hp_y[k] = hp;

            /* 1-pole LP (~1.6 - 4.2 kHz) */
            float lp = s->lp[k] + lp_c * (hp - s->lp[k]);
            s->lp[k] = lp;

            /* 2.1 kHz spring-coil resonance (applied at stereo output only so open-loop gain stays <= 0.86) */
            float ry = SP_RES_B0 * lp + s->res_z1[k];
            s->res_z1[k] = -SP_RES_A1 * ry + s->res_z2[k];
            s->res_z2[k] = -SP_RES_B0 * lp - SP_RES_A2 * ry;

            y_s[k] = lp;
            y_out[k] = lp + res_mix * ry;
        }

        /* Cross-coupled feedback matrix (gentle orthonormal mixing keeps tail lush & bounded). */
        float sum = (y_s[0] + y_s[1] + y_s[2]) * 0.333333f;
        for (uint32_t k = 0; k < SPRING_N_LINES; k++) {
            float *buf = mem + k_line_off[k];
            uint32_t cap = k_line_cap[k];
            uint32_t idx = s->line_idx[k];
            float cross = 0.72f * y_s[k] + 0.28f * sum;
            buf[idx] = sp_clamp(x * 0.55f + cross * fb);
            if (++idx >= cap) idx = 0u;
            s->line_idx[k] = (uint16_t)idx;
        }

        /* Stereo spread from the 3 inharmonic springs, gain-matched to Hall/Plate/Room (~+14 dB). */
        out_l[i] = 2.90f * y_out[0] - 1.80f * y_out[1] + 2.40f * y_out[2];
        out_r[i] = 2.30f * y_out[0] + 2.70f * y_out[1] - 2.10f * y_out[2];
    }
}
