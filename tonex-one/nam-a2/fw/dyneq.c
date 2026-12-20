/* Dynamic EQ (FXCAT_EXT / FXEXT_DYNEQ, v1.3.61; contributed by @ikaridubwarrior-prog, MIT):
 * see dyneq.h. One config and one state per assignable slot; the gain of every band is decided once per 48-sample
 * block (1 ms) and glides linearly across the next block, the detector and the biquads run per
 * sample. No libm: the helpers are in dsp_math.h. Hot audio code runs from EXT_ITCM (zero-wait ITCM
 * loaded from the cold blob, 0 bytes of OCRAM). */
#include "dyneq.h"
#include "cold.h"
#include "dsp_math.h"
#include "sdram.h"
#include <stddef.h>

extern void *memset(void *dst, int c, size_t n);

#define DQ_GAIN_MIN_DB (-36.0f) /* a band never cuts more than this ... */
#define DQ_GAIN_MAX_DB  (18.0f) /* ... nor lifts more than this, whatever the settings add up to */

typedef struct {
    float   b0, b2, a1, a2;     /* band-pass, constant 0 dB peak gain: b1 = 0, b2 = -b0 */
    float   att, rel;           /* per-sample follower coefficients */
    float   static_db, range_db, thr_db, knee_db;
    uint8_t active;
} dq_coef_t;

typedef struct {
    float z1l, z2l, z1r, z2r;   /* TDF-II band-pass state */
    float env;                  /* level of the band (peak follower, linear) */
    float g;                    /* linear gain at the end of the last block */
    float gdb;                  /* gain (dB) the last block started towards, for meters */
} dq_band_state_t;

typedef struct {
    dq_band_state_t band[DYNEQ_BANDS];
    float           lvl;        /* output trim at the end of the last block */
} dq_slot_t;

/* Every block keeps its own settings (v1.3.73, #79): one config and its coefficients per assignable
 * slot, in SDRAM (DTCM has no room for them; the audio path reads each band's few coefficients once
 * per 48-sample block). The per-sample state stays in DTCM. No initializers: .dtcm is NOLOAD and
 * zeroed at boot (see fx.c). */
static dyneq_cfg_t *g_dq_cfg   __attribute__((section(".dtcm"))); /* [FX_ASSIGNABLE_SLOTS], SDRAM */
static dq_coef_t   *g_dq_co    __attribute__((section(".dtcm"))); /* [FX_ASSIGNABLE_SLOTS][DYNEQ_BANDS], SDRAM */
static dq_slot_t    g_dq_st[FX_ASSIGNABLE_SLOTS] __attribute__((section(".dtcm")));
static volatile uint16_t g_dq_dirty __attribute__((section(".dtcm"))); /* slots whose coefficients need recomputing */

/* Same polynomial as fast_sin_cos_pos in fx.c, for w in [0, pi]. */
EXT_ITCM static void dq_sin_cos(float w, float *out_s, float *out_c) {
    const float k_pi = 3.14159265f, k_half_pi = 1.57079633f;
    float sign_c = 1.0f, x = w;
    if (x > k_half_pi) { x = k_pi - x; sign_c = -1.0f; }
    float x2 = x * x;
    *out_s = x * (1.0f + x2 * (-0.16666667f + x2 * (0.00833333f - x2 * 0.00019841f)));
    *out_c = sign_c * (1.0f + x2 * (-0.5f + x2 * (0.04166667f + x2 * (-0.00138889f + x2 * 0.00002480f))));
}

/* Same map as eq_cc_to_db in fx.c: -12 .. +12 dB, 64 = 0.0 */
static inline float dq_cc_db12(uint8_t cc) {
    uint8_t v = cc & 0x7Fu;
    if (v == 64u) return 0.0f;
    return (v < 64u) ? ((float)((int)v - 64) * (12.0f / 64.0f)) : ((float)((int)v - 64) * (12.0f / 63.0f));
}
static inline float dq_cc_db24(uint8_t cc) {
    uint8_t v = cc & 0x7Fu;
    if (v == 64u) return 0.0f;
    return (v < 64u) ? ((float)((int)v - 64) * (24.0f / 64.0f)) : ((float)((int)v - 64) * (24.0f / 63.0f));
}

void dyneq_cfg_default(dyneq_cfg_t *c) {
    static const dyneq_band_t k_def[DYNEQ_BANDS] = {
        { 31u, 36u, 64u, 48u, 97u, 50u, 61u, 29u }, /* ~108 Hz Q1.0  -6 dB  thr -14  4 ms / 90 ms  knee 8  ON : low end tighten */
        { 65u, 91u, 64u, 53u, 70u, 60u, 49u, 20u }, /* ~690 Hz Q4.0  -4 dB  thr -27  6 ms / 60 ms  knee 6  off: mid resonance   */
        { 98u, 52u, 64u, 51u, 78u, 33u, 44u, 12u }, /* ~4.1 kHz Q1.5 -5 dB  thr -23  2 ms / 50 ms  knee 4  off: harsh highs     */
        { 46u, 43u, 64u, 53u, 80u, 55u, 57u, 28u }, /* ~245 Hz Q1.2  -4 dB  thr -22  5 ms / 80 ms  knee 8  off: mud             */
    };
    c->magic = DYNEQ_MAGIC;
    c->reserved = 0u;
    for (unsigned i = 0; i < DYNEQ_BANDS; i++) c->band[i] = k_def[i];
}

