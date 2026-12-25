/* Host unit tests for the delay lines in fw/fx.c, built with the host gcc:
 *   sh fw/tests/run_host_tests.sh
 * A delay plays on the whole of its SDRAM line and never clears it (that took up to 0.7 ms, a click
 * on preset switches): it knows how much it has put in, and older memory reads as silence. These check
 * that nothing old is ever heard, whatever the memory holds, and that a new Time is no click.
 * fx.c is included directly so its static state can be set up; only the SDRAM delay path runs
 * (the OCRAM effect block sits at a fixed device address, never touched here). */
#include <math.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

#define FX_MTAP_PREFETCH 1
#include "../fx.c"
#include "still.h"
#include "../fx_plate.c" /* fx.c's ITCM section reaches the Studio Plate / Cloud tank */
#include "../fx_spring.c"
#include "../fx_twin.c"
int cold_code_ready(void) { return 1; } /* 4-Tap with its own taps */
void fx_v16_reset_state(void) {}
int  fx_v16_clear_dirty_step(uint32_t *r, uint32_t *o, uint32_t n) { (void)r; (void)o; (void)n; return 1; }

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

#define B DSP_BLOCK_SIZE
enum { TAPE = 0, PINGPONG, DIGITAL, BBD, MODULATED, SLAPBACK, FOURTAP, REVERSE, MODELS };

/* Lines full of noise, nothing playing */
static void setup(void) {
    for (int k = 0; k < FX_TIME_INSTANCES; k++) {
        free(g_dly_sdram_l[k]);
        free(g_dly_sdram_r[k]);
        g_dly_sdram_l[k] = g_dly_sdram_r[k] = NULL;
    }
    CHECK(dly_sdram_claim() == 1);
    g_dly_sdram_ok = 1u;
    dly_layout_reset();
}

/* `ms` of a delay fed with a sine of `amp`: the loudest sample, and the biggest second difference
 * (a click stands out there: the sine itself has next to none) */
typedef struct { float peak, bend; } heard_t;
static heard_t run(int inst, const fx_block_t *b, int ms, float amp) {
    static uint32_t n;
    static float y1, y2;
    heard_t h = { 0.0f, 0.0f };
    if (amp == 0.0f) y1 = y2 = 0.0f;
    for (int k = 0; k < ms * 48 / B; k++) {
        float l[B], r[B];
        for (int i = 0; i < B; i++) l[i] = r[i] = amp * sinf(6.2831853f * 110.0f / 48000.0f * (float)(n++ % 4800u)); /* 11 whole waves */
        fx_set_delay_needs(inst == 0 ? fx_delay_need(b, 0) : 0u, inst == 1 ? fx_delay_need(b, 1) : 0u);
        fx_process_delay(inst, l, r, still(b));
        for (int i = 0; i < B; i++) {
            const float bend = fabsf(l[i] - 2.0f * y1 + y2);
            if (fabsf(l[i]) > h.peak) h.peak = fabsf(l[i]);
            if (fabsf(r[i]) > h.peak) h.peak = fabsf(r[i]);
            if (bend > h.bend) h.bend = bend;
            y2 = y1; y1 = l[i];
        }
    }
    return h;
}

static fx_block_t delay(int model, int time) {
    return (fx_block_t){ .enabled = 1, .model = (uint8_t)model, .p = { (uint8_t)time, 90, 90, 64 } };
}

static void test_only_its_own_echoes(void) {
    printf("a delay that starts plays silence, not what the memory held\n");
    for (int m = 0; m < MODELS; m++) {
        setup();
        const fx_block_t b = delay(m, 127);
        for (int inst = 0; inst < FX_TIME_INSTANCES; inst++) CHECK(run(inst, &b, 2500, 0.0f).peak == 0.0f);
    }
}

static void test_off_then_on(void) {
    printf("a delay turned off and on again does not bring its old echoes back\n");
    for (int m = 0; m < MODELS; m++) {
        setup();
        const fx_block_t b = delay(m, 80);
        CHECK(run(0, &b, 2500, 0.3f).peak > 0.25f);
        fx_set_delay_needs(0u, 0u);
        g_dly[0].in_slew = 0.0f;
        CHECK(run(0, &b, 2500, 0.0f).peak < 1e-6f);
    }
}

static void test_wipe(void) {
    printf("a wiped line (another delay model) is silent\n");
    setup();
    const fx_block_t b = delay(DIGITAL, 80);
    run(0, &b, 1000, 0.3f);
    fx_delay_request_clear(0);
    CHECK(run(0, &b, 2500, 0.0f).peak < 1e-6f);
}

static void test_longer_time_keeps_the_echoes(void) {
    printf("a longer Time plays what came before, without a hole\n");
    setup();
    fx_block_t b = delay(DIGITAL, 30);
    b.p[1] = 0;
    run(0, &b, 1500, 0.3f);
    CHECK(g_dly[0].heard >= 72000u);
    b.p[0] = 90;
    run(0, &b, 11, 0.3f);
    float low = 1.0f;
    for (int k = 0; k < 20; k++) { const float p = run(0, &b, 10, 0.3f).peak; if (p < low) low = p; }
    CHECK(g_dly[0].at == (uint32_t)(dly_time_ms(&b) * 48.0f) && g_dly[0].swap == 0u);
    CHECK(low > 0.1f);
}

static void test_new_time_is_no_click(void) {
    printf("turning Time, or a jump to another one, is no click\n");
    for (int m = 0; m < MODELS; m++) {
        setup();
        fx_block_t b = delay(m, 40);
        run(0, &b, 3000, 0.3f);
        const float calm = run(0, &b, 1000, 0.3f).bend;
        float worst = 0.0f;
        for (int t = 40; t <= 110; t++) { b.p[0] = (uint8_t)t; const float x = run(0, &b, 8, 0.3f).bend; if (x > worst) worst = x; }
        for (int t = 0; t < 8; t++) { b.p[0] = (t & 1) ? 100 : 30; const float x = run(0, &b, 60, 0.3f).bend; if (x > worst) worst = x; }
        printf("  model %d: bend %.5f, while it changes %.5f\n", m, (double)calm, (double)worst);
        CHECK(worst < 0.0006f);
    }
}

static void test_reset_leaves_the_lines_alone(void) {
    printf("a full reset has nothing to clear in the delay lines\n");
    setup();
    fx_reset_job_t job = { 3u, 0u, 0u, 0u };
    uint32_t steps = 0u;
    for (int k = 0; k < FX_TIME_INSTANCES; k++) g_plate_sdram[k] = NULL;
    while (fx_reset_clear_region_step(&job, 12288u)) steps++;
    CHECK(steps == FX_TIME_INSTANCES);
}

int main(void) {
    test_only_its_own_echoes();
    test_off_then_on();
    test_wipe();
    test_longer_time_keeps_the_echoes();
    test_new_time_is_no_click();
    test_reset_leaves_the_lines_alone();
    printf(g_failed ? "test_delay_memory: FAILED\n" : "test_delay_memory: all passed\n");
    return g_failed;
}
