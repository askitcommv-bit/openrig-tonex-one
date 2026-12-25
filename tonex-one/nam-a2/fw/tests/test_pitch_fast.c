/* Host unit test for the faster Pitch paths in fw/fx.c (FX_PITCH_SOLA_COPY: the SOLA search on a copy
 * of the ring; FX_HARM_TAU4: the Harmonizer's tracker four lags at a time), built with the host gcc:
 *   sh fw/tests/run_host_tests.sh
 * Every Pitch model that splices (Octave Down / Up, Organ, Detune, Whammy up and down, 5, Harmonizer)
 * runs a gliding, harmonic test tone with noise for 4 s through the old paths and the new ones: the
 * outputs must match bit for bit. Pitch instance 1 runs here (instance 0's ring sits at a
 * fixed device address). */
#include <math.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

#define FX_PITCH_SOLA_COPY 1
#define FX_HARM_TAU4 1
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
#define MODEL(sub) ((uint8_t)((FXCAT_PITCH << 3) | (sub)))
enum { BLOCKS = 4000 };
static float g_out[2][BLOCKS * 48];

static void run(int copy, fx_block_t *b, float *out, double hz) {
    memset(g_pitch, 0, sizeof(g_pitch));
    memset(g_pitch_buf_b, 0, sizeof(g_pitch_buf_b));
    g_pitch[INST].buf = g_pitch_buf_b;
    g_sola_copy = copy;
    g_harm_tau4 = copy;
    uint32_t rng = 99u;
    double ph = 0.0;
    float l[48], r[48];
    for (int k = 0; k < BLOCKS; k++) {
        for (int i = 0; i < 48; i++) {
            double t = (double)(k * 48 + i) / 48000.0;
            double f = hz > 0.0 ? hz * (1.0 + 0.01 * sin(3.0 * t))   /* a held note, slight vibrato */
                                : 110.0 * pow(2.0, 2.0 * sin(0.7 * t)); /* glides 27.5 .. 440 Hz */
            ph += 6.283185307 * f / 48000.0;
            rng = rng * 1664525u + 1013904223u;
            float n = ((float)(rng >> 8) / 16777216.0f - 0.5f) * 0.02f;
            float env = (k % 700 < 600) ? 1.0f : 0.0f;              /* notes and gaps */
            l[i] = r[i] = env * (float)(0.3 * sin(ph) + 0.15 * sin(2.0 * ph) + 0.08 * sin(3.0 * ph)) + n;
        }
        fx_process_pitch(9, INST, l, r, still(b));
        memcpy(out + k * 48, l, sizeof(l));
    }
    g_sola_copy = 1;
    g_harm_tau4 = 1;
}

static void test_copy_finds_the_same_splices(void) {
    printf("Pitch: the SOLA search on a copy and the 4-lag tracker play exactly what the old paths do\n");
    struct { uint8_t sub, p0, p1, p2, p3; const char *name; double hz; } cases[] = {
        { 0, 100, 100, 64, 64, "Octave Down" }, { 1, 100, 100, 64, 64, "Octave Up" },
        { 2, 100, 100, 64, 64, "Organ" },       { 3, 100, 100, 64, 64, "Detune" },
        { 4, 20, 100, 64, 64, "Whammy down" },  { 4, 110, 100, 64, 64, "Whammy up" },
        { 5, 100, 100, 64, 64, "model 5" },     { 6, 30, 20, 90, 64, "Harmonizer" },
        { 6, 30, 20, 90, 64, "Harm. low E", 82.4 },  /* lags near the window's end */
        { 6, 30, 20, 90, 64, "Harm. 78 Hz", 78.0 },
    };
    for (unsigned c = 0; c < sizeof cases / sizeof cases[0]; c++) {
        fx_block_t b = { 1u, MODEL(cases[c].sub), { cases[c].p0, cases[c].p1, cases[c].p2, cases[c].p3 } };
        run(0, &b, g_out[0], cases[c].hz);
        run(1, &b, g_out[1], cases[c].hz);
        int same = memcmp(g_out[0], g_out[1], sizeof g_out[0]) == 0;
        float pk = 0.0f;
        for (int i = 0; i < BLOCKS * 48; i++) if (fabsf(g_out[1][i]) > pk) pk = fabsf(g_out[1][i]);
        printf("  %-12s peak %.3f %s\n", cases[c].name, (double)pk, same ? "same" : "DIFFERS");
        CHECK(same);
        CHECK(pk > 0.01f);
    }
}

/* The tracker's difference function itself: every lag, four at a time or one at a time, against a
 * plain one-lag loop on a random window (the output above can hide a wrong lag that never wins).
 * g_harm_d as a whole is not compared: four at a time works out up to three lags past where the search
 * stops, and those places are written again before any read. */
/* Bit for bit, except under -ffast-math (the firmware's flags), where the compiler may reorder either
 * sum: then within 1e-5 of the sum, far below what moves the tracker's choice. */
static int lag_same(float a, float b) {
#ifdef __FAST_MATH__
    return fabsf(a - b) <= 1e-5f * fabsf(b) + 1e-12f;
#else
    return memcmp(&a, &b, sizeof a) == 0;
#endif
}

static void test_tracker_lags_are_the_same(void) {
    printf("Pitch: the 4-lag tracker works out every lag exactly as one lag at a time\n");
    uint32_t rng = 7u;
    int bad = 0;
    for (int rep = 0; rep < 20; rep++) {
        for (int i = 0; i < HARM_W + HARM_MAX_LAG + 2; i++) {
            rng = rng * 1664525u + 1013904223u;
            g_harm_win[i] = (float)(rng >> 8) / 16777216.0f - 0.5f;
        }
        for (int tau = 1; tau <= HARM_MAX_LAG + 1; tau++) {
            float ref = 0.0f;
            for (int i = 0; i < HARM_W; i++) { const float d = g_harm_win[i] - g_harm_win[i + tau]; ref += d * d; }
            for (int n = 1; n <= 4 && tau + n - 1 <= HARM_MAX_LAG + 1; n++) {
                float got[4];
                harm_diff_lags(tau, n, got);                              /* lag tau first in a group of n */
                if (!lag_same(got[0], ref)) bad++;
                if (tau - (n - 1) >= 1) {                              /* lag tau last in a group of n */
                    harm_diff_lags(tau - (n - 1), n, got);
                    if (!lag_same(got[n - 1], ref)) bad++;
                }
            }
        }
    }
    printf("  %d lag sums differ\n", bad);
    CHECK(bad == 0);
}

int main(void) {
    test_copy_finds_the_same_splices();
    test_tracker_lags_are_the_same();
    printf(g_failed ? "test_pitch_fast: FAILED\n" : "test_pitch_fast: all passed\n");
    return g_failed;
}
