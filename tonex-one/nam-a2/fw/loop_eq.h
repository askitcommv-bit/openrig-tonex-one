/* Per-loop playback tone for the looper (firmware v1.3.41):
 *   Bass   = low shelf  120 Hz
 *   Mid    = peak       800 Hz, Q 0.7
 *   Treble = high shelf 3.5 kHz
 * each -12..+12 dB, CC 64 = 0 dB (flat). Applied to a loop's playback only, never baked into the
 * recording, so it can be changed while the loop plays. RBJ cookbook biquads, transposed direct
 * form II, 48 kHz. Header-only and libm-free, so the host tests use it as is. */
#ifndef TONEX_LOOP_EQ_H
#define TONEX_LOOP_EQ_H

#include <stdint.h>

#define LEQ_BANDS 3
#define LEQ_FLAT_CC 64u

typedef struct {
    float b0, b1, b2, a1, a2;
} leq_coef_t;

typedef struct {
    leq_coef_t c[LEQ_BANDS];
    uint8_t    flat; /* every band at 0 dB: playback skips the filters */
} leq_t;

typedef struct {
    float s[LEQ_BANDS][2][2]; /* band, channel (L/R), TDF-II state */
} leq_state_t;

/* sin / cos of 2*pi*f/48000 for the three band frequencies. */
static const float k_leq_sin[LEQ_BANDS] = { 0.015707317f, 0.104528463f, 0.442288690f };
static const float k_leq_cos[LEQ_BANDS] = { 0.999876632f, 0.994521895f, 0.896872742f };
#define LEQ_MID_Q 0.7f

static inline float leq_cc_db(uint8_t cc) {
    int v = (int)(cc & 0x7Fu) - 64;
    return v <= 0 ? (float)v * (12.0f / 64.0f) : (float)v * (12.0f / 63.0f);
}

/* 2^x for |x| <= 4 (least-squares quintic on the fraction, < 3e-7 relative error). */
static inline float leq_exp2(float x) {
    int n = (int)x;
    if ((float)n > x) n--; /* floor */
    float f = x - (float)n;
    float p = 0.99999977f + f * (0.69315676f + f * (0.24013177f + f * (0.05587644f + f * (0.00894063f + f * 0.00189439f))));
    for (; n > 0; n--) p *= 2.0f;
    for (; n < 0; n++) p *= 0.5f;
    return p;
}

/* 10^(db / k) */
static inline float leq_pow10(float db, float k) { return leq_exp2(db * (3.32192809f / k)); }

static inline void leq_norm(leq_coef_t *c, float b0, float b1, float b2, float a0, float a1, float a2) {
    float inv = 1.0f / a0;
    c->b0 = b0 * inv;
    c->b1 = b1 * inv;
    c->b2 = b2 * inv;
    c->a1 = a1 * inv;
    c->a2 = a2 * inv;
}

/* Coefficients for the three bands set to `cc` (0..127 each). */
static inline void leq_design(leq_t *q, const uint8_t cc[LEQ_BANDS]) {
    q->flat = 1u;
    for (int b = 0; b < LEQ_BANDS; b++) {
        leq_coef_t *c = &q->c[b];
        if ((cc[b] & 0x7Fu) == LEQ_FLAT_CC) {
            c->b0 = 1.0f; c->b1 = c->b2 = c->a1 = c->a2 = 0.0f;
            continue;
        }
        q->flat = 0u;
        float db = leq_cc_db(cc[b]);
        float A = leq_pow10(db, 40.0f), sA = leq_pow10(db, 80.0f);
        float sn = k_leq_sin[b], cs = k_leq_cos[b];
        if (b == 1) { /* peak */
            float al = sn / (2.0f * LEQ_MID_Q);
            leq_norm(c, 1.0f + al * A, -2.0f * cs, 1.0f - al * A, 1.0f + al / A, -2.0f * cs, 1.0f - al / A);
        } else {
            float al2 = sn * 1.41421356f * sA; /* 2 * sqrt(A) * alpha, shelf slope S = 1 */
            float ap = A + 1.0f, am = A - 1.0f;
            if (b == 0) /* low shelf */
                leq_norm(c, A * (ap - am * cs + al2), 2.0f * A * (am - ap * cs), A * (ap - am * cs - al2),
                         ap + am * cs + al2, -2.0f * (am + ap * cs), ap + am * cs - al2);
            else        /* high shelf */
                leq_norm(c, A * (ap + am * cs + al2), -2.0f * A * (am + ap * cs), A * (ap + am * cs - al2),
                         ap - am * cs + al2, 2.0f * (am - ap * cs), ap - am * cs - al2);
        }
    }
}

static inline float leq_tick(const leq_coef_t *c, float s[2], float x) {
    float y = c->b0 * x + s[0];
    s[0] = c->b1 * x - c->a1 * y + s[1];
    s[1] = c->b2 * x - c->a2 * y;
    return y;
}

/* One stereo frame through the three bands (call only when !q->flat). */
static inline void leq_run(const leq_t *q, leq_state_t *z, float *l, float *r) {
    float xl = *l, xr = *r;
    for (int b = 0; b < LEQ_BANDS; b++) {
        xl = leq_tick(&q->c[b], z->s[b][0], xl);
        xr = leq_tick(&q->c[b], z->s[b][1], xr);
    }
    *l = xl;
    *r = xr;
}

#endif
