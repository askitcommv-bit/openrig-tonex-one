#include "freeze.h"
#include "sdram.h"
#include <stddef.h>

extern void *memset(void *dst, int c, size_t n);

#define FREEZE_RING_LEN  8192u
#define FREEZE_RING_MASK (FREEZE_RING_LEN - 1u)
#define FREEZE_GRAIN_LEN 7200u /* 150 ms seamless overlap-add grain @ 48 kHz */
#define FREEZE_HALF_GRAIN (FREEZE_GRAIN_LEN / 2u)
#define FREEZE_STEREO_OFF 317u

static int16_t *g_ring_l = 0;
static int16_t *g_ring_r = 0;
static int16_t *g_snap_l = 0;
static int16_t *g_snap_r = 0;

static uint32_t g_wr = 0u;
static uint32_t g_ph = 0u;
static float    g_env = 0.0f;
static float    g_lp_l = 0.0f;
static float    g_lp_r = 0.0f;

static volatile uint8_t g_trig_pressed = 0u;
static volatile uint8_t g_trig_edge    = 0u;
static uint8_t          g_frozen       = 0u;
static uint8_t          g_last_mode    = 0u; /* 0 = Latch, 1 = Momentary */
static uint8_t          g_has_snap     = 0u;

static inline int16_t frz_f_to_q15(float x) {
    if (x > 0.999f)  x = 0.999f;
    if (x < -0.999f) x = -0.999f;
    return (int16_t)(x * 32760.0f);
}

static inline float frz_q15_to_f(int16_t s) {
    return (float)s * (1.0f / 32760.0f);
}

/* Smooth raised-cosine (Hann) window in [0, 1] for phase u in [0, 1):
 * u=0 -> 0.0, u=0.5 -> 1.0, u=1.0 -> 0.0, and w(u) + w(u + 0.5) == 1.0 identically! */
static inline float hann_window(float u) {
    /* Piecewise cubic smoothstep mirrored around 0.5: C1 continuous and exact unity sum! */
    float t = (u < 0.5f) ? (2.0f * u) : (2.0f * (1.0f - u));
    return t * t * (3.0f - 2.0f * t);
}

/* Fast 2^x approximation for exponential Rise/Fall times (zero libm calls). */
static inline float frz_exp2(float x) {
    if (x < -16.0f) x = -16.0f;
    if (x >  16.0f) x =  16.0f;
    int xi = (int)x;
    if (x < 0.0f && (float)xi != x) xi--;
    float f = x - (float)xi;
    float p = 1.0f + f * (0.693147f + f * (0.240226f + f * 0.055504f));
    union { uint32_t u; float f; } sc;
    sc.u = (uint32_t)(xi + 127) << 23;
    return p * sc.f;
}

static void capture_snapshot(void) {
    if (!g_ring_l || !g_snap_l) return;
    uint32_t start = (g_wr - FREEZE_GRAIN_LEN) & FREEZE_RING_MASK;
    for (uint32_t i = 0; i < FREEZE_GRAIN_LEN; i++) {
        uint32_t idx = (start + i) & FREEZE_RING_MASK;
        g_snap_l[i] = g_ring_l[idx];
        g_snap_r[i] = g_ring_r[idx];
    }
    g_ph = 0u;
    g_has_snap = 1u;
}

void freeze_init(void) {
    if (!g_ring_l && sdram_ok()) {
        g_ring_l = (int16_t *)sdram_alloc(FREEZE_RING_LEN * sizeof(int16_t));
        g_ring_r = (int16_t *)sdram_alloc(FREEZE_RING_LEN * sizeof(int16_t));
        g_snap_l = (int16_t *)sdram_alloc(FREEZE_GRAIN_LEN * sizeof(int16_t));
        g_snap_r = (int16_t *)sdram_alloc(FREEZE_GRAIN_LEN * sizeof(int16_t));
    }
    freeze_reset();
}

void freeze_reset(void) {
    if (g_ring_l) memset(g_ring_l, 0, FREEZE_RING_LEN * sizeof(int16_t));
    if (g_ring_r) memset(g_ring_r, 0, FREEZE_RING_LEN * sizeof(int16_t));
    if (g_snap_l) memset(g_snap_l, 0, FREEZE_GRAIN_LEN * sizeof(int16_t));
    if (g_snap_r) memset(g_snap_r, 0, FREEZE_GRAIN_LEN * sizeof(int16_t));
    g_wr = 0u;
    g_ph = 0u;
    g_env = 0.0f;
    g_lp_l = 0.0f;
    g_lp_r = 0.0f;
    g_frozen = 0u;
    g_has_snap = 0u;
    g_trig_pressed = 0u;
    g_trig_edge = 0u;
}

