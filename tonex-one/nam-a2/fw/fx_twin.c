/* Twin Echo: see fx_twin.h. All of it runs in ITCM and travels in the cold blob (cold.h). */
#include "fx_twin.h"

#include "dsp_math.h"
#include "sw_fade.h"

#define TWIN_N DSP_BLOCK_SIZE

/* A new Time or Spacing: a second pair of read heads fades in over 10 ms, as in the other Delays */
#define TWIN_SWAP 480u
/* One block of the ~10 ms the settings take to follow */
#define TWIN_GLIDE ((float)TWIN_N / ((float)TWIN_N + 480.0f))
/* Mod Rate bends the pitch on its way, so it takes two steps of ~40 ms */
#define TWIN_SLOW ((float)TWIN_N / ((float)TWIN_N + 1920.0f))

/* The echoes' own low-pass, -3 dB at 8.75 kHz: Wet High Cut goes lower */
#define TWIN_LP 0.6454f
/* Keeps an offset out of the lines, where two feedbacks in a row would build it up: 12 Hz */
#define TWIN_DC 0.00157f

EXT_ITCM_RO static const float TWIN_AT[TWIN_SPACINGS] = { 0.75f, 2.0f / 3.0f, 0.5f, 0.618034f };

/* Parabolic sine, phase over the whole of uint32 */
static inline DSP_ALWAYS_INLINE float twin_sin(uint32_t ph) {
    const float x = (float)(int32_t)ph * (1.0f / 2147483648.0f);
    return 4.0f * x * (1.0f - f_abs(x));
}

static inline DSP_ALWAYS_INLINE float twin_glide(float v, float to) { return v + TWIN_GLIDE * (to - v); }
static inline DSP_ALWAYS_INLINE float twin_slow(float v, float to) { return v + TWIN_SLOW * (to - v); }

/* In ITCM like the rest: on its own the compiler keeps a copy in the full OCRAM image */
EXT_ITCM __attribute__((flatten)) static float twin_exp2(float x) { return fast_exp2(x); }

/* A block of what went into one side of the line `at` samples ago, plus a swing that goes from m0 to m1 over the
 * block; silence before it played. The line is in SDRAM, where every read is slow, so the stretch the block needs
 * is fetched once, two samples per read. */
/* Sized for the largest block plus worst-case modulation/depth/spacing swing within one block. */
#define TWIN_WINDOW (((uint32_t)DSP_MAX_BLOCK_SIZE * 3u) + 32u)
EXT_ITCM static void twin_head(const twin_line_t *ln, int side, float at, float m0, float m1, float out[DSP_MAX_BLOCK_SIZE]) {
    const fxs_t *b = side ? ln->r : ln->l;
    const float dm = m1 - m0;
    uint32_t back = (uint32_t)(at + (m0 > m1 ? m0 : m1)) + 2u; /* how old the first sample fetched is */
    uint32_t p = (ln->wr >= back) ? ln->wr - back : ln->wr + ln->len - back;
    back += p & 1u; /* 32-bit reads start at an even place */
    p &= ~1u;
    uint32_t n = (uint32_t)TWIN_N + 5u + (uint32_t)f_abs(dm);
    if (n > TWIN_WINDOW - 2u) n = TWIN_WINDOW - 2u;
    float w[TWIN_WINDOW];
    for (uint32_t j = 0u; j < n; j += 2u) {
        union { uint32_t u; fxs_t h[2]; } v;
        __builtin_memcpy(&v.u, b + p, 4u);
        w[j]      = (j + ln->heard >= back) ? fxs_ld(v.h[0]) : 0.0f;
        w[j + 1u] = (j + 1u + ln->heard >= back) ? fxs_ld(v.h[1]) : 0.0f;
        p += 2u;
        if (p >= ln->len) p = 0u;
    }
    const uint32_t max_j = (n >= 2u) ? (n - 2u) : 0u;
    float x = ((float)back - at) - m0; /* where in w the head is */
    for (int i = 0; i < TWIN_N; i++) {
        float xc = (x < 0.0f) ? 0.0f : x;
        uint32_t j = (uint32_t)xc;
        float frac = xc - (float)j;
        if (j > max_j) { j = max_j; frac = 1.0f; }
        out[i] = w[j] + frac * (w[j + 1u] - w[j]);
        x += 1.0f - dm * (1.0f / (float)TWIN_N);
    }
}

