/* Host unit tests for clickless Delay / Reverb switching (fw/fx.c), built with the
 * host gcc: sh fw/tests/run_host_tests.sh
 * A step in the input of a delay line or reverb comes back in every echo. A steady 200 Hz tone with
 * harmonics plays, the block's input goes off and on again, and the output's third difference (a jump
 * stands out in it) may not exceed that of steady playing. */
#include <math.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

#include "../fx.c"
#include "../fx_plate.c"
#include "../fx_spring.c"
#include "../fx_twin.c"
#include "still.h"

int g_ext_itcm = 0;
int sdram_ok(void) { return 1; }
int cold_code_ready(void) { return 1; }
void *sdram_alloc(size_t n) { return calloc(1, n); }

static int g_failed;
#define CHECK(cond) do { if (!(cond)) { printf("  FAIL %s:%d  %s\n", __FILE__, __LINE__, #cond); g_failed = 1; } } while (0)

#define BLOCKS 1500 /* 1.5 s */
#define OFF_AT 600
#define ON_AT  1100
static float g_out[BLOCKS * 48];

static float d3_peak(int from, int to) {
    float m = 0.0f;
    for (int n = from; n < to; n++) {
        float d = fabsf(g_out[n + 2] - 3.0f * g_out[n + 1] + 3.0f * g_out[n] - g_out[n - 1]);
        if (d > m) m = d;
    }
    return m;
}

typedef void (*proc_fn)(int, float *, float *, const fx_run_t *, int);

/* dB of the largest jump from the switch on, over steady playing */
static float run(proc_fn proc, const fx_block_t *b) {
    for (int k = 0; k < BLOCKS; k++) {
        float l[48], r[48];
        for (int i = 0; i < 48; i++) {
            int n = (k * 48 + i) % 240;
            float x = 0.0f;
            for (int h = 1; h <= 20; h++) x += sinf(2.0f * 3.14159265f * (float)(h * n) / 240.0f) / (float)h;
            l[i] = r[i] = 0.15f * x;
        }
        proc(0, l, r, still(b), k < OFF_AT || k >= ON_AT);
        memcpy(&g_out[k * 48], l, sizeof l);
    }
    float steady = d3_peak((OFF_AT - 250) * 48, OFF_AT * 48 - 4);
    return 20.0f * log10f(d3_peak(OFF_AT * 48 - 4, BLOCKS * 48 - 3) / steady);
}

int main(void) {
    for (int k = 0; k < FX_TIME_INSTANCES; k++) {
        g_dly_sdram_l[k] = calloc(DELAY_SDRAM_SAMPLES, sizeof(fxs_t));
        g_dly_sdram_r[k] = calloc(DELAY_SDRAM_SAMPLES, sizeof(fxs_t));
        g_rev[k].t = calloc(1, sizeof(rev_tank_t));
    }
    g_dly_sdram_ok = 1u;
    dly_layout_reset();
    fx_set_time_fx_level(1.0f);

    fx_block_t dly = { 1, 2u, { 18, 20, 120, 100 } }; /* Digital, ~300 ms */
    fx_set_delay_needs(fx_delay_need(&dly, 0), 0u);
    float db = run(fx_process_delay_trails, &dly);
    printf("delay off and on: %+.1f dB\n", db);
    CHECK(db < 4.0f);

    g_fx_tone.flags |= FX_TONE_FLAG_KILL_DRY;
    dly_clear_inst(&g_dly[0]);
    db = run(fx_process_delay_trails, &dly);
    printf("delay with Kill Dry off and on: %+.1f dB\n", db);
    CHECK(db < 4.0f);
    g_fx_tone.flags &= (uint8_t)~FX_TONE_FLAG_KILL_DRY;

    fx_block_t rev = { 1, 0u, { 100, 60, 64, 96 } }; /* Hall, Mix 50% (dry stays 100% on/off) */
    db = run(fx_process_reverb_trails, &rev);
    printf("reverb off and on: %+.1f dB\n", db);
    CHECK(db < 4.0f);

    printf(g_failed ? "test_block_onoff: FAILED\n" : "test_block_onoff: OK\n");
    return g_failed;
}
