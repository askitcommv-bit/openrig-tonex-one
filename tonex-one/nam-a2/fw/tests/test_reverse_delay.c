/* Host unit tests for the Reverse Delay (Delay model 7) in fw/fx.c, built with the host gcc:
 *   sh fw/tests/run_host_tests.sh
 * Reverse plays each chunk of Time backwards with two read heads half a chunk apart. These check
 * that a rising input comes back falling, that the line is sized for twice the Time, that the
 * turnarounds are silent (no clicks on a steady tone), and that Feedback and Mix still work. */
#include <math.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

#include "../fx.c"
#include "../fx_plate.c" /* fx.c's ITCM section reaches the Studio Plate / Cloud tank */
#include "../fx_spring.c"
#include "../fx_twin.c"
#include "still.h"
int cold_code_ready(void) { return 0; } /* no cold image on the PC: fx.c leaves fx_v16 alone */

int g_ext_itcm = 0;     /* cold.h: the cold blob's ITCM part (no Studio Plate / Cloud here) */

/* ---- stubs (only reached through functions the linker drops) --------------------------- */
int sdram_ok(void) { return 1; }
void *sdram_alloc(size_t n) { return calloc(1, n); }

static int g_failed;
#define CHECK(cond) do { if (!(cond)) { printf("  FAIL %s:%d  %s\n", __FILE__, __LINE__, #cond); g_failed = 1; } } while (0)

static fx_block_t rev_block(uint8_t time, uint8_t fb, uint8_t mix) {
    fx_block_t b = { 1u, 7u, { time, fb, mix, 127u } }; /* Tone up: the wet filter barely smooths */
    return b;
}

static void setup(const fx_block_t *b) {
    for (int k = 0; k < FX_TIME_INSTANCES; k++) {
        free(g_dly_sdram_l[k]);
        free(g_dly_sdram_r[k]);
        g_dly_sdram_l[k] = calloc(DELAY_SDRAM_SAMPLES, sizeof(fxs_t));
        g_dly_sdram_r[k] = calloc(DELAY_SDRAM_SAMPLES, sizeof(fxs_t));
    }
    g_dly_sdram_ok = 1u;
    dly_layout_reset();
    memset(&g_dly[0].wr, 0, sizeof(g_dly[0]) - offsetof(dly_inst_t, wr));
    fx_set_delay_needs(fx_delay_need(b, 0), 0u);
}

/* Runs n samples of x (mono, both sides) through instance 0; wet[] = output minus the dry input. */
static void run(const fx_block_t *b, const float *x, float *wet, int n) {
    float l[48], r[48];
    for (int o = 0; o < n; o += 48) {
        for (int i = 0; i < 48; i++) l[i] = r[i] = x[o + i];
        fx_process_delay_trails(0, l, r, still(b), 1);
        for (int i = 0; i < 48; i++) wet[o + i] = l[i] - x[o + i];
    }
}

static void test_line_holds_twice_the_time(void) {
    printf("the line is sized for twice the Time\n");
    fx_block_t b = rev_block(40u, 0u, 127u);
    setup(&b);
    uint32_t t = (uint32_t)(dly_time_ms(&b) * 48.0f);
    CHECK(fx_delay_need(&b, 0) == 2u * t + DLY_MARGIN);
    CHECK(g_dly[0].len >= 2u * t);
}

static void test_full_time_is_one_second_and_fits(void) {
    printf("Time spans 20 ms .. 1 s, and the longest fits the line whole\n");
    fx_block_t lo = rev_block(0u, 0u, 127u), hi = rev_block(127u, 0u, 127u);
    setup(&hi);
    CHECK(fabsf(dly_time_ms(&lo) - 20.0f) < 0.01f);
    CHECK(fabsf(dly_time_ms(&hi) - 1000.0f) < 0.01f);
    CHECK(fx_delay_need(&hi, 0) <= DELAY_SDRAM_SAMPLES);
    CHECK(g_dly[0].len >= fx_delay_need(&hi, 0)); /* not cut short: every chunk plays 1 s */
}