void freeze_set_trigger(int pressed) {
    uint8_t p = pressed ? 1u : 0u;
    if (p && !g_trig_pressed) {
        g_trig_edge = 1u;
    }
    g_trig_pressed = p;
}

int freeze_trigger_held(void) {
    return g_trig_pressed ? 1 : 0;
}

int freeze_is_active(void) {
    return g_frozen ? 1 : 0;
}

void freeze_process(float l[48], float r[48], const fx_block_t *b) {
    if (!g_ring_l || !g_snap_l) return;

    uint8_t mode = fx_sub_model(b->model) & 1u; /* 0 = Latch, 1 = Momentary */
    if (mode != g_last_mode) {
        g_last_mode = mode;
        if (mode == 1u && !g_trig_pressed) g_frozen = 0u;
    }

    /* Update freeze latch / momentary state on audio block boundary */
    if (mode == 0u) {
        if (g_trig_edge) {
            g_trig_edge = 0u;
            if (!g_frozen) {
                capture_snapshot();
                g_frozen = 1u;
            } else {
                g_frozen = 0u;
            }
        }
    } else {
        g_trig_edge = 0u;
        if (g_trig_pressed) {
            if (!g_frozen) {
                capture_snapshot();
                g_frozen = 1u;
            }
        } else {
            g_frozen = 0u;
        }
    }

    float pad_lvl = (float)b->p[0] * (1.5f / 127.0f);
    /* Rise: 5 ms .. 1500 ms (5 * 300^(p1/127)); Fall: 20 ms .. 3000 ms (20 * 150^(p2/127)) */
    float rise_ms = 5.0f  * frz_exp2((float)b->p[1] * (8.2288f / 127.0f));
    float fall_ms = 20.0f * frz_exp2((float)b->p[2] * (7.2288f / 127.0f));
    float rise_c  = 1.0f / (rise_ms * 48.0f);
    float fall_c  = 1.0f / (fall_ms * 48.0f);
    if (rise_c > 0.2f) rise_c = 0.2f;
    if (fall_c > 0.2f) fall_c = 0.2f;
    /* One-pole damping LP: p3=0 warm ~600 Hz (c=0.08) .. p3=127 bright ~16 kHz (c=0.95) */
    float tn   = (float)b->p[3] * (1.0f / 127.0f);
    float lp_c = 0.07f + tn * tn * 0.88f;

    uint32_t wr = g_wr;
    uint32_t ph = g_ph;
    float env   = g_env;
    float lpl   = g_lp_l;
    float lpr   = g_lp_r;
    float tgt   = (g_frozen && g_has_snap) ? 1.0f : 0.0f;

    for (int i = 0; i < 48; i++) {
        /* Always feed live input ring so re-freezing captures fresh guitar with zero lag */
        g_ring_l[wr & FREEZE_RING_MASK] = frz_f_to_q15(l[i]);
        g_ring_r[wr & FREEZE_RING_MASK] = frz_f_to_q15(r[i]);
        wr++;

        float c = (tgt > env) ? rise_c : fall_c;
        env += c * (tgt - env);

        if (env > 1e-4f && g_has_snap) {
            uint32_t ph_b = ph + FREEZE_HALF_GRAIN;
            if (ph_b >= FREEZE_GRAIN_LEN) ph_b -= FREEZE_GRAIN_LEN;
            float u = (float)ph * (1.0f / (float)FREEZE_GRAIN_LEN);
            float wa = hann_window(u);
            float wb = 1.0f - wa;

            float sl = wa * frz_q15_to_f(g_snap_l[ph]) + wb * frz_q15_to_f(g_snap_l[ph_b]);

            uint32_t phr_a = ph + FREEZE_STEREO_OFF;
            if (phr_a >= FREEZE_GRAIN_LEN) phr_a -= FREEZE_GRAIN_LEN;
            uint32_t phr_b = phr_a + FREEZE_HALF_GRAIN;
            if (phr_b >= FREEZE_GRAIN_LEN) phr_b -= FREEZE_GRAIN_LEN;
            float ur = (float)phr_a * (1.0f / (float)FREEZE_GRAIN_LEN);
            float war = hann_window(ur);
            float wbr = 1.0f - war;
            float sr = war * frz_q15_to_f(g_snap_r[phr_a]) + wbr * frz_q15_to_f(g_snap_r[phr_b]);

            lpl += lp_c * (sl - lpl);
            lpr += lp_c * (sr - lpr);

            float g = env * pad_lvl;
            l[i] += lpl * g;
            r[i] += lpr * g;

            ph++;
            if (ph >= FREEZE_GRAIN_LEN) ph = 0u;
        }
    }

    g_wr   = wr;
    g_ph   = ph;
    g_env  = env;
    g_lp_l = lpl;
    g_lp_r = lpr;
}
