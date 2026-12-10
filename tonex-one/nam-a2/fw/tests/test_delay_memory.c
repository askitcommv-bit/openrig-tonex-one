/* Host unit tests for the delay-line memory bookkeeping in fw/fx.c, built with the host gcc:
 *   sh fw/tests/run_host_tests.sh
 * Clearing a delay line inside an audio block was a click on preset switches (a 600 ms line is
 * 115 KB of SDRAM, ~0.4 ms). These check that a line only clears what may hold old echoes, that
 * memory a delay gives up is tidied in the background, and that no old echo ever survives.
 * fx.c is included directly so its static state can be set up; only the SDRAM delay path runs
 * (the OCRAM effect block sits at a fixed device address, never touched here). */
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

#include "../fx.c"
#include "../fx_plate.c" /* fx.c's ITCM section reaches the Studio Plate / Cloud tank */

int g_ext_itcm = 0;     /* cold.h: the cold blob's ITCM part (no Studio Plate / Cloud here) */

/* ---- stubs (only reached through functions the linker drops) --------------------------- */
int sdram_ok(void) { return 1; }
/* Real SDRAM is not zero after power-up: hand out memory full of noise, like the chip does. */
void *sdram_alloc(size_t n) {
    uint8_t *p = malloc(n);
    for (size_t i = 0; p && i < n; i++) p[i] = (uint8_t)(rand() & 0xFF);
    return p;
}

/* ---- helpers -------------------------------------------------------------------------- */
static int g_failed;
#define CHECK(cond) do { if (!(cond)) { printf("  FAIL %s:%d  %s\n", __FILE__, __LINE__, #cond); g_failed = 1; } } while (0)

static void setup(void) {
    for (int k = 0; k < FX_TIME_INSTANCES; k++) {
        free(g_dly_sdram_l[k]);
        free(g_dly_sdram_r[k]);
        g_dly_sdram_l[k] = calloc(DELAY_SDRAM_SAMPLES, sizeof(fxs_t));
        g_dly_sdram_r[k] = calloc(DELAY_SDRAM_SAMPLES, sizeof(fxs_t));
    }
    g_dly_sdram_ok = 1u;
    dly_layout_reset(); /* what the end of a full reset does: every line silent */
}

/* Plays a delay: writes "echoes" (non-zero) over the ring it owns now. */
static void play(int k) {
    dly_inst_t *D = &g_dly[k];
    for (uint32_t i = 0; i < D->len; i++) { D->buf_l[i] = 1000; D->buf_r[i] = -1000; }
}

/* Number of non-zero samples of line k in [from, to). */
static uint32_t loud(int k, uint32_t from, uint32_t to) {
    uint32_t n = 0;
    for (uint32_t i = from; i < to; i++) n += (g_dly_sdram_l[k][i] != 0) + (g_dly_sdram_r[k][i] != 0);
    return n;
}

static void tidy_all(void) {
    for (int guard = 0; guard < 1000 && fx_background_step(4096u); guard++) {}
}

static void test_after_reset_clears_nothing(void) {
    printf("after a full reset a delay starts without clearing (memory is silent)\n");
    setup();
    for (int k = 0; k < FX_TIME_INSTANCES; k++) CHECK(g_dly[k].dirty == 0u);
    fx_set_delay_needs(29000u, 0u);
    CHECK(g_dly[0].len == 29000u && g_dly[0].dirty == 29000u);
    CHECK(fx_background_step(4096u) == 0); /* nothing to tidy: the line is all in use */
}

static void test_off_then_on_finds_silence(void) {
    printf("a delay turned off is tidied in the background; turning it on later finds silence\n");
    setup();
    fx_set_delay_needs(29000u, 0u);
    play(0);
    fx_set_delay_needs(0u, 0u);            /* off and silent: frees its memory */
    CHECK(g_dly[0].dirty == 29000u);       /* the echoes are still in memory */
    tidy_all();
    CHECK(g_dly[0].dirty == 0u);
    CHECK(loud(0, 0u, 29000u) == 0u);
    fx_set_delay_needs(40000u, 0u);
    CHECK(loud(0, 0u, 40000u) == 0u);
}

