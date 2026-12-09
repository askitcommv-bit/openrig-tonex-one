#ifndef NAM_DCB_H
#define NAM_DCB_H
/* DC blocker on a NAM engine's output (dsp.c), apart so the host tests run it (fw/tests/test_nam_dcb.c).
 *
 * A NAM capture puts out a steady offset even with no guitar: its level at silence, more for high
 * gain captures. At a preset switch the commit clears the cab, EQ and modulation memory to zero,
 * so the incoming capture's offset reaches a cleared cab as a step and the cab rings at its
 * speaker resonance, fed on into the reverb (GitHub #25, after the engine warm-up of nam_plan.h).
 *
 * A first-order high-pass at 5 Hz removes the offset (3 degrees of phase at the low E, nothing
 * audible). It starts settled: seeded with the engine's level at silence, its output is 0 for
 * that level from the first sample, so a switch never hands the cab a step. */

#define NAM_DCB_R 0.99934572f /* 1 - 2*pi*5/48000: 5 Hz corner at 48 kHz */

typedef struct {
    float x1; /* last input */
    float y1; /* last output */
} nam_dcb_t;

/* Settled at `level`: an input that stays at `level` comes out as 0 from the first sample. */
static inline void nam_dcb_seed(nam_dcb_t *s, float level) {
    s->x1 = level;
    s->y1 = 0.0f;
}

static inline void nam_dcb_run(nam_dcb_t *s, float *buf, int n) {
    float x1 = s->x1, y1 = s->y1;
    for (int i = 0; i < n; i++) {
        float x = buf[i];
        float y = x - x1 + NAM_DCB_R * y1;
        x1 = x;
        y1 = y;
        buf[i] = y;
    }
    s->x1 = x1;
    s->y1 = y1;
}

#endif