/* A line is clean up to half of full scale and leans into its ceiling from there, as tape does. With both
 * feedbacks up the echoes settle at it instead of running away. */
#define TWIN_KNEE 0.5f
#define TWIN_ROOM 0.4f
static inline DSP_ALWAYS_INLINE float twin_soft(float x, float lvl, float inv) {
    const float a = f_abs(x) * inv;
    if (a <= TWIN_KNEE) return x;
    const float y = (TWIN_KNEE + TWIN_ROOM * fast_tanh((a - TWIN_KNEE) * (1.0f / TWIN_ROOM))) * lvl;
    return x < 0.0f ? -y : y;
}

/* The setting v (0 = never set) as 0..1 */
static inline DSP_ALWAYS_INLINE float twin_unit(uint8_t v, uint8_t unset) { return (float)((v ? v : unset) - 1) * (1.0f / 126.0f); }

EXT_ITCM void twin_read(twin_t *T, twin_line_t *line1, const twin_line_t *line2, uint32_t time, float depth, twin_wet_t wet) {
    const float rate = twin_unit(T->set.rate, TWIN_RATE_DEFAULT), sat = twin_unit(T->set.sat, TWIN_SAT_DEFAULT);
    /* Echo 2's right side is up to a quarter turn from its left. It comes and goes twice over the travel of Rate. */
    const float part = 0.5f - 0.5f * twin_sin((uint32_t)(rate * 2147483647.0f) * 4u + 0x40000000u);
    const float t2 = (float)time; /* whole samples, both: between two the treble would change with Time */
    const float t1 = (float)(uint32_t)(t2 * TWIN_AT[T->set.spacing < TWIN_SPACINGS ? T->set.spacing : TWIN_3_4]);
    const int start = !T->on;
    if (start) *T = (twin_t){ .set = T->set, .on = 1u, .depth = depth, .rate = rate, .rate_to = rate, .part = part, .part_to = part, .sat = sat };
    if (T->heard == 0u) { /* nothing to hear yet: go there at once */
        T->at[0] = T->to[0] = t1;
        T->at[1] = T->to[1] = t2;
        T->swap = 0u;
    } else if (T->swap == 0u && (T->at[0] != t1 || T->at[1] != t2)) {
        T->to[0] = t1;
        T->to[1] = t2;
        T->swap = TWIN_SWAP;
    }
    line1->wr = T->wr;
    line1->heard = T->heard;

    T->sat     = twin_glide(T->sat, sat);
    T->depth   = twin_glide(T->depth, depth);
    T->rate_to = twin_slow(T->rate_to, rate);
    T->rate    = twin_slow(T->rate, T->rate_to);
    T->part_to = twin_slow(T->part_to, part);
    T->part    = twin_slow(T->part, T->part_to);
    T->ph += (uint32_t)(0.1f * twin_exp2(T->rate * 6.643856f) * (4294967296.0f / 48000.0f)) * (uint32_t)TWIN_N; /* 0.1 .. 10 Hz */

    const uint32_t swap = T->swap;
    for (int k = 0; k < 4; k++) {
        const int e = k >> 1, c = k & 1;
        const twin_line_t *ln = e ? line2 : line1;
        /* The swing at the end of the block; it starts where the last block's ended. Echo 1's sides are a
         * quarter turn apart. */
        const uint32_t turn = (k == 0) ? 0x40000000u : (k == 3) ? (uint32_t)(T->part * 1073741824.0f) : 0u;
        const float m1 = 0.5f * (e ? TWIN_SWING2 : TWIN_SWING1) * T->depth * twin_sin(T->ph + turn);
        const float m0 = start ? m1 : T->swing[e][c];
        float *x = wet[e][c], to[DSP_MAX_BLOCK_SIZE], lp = T->lp[e][c];
        twin_head(ln, c, T->at[e], m0, m1, x);
        if (swap) twin_head(ln, c, T->to[e], m0, m1, to);
        for (int i = 0; i < TWIN_N; i++) {
            if (swap) x[i] += sw_fade_shape(1.0f - (float)(swap - 1u - (uint32_t)i) * (1.0f / (float)TWIN_SWAP)) * (to[i] - x[i]);
            lp += TWIN_LP * (x[i] - lp);
            x[i] = lp;
        }
        T->lp[e][c]    = lp;
        T->swing[e][c] = m1;
    }
    if (swap) {
        T->swap = swap - (uint32_t)TWIN_N;
        if (!T->swap) {
            T->at[0] = T->to[0];
            T->at[1] = T->to[1];
        }
    }
}