static void test_a_rising_input_comes_back_falling(void) {
    printf("a rising ramp comes back falling (played backwards)\n");
    fx_block_t b = rev_block(20u, 0u, 127u);
    setup(&b);
    int T = (int)(dly_time_ms(&b) * 48.0f);
    int n = ((6 * T) / 48 + 1) * 48;
    float *x = calloc((size_t)n, sizeof(float)), *w = calloc((size_t)n, sizeof(float));
    /* a sawtooth with period T: each chunk rises */
    for (int i = 0; i < n; i++) x[i] = 0.5f * (float)(i % T) / (float)T;
    run(&b, x, w, n);
    /* after the first two chunks the wet signal is the input backwards: mostly falling */
    int down = 0, up = 0;
    for (int i = 2 * T; i < n - 1; i++) {
        float d = w[i + 1] - w[i];
        if (d < -1e-5f) down++;
        else if (d > 1e-5f) up++;
    }
    printf("  falling steps %d, rising %d\n", down, up);
    CHECK(down > 3 * up);
    free(x); free(w);
}

static void test_turnarounds_are_silent(void) {
    printf("a steady tone has no clicks where the heads jump\n");
    fx_block_t b = rev_block(30u, 0u, 127u);
    setup(&b);
    int n = 48000;
    float *x = calloc((size_t)n, sizeof(float)), *w = calloc((size_t)n, sizeof(float));
    for (int i = 0; i < n; i++) x[i] = 0.5f * sinf(6.2831853f * 220.0f * (float)i / 48000.0f);
    run(&b, x, w, n);
    float worst = 0.0f;
    for (int i = 24000; i < n - 1; i++) {
        float d = fabsf(w[i + 1] - w[i]);
        if (d > worst) worst = d;
    }
    /* a 220 Hz sine at 0.5 steps at most 0.0144 per sample; a jump would be ~10x that */
    printf("  largest step %.4f\n", worst);
    CHECK(worst < 0.03f);
    free(x); free(w);
}

static void test_mix_zero_is_dry_and_feedback_repeats(void) {
    printf("Mix 0 leaves the dry signal; Feedback brings the chunk back again\n");
    fx_block_t b = rev_block(20u, 0u, 0u);
    setup(&b);
    int T = (int)(dly_time_ms(&b) * 48.0f);
    int n = ((10 * T) / 48 + 1) * 48;
    float *x = calloc((size_t)n, sizeof(float)), *w = calloc((size_t)n, sizeof(float));
    for (int i = 0; i < T; i++) x[i] = 0.5f * sinf(6.2831853f * 330.0f * (float)i / 48000.0f);
    run(&b, x, w, n);
    float e = 0.0f;
    for (int i = 0; i < n; i++) e += w[i] * w[i];
    CHECK(e < 1e-6f);

    b = rev_block(20u, 0u, 127u);
    setup(&b);
    run(&b, x, w, n);
    float late0 = 0.0f;
    for (int i = 5 * T; i < n; i++) late0 += w[i] * w[i];
    b = rev_block(20u, 100u, 127u);
    setup(&b);
    run(&b, x, w, n);
    float late1 = 0.0f;
    for (int i = 5 * T; i < n; i++) late1 += w[i] * w[i];
    printf("  energy after 5 chunks: no feedback %.5f, feedback %.5f\n", late0, late1);
    CHECK(late1 > 10.0f * late0 + 1e-4f);
    free(x); free(w);
}

int main(void) {
    test_line_holds_twice_the_time();
    test_full_time_is_one_second_and_fits();
    test_a_rising_input_comes_back_falling();
    test_turnarounds_are_silent();
    test_mix_zero_is_dry_and_feedback_repeats();
    printf(g_failed ? "test_reverse_delay: FAILED\n" : "test_reverse_delay: all passed\n");
    return g_failed;
}
