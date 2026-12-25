/* Host test: the faster Pitch paths (FX_PITCH_SOLA_COPY, FX_HARM_TAU4) sound exactly like the plain
 * ones while the player turns knobs and changes Pitch models mid-note: random parameter and model
 * changes every 20..300 blocks, the same sequence through the old and the new paths, output compared
 * bit for bit.  sh fw/tests/run_host_tests.sh */
#ifndef FX_PITCH_SOLA_COPY
#define FX_PITCH_SOLA_COPY 1
#endif
#ifndef FX_HARM_TAU4
#define FX_HARM_TAU4 1
#endif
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

static uint32_t g_r;
static uint32_t rnd(void) { g_r = g_r * 1664525u + 1013904223u; return g_r >> 8; }
static uint8_t rcc(void) { return (uint8_t)(rnd() % 128u); }
/* Next change 20..300 blocks away (0.02..0.3 s): knob turns and model changes while a note rings */
static int next_change(void) { return 20 + (int)(rnd() % 281u); }

/* A guitar-like source: notes gliding between 70 and 440 Hz, with gaps, plus a little noise */
static uint32_t g_src_r;
static double g_ph;
static void source(int k, float l[48], float r[48]) {
    for (int i = 0; i < 48; i++) {
        double t = (double)(k * 48 + i) / 48000.0;
        double f = 70.0 * pow(2.0, 2.65 * (0.5 + 0.5 * sin(0.37 * t)));
        g_ph += 6.283185307 * f / 48000.0;
        g_src_r = g_src_r * 1664525u + 1013904223u;
        float n = ((float)(g_src_r >> 8) / 16777216.0f - 0.5f) * 0.02f;
        float env = (k % 900 < 750) ? 1.0f : 0.0f;
        l[i] = env * (float)(0.3 * sin(g_ph) + 0.12 * sin(2.0 * g_ph) + 0.06 * sin(3.0 * g_ph)) + n;
        r[i] = 0.9f * l[i];
    }
}
static void source_reset(uint32_t seed) { g_src_r = seed; g_ph = 0.0; }

enum { BLOCKS = 6000 };                  /* 6 s per run */
static float g_out[2][2][BLOCKS * 48];

/* ---- Pitch: all eight models, instance 1 (instance 0's ring sits at a device address) ---- */
static int run_pitch(int fast, uint32_t seed, float *ol, float *or_) {
    memset(g_pitch, 0, sizeof(g_pitch));
    memset(g_pitch_buf_b, 0, sizeof(g_pitch_buf_b));
    g_pitch[1].buf = g_pitch_buf_b;
    g_sola_copy = fast;
    g_harm_tau4 = fast;
    g_r = seed; source_reset(seed ^ 0x55u);
    fx_block_t b = { 1u, (uint8_t)((FXCAT_PITCH << 3) | (rnd() % 8u)), { rcc(), rcc(), rcc(), rcc() } };
    int changes = 0, at = next_change();
    for (int k = 0; k < BLOCKS; k++) {
        if (k == at) {
            if (rnd() % 4u == 0u) b.model = (uint8_t)((FXCAT_PITCH << 3) | (rnd() % 8u));
            b.p[rnd() % 4u] = rcc();
            if (rnd() % 3u == 0u) b.p[rnd() % 4u] = rcc();
            changes++; at = k + next_change();
        }
        float l[48], r[48];
        source(k, l, r);
        fx_process_pitch(9, 1, l, r, still(&b));
        memcpy(ol + k * 48, l, sizeof l);
        memcpy(or_ + k * 48, r, sizeof r);
    }
    g_sola_copy = 1; g_harm_tau4 = 1;
    return changes;
}

typedef int (*runner_t)(int, uint32_t, float *, float *);
static void compare(const char *name, runner_t run, int seeds) {
    printf("%s: random knob and model changes, old and new paths\n", name);
    for (int s = 0; s < seeds; s++) {
        uint32_t seed = 1000u + 7919u * (uint32_t)s;
        int ch = run(0, seed, g_out[0][0], g_out[0][1]);
        run(1, seed, g_out[1][0], g_out[1][1]);
        int same = memcmp(g_out[0], g_out[1], sizeof g_out[0]) == 0;
        float pk = 0.0f; int finite = 1;
        for (int i = 0; i < BLOCKS * 48; i++) {
            float a = fabsf(g_out[1][0][i]);
            if (!isfinite(a)) finite = 0; else if (a > pk) pk = a;
        }
        if (!same) {
            int i = 0;
            while (i < BLOCKS * 48 && g_out[0][0][i] == g_out[1][0][i] && g_out[0][1][i] == g_out[1][1][i]) i++;
            printf("  seed %u: %d changes, first difference at block %d\n", seed, ch, i / 48);
        } else {
            printf("  seed %-6u %3d changes  peak %.3f  same\n", seed, ch, (double)pk);
        }
        CHECK(same);
        CHECK(finite);
        CHECK(pk > 0.01f);
    }
}

int main(int argc, char **argv) {
    int seeds = argc > 1 ? atoi(argv[1]) : 6;
    compare("Pitch", run_pitch, seeds);
    puts(g_failed ? "test_pitch_random_knobs: FAILED" : "test_pitch_random_knobs: all passed");
    return g_failed;
}
