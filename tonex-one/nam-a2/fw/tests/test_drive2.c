/* Host unit tests for Drive 2 (FXCAT_DRIVE2, v1.3.46) in fw/fx.c: RC Booster and Fuzz Face.
 *   sh fw/tests/run_host_tests.sh
 * RC Booster: flat with the tone knobs at noon, +20 dB at full Gain, shelves where they say.
 * Fuzz Face: no thump from a fresh block, no DC at the output, even harmonics from the asymmetric
 * stage, Input cleans it up, starved Bias gates small signals, nothing runs away. */
#include <math.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

#include "../fx.c"
#include "../fx_plate.c" /* fx.c's ITCM section reaches the Studio Plate / Cloud tank */
#include "../fx_spring.c"
#include "../fx_twin.c"
#include "still.h"

int g_ext_itcm = 0;     /* cold.h: the cold blob's ITCM part (no Studio Plate / Cloud here) */

int sdram_ok(void) { return 1; }
int cold_code_ready(void) { return 1; }
void *sdram_alloc(size_t n) { return calloc(1, n); }

static int g_failed;
#define CHECK(cond) do { if (!(cond)) { printf("  FAIL %s:%d  %s\n", __FILE__, __LINE__, #cond); g_failed = 1; } } while (0)

#define SR  48000
#define BLK 48
#define N   (SR)                /* 1 s per run */
#define PI2 6.283185307179586

static float g_out[N];

static fx_block_t blk(uint8_t sub, uint8_t p0, uint8_t p1, uint8_t p2, uint8_t p3) {
    fx_block_t b = { 1u, (uint8_t)((FXCAT_DRIVE2 << 3) | sub), { p0, p1, p2, p3 } };
    return b;
}

/* Fresh slot, a sine of `amp` at `hz` (amp 0 = silence) through the block; output in g_out.
 * Returns 1 if left and right matched everywhere. */
static int run(const fx_block_t *b, double hz, double amp) {
    memset(&g_slot_fx[0], 0, sizeof g_slot_fx[0]);
    int same = 1;
    for (int i = 0; i < N; i += BLK) {
        float l[BLK], r[BLK];
        for (int j = 0; j < BLK; j++) l[j] = r[j] = (float)(amp * sin(PI2 * hz * (i + j) / SR));
        fx_process_drive2(0, l, r, still(b));
        for (int j = 0; j < BLK; j++) { g_out[i + j] = l[j]; if (l[j] != r[j]) same = 0; }
    }
    return same;
}

/* Amplitude of harmonic k of `hz` over the last half second (whole cycles of hz). */
static double harm(double hz, int k) {
    int start = N / 2, len = N / 2;
    double re = 0, im = 0;
    for (int i = 0; i < len; i++) {
        double ph = PI2 * hz * k * (start + i) / SR;
        re += g_out[start + i] * cos(ph);
        im += g_out[start + i] * sin(ph);
    }
    return 2.0 * sqrt(re * re + im * im) / len;
}

static double db(double x) { return 20.0 * log10(x > 1e-12 ? x : 1e-12); }

/* Level of a small sine at hz through b, in dB relative to the input. */
static double gain_db(const fx_block_t *b, double hz, double amp) {
    run(b, hz, amp);
    return db(harm(hz, 1) / amp);
}

static double thd(double hz) {
    double h1 = harm(hz, 1), s = 0;
    for (int k = 2; k <= 9; k++) { double h = harm(hz, k); s += h * h; }
    return sqrt(s) / h1;
}

static void rc_is_flat_with_the_tone_knobs_at_noon(void) {
    fx_block_t b = blk(0, 0, 64, 64, 64);
    double unity = db(64.0 * 2.2 / 127.0);
    double hz[] = { 50, 200, 1000, 4000, 10000 };
    for (int i = 0; i < 5; i++) {
        double g = gain_db(&b, hz[i], 0.02);
        printf("    rc flat %5.0f Hz: %+.3f dB\n", hz[i], g - unity);
        CHECK(fabs(g - unity) < 0.1);
    }
    CHECK(run(&b, 440, 0.3));   /* mono-summed, both sides the same */
}

static void rc_gain_adds_20_db(void) {
    fx_block_t lo = blk(0, 0, 64, 64, 64), hi = blk(0, 127, 64, 64, 64);
    double d = gain_db(&hi, 1000, 0.002) - gain_db(&lo, 1000, 0.002);
    printf("    rc full gain: %+.2f dB\n", d);
    CHECK(fabs(d - 20.0) < 0.3);
}

