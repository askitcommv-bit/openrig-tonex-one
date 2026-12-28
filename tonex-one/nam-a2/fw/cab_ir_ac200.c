/* 200.0 ms (9,600-sample @ 48 kHz) Acoustic IR NUPC tail convolver (fw v1.4.37).
 * All code is COLD_TEXT (runs from L1-icached SDRAM) and all large buffers live in SDRAM.
 * Zero ITCM and zero OCRAM cost. */

#include "cab_ir_ac200.h"
#define CAB_IR_AC200_INCLUDED 1

#include <stddef.h>
#include <string.h>

#ifdef __arm__
#include "sdram.h"
#endif

#define AC200_FFT_N    2048u
#define AC200_FFT_HALF 1024u
#define AC200_FFT_Q    512u
#define AC200_BINS     1025u
#define AC200_PI_F     3.14159265358979323846f
#define AC200_TWO_PI   6.28318530717958647692f

typedef struct {
    float    h_re[CAB_AC200_TAIL_PARTS][AC200_BINS];
    float    h_im[CAB_AC200_TAIL_PARTS][AC200_BINS];
    float    fdl_re[CAB_AC200_TAIL_PARTS][AC200_BINS];
    float    fdl_im[CAB_AC200_TAIL_PARTS][AC200_BINS];
    float    acc_re[AC200_BINS];
    float    acc_im[AC200_BINS];
    float    fft_re[AC200_FFT_HALF];
    float    fft_im[AC200_FFT_HALF];
    float    tw_re[AC200_FFT_HALF];
    float    tw_im[AC200_FFT_HALF];
    uint16_t bitrev[AC200_FFT_HALF];
    float    x_in[CAB_AC200_TAIL_B];
    float    x_ready[CAB_AC200_TAIL_B];
    float    y_cur[CAB_AC200_TAIL_B];
    float    y_next[CAB_AC200_TAIL_B];
    float    ovl[CAB_AC200_TAIL_B];
    uint16_t pos;
    uint8_t  fdl_pos;
    uint8_t  tables_ok;
} cab_ac200_sdram_t;

uint8_t g_cab_ac200_active = 0u;

#ifdef __arm__
static cab_ac200_sdram_t *g_ac200_mem;
COLD_TEXT static cab_ac200_sdram_t *ac200_ensure(void) {
    if (!g_ac200_mem && sdram_ok()) {
        g_ac200_mem = (cab_ac200_sdram_t *)sdram_alloc(sizeof(cab_ac200_sdram_t));
        if (g_ac200_mem) memset(g_ac200_mem, 0, sizeof(*g_ac200_mem));
    }
    return g_ac200_mem;
}
#else
static cab_ac200_sdram_t g_ac200_mem_host;
static cab_ac200_sdram_t *ac200_ensure(void) { return &g_ac200_mem_host; }
#endif

COLD_TEXT static float ac200_sin(float x) {
    while (x > AC200_PI_F)  x -= AC200_TWO_PI;
    while (x < -AC200_PI_F) x += AC200_TWO_PI;
    if (x > 1.5707963268f)  x = AC200_PI_F - x;
    if (x < -1.5707963268f) x = -AC200_PI_F - x;
    float x2 = x * x;
    return x * (1.0f - x2 * (0.16666667f - x2 * (0.0083333338f - x2 * (0.00019841270f - x2 * (2.7557319e-6f - x2 * 2.5052108e-8f)))));
}

COLD_TEXT static float ac200_cos(float x) {
    while (x > AC200_PI_F)  x -= AC200_TWO_PI;
    while (x < -AC200_PI_F) x += AC200_TWO_PI;
    float sign = 1.0f;
    if (x > 1.5707963268f)  { x = AC200_PI_F - x;  sign = -1.0f; }
    if (x < -1.5707963268f) { x = -AC200_PI_F - x; sign = -1.0f; }
    float x2 = x * x;
    return sign * (1.0f - x2 * (0.5f - x2 * (0.041666668f - x2 * (0.0013888889f
        - x2 * (2.4801587e-5f - x2 * (2.7557319e-7f - x2 * 2.0876757e-9f))))));
}

