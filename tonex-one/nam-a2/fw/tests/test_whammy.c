/* Host unit tests for continuous Whammy Pitch Shift (FX_PITCH model 4) in fw/fx.c:
 *   - Exact -12.0 / 0.0 / +12.0 st endpoints & center (p0 = 0, 64, 127)
 *   - Continuous fractional ratios between integer semitones (no integer staircase)
 *   - Smooth, click-free expression sweep across unison (0.0 st) from -12 st to +12 st
 */
#include <math.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

#include "../fx.c"
#include "../fx_plate.c"
#include "../fx_spring.c"
#include "../fx_twin.c"
#include "still.h"
int cold_code_ready(void) { return 0; } /* no cold image on the PC: fx.c leaves fx_v16 alone */

int g_ext_itcm = 1;
int sdram_ok(void) { return 0; }
void *sdram_alloc(size_t n) { (void)n; return NULL; }

static int g_failed;
#define CHECK(cond) do { if (!(cond)) { printf("  FAIL %s:%d  %s\n", __FILE__, __LINE__, #cond); g_failed = 1; } } while (0)

#define INST 1
static long g_t;

static void setup(void) {
    memset(g_pitch, 0, sizeof(g_pitch));
    memset(g_pitch_buf_b, 0, sizeof(g_pitch_buf_b));
    g_pitch[INST].buf = g_pitch_buf_b;
    g_t = 0;
}

static void run_sine(fx_block_t *b, float f_in, int blocks, float *out) {
    float l[48], r[48];
    for (int k = 0; k < blocks; k++) {
        for (int i = 0; i < 48; i++) {
            float s = 0.4f * sinf(6.2831853f * f_in * (float)(g_t + i) / 48000.0f);
            l[i] = r[i] = s;
        }
        fx_process_pitch(7, INST, l, r, still(b));
        if (out) memcpy(out + k * 48, l, sizeof(l));
        g_t += 48;
    }
}

static float measure_freq(const float *x, int from, int to) {
    int first = -1, last = -1, n = 0;
    for (int i = from + 1; i < to; i++) {
        if (x[i - 1] < 0.0f && x[i] >= 0.0f) {
            if (first < 0) first = i;
            last = i;
            n++;
        }
    }
    return (n > 1) ? (float)(n - 1) * 48000.0f / (float)(last - first) : 0.0f;
}

static void test_endpoints_and_center(void) {
    printf("whammy endpoints and center: p0=0 (-12 st), 64 (0 st), 127 (+12 st)\n");
    const uint8_t p0s[3] = { 0u, 64u, 127u };
    const float   exp_hz[3] = { 110.0f, 220.0f, 440.0f };
    float *y = calloc(48 * 300, sizeof(float));
    for (int c = 0; c < 3; c++) {
        setup();
        fx_block_t b = { 1u, 4u, { p0s[c], 127u, 127u, 64u } };
        run_sine(&b, 220.0f, 300, y);
        float f = measure_freq(y, 120 * 48, 300 * 48);
        printf("  p0=%3u -> %.2f Hz (expected %.1f Hz)\n", p0s[c], f, exp_hz[c]);
        CHECK(fabsf(f - exp_hz[c]) < 4.0f);
    }
    free(y);
}

static void test_continuous_fractional_steps(void) {
    printf("whammy continuous fractional pitch across p0=64..70 (no integer staircase)\n");
    float prev_semi = -99.0f;
    float *y = calloc(48 * 1200, sizeof(float));
    for (uint8_t p0 = 64u; p0 <= 70u; p0++) {
        setup();
        fx_block_t b = { 1u, 4u, { p0, 127u, 127u, 0u } }; /* fast window so >=1 full SOLA cycle fits */
        run_sine(&b, 440.0f, 1200, y);
        float f = measure_freq(y, 200 * 48, 1200 * 48);
        float semi = 12.0f * log2f(f / 440.0f);
        float exp_semi = (float)((int)p0 - 64) * (12.0f / 63.0f);
        printf("  p0=%2u -> %+5.2f st (expected %+5.2f st, %.2f Hz)\n", p0, semi, exp_semi, f);
        CHECK(fabsf(semi - exp_semi) < 0.08f);
        CHECK(semi > prev_semi + 0.10f); /* strictly monotonic ~0.19 st per CC step */
        prev_semi = semi;
    }
    free(y);
}

static void test_smooth_sweep_across_unison(void) {
    printf("whammy smooth sweep -12 st -> +12 st crossing unison without clicks\n");
    setup();
    fx_block_t b = { 1u, 4u, { 0u, 127u, 127u, 64u } };
    float *y = calloc(48 * 500, sizeof(float));
    /* Warm up at -12 st for 100 ms */
    run_sine(&b, 220.0f, 100, NULL);
    /* Sweep p0 smoothly from 0 to 127 over 400 ms (includes crossing unison at p0=64) */
    for (int k = 0; k < 400; k++) {
        b.p[0] = (uint8_t)((k * 127) / 399);
        run_sine(&b, 220.0f, 1, y + k * 48);
    }
    /* Hold at +12 st for 100 ms */
    b.p[0] = 127u;
    run_sine(&b, 220.0f, 100, y + 400 * 48);

    float max_step = 0.0f;
    for (int i = 1; i < 400 * 48; i++) {
        float d = fabsf(y[i] - y[i - 1]);
        if (d > max_step) max_step = d;
    }
    float f_end = measure_freq(y, 430 * 48, 500 * 48);
    printf("  sweep max |dy| = %.4f (sine peak 0.40), settled = %.1f Hz\n", max_step, f_end);
    /* A 440 Hz 0.4-amp sine has natural max sample delta ~0.023; click-free SOLA stays well under 0.12 */
    CHECK(max_step < 0.12f);
    CHECK(fabsf(f_end - 440.0f) < 6.0f);
    free(y);
}

int main(void) {
    test_endpoints_and_center();
    test_continuous_fractional_steps();
    test_smooth_sweep_across_unison();
    printf(g_failed ? "FAILED\n" : "ALL PASSED\n");
    return g_failed;
}
