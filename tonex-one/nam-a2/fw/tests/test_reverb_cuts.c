/* Host unit tests for FW v1.3.62 Reverb Transparency Pass & 12 dB/oct Butterworth Wet Cuts:
 *   sh fw/tests/run_host_tests.sh
 * Verifies:
 *   1. True unity-gain Schroeder allpass (flat magnitude across frequency, zero metallic comb peaks).
 *   2. Natural pre-delay separation across Hall, Plate, Spring, Room, Studio Plate, Cloud.
 *   3. Clean, transparent wet/dry gain staging at Mix 25% and Mix 50% across all models.
 *   4. True 12 dB/oct Butterworth Wet Low Cut & High Cut on BOTH Reverb and Delay (-3 dB at fc,
 *      ~-12 dB one octave beyond, and strong broadband attenuation when Low=1000 Hz + High=800 Hz overlap). */
#include <math.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

#include "../fx.c"
#include "../fx_plate.c"
#include "../fx_spring.c"
#include "../fx_twin.c"
#include "still.h"

int g_ext_itcm = 1;
int sdram_ok(void) { return 0; }
int cold_code_ready(void) { return 1; }
void *sdram_alloc(size_t n) { (void)n; return NULL; }
void comp_reset(comp_state_t *st) { memset(st, 0, sizeof *st); }
void acoustic_reset_slot(int slot_idx) { (void)slot_idx; }
void feedback_reset_slot(int slot_idx) { (void)slot_idx; }
void dyneq_reset_slot(int slot_idx) { (void)slot_idx; }

static int g_failed;
#define CHECK(cond, ...) do { if (!(cond)) { printf("  FAIL %s:%d ", __FILE__, __LINE__); printf(__VA_ARGS__); printf("\n"); g_failed = 1; } } while (0)

#define SR  48000
#define PI2 6.283185307179586

static float g_test_plate_mem[PLATE_SLOW_SAMPLES];
static fxs_t g_test_dly_l[4096], g_test_dly_r[4096];

static double db(double x) { return 20.0 * log10(x > 1e-12 ? x : 1e-12); }

static void setup_rev(void) {
    fx_tone_cfg_t t;
    fx_tone_default(&t);
    fx_set_tone_cfg(&t);
    memset(g_rev, 0, sizeof(g_rev));
    memset(&g_rev_ram, 0, sizeof(g_rev_ram));
    memset(g_test_plate_mem, 0, sizeof(g_test_plate_mem));
    g_rev[0].t = &REVRAM->rev_a;
    g_rev[0].plate_mem = g_test_plate_mem;
}

static void setup_dly(void) {
    fx_tone_cfg_t t;
    fx_tone_default(&t);
    fx_set_tone_cfg(&t);
    memset(g_dly, 0, sizeof(g_dly));
    memset(g_test_dly_l, 0, sizeof(g_test_dly_l));
    memset(g_test_dly_r, 0, sizeof(g_test_dly_r));
    g_dly[0].buf_l = g_test_dly_l;
    g_dly[0].buf_r = g_test_dly_r;
    g_dly[0].anchor = 0;
    g_dly[0].dir = 1;
    g_dly[0].max_len = 4096;
    g_dly[0].len = 4096;
}

static void test_allpass_unity_gain(void) {
    printf("unity-gain Schroeder allpass is flat across frequency (coef=0.68)\n");
    static const double freqs[] = { 120.0, 350.0, 1000.0, 2700.0, 6500.0 };
    for (unsigned f = 0; f < sizeof freqs / sizeof freqs[0]; f++) {
        fxs_t buf[605];
        memset(buf, 0, sizeof(buf));
        uint16_t idx = 0;
        double in_e = 0.0, out_e = 0.0;
        for (int n = 0; n < SR; n++) {
            float x = (float)(0.25 * sin(PI2 * freqs[f] * (double)n / SR));
            float y = rev_allpass(buf, 605u, &idx, x, 0.68f);
            if (n >= SR / 2) { in_e += x * x; out_e += y * y; }
        }
        double g_db = db(sqrt(out_e / in_e));
        printf("  %6.0f Hz: %+.2f dB\n", freqs[f], g_db);
        CHECK(fabs(g_db) < 0.25, "allpass at %.0f Hz off by %+.2f dB", freqs[f], g_db);
    }
}