COLD_TEXT static void ac200_init_tables(cab_ac200_sdram_t *m) {
    if (m->tables_ok) return;
    for (uint32_t i = 0u; i < AC200_FFT_HALF; i++) {
        uint32_t r = 0u, v = i;
        for (uint32_t b = 0u; b < 10u; b++) {
            r = (r << 1u) | (v & 1u);
            v >>= 1u;
        }
        m->bitrev[i] = (uint16_t)r;
        float ang = AC200_TWO_PI * (float)i * (1.0f / (float)AC200_FFT_N);
        m->tw_re[i] = ac200_cos(ang);
        m->tw_im[i] = ac200_sin(ang);
    }
    m->tables_ok = 1u;
}

COLD_TEXT static void ac200_bitrev_pass(cab_ac200_sdram_t *m) {
    float *re = m->fft_re;
    float *im = m->fft_im;
    for (uint32_t i = 0u; i < AC200_FFT_HALF; i++) {
        uint32_t j = m->bitrev[i];
        if (i < j) {
            float tr = re[i]; re[i] = re[j]; re[j] = tr;
            float ti = im[i]; im[i] = im[j]; im[j] = ti;
        }
    }
}

COLD_TEXT static void ac200_fft_stage(cab_ac200_sdram_t *m, uint32_t stage, int inv) {
    float *re = m->fft_re;
    float *im = m->fft_im;
    const float *tw_re = m->tw_re;
    const float *tw_im = m->tw_im;
    const uint32_t len  = 2u << stage;
    const uint32_t half = len >> 1u;
    const uint32_t step = AC200_FFT_N / len;
    const float    sign = inv ? 1.0f : -1.0f;
    for (uint32_t i = 0u; i < AC200_FFT_HALF; i += len) {
        uint32_t tw = 0u;
        for (uint32_t k = 0u; k < half; k++) {
            float wr = tw_re[tw];
            float wi = sign * tw_im[tw];
            tw += step;
            uint32_t a = i + k;
            uint32_t b = a + half;
            float br = re[b], bi = im[b];
            float tr = wr * br - wi * bi;
            float ti = wr * bi + wi * br;
            float ar = re[a], ai = im[a];
            re[a] = ar + tr;
            im[a] = ai + ti;
            re[b] = ar - tr;
            im[b] = ai - ti;
        }
    }
}

COLD_TEXT static void ac200_rfft_unpack(const cab_ac200_sdram_t *m, float out_re[AC200_BINS], float out_im[AC200_BINS]) {
    const float *re = m->fft_re;
    const float *im = m->fft_im;
    out_re[0]              = re[0] + im[0];
    out_im[0]              = 0.0f;
    out_re[AC200_FFT_HALF] = re[0] - im[0];
    out_im[AC200_FFT_HALF] = 0.0f;
    for (uint32_t k = 1u; k < AC200_FFT_Q; k++) {
        uint32_t nk = AC200_FFT_HALF - k;
        float xr_k = re[k],  xi_k = im[k];
        float xr_n = re[nk], xi_n = im[nk];
        float er  = 0.5f * (xr_k + xr_n);
        float ei  = 0.5f * (xi_k - xi_n);
        float or_ = 0.5f * (xi_k + xi_n);
        float oi  = -0.5f * (xr_k - xr_n);
        float wr = m->tw_re[k];
        float wi = -m->tw_im[k];
        float tr = wr * or_ - wi * oi;
        float ti = wr * oi  + wi * or_;
        out_re[k]  = er + tr;
        out_im[k]  = ei + ti;
        out_re[nk] = er - tr;
        out_im[nk] = -(ei - ti);
    }
    out_re[AC200_FFT_Q] = re[AC200_FFT_Q];
    out_im[AC200_FFT_Q] = -im[AC200_FFT_Q];
}

