/* Host unit tests for the Dynamic EQ (FXCAT_EXT / FXEXT_DYNEQ): fw/dyneq.c, driven block by block the way
 * dsp.c runs it. Contributed by @ikaridubwarrior-prog (MIT).
 *   sh fw/tests/run_host_tests.sh */
#include <math.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

#include "../dyneq.c"
#include "still.h"

void *sdram_alloc(size_t bytes) { return calloc(1, bytes); }

static int g_failed;
#define CHECK(cond) do { if (!(cond)) { printf("  FAIL %s:%d  %s\n", __FILE__, __LINE__, #cond); g_failed = 1; } } while (0)

#define SR  48000
#define BLK 48
#define PI2 6.283185307179586

typedef char dyneq_band_is_8_bytes[(sizeof(dyneq_band_t) == 8u) ? 1 : -1];
typedef char dyneq_cfg_is_34_bytes[(sizeof(dyneq_cfg_t) == 34u) ? 1 : -1];

static dyneq_cfg_t one_band_cfg(void) {
    dyneq_cfg_t c;
    dyneq_cfg_default(&c);
    return c;
}

static fx_block_t blk(uint8_t amount, uint8_t level, uint8_t thr) {
    fx_block_t b = { 1u, FX_MODEL_DYNEQ, { amount, level, thr, 0 } };
    return b;
}

static double db(double x) { return 20.0 * log10(x + 1e-30); }

static void run_sine(const fx_block_t *b, double hz, double amp, int blocks, double *in_peak, double *out_peak, double *ph) {
    double ip = 0, op = 0;
    for (int k = 0; k < blocks; k++) {
        float l[BLK], r[BLK], x[BLK];
        for (int i = 0; i < BLK; i++) { x[i] = (float)(amp * sin(*ph)); *ph += PI2 * hz / SR; l[i] = r[i] = x[i]; }
        dyneq_process(0, l, r, still(b));
        if (k >= blocks - 20) for (int i = 0; i < BLK; i++) {
            if (fabs(x[i]) > ip) ip = fabs(x[i]);
            if (fabs(l[i]) > op) op = fabs(l[i]);
        }
    }
    *in_peak = ip; *out_peak = op;
}

static void fresh(const dyneq_cfg_t *c) { dyneq_set_cfg(c); dyneq_reset_slot(0); }

static void test_passthrough(void) {
    printf("all bands off, or Amount 0, or the thing below the threshold: untouched\n");
    dyneq_cfg_t c = one_band_cfg();
    for (int k = 0; k < (int)DYNEQ_BANDS; k++) c.band[k].flags &= (uint8_t)~DYNEQ_BAND_ON;
    fresh(&c);
    fx_block_t b = blk(127, 64, 64);
    double ph = 0, ip, op;
    run_sine(&b, 120.0, 0.5, 400, &ip, &op, &ph);
    CHECK(op == ip);

    c = one_band_cfg();
    fresh(&c);
    b = blk(0, 64, 64);
    ph = 0;
    run_sine(&b, 120.0, 0.5, 400, &ip, &op, &ph);
    CHECK(fabs(db(op / ip)) < 0.001);

    fresh(&c);
    b = blk(127, 64, 64);
    ph = 0;
    run_sine(&b, 120.0, 0.001, 400, &ip, &op, &ph);
    CHECK(op == ip);
    CHECK(fabs(dyneq_band_gain_db(0, 0)) < 0.001);
}