static void test_grow_before_tidy_clears_old_echoes(void) {
    printf("growing over memory not tidied yet clears it, so no old echo plays\n");
    setup();
    fx_set_delay_needs(20000u, 0u);
    play(0);
    fx_set_delay_needs(5000u, 0u);         /* shrink: [5000, 20000) holds old echoes */
    CHECK(fx_background_step(4096u) == 1); /* one chunk tidied, from the top */
    CHECK(g_dly[0].dirty == 20000u - 4096u);
    fx_set_delay_needs(30000u, 0u);        /* grow before the tidy is done */
    CHECK(loud(0, 0u, 5000u) == 2u * 5000u); /* its own echoes play on */
    CHECK(loud(0, 5000u, 30000u) == 0u);     /* nothing old in what it gained */
    CHECK(g_dly[0].dirty == 30000u);
}

static void test_shrink_tidies_the_rest(void) {
    printf("a shortened delay keeps its echoes; what it gave up is tidied\n");
    setup();
    fx_set_delay_needs(0u, 30000u);
    play(1);
    fx_set_delay_needs(0u, 10000u);
    tidy_all();
    CHECK(g_dly[1].dirty == 10000u);
    CHECK(loud(1, 0u, 10000u) == 2u * 10000u);
    CHECK(loud(1, 10000u, DELAY_SDRAM_SAMPLES) == 0u);
}

static void test_reset_job_clears_only_what_was_used(void) {
    printf("a full reset (trails off) clears what the delays used, no more\n");
    setup();
    fx_set_delay_needs(12000u, 3000u);
    play(0);
    play(1);
    /* the SDRAM part of the reset job: regions 3.. (the OCRAM ones sit at device addresses) */
    fx_reset_job_t job = { 3u, 0u };
    uint32_t bytes = 0u, steps = 0u;
    uint8_t *p;
    uint32_t n;
    while (fx_reset_region(job.region, &p, &n)) {
        if (job.off == 0u) bytes += n;
        uint32_t c = n - job.off;
        if (c > 12288u) c = 12288u;
        memset(p + job.off, 0, c);
        job.off += c;
        if (job.off >= n) { job.region++; job.off = 0u; }
        steps++;
    }
    CHECK(bytes == 2u * (12000u + 3000u) * sizeof(int16_t));
    CHECK(loud(0, 0u, DELAY_SDRAM_SAMPLES) == 0u);
    CHECK(loud(1, 0u, DELAY_SDRAM_SAMPLES) == 0u);
    CHECK(steps < 10u); /* full lines would take 32 steps */
}

static void test_power_up_noise_is_cleared(void) {
    printf("at power-up SDRAM holds noise: claiming the lines clears it, so a delay that starts on is silent\n");
    for (int k = 0; k < FX_TIME_INSTANCES; k++) {
        free(g_dly_sdram_l[k]); free(g_dly_sdram_r[k]);
        g_dly_sdram_l[k] = g_dly_sdram_r[k] = NULL;
    }
    CHECK(dly_sdram_claim() == 1);
    g_dly_sdram_ok = 1u;
    dly_layout_reset();
    fx_set_delay_needs(DELAY_SDRAM_SAMPLES, DELAY_SDRAM_SAMPLES); /* both delays on, longest time */
    CHECK(loud(0, 0u, DELAY_SDRAM_SAMPLES) == 0u);
    CHECK(loud(1, 0u, DELAY_SDRAM_SAMPLES) == 0u);
}

int main(void) {
    test_power_up_noise_is_cleared();
    test_after_reset_clears_nothing();
    test_off_then_on_finds_silence();
    test_grow_before_tidy_clears_old_echoes();
    test_shrink_tidies_the_rest();
    test_reset_job_clears_only_what_was_used();
    printf(g_failed ? "test_delay_memory: FAILED\n" : "test_delay_memory: all passed\n");
    return g_failed;
}