COLD_TEXT static void ac200_rifft_pack(cab_ac200_sdram_t *m) {
    const float *in_re = m->acc_re;
    const float *in_im = m->acc_im;
    float *re = m->fft_re;
    float *im = m->fft_im;
    re[0] = 0.5f * (in_re[0] + in_re[AC200_FFT_HALF]);
    im[0] = 0.5f * (in_re[0] - in_re[AC200_FFT_HALF]);
    for (uint32_t k = 1u; k < AC200_FFT_Q; k++) {
        uint32_t nk = AC200_FFT_HALF - k;
        float ar = in_re[k],  ai = in_im[k];
        float br = in_re[nk], bi = -in_im[nk];
        float er = 0.5f * (ar + br);
        float ei = 0.5f * (ai + bi);
        float dr = 0.5f * (ar - br);
        float di = 0.5f * (ai - bi);
        float wr = m->tw_re[k];
        float wi = m->tw_im[k];
        float mr = wr * dr - wi * di;
        float mi = wr * di + wi * dr;
        float tr = -mi;
        float ti =  mr;
        re[k]  = er + tr;
        im[k]  = ei + ti;
        re[nk] = er - tr;
        im[nk] = -(ei - ti);
    }
    re[AC200_FFT_Q] = in_re[AC200_FFT_Q];
    im[AC200_FFT_Q] = -in_im[AC200_FFT_Q];
}

COLD_TEXT static void ac200_clear_delay_state(cab_ac200_sdram_t *m) {
    memset(m->fdl_re, 0, sizeof(m->fdl_re));
    memset(m->fdl_im, 0, sizeof(m->fdl_im));
    memset(m->acc_re, 0, sizeof(m->acc_re));
    memset(m->acc_im, 0, sizeof(m->acc_im));
    memset(m->x_in, 0, sizeof(m->x_in));
    memset(m->x_ready, 0, sizeof(m->x_ready));
    memset(m->y_cur, 0, sizeof(m->y_cur));
    memset(m->y_next, 0, sizeof(m->y_next));
    memset(m->ovl, 0, sizeof(m->ovl));
    m->pos     = 0u;
    m->fdl_pos = 0u;
}

COLD_TEXT void cab_ir_ac200_disable(void) {
    g_cab_ac200_active = 0u;
}

COLD_TEXT void cab_ir_ac200_reset(void) {
    cab_ac200_sdram_t *m = ac200_ensure();
    if (m) ac200_clear_delay_state(m);
}

COLD_TEXT int cab_ir_ac200_begin_build(void) {
    cab_ac200_sdram_t *m = ac200_ensure();
    if (!m) {
        g_cab_ac200_active = 0u;
        return 0;
    }
    ac200_init_tables(m);
    g_cab_ac200_active = 0u;
    return 1;
}

COLD_TEXT int cab_ir_ac200_build_part(uint32_t part_idx, const int16_t pcm[CAB_AC200_SAMPLES], float scale) {
    if (!pcm || part_idx >= CAB_AC200_TAIL_PARTS) return 0;
    cab_ac200_sdram_t *m = ac200_ensure();
    if (!m) return 0;
    ac200_init_tables(m);

    const uint32_t base = CAB_AC200_HEAD_SAMPLES + part_idx * CAB_AC200_TAIL_B;
    const uint32_t half_b = CAB_AC200_TAIL_B / 2u; /* 480 complex pairs = 960 real samples */
    for (uint32_t k = 0u; k < half_b; k++) {
        m->fft_re[k] = (float)pcm[base + 2u * k] * scale;
        m->fft_im[k] = (float)pcm[base + 2u * k + 1u] * scale;
    }
    for (uint32_t k = half_b; k < AC200_FFT_HALF; k++) {
        m->fft_re[k] = 0.0f;
        m->fft_im[k] = 0.0f;
    }
    ac200_bitrev_pass(m);
    for (uint32_t s = 0u; s < 10u; s++) {
        ac200_fft_stage(m, s, 0);
    }
    ac200_rfft_unpack(m, m->h_re[part_idx], m->h_im[part_idx]);
    return 1;
}

COLD_TEXT void cab_ir_ac200_finish_build(void) {
    cab_ac200_sdram_t *m = ac200_ensure();
    if (!m) return;
    ac200_clear_delay_state(m);
    g_cab_ac200_active = 1u;
}

COLD_TEXT int cab_ir_ac200_load_all(const int16_t pcm[CAB_AC200_SAMPLES], float scale) {
    if (!cab_ir_ac200_begin_build()) return 0;
    for (uint32_t p = 0u; p < CAB_AC200_TAIL_PARTS; p++) {
        if (!cab_ir_ac200_build_part(p, pcm, scale)) return 0;
    }
    cab_ir_ac200_finish_build();
    return 1;
}