static void test_cut_above_threshold(void) {
    printf("a loud 120 Hz tone is cut by the Range; 2 kHz and 8 kHz are left alone\n");
    dyneq_cfg_t c = one_band_cfg();
    fx_block_t b = blk(127, 64, 64);
    double ph = 0, ip, op;
    fresh(&c);
    run_sine(&b, 108.0, 0.5, 1200, &ip, &op, &ph);
    printf("  108 Hz: %.2f dB (Range -6.0)\n", db(op / ip));
    CHECK(fabs(db(op / ip) - (-6.0)) < 0.25);
    CHECK(fabs(dyneq_band_gain_db(0, 0) - (-6.0)) < 0.01);
    fresh(&c); ph = 0;
    run_sine(&b, 2000.0, 0.5, 1200, &ip, &op, &ph);
    printf("  2 kHz: %.2f dB\n", db(op / ip));
    CHECK(fabs(db(op / ip)) < 0.5);
    fresh(&c); ph = 0;
    run_sine(&b, 8000.0, 0.5, 1200, &ip, &op, &ph);
    CHECK(fabs(db(op / ip)) < 0.1);
}

static void test_attack_and_release(void) {
    printf("the gain follows: down within about 20 ms of a loud hit, back to 0 dB within about 600 ms\n");
    dyneq_cfg_t c = one_band_cfg();
    fresh(&c);
    fx_block_t b = blk(127, 64, 64);
    double ph = 0, ip, op;
    run_sine(&b, 108.0, 0.5, 20, &ip, &op, &ph);
    printf("  after 20 ms: %.2f dB\n", dyneq_band_gain_db(0, 0));
    CHECK(dyneq_band_gain_db(0, 0) < -4.5);
    run_sine(&b, 108.0, 0.5, 400, &ip, &op, &ph);
    CHECK(dyneq_band_gain_db(0, 0) < -5.9);
    run_sine(&b, 108.0, 0.001, 600, &ip, &op, &ph);
    printf("  600 ms after the hit: %.2f dB\n", dyneq_band_gain_db(0, 0));
    CHECK(fabs(dyneq_band_gain_db(0, 0)) < 0.1);
}

static void test_macros(void) {
    printf("Amount scales the Range, Threshold moves where it starts, Level trims the output\n");
    dyneq_cfg_t c = one_band_cfg();
    double ph = 0, ip, op;
    fresh(&c);
    fx_block_t b = blk(64, 64, 64);
    run_sine(&b, 108.0, 0.5, 1200, &ip, &op, &ph);
    printf("  Amount 64/127: %.2f dB\n", db(op / ip));
    CHECK(fabs(db(op / ip) - (-3.02)) < 0.25);

    fresh(&c); ph = 0;
    b = blk(127, 64, 64);
    run_sine(&b, 108.0, 0.4, 1200, &ip, &op, &ph);
    CHECK(db(op / ip) < -5.0);
    fresh(&c); ph = 0;
    b = blk(127, 64, 127);
    run_sine(&b, 108.0, 0.4, 1200, &ip, &op, &ph);
    printf("  Threshold +12 dB: %.2f dB\n", db(op / ip));
    CHECK(fabs(db(op / ip)) < 0.2);

    fresh(&c); ph = 0;
    b = blk(127, 0, 64);
    run_sine(&b, 108.0, 0.001, 600, &ip, &op, &ph);
    CHECK(fabs(db(op / ip) - (-12.0)) < 0.05);
    fresh(&c); ph = 0;
    b = blk(127, 127, 64);
    run_sine(&b, 108.0, 0.001, 600, &ip, &op, &ph);
    CHECK(fabs(db(op / ip) - 12.0) < 0.05);
}

static void test_boost_and_static_gain(void) {
    printf("a positive Range lifts above the threshold; a static Gain applies from the start\n");
    dyneq_cfg_t c;
    dyneq_cfg_default(&c);
    c.band[0].range_cc = 64u + 16u;
    fresh(&c);
    fx_block_t b = blk(127, 64, 64);
    double ph = 0, ip, op;
    run_sine(&b, 108.0, 0.3, 1200, &ip, &op, &ph);
    printf("  lift: %.2f dB\n", db(op / ip));
    CHECK(fabs(db(op / ip) - 6.0) < 0.3);

    dyneq_cfg_default(&c);
    c.band[0].range_cc = 64u;
    c.band[0].gain_cc = 64u + 31u;
    fresh(&c); ph = 0;
    run_sine(&b, 108.0, 0.001, 1200, &ip, &op, &ph);
    printf("  static gain: %.2f dB\n", db(op / ip));
    CHECK(fabs(db(op / ip) - dq_cc_db12(64u + 31u)) < 0.25);
}