static void rc_shelves_boost_and_cut_where_they_say(void) {
    fx_block_t f = blk(0, 0, 64, 64, 64);
    double ref40 = gain_db(&f, 40, 0.01), ref5k = gain_db(&f, 5000, 0.01);
    double ref10k = gain_db(&f, 10000, 0.01), ref100 = gain_db(&f, 100, 0.01);
    fx_block_t bass_up = blk(0, 0, 64, 64, 127), bass_dn = blk(0, 0, 64, 64, 1);
    fx_block_t treb_up = blk(0, 0, 127, 64, 64), treb_dn = blk(0, 0, 1, 64, 64);
    double bu40 = gain_db(&bass_up, 40, 0.01) - ref40, bu5k = gain_db(&bass_up, 5000, 0.01) - ref5k;
    double bd40 = gain_db(&bass_dn, 40, 0.01) - ref40;
    double tu10 = gain_db(&treb_up, 10000, 0.01) - ref10k, tu100 = gain_db(&treb_up, 100, 0.01) - ref100;
    double td10 = gain_db(&treb_dn, 10000, 0.01) - ref10k;
    printf("    bass +: 40 Hz %+.1f, 5 kHz %+.2f | bass -: 40 Hz %+.1f\n", bu40, bu5k, bd40);
    printf("    treble +: 10 kHz %+.1f, 100 Hz %+.2f | treble -: 10 kHz %+.1f\n", tu10, tu100, td10);
    CHECK(bu40 > 13.0 && bu40 < 15.5);
    CHECK(fabs(bu5k) < 0.5);
    CHECK(bd40 < -8.5);   /* a one-pole shelf cuts with its corner lower than it boosts */
    CHECK(tu10 > 12.0 && tu10 < 15.5);
    CHECK(fabs(tu100) < 0.5);
    CHECK(td10 < -9.0);
}

static void fuzz_starts_silent_from_a_fresh_block(void) {
    uint8_t bias[] = { 0, 64, 127 };
    for (int s = 1; s <= 2; s++)
        for (int k = 0; k < 3; k++) {
            fx_block_t b = blk((uint8_t)s, 127, bias[k], 127, 127);
            run(&b, 100, 0.0);
            float m = 0; for (int i = 0; i < N; i++) if (fabsf(g_out[i]) > m) m = fabsf(g_out[i]);
            CHECK(m < 1e-7f);
        }
}

static void fuzz_output_has_no_dc_and_clips_asymmetrically(void) {
    for (int s = 1; s <= 2; s++) {
        fx_block_t b = blk((uint8_t)s, 90, 64, 64, 127);
        run(&b, 200, 0.2);
        double mean = 0, rms = 0;
        for (int i = N / 2; i < N; i++) { mean += g_out[i]; rms += (double)g_out[i] * g_out[i]; }
        mean /= N / 2; rms = sqrt(rms / (N / 2));
        double h1 = harm(200, 1), h2 = harm(200, 2), h3 = harm(200, 3);
        printf("    fuzz %s: dc %.4f of rms %.3f, H2 %.1f dB, H3 %.1f dB\n", s == 1 ? "Ge" : "Si",
               mean, rms, db(h2 / h1), db(h3 / h1));
        CHECK(fabs(mean) < 0.01 * rms);
        CHECK(db(h2 / h1) > (s == 1 ? -24.0 : -30.0));   /* even harmonics; silicon is harsher, more odd */
        CHECK(db(h3 / h1) > -30.0);
    }
}

static void fuzz_input_knob_cleans_it_up(void) {
    for (int s = 1; s <= 2; s++) {
        fx_block_t full = blk((uint8_t)s, 127, 64, 64, 127), low = blk((uint8_t)s, 127, 64, 64, 40);
        run(&full, 220, 0.1); double t_full = thd(220);
        run(&low, 220, 0.1);  double t_low = thd(220);
        printf("    fuzz %s THD: input full %.1f%%, rolled back %.1f%%\n", s == 1 ? "Ge" : "Si",
               100 * t_full, 100 * t_low);
        CHECK(t_low < 0.5 * t_full);
    }
}

static void starved_bias_gates_small_signals(void) {
    for (int s = 1; s <= 2; s++) {
        fx_block_t mid = blk((uint8_t)s, 64, 64, 64, 127), starved = blk((uint8_t)s, 64, 0, 64, 127);
        double g_mid = gain_db(&mid, 300, 0.002), g_st = gain_db(&starved, 300, 0.002);
        printf("    fuzz %s small signal: bias 64 %+.1f dB, bias 0 %+.1f dB\n", s == 1 ? "Ge" : "Si", g_mid, g_st);
        CHECK(g_st < g_mid - 12.0);
    }
}

static void nothing_runs_away(void) {
    srand(7);
    uint8_t v[] = { 0, 1, 64, 126, 127 };
    for (int s = 0; s <= 2; s++)
        for (int a = 0; a < 5; a++) for (int c = 0; c < 5; c++) for (int d = 0; d < 5; d++) {
            fx_block_t b = blk((uint8_t)s, v[a], v[c], 127, v[d]);
            memset(&g_slot_fx[0], 0, sizeof g_slot_fx[0]);
            float peak = 0;
            for (int i = 0; i < SR / 4; i += BLK) {
                float l[BLK], r[BLK];
                for (int j = 0; j < BLK; j++) l[j] = r[j] = 2.0f * ((float)rand() / RAND_MAX - 0.5f);
                fx_process_drive2(0, l, r, still(&b));
                for (int j = 0; j < BLK; j++) { CHECK(isfinite(l[j])); if (fabsf(l[j]) > peak) peak = fabsf(l[j]); }
            }
            CHECK(peak < 4.0f);
        }
}

int main(void) {
    printf("test_drive2\n");
    rc_is_flat_with_the_tone_knobs_at_noon();
    rc_gain_adds_20_db();
    rc_shelves_boost_and_cut_where_they_say();
    fuzz_starts_silent_from_a_fresh_block();
    fuzz_output_has_no_dc_and_clips_asymmetrically();
    fuzz_input_knob_cleans_it_up();
    starved_bias_gates_small_signals();
    nothing_runs_away();
    printf(g_failed ? "test_drive2: FAILED\n" : "test_drive2: all passed\n");
    return g_failed;
}
