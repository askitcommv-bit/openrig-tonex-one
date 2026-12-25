/* Host unit tests for the Dynamic EQ starter presets (fw/dyneq_presets.h).
 *   sh fw/tests/run_host_tests.sh
 * Every byte is 7-bit clean; the ON bands decode to the tuning the preset is named for; each
 * preset cuts what it is meant to cut, leaves the rest alone, and does nothing under its thresholds. */
#include <math.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

#include "../dyneq.c"
#include "../dyneq_presets.h"
#include "still.h"

void *sdram_alloc(size_t bytes) { return calloc(1, bytes); }

static int g_failed;
#define CHECK(cond) do { if (!(cond)) { printf("  FAIL %s:%d  %s\n", __FILE__, __LINE__, #cond); g_failed = 1; } } while (0)

#define SR  48000
#define BLK 48
#define PI2 6.283185307179586

static double db(double x) { return 20.0 * log10(x + 1e-30); }
static double d_freq(uint8_t cc) { return 20.0 * pow(2.0, cc * 9.9657843 / 127); }
static double d_q(uint8_t cc)    { return 0.4 * pow(2.0, cc * 4.6438562 / 127); }
static double d_thr(uint8_t cc)  { return -60.0 + cc * 60.0 / 127; }
static double d_att(uint8_t cc)  { return 0.5 * pow(2.0, cc * 7.6438562 / 127); }
static double d_rel(uint8_t cc)  { return 10.0 * pow(2.0, cc * 6.6438562 / 127); }
static double d_knee(uint8_t fl) { return 1.0 + 0.5 * ((fl >> 1) & 0x3F); }

typedef struct { int preset, band; double hz, q, range, thr, att, rel, knee; } want_t;
static const want_t k_want[] = {
    { DYNEQ_PRESET_PALM_MUTE,      0, 108, 1.00, -6.0, -14.2, 4.0, 91.0, 8.0 },
    { DYNEQ_PRESET_PALM_MUTE,      1, 219, 1.19, -3.0, -16.1, 5.0, 79.0, 6.0 },
    { DYNEQ_PRESET_CAB_FIZZ,       0, 6382, 1.00, -6.0, -25.0, 1.5, 40.0, 4.0 },
    { DYNEQ_PRESET_CAB_FIZZ,       1, 3912, 1.49, -4.1, -22.2, 2.0, 49.0, 4.0 },
    { DYNEQ_PRESET_MID_RESONANCE,  0, 686, 4.02, -4.1, -26.9, 6.1, 59.0, 6.0 },
};

static void test_bytes_and_decoding(void) {
    printf("bytes are 7-bit clean and the ON bands decode to what the name promises\n");
    for (int p = 0; p < DYNEQ_PRESET_COUNT; p++) {
        const dyneq_preset_t *pr = &g_dyneq_presets[p];
        CHECK(pr->name != NULL && strlen(pr->name) > 0);
        CHECK(pr->cfg.magic == DYNEQ_MAGIC);
        CHECK(pr->amount <= 127 && pr->level <= 127 && pr->thr <= 127);
        for (int k = 0; k < (int)DYNEQ_BANDS; k++) {
            const uint8_t *by = (const uint8_t *)&pr->cfg.band[k];
            for (int j = 0; j < 8; j++) CHECK(by[j] <= 127);
        }
    }
    for (unsigned i = 0; i < sizeof k_want / sizeof k_want[0]; i++) {
        const want_t *w = &k_want[i];
        const dyneq_band_t *b = &g_dyneq_presets[w->preset].cfg.band[w->band];
        CHECK(b->flags & DYNEQ_BAND_ON);
        CHECK(fabs(d_freq(b->freq_cc) / w->hz - 1.0) < 0.02);
        CHECK(fabs(d_q(b->q_cc) - w->q) < 0.03);
        CHECK(fabs(dq_cc_db24(b->range_cc) - w->range) < 0.15);
        CHECK(fabs(d_thr(b->thr_cc) - w->thr) < 0.15);
        CHECK(fabs(d_att(b->att_cc) / w->att - 1.0) < 0.05);
        CHECK(fabs(d_rel(b->rel_cc) / w->rel - 1.0) < 0.05);
        CHECK(fabs(d_knee(b->flags) - w->knee) < 0.01);
        CHECK(b->gain_cc == 64u); /* no static gain: the bands only move with the level */
    }
}

static void load(int p) {
    dyneq_set_cfg(&g_dyneq_presets[p].cfg);
    dyneq_reset_slot(0);
}