static void test_stereo_link(void) {
    printf("the louder channel sets the gain for both\n");
    dyneq_cfg_t c = one_band_cfg();
    fresh(&c);
    fx_block_t b = blk(127, 64, 64);
    double phl = 0, phr = 0, ip = 0, op = 0;
    for (int k = 0; k < 1200; k++) {
        float l[BLK], r[BLK];
        for (int i = 0; i < BLK; i++) {
            l[i] = (float)(0.5 * sin(phl)); phl += PI2 * 108.0 / SR;
            r[i] = (float)(0.01 * sin(phr)); phr += PI2 * 108.0 / SR;
        }
        dyneq_process(0, l, r, still(&b));
        if (k >= 1180) for (int i = 0; i < BLK; i++) {
            if (fabs(r[i]) > op) op = fabs(r[i]);
        }
    }
    ip = 0.01;
    printf("  quiet R next to a loud L: %.2f dB\n", db(op / ip));
    CHECK(fabs(db(op / ip) - (-6.0)) < 0.5);
}

static void test_robust(void) {
    printf("silence stays silent; random settings on noise never blow up, go NaN or clip hard\n");
    dyneq_cfg_t c = one_band_cfg();
    fresh(&c);
    fx_block_t b = blk(127, 64, 64);
    float l[BLK] = {0}, r[BLK] = {0};
    for (int k = 0; k < 2000; k++) dyneq_process(0, l, r, still(&b));
    for (int i = 0; i < BLK; i++) CHECK(l[i] == 0.0f && r[i] == 0.0f);

    uint32_t s = 12345u;
    for (int cfgn = 0; cfgn < 300; cfgn++) {
        dyneq_cfg_t rc;
        rc.magic = DYNEQ_MAGIC; rc.reserved = 0;
        for (int k = 0; k < (int)DYNEQ_BANDS; k++) {
            uint8_t *p = (uint8_t *)&rc.band[k];
            for (int j = 0; j < 8; j++) { s = s * 1664525u + 1013904223u; p[j] = (uint8_t)((s >> 16) & 0xFFu); }
            if (cfgn & 1) rc.band[k].flags |= DYNEQ_BAND_ON;
        }
        fresh(&rc);
        fx_block_t rb = blk((uint8_t)(s >> 8), (uint8_t)(s >> 12), (uint8_t)(s >> 4));
        rb.p[0] = (uint8_t)((s >> 3) & 0x7Fu); rb.p[1] = (uint8_t)((s >> 9) & 0x7Fu); rb.p[2] = (uint8_t)((s >> 15) & 0x7Fu);
        float worst = 0.0f;
        for (int k = 0; k < 120; k++) {
            float nl[BLK], nr[BLK];
            for (int i = 0; i < BLK; i++) {
                s = s * 1664525u + 1013904223u; nl[i] = ((float)((s >> 8) & 0xFFFF) / 32768.0f - 1.0f) * 0.7f;
                s = s * 1664525u + 1013904223u; nr[i] = ((float)((s >> 8) & 0xFFFF) / 32768.0f - 1.0f) * 0.7f;
            }
            dyneq_process(0, nl, nr, still(&rb));
            for (int i = 0; i < BLK; i++) {
                if (!isfinite(nl[i]) || !isfinite(nr[i])) { CHECK(0); goto next; }
                if (fabsf(nl[i]) > worst) worst = fabsf(nl[i]);
                if (fabsf(nr[i]) > worst) worst = fabsf(nr[i]);
            }
        }
        CHECK(worst < 100.0f);
        next:;
    }
}