static void test_predelay_and_transparency(void) {
    printf("pre-delay protects pick transient and wet/dry gain staging stays transparent\n");
    static const struct { uint8_t model; const char *name; int min_pre_ms; } M[] = {
        { 0, "Hall",         15 },
        { 1, "Plate",        12 },
        { 2, "Spring",        0 }, /* intentional early Chain A surf-splash tap (v1.4.8, #76) */
        { 3, "Studio Room",   8 },
        { 5, "Studio Plate", 12 },
        { 6, "Cloud",        16 },
    };
    for (unsigned m = 0; m < sizeof M / sizeof M[0]; m++) {
        /* 1. Impulse pre-delay check */
        setup_rev();
        fx_block_t b = { 1u, M[m].model, { 64u, 40u, 64u, 96u } };
        for (int blk = 0; blk < 10; blk++) { /* past the input ramp of switching on (5 ms) */
            float z[48] = { 0 }, y[48] = { 0 };
            fx_process_reverb_trails(0, z, y, still(&b), 1);
        }
        float early_pk = 0.0f, late_pk = 0.0f;
        for (int blk = 0; blk < 200; blk++) {
            float l[48], r[48], d[48];
            for (int i = 0; i < 48; i++) {
                float x = (blk == 0 && i < 8) ? 0.5f : 0.0f;
                l[i] = r[i] = d[i] = x;
            }
            fx_process_reverb_trails(0, l, r, still(&b), 1);
            for (int i = 0; i < 48; i++) {
                float w = fabsf(l[i] - d[i]);
                if (blk < M[m].min_pre_ms) { if (w > early_pk) early_pk = w; }
                else                        { if (w > late_pk)  late_pk  = w; }
            }
        }
        CHECK(early_pk < 1e-4f, "%s: wet leaked during %d ms pre-delay (%.5f)", M[m].name, M[m].min_pre_ms, early_pk);
        CHECK(late_pk > 0.005f, "%s: wet tail missing after pre-delay (%.5f)", M[m].name, late_pk);

        /* 2. Wet/dry RMS ratio on broadband guitar-level signal at Mix 25% (32) and 50% (64) */
        double ratio25 = 0.0, ratio50 = 0.0;
        for (int pass = 0; pass < 2; pass++) {
            setup_rev();
            srand(42);
            fx_block_t bm = { 1u, M[m].model, { 64u, 40u, pass == 0 ? 32u : 64u, 96u } };
            double dry_e = 0.0, wet_e = 0.0;
            for (int blk = 0; blk < 1500; blk++) {
                float l[48], r[48], d[48];
                for (int i = 0; i < 48; i++) {
                    float x = 0.25f * ((float)(rand() % 2001) / 1000.0f - 1.0f);
                    l[i] = r[i] = d[i] = x;
                }
                fx_process_reverb_trails(0, l, r, still(&bm), 1);
                if (blk >= 600) {
                    for (int i = 0; i < 48; i++) {
                        float wl = l[i] - d[i];
                        dry_e += (double)d[i] * d[i];
                        wet_e += (double)wl * wl;
                    }
                }
            }
            double r_db = db(sqrt(wet_e / dry_e));
            if (pass == 0) ratio25 = r_db; else ratio50 = r_db;
        }
        printf("  %-13s: pre>=%2dms ok | Mix 25%%: %+5.1f dB | Mix 50%%: %+5.1f dB\n",
               M[m].name, M[m].min_pre_ms, ratio25, ratio50);
        CHECK(ratio25 < -6.0 && ratio25 > -20.0, "%s Mix 25%% wet/dry %.1f dB out of transparent range", M[m].name, ratio25);
        CHECK(ratio50 < 1.0 && ratio50 > -14.0,  "%s Mix 50%% wet/dry %.1f dB out of balanced range", M[m].name, ratio50);
    }
}

static double measure_biquad_gain_db(const eq_biquad_t *bq, double hz) {
    float z[2] = { 0.0f, 0.0f };
    double in_e = 0.0, out_e = 0.0;
    for (int n = 0; n < SR / 2; n++) {
        float x = (float)(0.25 * sin(PI2 * hz * (double)n / SR));
        float y = wet_bq_step(bq, z, x);
        if (n >= SR / 4) { in_e += x * x; out_e += y * y; }
    }
    return db(sqrt(out_e / in_e));
}

