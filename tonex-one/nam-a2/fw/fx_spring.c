/* Clean-room MIT Spring Reverb tank DSP (v1.4.8, #76). */
#include "fx_spring.h"
#include "dsp_math.h"
#include <stddef.h>

extern void *memset(void *dst, int c, size_t n);

/* Chain A (input chirp): 28 stages x M=8 = 224 floats (f_c = 3.00 kHz @ 48 kHz). */
#define SP_DISP_A_OFF   0u
#define SP_DISP_A_TOTAL (SPRING_DISP_A_N * SPRING_DISP_A_M)

/* Chain B (in-loop tank dispersion): 20 stages x M=7 = 140 floats (f_c = 3.43 kHz @ 48 kHz). */
#define SP_DISP_B_OFF   SP_DISP_A_TOTAL
#define SP_DISP_B_TOTAL (SPRING_DISP_B_N * SPRING_DISP_B_M)

#define SP_DISP_TOTAL   (SP_DISP_A_TOTAL + SP_DISP_B_TOTAL)

/* 3 longer inharmonic Accutronics-style prime spring lines (~35.4, 44.0, 54.0 ms @ 48 kHz). */
#define SP_MOD_PAD 32u
#define SP_L0 1699u
#define SP_L1 2111u
#define SP_L2 2593u
#define SP_MEM_TOTAL (SP_DISP_TOTAL + (SP_L0 + SP_MOD_PAD) + (SP_L1 + SP_MOD_PAD) + (SP_L2 + SP_MOD_PAD))

typedef char spring_mem_check[(SP_MEM_TOTAL <= SPRING_MEM_NEED) ? 1 : -1];
typedef char spring_plate_fit_check[(SPRING_MEM_NEED <= 6900u) ? 1 : -1];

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
/* Slow, slightly detuned LFO increments (0.29, 0.41, 0.57 Hz @ 48 kHz -> phase * 89478.485). */
EXT_ITCM_RO static const uint32_t k_lfo_inc[SPRING_N_LINES] = {
    25949u, 36686u, 51003u
};

static inline float sp_clamp(float x) {
    if (x > 2.5f) return 2.5f;
    if (x < -2.5f) return -2.5f;
    return x;
}

static inline float sp_soft_limit(float x) {
    float ax = (x < 0.0f) ? -x : x;
    if (ax <= 1.2f) return x;
    float y = 1.2f + 1.3f * fast_tanh((ax - 1.2f) * (1.0f / 1.3f));
    if (y > 2.49999f) y = 2.49999f;
    return (x < 0.0f) ? -y : y;
}

static inline float sp_lfo_sin(uint32_t ph) {
    float x = (float)(int32_t)ph * (1.0f / 2147483648.0f);
    return 4.0f * x * (1.0f - ((x < 0.0f) ? -x : x));
}

/* Surf-drip stretched dispersive allpass chain:
 *   H(z) = (a + z^-M) / (1 + a z^-M), a > 0
 * Stride-1 column layout: mem + idx * stages. */