/* Gain (dB) of a sine of `amp` at `hz` after `blocks` blocks, with the preset's own macros. */
static double tone_gain(int p, double hz, double amp, int blocks) {
    load(p);
    fx_block_t b = { 1u, FX_MODEL_DYNEQ, { g_dyneq_presets[p].amount, g_dyneq_presets[p].level, g_dyneq_presets[p].thr, 0 } };
    double ph = 0, ip = 0, op = 0;
    for (int k = 0; k < blocks; k++) {
        float l[BLK], r[BLK], x[BLK];
        for (int i = 0; i < BLK; i++) { x[i] = (float)(amp * sin(ph)); ph += PI2 * hz / SR; l[i] = r[i] = x[i]; }
        dyneq_process(0, l, r, still(&b));
        if (k >= blocks - 20) for (int i = 0; i < BLK; i++) {
            if (fabs(x[i]) > ip) ip = fabs(x[i]);
            if (fabs(l[i]) > op) op = fabs(l[i]);
        }
    }
    return db(op / ip);
}

static void test_behaviour(void) {
    printf("each preset cuts its target, leaves the rest alone, and sleeps under its thresholds\n");
    double g;
    g = tone_gain(DYNEQ_PRESET_PALM_MUTE, 108.0, 0.5, 1500);
    printf("  Palm-Mute, 108 Hz at -6 dBFS: %.2f dB\n", g);
    CHECK(g < -5.0 && g > -9.0);
    g = tone_gain(DYNEQ_PRESET_PALM_MUTE, 2000.0, 0.5, 1500);
    CHECK(fabs(g) < 0.5);
    g = tone_gain(DYNEQ_PRESET_PALM_MUTE, 108.0, 0.01, 1500); /* -40 dBFS */
    CHECK(fabs(g) < 0.01);

    g = tone_gain(DYNEQ_PRESET_CAB_FIZZ, 6382.0, 0.3, 1500);
    printf("  Cab Fizz, 6.4 kHz at -10.5 dBFS: %.2f dB\n", g);
    CHECK(g < -5.0 && g > -10.5);
    g = tone_gain(DYNEQ_PRESET_CAB_FIZZ, 108.0, 0.5, 1500);
    CHECK(fabs(g) < 0.3);
    g = tone_gain(DYNEQ_PRESET_CAB_FIZZ, 6382.0, 0.005, 1500); /* -46 dBFS: the brightness stays */
    CHECK(fabs(g) < 0.01);

    g = tone_gain(DYNEQ_PRESET_MID_RESONANCE, 686.0, 0.3, 1500);
    printf("  Midrange Resonance, 686 Hz at -10.5 dBFS: %.2f dB\n", g);
    CHECK(g < -3.0 && g > -5.0);
    g = tone_gain(DYNEQ_PRESET_MID_RESONANCE, 100.0, 0.5, 1500);
    CHECK(fabs(g) < 0.3);
    g = tone_gain(DYNEQ_PRESET_MID_RESONANCE, 3000.0, 0.5, 1500);
    CHECK(fabs(g) < 0.3);
}

static void test_quiet_is_bit_exact(void) {
    printf("a quiet mix of tones goes through every preset untouched, bit for bit\n");
    for (int p = 0; p < DYNEQ_PRESET_COUNT; p++) {
        load(p);
        const dyneq_preset_t *pr = &g_dyneq_presets[p];
        fx_block_t b = { 1u, FX_MODEL_DYNEQ, { pr->amount, pr->level, pr->thr, 0 } };
        double ph1 = 0, ph2 = 0, ph3 = 0;
        int same = 1;
        for (int k = 0; k < 600; k++) {
            float l[BLK], r[BLK], x[BLK];
            for (int i = 0; i < BLK; i++) {
                x[i] = (float)(0.002 * sin(ph1) + 0.002 * sin(ph2) + 0.002 * sin(ph3)); /* ~ -50 dBFS */
                ph1 += PI2 * 108.0 / SR; ph2 += PI2 * 686.0 / SR; ph3 += PI2 * 6400.0 / SR;
                l[i] = r[i] = x[i];
            }
            dyneq_process(0, l, r, still(&b));
            for (int i = 0; i < BLK; i++) if (l[i] != x[i] || r[i] != x[i]) same = 0;
        }
        CHECK(same);
    }
}

int main(void) {
    if (!dyneq_init()) return 1;
    test_bytes_and_decoding();
    test_behaviour();
    test_quiet_is_bit_exact();
    printf(g_failed ? "test_dyneq_presets: FAILED\n" : "test_dyneq_presets: all passed\n");
    return g_failed;
}