static void test_butterworth_wet_cuts(void) {
    printf("true 12 dB/oct Butterworth wet Low/High cuts on Reverb and Delay\n");
    fx_tone_cfg_t t;
    fx_tone_default(&t);
    t.rev_lo_cc = 127u; /* 1000 Hz HPF */
    t.rev_hi_cc = 0u;   /* 800 Hz LPF */
    t.dly_lo_cc = 127u;
    t.dly_hi_cc = 0u;
    fx_set_tone_cfg(&t);

    /* Verify exact -3 dB corner and ~-12 dB/oct slope on HPF (1000 Hz) and LPF (800 Hz) */
    double hp_fc = measure_biquad_gain_db(&g_rev_lo_bq, 1000.0);
    double hp_oct = measure_biquad_gain_db(&g_rev_lo_bq, 500.0);
    double lp_fc = measure_biquad_gain_db(&g_rev_hi_bq, 800.0);
    double lp_oct = measure_biquad_gain_db(&g_rev_hi_bq, 1600.0);
    printf("  1000 Hz HPF: at fc %.2f dB, 1 oct below (500 Hz) %.2f dB\n", hp_fc, hp_oct);
    printf("   800 Hz LPF: at fc %.2f dB, 1 oct above (1600 Hz) %.2f dB\n", lp_fc, lp_oct);
    CHECK(fabs(hp_fc - (-3.01)) < 0.35, "HPF fc %.2f dB", hp_fc);
    CHECK(hp_oct < -11.5 && hp_oct > -13.5, "HPF -1 oct %.2f dB", hp_oct);
    CHECK(fabs(lp_fc - (-3.01)) < 0.35, "LPF fc %.2f dB", lp_fc);
    CHECK(lp_oct < -11.5 && lp_oct > -13.5, "LPF +1 oct %.2f dB", lp_oct);

    /* Overlapping Low=1000 Hz + High=800 Hz on Reverb must strongly attenuate broadband wet output */
    double wet_open = 0.0, wet_cut = 0.0;
    for (int pass = 0; pass < 2; pass++) {
        setup_rev();
        if (pass == 1) fx_set_tone_cfg(&t);
        srand(99);
        fx_block_t b = { 1u, 1u, { 64u, 20u, 64u, 96u } }; /* Plate, Mix 50% (dry=1.0 so l-d isolates wet) */
        double e = 0.0;
        for (int blk = 0; blk < 1000; blk++) {
            float l[48], r[48], d[48];
            for (int i = 0; i < 48; i++) {
                float x = 0.25f * ((float)(rand() % 2001) / 1000.0f - 1.0f);
                l[i] = r[i] = d[i] = x;
            }
            fx_process_reverb_trails(0, l, r, still(&b), 1);
            if (blk >= 400) for (int i = 0; i < 48; i++) { float w = l[i] - d[i]; e += w * w; }
        }
        if (pass == 0) wet_open = sqrt(e); else wet_cut = sqrt(e);
    }
    double rev_atten = db(wet_cut / wet_open);
    printf("  Reverb overlapping cuts (Lo=1k + Hi=800): %.1f dB broadband wet attenuation\n", rev_atten);
    CHECK(rev_atten < -12.0, "Reverb overlapping cuts only attenuated %.1f dB", rev_atten);

    /* Same check on Delay (Crisp Digital, model 2) */
    double dly_open = 0.0, dly_cut = 0.0;
    for (int pass = 0; pass < 2; pass++) {
        setup_dly();
        if (pass == 1) fx_set_tone_cfg(&t);
        srand(99);
        fx_block_t b = { 1u, 2u, { 20u, 0u, 127u, 127u } }; /* Crisp Digital, short delay, bright */
        double e = 0.0;
        for (int blk = 0; blk < 500; blk++) {
            float l[48], r[48], d[48];
            for (int i = 0; i < 48; i++) {
                float x = 0.25f * ((float)(rand() % 2001) / 1000.0f - 1.0f);
                l[i] = r[i] = d[i] = x;
            }
            fx_process_delay_trails(0, l, r, still(&b), 1);
            if (blk >= 150) for (int i = 0; i < 48; i++) { float w = l[i] - d[i]; e += w * w; }
        }
        if (pass == 0) dly_open = sqrt(e); else dly_cut = sqrt(e);
    }
    double dly_atten = db(dly_cut / dly_open);
    printf("  Delay  overlapping cuts (Lo=1k + Hi=800): %.1f dB broadband wet attenuation\n", dly_atten);
    CHECK(dly_atten < -12.0, "Delay overlapping cuts only attenuated %.1f dB", dly_atten);
}

int main(void) {
    printf("test_reverb_cuts\n");
    test_allpass_unity_gain();
    test_predelay_and_transparency();
    test_butterworth_wet_cuts();
    printf(g_failed ? "test_reverb_cuts: FAILED\n" : "test_reverb_cuts: all passed\n");
    return g_failed;
}