/* Saturation 0..1 is a drive from 1/4 to 6. More of it pushes loud notes down and lifts quiet ones, tape's
 * compression: a note played at 0.3 keeps its level. */
#define TWIN_REF 0.3f

EXT_ITCM void twin_write(twin_t *T, twin_line_t *line1, twin_line_t *line2, const float in_l[DSP_MAX_BLOCK_SIZE],
                         const float in_r[DSP_MAX_BLOCK_SIZE], twin_wet_t wet, float fb0, float fb1, float lvl) {
    const float inv = 1.0f / lvl, dfb = (fb1 - fb0) * (1.0f / (float)TWIN_N);
    const float hard = 0.25f * twin_exp2(T->sat * 4.585f);
    const float drive = hard * inv, back = TWIN_REF / fast_tanh(TWIN_REF * hard) * lvl;
    /* The input low-pass closes as the saturation rises, -3 dB at 8.75 .. 2.725 kHz */
    const float lp_c = TWIN_LP - T->sat * (0.3888f - 0.0408f * T->sat);
    for (int c = 0; c < 2; c++) {
        const float *in = c ? in_r : in_l;
        const float *e1 = wet[0][c], *e2 = wet[1][c];
        fxs_t *b1 = c ? line1->r : line1->l, *b2 = c ? line2->r : line2->l;
        float lp = T->in_lp[c], dc1 = T->dc[0][c], dc2 = T->dc[1][c], fb = fb0;
        uint32_t w1 = line1->wr, w2 = line2->wr;
        for (int i = 0; i < TWIN_N; i++) {
            fb += dfb;
            lp += lp_c * (back * fast_tanh(in[i] * drive) - lp);
            const float x1 = twin_soft(lp + fb * e1[i], lvl, inv), x2 = twin_soft(fb * e2[i] - (lp + e1[i]), lvl, inv);
            dc1 += TWIN_DC * (x1 - dc1);
            dc2 += TWIN_DC * (x2 - dc2);
            b1[w1] = fxs_st(x1 - dc1);
            b2[w2] = fxs_st(x2 - dc2);
            if (++w1 >= line1->len) w1 = 0u;
            if (++w2 >= line2->len) w2 = 0u;
        }
        T->in_lp[c] = lp;
        T->dc[0][c] = dc1;
        T->dc[1][c] = dc2;
    }
    twin_line_t *ln = line1;
    for (int e = 0; e < 2; e++, ln = line2) {
        ln->wr += (uint32_t)TWIN_N;
        if (ln->wr >= ln->len) ln->wr -= ln->len;
        ln->heard = (ln->heard + (uint32_t)TWIN_N < ln->len) ? ln->heard + (uint32_t)TWIN_N : ln->len;
    }
    T->wr = line1->wr;
    T->heard = line1->heard;
}
