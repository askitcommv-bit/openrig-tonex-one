/* Host unit tests for the unified DAC + USB output-hold fade (fw/out_hold.h).
 * Built & run via: sh fw/tests/run_host_tests.sh */
#include <math.h>
#include <stdio.h>

#include "../out_hold.h"

static int g_failed;
#define CHECK(cond) do { if (!(cond)) { printf("  FAIL %s:%d  %s\n", __FILE__, __LINE__, #cond); g_failed = 1; } } while (0)

#define BLOCK 48

static void test_fade_out_hold_fade_in(void) {
    printf("8 ms fade-out -> digital silence -> 8 ms fade-in has zero clicks\n");
    float g = 1.0f, env[BLOCK], prev = 1.0f;

    /* Unity fast path when unheld */
    CHECK(out_hold_block(&g, 0u, env, BLOCK) == 1);
    for (int i = 0; i < BLOCK; i++) CHECK(env[i] == 1.0f);

    /* Request hold: reaches exact 0.0 on block 8 (384 samples = 8 ms) */
    for (int b = 0; b < 8; b++) {
        CHECK(out_hold_block(&g, 1u, env, BLOCK) == 0);
        for (int i = 0; i < BLOCK; i++) {
            float d = fabsf(env[i] - prev);
            CHECK(d <= OUT_HOLD_STEP + 1e-6f);
            CHECK(env[i] <= prev);
            prev = env[i];
        }
    }
    CHECK(g == 0.0f && prev == 0.0f);

    /* Stays exact 0.0 while held */
    for (int b = 0; b < 10; b++) {
        CHECK(out_hold_block(&g, 1u, env, BLOCK) == 0);
        for (int i = 0; i < BLOCK; i++) CHECK(env[i] == 0.0f);
    }

    /* Release hold: reaches exact 1.0 on block 8 (384 samples = 8 ms) */
    for (int b = 0; b < 8; b++) {
        CHECK(out_hold_block(&g, 0u, env, BLOCK) == 0);
        for (int i = 0; i < BLOCK; i++) {
            float d = fabsf(env[i] - prev);
            CHECK(d <= OUT_HOLD_STEP + 1e-6f);
            CHECK(env[i] >= prev);
            prev = env[i];
        }
    }
    CHECK(g == 1.0f && prev == 1.0f);
    CHECK(out_hold_block(&g, 0u, env, BLOCK) == 1);
}

static void test_mid_fade_reversal(void) {
    printf("reversing hold mid-fade never jumps\n");
    float g = 1.0f, env[BLOCK], prev = 1.0f;
    for (int b = 0; b < 3; b++) {
        (void)out_hold_block(&g, 1u, env, BLOCK);
        for (int i = 0; i < BLOCK; i++) {
            CHECK(fabsf(env[i] - prev) <= OUT_HOLD_STEP + 1e-6f);
            prev = env[i];
        }
    }
    CHECK(g > 0.5f && g < 0.7f);
    for (int b = 0; b < 5; b++) {
        (void)out_hold_block(&g, 0u, env, BLOCK);
        for (int i = 0; i < BLOCK; i++) {
            CHECK(fabsf(env[i] - prev) <= OUT_HOLD_STEP + 1e-6f);
            prev = env[i];
        }
    }
    CHECK(g == 1.0f);
}

int main(void) {
    test_fade_out_hold_fade_in();
    test_mid_fade_reversal();
    if (g_failed) return 1;
    printf("test_out_hold: OK\n");
    return 0;
}