COLD_TEXT int dyneq_init(void) {
    if (!g_dq_cfg) {
        dyneq_cfg_t *c = (dyneq_cfg_t *)sdram_alloc(FX_ASSIGNABLE_SLOTS * sizeof(dyneq_cfg_t));
        dq_coef_t *co = c ? (dq_coef_t *)sdram_alloc(FX_ASSIGNABLE_SLOTS * DYNEQ_BANDS * sizeof(dq_coef_t)) : 0;
        if (!co) return 0; /* no SDRAM: no Dynamic EQ (it runs from SDRAM-loaded ITCM code anyway) */
        g_dq_co = co;
        g_dq_cfg = c;
    }
    dyneq_set_cfg((const dyneq_cfg_t *)0);
    return 1;
}

/* `c` cleaned into `d` (7-bit bytes); NULL or no DYNEQ_MAGIC = the defaults. */
COLD_TEXT static void dq_clean(dyneq_cfg_t *d, const dyneq_cfg_t *c) {
    if (!c || c->magic != DYNEQ_MAGIC) {
        dyneq_cfg_default(d);
        return;
    }
    d->magic = DYNEQ_MAGIC;
    d->reserved = 0u;
    for (unsigned i = 0; i < DYNEQ_BANDS; i++) {
        const dyneq_band_t *s = &c->band[i];
        dyneq_band_t *o = &d->band[i];
        o->freq_cc = s->freq_cc & 0x7Fu;  o->q_cc     = s->q_cc & 0x7Fu;
        o->gain_cc = s->gain_cc & 0x7Fu;  o->range_cc = s->range_cc & 0x7Fu;
        o->thr_cc  = s->thr_cc & 0x7Fu;   o->att_cc   = s->att_cc & 0x7Fu;
        o->rel_cc  = s->rel_cc & 0x7Fu;   o->flags    = s->flags & 0x7Fu;
    }
}

COLD_TEXT void dyneq_set_block_cfg(int slot_idx, const dyneq_cfg_t *c) {
    if (!g_dq_cfg || slot_idx < 0 || slot_idx >= FX_ASSIGNABLE_SLOTS) return;
    dq_clean(&g_dq_cfg[slot_idx], c);
    g_dq_dirty = (uint16_t)(g_dq_dirty | (1u << slot_idx));
}

COLD_TEXT void dyneq_set_cfg(const dyneq_cfg_t *c) {
    for (int i = 0; i < FX_ASSIGNABLE_SLOTS; i++) dyneq_set_block_cfg(i, c);
}

COLD_TEXT void dyneq_get_block_cfg(int slot_idx, dyneq_cfg_t *out) {
    if (!out) return;
    if (!g_dq_cfg || slot_idx < 0 || slot_idx >= FX_ASSIGNABLE_SLOTS) dyneq_cfg_default(out);
    else *out = g_dq_cfg[slot_idx];
}

void dyneq_reset_slot(int slot_idx) {
    if (slot_idx < 0 || slot_idx >= FX_ASSIGNABLE_SLOTS) return;
    dq_slot_t *st = &g_dq_st[slot_idx];
    memset(st, 0, sizeof(*st));
    for (unsigned k = 0; k < DYNEQ_BANDS; k++) st->band[k].g = 1.0f;
    st->lvl = 1.0f;
}

float dyneq_band_gain_db(int slot_idx, int band) {
    if (slot_idx < 0 || slot_idx >= FX_ASSIGNABLE_SLOTS || band < 0 || band >= (int)DYNEQ_BANDS) return 0.0f;
    return g_dq_st[slot_idx].band[band].gdb;
}

/* Runs only when a block's settings change (not per block): the sine/cosine and the exponentials. */
EXT_ITCM static void dq_update_coeffs(int slot_idx) {
    g_dq_dirty = (uint16_t)(g_dq_dirty & ~(1u << slot_idx)); /* first: a change while this runs comes back */
    for (unsigned k = 0; k < DYNEQ_BANDS; k++) {
        const dyneq_band_t *s = &g_dq_cfg[slot_idx].band[k];
        dq_coef_t *c = &g_dq_co[slot_idx * DYNEQ_BANDS + k];
        c->static_db = dq_cc_db12(s->gain_cc);
        c->range_db  = dq_cc_db24(s->range_cc);
        c->active = ((s->flags & DYNEQ_BAND_ON) != 0u && (c->static_db != 0.0f || c->range_db != 0.0f)) ? 1u : 0u;
        c->thr_db  = -60.0f + (float)s->thr_cc * (60.0f / 127.0f);
        c->knee_db = 1.0f + 0.5f * (float)((s->flags >> DYNEQ_KNEE_SH) & 0x3Fu);
        c->att = coef_ms(0.5f * fast_exp2((float)s->att_cc * (7.6438562f / 127.0f)));
        c->rel = coef_ms(10.0f * fast_exp2((float)s->rel_cc * (6.6438562f / 127.0f)));

        float f0 = 20.0f * fast_exp2((float)s->freq_cc * (9.9657843f / 127.0f));
        if (f0 > 21000.0f) f0 = 21000.0f;
        float q = 0.4f * fast_exp2((float)s->q_cc * (4.6438562f / 127.0f));
        if (q < 0.4f) q = 0.4f;
        if (q > 10.0f) q = 10.0f;
        float sin_w, cos_w;
        dq_sin_cos((6.2831853f / 48000.0f) * f0, &sin_w, &cos_w);
        float alpha = sin_w / (2.0f * q);
        float inv_a0 = 1.0f / (1.0f + alpha);
        c->b0 = alpha * inv_a0;
        c->b2 = -c->b0;
        c->a1 = -2.0f * cos_w * inv_a0;
        c->a2 = (1.0f - alpha) * inv_a0;
    }
}

