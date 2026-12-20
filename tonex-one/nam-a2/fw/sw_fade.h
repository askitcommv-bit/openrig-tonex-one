#ifndef SW_FADE_H
#define SW_FADE_H
/* Preset-switch fade level (dsp.c), apart so the host tests run it (fw/tests/test_switch_fade.c).
 *
 * One phase t in [0, 1] gives the level, smoothstep(t). t only ever moves from where it is: a
 * switch that lands during a fade (scrolling through presets) carries on from the level being
 * heard, where restarting a fade jumps straight to full level, and a jump in level is a click. */

#define SW_FADE_UP_STEP   (1.0f / 480.0f) /* 0 -> 1 in 10 ms at 48 kHz */
#define SW_FADE_DOWN_STEP (1.0f / 384.0f) /* 1 -> 0 in  8 ms */

typedef enum { SW_FADE_UP = 0, SW_FADE_DOWN = 1, SW_FADE_ZERO = 2 } sw_fade_dir_t;

#if defined(__GNUC__)
static inline __attribute__((always_inline)) float sw_fade_shape(float t) { return t * t * (3.0f - 2.0f * t); }
#else
static inline float sw_fade_shape(float t) { return t * t * (3.0f - 2.0f * t); }
#endif

/* Moves *t one sample at a time in `dir`, writing the level of each sample to env[0..n).
 * Returns 1 when *t has reached that direction's end (1 going up, 0 going down or held). */
static inline int sw_fade_block(float *t, sw_fade_dir_t dir, float *env, int n) {
    float x = *t;
    for (int i = 0; i < n; i++) {
        if (dir == SW_FADE_UP) {
            x += SW_FADE_UP_STEP;
            if (x > 1.0f) x = 1.0f;
        } else if (dir == SW_FADE_DOWN) {
            x -= SW_FADE_DOWN_STEP;
            if (x < 0.0f) x = 0.0f;
        } else {
            x = 0.0f;
        }
        env[i] = sw_fade_shape(x);
    }
    *t = x;
    return (dir == SW_FADE_UP) ? (x >= 1.0f) : (x <= 0.0f);
}

#endif
