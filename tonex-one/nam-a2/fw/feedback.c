/* Feedbacker (FXCAT_FEEDBACK, v1.3.46): see feedback.h. One state per assignable slot; every
 * decision runs once per 48-sample block (1 ms), the oscillator per sample. */
#include "feedback.h"
#include "tuner.h"
#include "freeze.h"
#include "dsp_math.h"
#ifdef __arm__
COLD_TEXT __attribute__((flatten)) static float fb_exp2(float x) { return fast_exp2(x); }
#define fast_exp2 fb_exp2
#endif
#include <stddef.h>

extern void *memset(void *dst, int c, size_t n);

#define FB_F_MAX      2400.0f  /* a harmonic above this drops an octave (thin, piercing above) */
#define FB_FLOOR      0.0005f  /* about -66 dBFS of clean input: below it the string is silent */
#define FB_RELEASE    0.012f   /* per block, of the bloom: down 40 dB in about 190 ms */
#define FB_CHANGE     0.06f    /* per block: a new note in Auto clears the old one in about 25 ms */
#define FB_OFF        0.04f    /* per block: bypassed, out in about 40 ms */
#define FB_RINGING    0.0002f

typedef struct {
    float    c, s;          /* oscillator phasor: cos, sin of the phase */
    float    f;             /* oscillator frequency now, Hz (glides) */
    float    f0;            /* the note's fundamental, Hz (0 = none yet) */
    float    cand;          /* a different reading waiting for a second one to agree */
    float    amp;           /* bloom 0..1 (the level is amp squared: a slow start, a full swell) */
    float    g;             /* output gain at the end of the last block */
    float    dry_env;       /* clean input level (tuner), fast follower (~16 ms fall) */
    float    dry_slow;      /* slow follower (~200 ms fall): a pick jumps well above it */
    float    dry_pk;        /* its peak this note */
    float    loc_env;       /* level here in the chain */
    float    loc_pk;        /* its peak this note: the feedback level is a share of it */
    float    lfo, lfo2;     /* drift: vibrato (4.8 Hz) and breathing (0.7 Hz) phases, 0..1 */
    float    wander;        /* drift: slow random pitch wander */
    uint32_t rnd;
    uint16_t seq;           /* last tuner reading taken */
    uint16_t steady_ms;     /* how long the note has rung steady */
    uint8_t  cand_n;
    uint8_t  fading;        /* Auto: the old note is fading out before the new one may bloom */
    uint8_t  armed;         /* a note was picked and still rings (a fading tail never re-blooms) */
} fb_state_t;

static fb_state_t g_fb[FX_ASSIGNABLE_SLOTS] __attribute__((section(".dtcm")));

void feedback_reset_slot(int slot_idx) {
    if (slot_idx < 0 || slot_idx >= FX_ASSIGNABLE_SLOTS) return;
    fb_state_t *st = &g_fb[slot_idx];
    memset(st, 0, sizeof(*st));
    st->c = 1.0f;
    st->seq = tuner_state()->seq;
    st->rnd = 0x9E3779B9u ^ (uint32_t)slot_idx;
}

int feedback_ringing(int slot_idx) {
    if (slot_idx < 0 || slot_idx >= FX_ASSIGNABLE_SLOTS) return 0;
    return g_fb[slot_idx].g > FB_RINGING || g_fb[slot_idx].amp > 0.01f;
}

/* -1..1 sine-shaped wave of a 0..1 phase (two parabolas, 0.06 % off at worst: fine for an LFO) */
static inline float lfo_wave(float ph) {
    float t = (ph < 0.5f) ? ph : ph - 0.5f;
    float v = 16.0f * t * (0.5f - t);
    return (ph < 0.5f) ? v : -v;
}

static inline int near_ratio(float a, float b, float tol) {
    return a > 0.0f && b > 0.0f && a < b * (1.0f + tol) && b < a * (1.0f + tol);
}