EXT_ITCM void dyneq_process(int slot_idx, float l[DSP_BLOCK_SIZE], float r[DSP_BLOCK_SIZE], const fx_block_t *b) {
    if (!g_dq_co || slot_idx < 0 || slot_idx >= FX_ASSIGNABLE_SLOTS) return;
    if (g_dq_dirty & (1u << slot_idx)) dq_update_coeffs(slot_idx);

    dq_slot_t *st = &g_dq_st[slot_idx];
    const float amount = (float)(b->p[0] & 0x7Fu) * (1.0f / 127.0f);
    const float thr_off = dq_cc_db12(b->p[2]);
    const float trim_db = dq_cc_db12(b->p[1]);
    const float lvl_new = (f_abs(trim_db) < 0.05f) ? 1.0f : db_to_lin_approx(trim_db);

    float dl[DSP_BLOCK_SIZE], dr[DSP_BLOCK_SIZE];
    int any = 0;
    for (int i = 0; i < DSP_BLOCK_SIZE; i++) { dl[i] = 0.0f; dr[i] = 0.0f; }

    for (unsigned k = 0; k < DYNEQ_BANDS; k++) {
        const dq_coef_t *c = &g_dq_co[slot_idx * DYNEQ_BANDS + k];
        if (!c->active) {
            st->band[k].gdb = 0.0f;
            continue;
        }
        any = 1;
        dq_band_state_t *bs = &st->band[k];

        /* The gain for this block, from the level the band had at the end of the last one */
        float env_db = lin_to_db_approx(bs->env + 1e-9f);
        float t = (env_db - (c->thr_db + thr_off - 0.5f * c->knee_db)) / c->knee_db;
        if (t < 0.0f) t = 0.0f;
        if (t > 1.0f) t = 1.0f;
        float shape = t * t * (3.0f - 2.0f * t);
        float gdb = c->static_db + c->range_db * amount * shape;
        if (gdb < DQ_GAIN_MIN_DB) gdb = DQ_GAIN_MIN_DB;
        if (gdb > DQ_GAIN_MAX_DB) gdb = DQ_GAIN_MAX_DB;
        float g_new = (f_abs(gdb) < 0.0005f) ? 1.0f : db_to_lin_approx(gdb);
        bs->gdb = gdb;

        const float b0 = c->b0, b2 = c->b2, a1 = c->a1, a2 = c->a2;
        const float att = c->att, rel = c->rel;
        float z1l = bs->z1l, z2l = bs->z2l, z1r = bs->z1r, z2r = bs->z2r;
        float env = bs->env;
        float g = bs->g;
        const float gs = (g_new - g) * (1.0f / (float)DSP_BLOCK_SIZE);
        for (int i = 0; i < DSP_BLOCK_SIZE; i++) {
            float xl = l[i], xr = r[i];
            float yl = b0 * xl + z1l;           /* band-pass: b1 = 0 */
            z1l = -a1 * yl + z2l;
            z2l = b2 * xl - a2 * yl;
            float yr = b0 * xr + z1r;
            z1r = -a1 * yr + z2r;
            z2r = b2 * xr - a2 * yr;

            float v = f_abs(yl);
            float vr = f_abs(yr);
            if (vr > v) v = vr;
            env += ((v > env) ? att : rel) * (v - env);

            float d = g - 1.0f;
            dl[i] += d * yl;
            dr[i] += d * yr;
            g += gs;
        }
        bs->z1l = z1l; bs->z2l = z2l; bs->z1r = z1r; bs->z2r = z2r;
        bs->env = env;
        bs->g = g_new;
    }

    if (!any && lvl_new == 1.0f && st->lvl == 1.0f) return;

    const float ls = (lvl_new - st->lvl) * (1.0f / (float)DSP_BLOCK_SIZE);
    float lv = st->lvl;
    for (int i = 0; i < DSP_BLOCK_SIZE; i++) {
        l[i] = (l[i] + dl[i]) * lv;
        r[i] = (r[i] + dr[i]) * lv;
        lv += ls;
    }
    st->lvl = lvl_new;
}