static void test_reset_and_bad_slot(void) {
    printf("reset puts a slot back to its start; a bad slot index does nothing\n");
    dyneq_cfg_t c = one_band_cfg();
    fresh(&c);
    fx_block_t b = blk(127, 64, 64);
    double ph = 0, ip, op;
    run_sine(&b, 108.0, 0.5, 300, &ip, &op, &ph);
    CHECK(dyneq_band_gain_db(0, 0) < -3.0);
    dyneq_reset_slot(0);
    float l[BLK] = {0}, r[BLK] = {0};
    dyneq_process(0, l, r, still(&b));
    CHECK(fabs(dyneq_band_gain_db(0, 0)) < 0.001);
    float one[BLK]; for (int i = 0; i < BLK; i++) one[i] = 0.25f;
    float two[BLK]; memcpy(two, one, sizeof one);
    dyneq_process(-1, one, two, still(&b));
    dyneq_process(99, one, two, still(&b));
    CHECK(one[0] == 0.25f && two[0] == 0.25f);
    CHECK(fx_effective_cat(FX_EQ, FX_MODEL_DYNEQ) == FXCAT_EXT && fx_sub_model(FX_MODEL_DYNEQ) == FXEXT_DYNEQ);
    CHECK(fx_effective_cat(FX_NAM1, FX_MODEL_DYNEQ) == 0u);
}

static void test_blocks_keep_their_own_settings(void) {
    printf("two Dynamic EQ blocks: each plays its own settings (v1.3.73, #79)\n");
    dyneq_cfg_t cut = one_band_cfg();     /* the low band cuts above its threshold */
    dyneq_cfg_t off = one_band_cfg();
    off.band[0].flags &= (uint8_t)~DYNEQ_BAND_ON; /* every band off: the block passes the sound */
    dyneq_set_block_cfg(0, &cut);
    dyneq_set_block_cfg(5, &off);
    dyneq_reset_slot(0);
    dyneq_reset_slot(5);
    fx_block_t b = blk(127, 64, 64);
    double ph0 = 0, ph5 = 0;
    for (int k = 0; k < 300; k++) {
        float l0[BLK], r0[BLK], l5[BLK], r5[BLK];
        for (int i = 0; i < BLK; i++) {
            l0[i] = r0[i] = (float)(0.5 * sin(ph0)); ph0 += PI2 * 108.0 / SR;
            l5[i] = r5[i] = (float)(0.5 * sin(ph5)); ph5 += PI2 * 108.0 / SR;
        }
        dyneq_process(0, l0, r0, still(&b));
        dyneq_process(5, l5, r5, still(&b));
    }
    CHECK(dyneq_band_gain_db(0, 0) < -3.0);
    CHECK(fabs(dyneq_band_gain_db(5, 0)) < 0.001);
    dyneq_cfg_t got;
    dyneq_get_block_cfg(5, &got);
    CHECK(!(got.band[0].flags & DYNEQ_BAND_ON));
    dyneq_get_block_cfg(0, &got);
    CHECK(got.band[0].flags & DYNEQ_BAND_ON);
    /* The same settings for every block (an editor before v1.3.73) */
    dyneq_set_cfg(&off);
    dyneq_get_block_cfg(0, &got);
    CHECK(!(got.band[0].flags & DYNEQ_BAND_ON));
    dyneq_get_block_cfg(99, &got); /* bad index: the defaults */
    CHECK(got.magic == DYNEQ_MAGIC && (got.band[0].flags & DYNEQ_BAND_ON));
}

int main(void) {
    CHECK(dyneq_init());
    test_blocks_keep_their_own_settings();
    test_passthrough();
    test_cut_above_threshold();
    test_attack_and_release();
    test_macros();
    test_boost_and_static_gain();
    test_stereo_link();
    test_robust();
    test_reset_and_bad_slot();
    printf(g_failed ? "test_dyneq: FAILED\n" : "test_dyneq: all passed\n");
    return g_failed;
}