COLD_TEXT void feedback_process(int slot_idx, float l[DSP_MAX_BLOCK_SIZE], float r[DSP_MAX_BLOCK_SIZE], const fx_run_t *b, int on) {
    if (slot_idx < 0 || slot_idx >= FX_ASSIGNABLE_SLOTS) return;
    fb_state_t *st = &g_fb[slot_idx];
    const tuner_state_t *ts = tuner_state();
    tuner_track();

    uint8_t sub   = fx_sub_model(b->model);
    int hold_mode = (sub & FEEDBACK_SUB_HOLD) != 0u;
    float harm    = (float)((sub & 3u) + 1u);
    float lvl     = b->k[0] * (1.0f / 127.0f);
    float onset   = 100.0f * fast_exp2(b->k[1] * (5.0f / 127.0f));     /* ms */
    float thr     = db_to_lin_approx(-12.0f - 48.0f * b->k[2] * (1.0f / 127.0f));
    float drift   = b->k[3] * (1.0f / 127.0f);
    int held      = freeze_trigger_held();

    /* Levels: the clean input (string) and the signal here in the chain. A pick is a jump well
     * above the slow follower: it starts a note (its peaks, Onset from here). */
    float lv = ts->level;
    if (lv > 2.0f * st->dry_slow + 4.0f * FB_FLOOR) {
        st->armed = 1u;
        st->dry_pk = lv;
        st->loc_pk = 0.0f;
        if (st->amp < 0.05f) st->steady_ms = 0u;
    }
    const float dry_dec  = (DSP_BLOCK_SIZE <= 12) ? 0.98465f : (DSP_BLOCK_SIZE == 24) ? 0.9695f : 0.94f;
    const float slow_dec = (DSP_BLOCK_SIZE <= 12) ? 0.998748f : (DSP_BLOCK_SIZE == 24) ? 0.9975f : 0.995f;
    st->dry_env  = (lv > st->dry_env)  ? lv : st->dry_env * dry_dec;
    st->dry_slow = (lv > st->dry_slow) ? lv : st->dry_slow * slow_dec;
    float pk = 0.0f;
    for (int i = 0; i < DSP_BLOCK_SIZE; i++) {
        float a = f_abs(l[i]) + f_abs(r[i]);
        if (a > pk) pk = a;
    }
    pk *= 0.5f;
    st->loc_env = (pk > st->loc_env) ? pk : st->loc_env * slow_dec;
    if (st->dry_env > st->dry_pk) st->dry_pk = st->dry_env;
    if (st->loc_env > st->loc_pk) st->loc_pk = st->loc_env;

    /* Pitch: a reading near the note keeps it (and fine-tunes it); a different note needs two
     * readings that agree, so one stray reading never breaks a sustained note. */
    if (ts->seq != st->seq) {
        st->seq = ts->seq;
        float fr = ts->freq_hz;
        if (near_ratio(fr, st->f0, 0.035f)) {
            st->f0 += 0.3f * (fr - st->f0);
            st->cand_n = 0u;
        } else if (near_ratio(fr, st->cand, 0.035f)) {
            if (++st->cand_n >= 2u) {
                if (st->f0 > 0.0f && !hold_mode && st->amp > 0.05f) st->fading = 1u;
                st->f0 = st->cand;
                st->cand_n = 0u;
                st->steady_ms = 0u;
            }
        } else {
            st->cand = fr;
            st->cand_n = 1u;
        }
    }

    float gate = st->dry_pk * thr;
    if (st->armed && (st->dry_env < FB_FLOOR || st->dry_env < gate)) st->armed = 0u;
    if (st->armed && st->f0 > 0.0f && st->steady_ms < 60000u) st->steady_ms++;

    /* Bloom target and rate */
    int want = 0;
    if (on && st->f0 > 0.0f) {
        want = held || (!hold_mode && st->armed && (float)st->steady_ms * DSP_BLK_MS_SCALE >= onset);
    }
    float rate;
    if (!on) {
        rate = FB_OFF;
    } else if (st->fading) {
        want = 0;
        rate = FB_CHANGE;
        if (st->amp < 0.03f) st->fading = 0u;
    } else if (want) {
        float rise = 0.6f * onset;
        rate = 1.0f / (rise < 80.0f ? 80.0f : rise);
    } else {
        rate = FB_RELEASE;
    }
    rate *= DSP_BLK_MS_SCALE;
    if (want) {
        st->amp += rate;
        if (st->amp > 1.0f) st->amp = 1.0f;
    } else {
        st->amp -= rate * st->amp;
        if (st->amp < 0.0005f) st->amp = 0.0f;
    }

    /* Frequency: the harmonic of the note, glided (Hold slides between notes like a bend); held
     * still while an old note fades so it never sweeps through the change */
    float ft = st->f0 * harm;
    while (ft > FB_F_MAX) ft *= 0.5f;
    if (st->f <= 0.0f) st->f = ft;
    if (!st->fading) st->f += (hold_mode ? 0.08f : 0.25f) * DSP_BLK_MS_SCALE * (ft - st->f);

    /* Drift: vibrato, a slow random wander and breathing */
    st->lfo += (4.8f / 1000.0f) * DSP_BLK_MS_SCALE;
    if (st->lfo >= 1.0f) st->lfo -= 1.0f;
    st->lfo2 += (0.7f / 1000.0f) * DSP_BLK_MS_SCALE;
    if (st->lfo2 >= 1.0f) st->lfo2 -= 1.0f;
    st->rnd ^= st->rnd << 13; st->rnd ^= st->rnd >> 17; st->rnd ^= st->rnd << 5;
    float n = (float)(st->rnd >> 8) * (1.0f / 16777216.0f) - 0.5f;
    st->wander += (0.01f * DSP_BLK_MS_SCALE) * (n * 0.4f * drift - st->wander);
    float fp = st->f * (1.0f + drift * (0.007f * lfo_wave(st->lfo) + 0.1f * st->wander));
    float breath = 1.0f - drift * 0.15f * (0.5f + 0.5f * lfo_wave(st->lfo2));

    /* Output gain: a share of the note's level here, capped well below clipping */
    float g = lvl * lvl * 1.6f * st->loc_pk * st->amp * st->amp * breath;
    if (g > 0.9f) g = 0.9f;
    float g0 = st->g, dg = (g - g0) * DSP_BLK_INV;
    st->g = g;
    if (g0 < 1e-6f && g < 1e-6f) return;

    /* Phasor rotation for one sample (Taylor series: w <= 0.32 rad, error < 1e-6) */
    float w = fp * (6.2831853f / 48000.0f), w2 = w * w;
    float sw = w * (1.0f - w2 * (1.0f / 6.0f) * (1.0f - w2 * 0.05f));
    float cw = 1.0f - w2 * 0.5f * (1.0f - w2 * (1.0f / 12.0f));
    float h2 = 0.12f + 0.2f * drift, norm = 1.0f / (1.0f + h2);
    float c = st->c, s = st->s;
    for (int i = 0; i < DSP_BLOCK_SIZE; i++) {
        float c1 = c * cw - s * sw;
        s = s * cw + c * sw;
        c = c1;
        g0 += dg;
        float y = (s + h2 * 2.0f * s * c) * norm * g0;
        l[i] += y;
        r[i] += y;
    }
    float m = 1.5f - 0.5f * (c * c + s * s);   /* keep the phasor on the unit circle */
    st->c = c * m;
    st->s = s * m;
}