static inline float sp_disp_chain(float *base, uint32_t stages, uint32_t idx, float x, float a) {
    float *col = base + idx * stages;
    for (uint32_t k = 0; k < stages; k++) {
        float d = col[k];
        float w = x - a * d;
        col[k] = w;
        x = a * w + d;
    }
    return x;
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

/* Fixed 2.1 kHz metallic spring resonance (bandpass biquad, Q=2.4 @ 48 kHz). */
#define SP_RES_B0   0.053523f
#define SP_RES_A1 (-1.821882f)
#define SP_RES_A2   0.892954f

/* Feed-forward metallic 2.4 kHz bandpass resonator (RBJ BPF, Q=2.0 @ 48 kHz, unity peak gain). */
#define SP_DRIP_B0   0.0717140347f
#define SP_DRIP_A1 (-1.7657048325f)
#define SP_DRIP_A2   0.8565719305f

EXT_ITCM void spring_block(spring_state_t *s, float *mem, const float in[DSP_MAX_BLOCK_SIZE],
                           float out_l[DSP_MAX_BLOCK_SIZE], float out_r[DSP_MAX_BLOCK_SIZE],
                           float decay_n, float tone_n, float dwell_n,
                           uint8_t mod_cc, uint8_t drip_cc) {
    if (!s || !mem) return;
    if (decay_n < 0.0f) decay_n = 0.0f;
    if (decay_n > 1.0f) decay_n = 1.0f;
    if (tone_n < 0.0f) tone_n = 0.0f;
    if (tone_n > 1.0f) tone_n = 1.0f;
    if (dwell_n < 0.0f) dwell_n = 0.0f;
    if (dwell_n > 1.0f) dwell_n = 1.0f;

    /* Drip normalized target: 0 = default 75%, 1..127 = 0.0..1.0. */
    float drip_tgt = (drip_cc == 0u) ? 0.75f : ((float)((drip_cc & 0x7Fu) - 1u) * (1.0f / 126.0f));
    if (drip_tgt < 0.0f) drip_tgt = 0.0f;
    if (drip_tgt > 1.0f) drip_tgt = 1.0f;
    if (!s->drip_init) {
        s->mod_slew = -1.0f;
        s->drip_slew = drip_tgt;
        s->drip_init = 1u;
    }
    float drip_s = s->drip_slew;

    /* Smooth long-decay feedback curve: 0.60 (0.0) -> ~0.836 (0.5) -> 0.968 (1.0), strictly < 0.97. */
    float curved = 0.43f * decay_n + 0.57f * (2.0f * decay_n - decay_n * decay_n);
    float fb = 0.60f + 0.368f * curved;
    if (fb > 0.968f) fb = 0.968f;

    /* Modulation excursion: 0 = default 8.5 smp, 1..127 = 0.0..18.7 smp (< SP_MOD_PAD = 32). */
    float mod_exc = (mod_cc == 0u) ? 8.5f : (((float)((mod_cc & 0x7Fu) - 1u) * (1.0f / 126.0f)) * 18.7f);
    if (mod_exc > 28.0f) mod_exc = 28.0f;
    float mod_s = (s->mod_slew < 0.0f) ? mod_exc : s->mod_slew;

    /* Tank LP: tone_n = 0 bright (lp_c = 0.78), tone_n = 1 warmer (lp_c = 0.32). */
    float lp_c = 0.78f - 0.46f * tone_n;
    /* Gentle ~120 Hz 1-pole HP keeps sub mud out of the long tank. */
    const float hp_a = 0.9844f;
    /* Transducer drive (subtle asymmetric splash). */
    float drv = 1.0f + 0.65f * dwell_n;
    const float tone_res = 1.0f - 0.45f * tone_n;
    const float splash_dt = (0.65f + 0.45f * dwell_n) * (1.0f - 0.30f * tone_n);

    float prev_drip = -1.0f;
    float a_in = 0.0f, a_loop = 0.0f, res_mix = 0.0f, splash_g = 0.0f;

    float *disp_a = mem + SP_DISP_A_OFF;
    float *disp_b = mem + SP_DISP_B_OFF;
    uint32_t idx_a = s->disp_a_idx;
    uint32_t idx_b = s->disp_b_idx;
    float sp_hx = s->splash_hp_x;
    float sp_hy = s->splash_hp_y;
    float env_f = s->env_fast;
    float env_s = s->env_slow;
    float sp_bp_z1 = s->sp_bp_z1;
    float sp_bp_z2 = s->sp_bp_z2;

    for (int i = 0; i < DSP_BLOCK_SIZE; i++) {
        /* Per-sample ~5 ms Drip slew to avoid clicks when sweeping drip_cc. */
        mod_s += 0.0007f * (mod_exc - mod_s); /* 30 ms: the springs' length, so a step is a click */
        float dd = drip_tgt - drip_s;
        if (dd < 1e-5f && dd > -1e-5f) drip_s = drip_tgt;
        else drip_s += 0.00416f * dd;
        if (drip_s != prev_drip) {
            prev_drip = drip_s;
            float d2 = drip_s * drip_s;
            float hi = (drip_s > 0.5f) ? ((drip_s - 0.5f) * 2.0f) : 0.0f;
            float hi2 = hi * hi;
            /* Convex curve: 0..50% stays vintage/classic, 50..100% climbs to extreme 6G15 chirp. */
            float dc_a = 0.40f * drip_s + 0.60f * d2;
            a_in = 0.15f + 0.76f * dc_a;
            if (a_in > 0.91f) a_in = 0.91f;
            float dc_l = 0.35f * drip_s + 0.65f * d2;
            a_loop = 0.10f + 0.75f * dc_l;
            if (a_loop > 0.85f) a_loop = 0.85f;
            res_mix = (0.06f + 0.28f * drip_s + 0.16f * hi2 + 0.16f * dwell_n) * tone_res;
            splash_g = (0.03f + 0.90f * d2 + 1.05f * hi2) * splash_dt;
        }

        /* Pick-attack transient accent (fast ~0.35ms atk / ~19ms rel vs slow ~42ms baseline). */
        float hi_s = (drip_s > 0.5f) ? ((drip_s - 0.5f) * 2.0f) : 0.0f;
        float hi2_s = hi_s * hi_s;
        float ain = (in[i] < 0.0f) ? -in[i] : in[i];
        env_f += ((ain > env_f) ? 0.058f : 0.00110f) * (ain - env_f);
        env_s += 0.000496f * (ain - env_s);
        float tr = (env_f - env_s) * 6.0f;
        if (tr < 0.0f) tr = 0.0f;
        if (tr > 1.0f) tr = 1.0f;
        float drv_eff = drv * (1.0f + drip_s * (0.15f + (2.8f + 2.6f * hi2_s) * tr));

        /* Asymmetric soft-clip transducer drive for pick splash. */
        float xd = in[i] * drv_eff;
        float x_drv = fast_tanh(xd + 0.12f * xd * xd * (xd >= 0.0f ? 1.0f : -0.5f));

        /* Chain A: 28-stage stretched dispersive allpass chirp (M = 8, f_c = 3.00 kHz). */
        float x_disp = sp_disp_chain(disp_a, SPRING_DISP_A_N, idx_a, x_drv, a_in);
        idx_a = (idx_a + 1u) & (SPRING_DISP_A_M - 1u);

        /* Mild HP + feed-forward metallic 2.4 kHz BPF resonator on direct splash tap. */
        float sp_hp = 0.96f * (sp_hy + x_disp - sp_hx);
        sp_hx = x_disp;
        sp_hy = sp_hp;
        float sp_bp = SP_DRIP_B0 * sp_hp + sp_bp_z1;
        sp_bp_z1 = -SP_DRIP_A1 * sp_bp + sp_bp_z2;
        sp_bp_z2 = -SP_DRIP_B0 * sp_hp - SP_DRIP_A2 * sp_bp;
        float tr_boost = 0.35f + (1.85f + 1.95f * hi2_s) * tr;
        float splash = sp_soft_limit((sp_hp * 0.42f + sp_bp * (1.45f + 0.85f * hi2_s)) * splash_g * tr_boost);
        float splash_tank = splash * (0.28f * hi2_s * tr);

        /* 3 modulated inharmonic long-tank spring delay lines. */
        float y_s[SPRING_N_LINES];
        float y_out[SPRING_N_LINES];
        for (uint32_t k = 0; k < SPRING_N_LINES; k++) {
            float *buf = mem + k_line_off[k];
            uint32_t cap = k_line_cap[k];
            uint32_t idx = s->line_idx[k];
            uint32_t ph = s->lfo_ph[k] + k_lfo_inc[k];
            s->lfo_ph[k] = ph;

            float dly = (float)k_line_len[k] + mod_s * sp_lfo_sin(ph);
            uint32_t di = (uint32_t)dly;
            float fr = dly - (float)di;
            uint32_t r0 = (idx >= di) ? (idx - di) : (idx + cap - di);
            uint32_t r1 = (r0 == 0u) ? (cap - 1u) : (r0 - 1u);
            float rd = buf[r0] * (1.0f - fr) + buf[r1] * fr;

            /* 1-pole HP (~120 Hz) */
            float hp = hp_a * (s->hp_y[k] + rd - s->hp_x[k]);
            s->hp_x[k] = rd;
            s->hp_y[k] = hp;

            /* 1-pole LP */
            float lp = s->lp[k] + lp_c * (hp - s->lp[k]);
            s->lp[k] = lp;

            /* 2.1 kHz spring-coil resonance (output only so open-loop gain stays bounded). */
            float ry = SP_RES_B0 * lp + s->res_z1[k];
            s->res_z1[k] = -SP_RES_A1 * ry + s->res_z2[k];
            s->res_z2[k] = -SP_RES_B0 * lp - SP_RES_A2 * ry;

            y_s[k] = lp;
            y_out[k] = lp + res_mix * ry;
        }

        /* Chain B: 16-stage in-loop stretched dispersion on cross-coupled sum (escalating drip). */
        float sum = (y_s[0] + y_s[1] + y_s[2]) * 0.333333f;
        float sum_disp = sp_disp_chain(disp_b, SPRING_DISP_B_N, idx_b, sum, a_loop);
        if (++idx_b >= SPRING_DISP_B_M) idx_b = 0u;

        /* Paraunitary (lossless) feedback matrix decomposing y = v_sym + v_orth:
         *   cross_k = D(z) * sum - (y_k - sum) = sum_disp + sum - y_k
         * Eigenvalues are D(z) (|D(z)|=1) on the symmetric mode and -1 on orthogonal modes,
         * so energy is preserved identically at every frequency while Chain B escalates drip. */
        for (uint32_t k = 0; k < SPRING_N_LINES; k++) {
            float *buf = mem + k_line_off[k];
            uint32_t cap = k_line_cap[k];
            uint32_t idx = s->line_idx[k];
            float cross = sum_disp + sum - y_s[k];
            buf[idx] = sp_soft_limit(x_disp * 0.42f + splash_tank + cross * fb);
            if (++idx >= cap) idx = 0u;
            s->line_idx[k] = (uint16_t)idx;
        }

        /* Stereo spread + direct surf splash tap, gain-matched to Hall/Plate/Room. */
        float raw_l = 1.95f * y_out[0] - 1.25f * y_out[1] + 1.65f * y_out[2] + splash * 1.10f;
        float raw_r = 1.55f * y_out[0] + 1.85f * y_out[1] - 1.40f * y_out[2] + splash * 0.92f;
        out_l[i] = sp_soft_limit(raw_l);
        out_r[i] = sp_soft_limit(raw_r);
    }

    s->disp_a_idx = (uint8_t)idx_a;
    s->disp_b_idx = (uint8_t)idx_b;
    s->splash_hp_x = sp_hx;
    s->splash_hp_y = sp_hy;
    s->env_fast = env_f;
    s->env_slow = env_s;
    s->sp_bp_z1 = sp_bp_z1;
    s->sp_bp_z2 = sp_bp_z2;
    s->drip_slew = drip_s;
    s->mod_slew = mod_s;
}
