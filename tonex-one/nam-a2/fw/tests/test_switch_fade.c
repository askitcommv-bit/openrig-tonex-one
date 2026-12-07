/* Host unit tests for the preset-switch fade (fw/sw_fade.h), built with the host gcc:
 *   sh fw/tests/run_host_tests.sh
 * A jump in the fade level is a click. These check that the level only ever moves by a small step
 * per sample, also when a switch lands in the middle of a fade (scrolling through presets). */
#include <math.h>
#include <stdio.h>
#include <stdlib.h>

#include "../sw_fade.h"

static int g_failed;
#define CHECK(cond) do { if (!(cond)) { printf("  FAIL %s:%d  %s\n", __FILE__, __LINE__, #cond); g_failed = 1; } } while (0)

#define BLOCK 48
/* smoothstep's steepest slope is 1.5: the largest level change one step of t can make */
#define MAX_UP_STEP   (1.5f * SW_FADE_UP_STEP + 1e-6f)
#define MAX_DOWN_STEP (1.5f * SW_FADE_DOWN_STEP + 1e-6f)

/* Runs `blocks` blocks in `dir`, returning the largest level change between two samples (the
 * first one measured against `*prev`), and the block index where the end was reported (-1). */
static float run(float *t, float *prev, sw_fade_dir_t dir, int blocks, int *end_block) {
    float env[BLOCK], worst = 0.0f;
    *end_block = -1;
    for (int b = 0; b < blocks; b++) {
        int end = sw_fade_block(t, dir, env, BLOCK);
        for (int i = 0; i < BLOCK; i++) {
            float d = fabsf(env[i] - *prev);
            if (d > worst) worst = d;
            *prev = env[i];
        }
        if (end && *end_block < 0) *end_block = b;
    }
    return worst;
}

static void test_full_fades(void) {
    printf("full fade down then up: lengths and smoothness\n");
    float t = 1.0f, prev = 1.0f;
    int end;
    float w = run(&t, &prev, SW_FADE_DOWN, 8, &end);
    CHECK(end == 7);                 /* 384 samples = 8 blocks: the end lands on the 8th */
    CHECK(t == 0.0f && prev == 0.0f);
    CHECK(w <= MAX_DOWN_STEP);
    w = run(&t, &prev, SW_FADE_UP, 10, &end);
    CHECK(end == 9);                 /* 480 samples = 10 blocks */
    CHECK(t == 1.0f && prev == 1.0f);
    CHECK(w <= MAX_UP_STEP);
}

static void test_reversal_mid_fade(void) {
    printf("a switch during the fade-in turns it round from the level heard\n");
    float t = 0.0f, prev = 0.0f;
    int end;
    float w = run(&t, &prev, SW_FADE_UP, 4, &end);   /* fade-in 40% done */
    CHECK(end < 0);
    w = fmaxf(w, run(&t, &prev, SW_FADE_DOWN, 2, &end));
    CHECK(end < 0);                  /* not at 0.0 yet: carries on down from where it was */
    CHECK(t > 0.0f && t < 0.5f);
    w = fmaxf(w, run(&t, &prev, SW_FADE_DOWN, 8, &end));
    CHECK(end >= 0 && t == 0.0f);
    CHECK(w <= MAX_DOWN_STEP);
}

static void test_held_at_zero(void) {
    printf("held at 0.0 while the preset is put in place, then up\n");
    float t = 0.0f, prev = 0.0f, env[BLOCK];
    int end;
    for (int b = 0; b < 30; b++) {
        CHECK(sw_fade_block(&t, SW_FADE_ZERO, env, BLOCK) == 1);
        for (int i = 0; i < BLOCK; i++) CHECK(env[i] == 0.0f);
    }
    float w = run(&t, &prev, SW_FADE_UP, 10, &end);
    CHECK(end == 9 && w <= MAX_UP_STEP);
}

static void test_scrolling(void) {
    printf("random switches every 1..12 blocks never jump\n");
    srand(12345u);
    float t = 1.0f, prev = 1.0f, worst = 0.0f;
    for (int k = 0; k < 5000; k++) {
        sw_fade_dir_t dir = (rand() & 1) ? SW_FADE_UP : SW_FADE_DOWN;
        int end;
        worst = fmaxf(worst, run(&t, &prev, dir, 1 + rand() % 12, &end));
        CHECK(t >= 0.0f && t <= 1.0f);
    }
    CHECK(worst <= MAX_DOWN_STEP);
}

static void test_shape(void) {
    printf("shape: 0 and 1 at the ends, monotonic between\n");
    CHECK(sw_fade_shape(0.0f) == 0.0f);
    CHECK(sw_fade_shape(1.0f) == 1.0f);
    float last = 0.0f;
    for (int i = 1; i <= 1000; i++) {
        float v = sw_fade_shape((float)i / 1000.0f);
        CHECK(v >= last);
        last = v;
    }
}

int main(void) {
    test_full_fades();
    test_reversal_mid_fade();
    test_held_at_zero();
    test_scrolling();
    test_shape();
    printf(g_failed ? "test_switch_fade: FAILED\n" : "test_switch_fade: all passed\n");
    return g_failed;
}