COLD_TEXT static void ac200_run_step(cab_ac200_sdram_t *m, uint32_t step) {
    if (step == 0u) {
        const uint32_t half_b = CAB_AC200_TAIL_B / 2u;
        for (uint32_t k = 0u; k < half_b; k++) {
            m->fft_re[k] = m->x_ready[2u * k];
            m->fft_im[k] = m->x_ready[2u * k + 1u];
        }
        for (uint32_t k = half_b; k < AC200_FFT_HALF; k++) {
            m->fft_re[k] = 0.0f;
            m->fft_im[k] = 0.0f;
        }
        ac200_bitrev_pass(m);
    } else if (step <= 10u) {
        ac200_fft_stage(m, step - 1u, 0);
    } else if (step == 11u) {
        ac200_rfft_unpack(m, m->fdl_re[m->fdl_pos], m->fdl_im[m->fdl_pos]);
        memset(m->acc_re, 0, sizeof(m->acc_re));
        memset(m->acc_im, 0, sizeof(m->acc_im));
    } else if (step <= 27u) {
        const uint32_t idx  = step - 12u;
        const uint32_t part = idx >> 1u;
        const uint32_t k0   = (idx & 1u) ? 513u : 0u;
        const uint32_t k1   = (idx & 1u) ? AC200_BINS : 513u;
        const uint32_t src  = ((uint32_t)m->fdl_pos + CAB_AC200_TAIL_PARTS - part) & (CAB_AC200_TAIL_PARTS - 1u);
        const float *xr = m->fdl_re[src];
        const float *xi = m->fdl_im[src];
        const float *hr = m->h_re[part];
        const float *hi = m->h_im[part];
        float *ar = m->acc_re;
        float *ai = m->acc_im;
        for (uint32_t k = k0; k < k1; k++) {
            float a = xr[k], b = xi[k], c = hr[k], d = hi[k];
            ar[k] += a * c - b * d;
            ai[k] += a * d + b * c;
        }
    } else if (step == 28u) {
        ac200_rifft_pack(m);
        ac200_bitrev_pass(m);
    } else if (step <= 38u) {
        ac200_fft_stage(m, step - 29u, 1);
    } else if (step == 39u) {
        const float inv_n = 1.0f / (float)AC200_FFT_HALF;
        const uint32_t half_b = CAB_AC200_TAIL_B / 2u;
        for (uint32_t k = 0u; k < half_b; k++) {
            uint32_t i0 = 2u * k;
            uint32_t i1 = i0 + 1u;
            m->y_next[i0] = m->fft_re[k] * inv_n + m->ovl[i0];
            m->y_next[i1] = m->fft_im[k] * inv_n + m->ovl[i1];
            m->ovl[i0]    = m->fft_re[half_b + k] * inv_n;
            m->ovl[i1]    = m->fft_im[half_b + k] * inv_n;
        }
        m->fdl_pos = (uint8_t)((m->fdl_pos + 1u) & (CAB_AC200_TAIL_PARTS - 1u));
    }
}

COLD_TEXT void cab_ir_ac200_step(const float *in_l, const float *in_r, float *tail_out, uint32_t blk) {
    cab_ac200_sdram_t *m = ac200_ensure();
    if (!m || !g_cab_ac200_active) {
        for (uint32_t i = 0u; i < blk; i++) tail_out[i] = 0.0f;
        return;
    }
    uint32_t pos = m->pos;
    if (pos + blk > CAB_AC200_TAIL_B) {
        pos = 0u;
        m->pos = 0u;
    }
    for (uint32_t i = 0u; i < blk; i++) {
        m->x_in[pos + i] = 0.5f * (in_l[i] + in_r[i]);
        tail_out[i]      = m->y_cur[pos + i];
    }
    const uint32_t s0 = pos / 24u;
    const uint32_t s1 = (pos + blk) / 24u;
    for (uint32_t s = s0; s < s1; s++) {
        ac200_run_step(m, s);
    }
    pos += blk;
    if (pos >= CAB_AC200_TAIL_B) {
        memcpy(m->x_ready, m->x_in, sizeof(m->x_ready));
        memcpy(m->y_cur, m->y_next, sizeof(m->y_cur));
        pos = 0u;
    }
    m->pos = (uint16_t)pos;
}
