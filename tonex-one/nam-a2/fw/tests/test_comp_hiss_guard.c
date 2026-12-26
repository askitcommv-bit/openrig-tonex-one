/* Host unit tests for #72 Optional Compressor Hiss Guard (fw/comp.c, fw/fx.c):
 *   sh fw/tests/run_host_tests.sh
 * Verifies:
 *   1. hiss_guard = 1 withdraws boost at -70 dBFS while hiss_guard = 0 preserves boost at -70 dBFS
 *      for feed-forward models (Opto, VCA Studio).
 *   2. hiss_guard = 1 withdraws boost at -70 dBFS while hiss_guard = 0 preserves boost at -70 dBFS
 *      for OTA feedback models (Dyna, Ross).
 *   3. fx_process_comp() passes hiss_guard = !(g_fx_tone.flags & FX_TONE_FLAG_COMP_NO_HISS). */
#include <math.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

#include "../comp.c"
#include "../fx.c"
#include "../fx_plate.c"
#include "../fx_spring.c"
#include "../fx_twin.c"
#include "still.h"
int cold_code_ready(void) { return 0; } /* no cold image on the PC: fx.c leaves fx_v16 alone */

int g_ext_itcm = 0;
int sdram_ok(void) { return 0; }
void *sdram_alloc(size_t n) { (void)n; return NULL; }
void acoustic_reset_slot(int slot_idx) { (void)slot_idx; }
void feedback_reset_slot(int slot_idx) { (void)slot_idx; }
void dyneq_reset_slot(int slot_idx) { (void)slot_idx; }

static int g_failed;
#define CHECK(cond, ...) do { if (!(cond)) { printf("  FAIL %s:%d ", __FILE__, __LINE__); printf(__VA_ARGS__); printf("\n"); g_failed = 1; } } while (0)

#define SR  48000
#define PI2 6.283185307179586

/* -70 dBFS peak sine (above COMP_METER_MIN_E and well below HISS_FLOOR_DB = -60 dB). */
static float amp_db(double db) { return (float)pow(10.0, db / 20.0); }

static double measure_comp_gain_db(uint8_t model, const uint8_t p[4], uint8_t hiss_guard, double in_db) {
    const float k[4] = { p[0], p[1], p[2], p[3] };
    comp_state_t st;
    comp_reset(&st);
    float amp = amp_db(in_db);
    double in_e = 0.0, out_e = 0.0;
    long t = 0;
    for (int blk = 0; blk < 600; blk++) {
        float l[COMP_BLOCK], r[COMP_BLOCK];
        for (int i = 0; i < (int)COMP_BLOCK; i++) {
            float x = amp * (float)sin(PI2 * 330.0 * (double)(t + i) / SR);
            l[i] = r[i] = x;
            if (blk >= 450) in_e += (double)x * (double)x;
        }
        comp_process(&st, model, k, hiss_guard, l, r);
        if (blk >= 450) {
            for (int i = 0; i < (int)COMP_BLOCK; i++) {
                CHECK(isfinite(l[i]) && isfinite(r[i]), "non-finite sample");
                out_e += (double)l[i] * (double)l[i];
            }
        }
        t += (long)COMP_BLOCK;
    }
    return 10.0 * log10((out_e + 1e-24) / (in_e + 1e-24));
}

static double measure_fx_comp_gain_db(uint8_t model, const uint8_t p[4], uint8_t tone_flags, double in_db) {
    fx_reset_pre_time_state();
    fx_tone_cfg_t t;
    fx_tone_default(&t);
    t.flags = tone_flags;
    fx_set_tone_cfg(&t);

    fx_block_t b = { 1u, (uint8_t)((FXCAT_COMP << 3) | (model & 7u)), { p[0], p[1], p[2], p[3] } };
    float amp = amp_db(in_db);
    double in_e = 0.0, out_e = 0.0;
    long sample_t = 0;
    for (int blk = 0; blk < 600; blk++) {
        float l[48], r[48];
        for (int i = 0; i < 48; i++) {
            float x = amp * (float)sin(PI2 * 330.0 * (double)(sample_t + i) / SR);
            l[i] = r[i] = x;
            if (blk >= 450) in_e += (double)x * (double)x;
        }
        fx_process_comp(fx_slot_index(FX_COMP), l, r, still(&b));
        if (blk >= 450) {
            for (int i = 0; i < 48; i++) out_e += (double)l[i] * (double)l[i];
        }
        sample_t += 48;
    }
    return 10.0 * log10((out_e + 1e-24) / (in_e + 1e-24));
}

static void test_feedforward_models(void) {
    printf("feed-forward models (Opto, VCA Studio) at -70 dBFS\n");
    const uint8_t p_opto[4] = { 100u, 64u, 0u, 64u }; /* drive +23.6 dB, out -6.1 dB -> boost ~+17.5 dB */
    double opto_on  = measure_comp_gain_db(COMP_OPTO, p_opto, 1u, -70.0);
    double opto_off = measure_comp_gain_db(COMP_OPTO, p_opto, 0u, -70.0);
    printf("  Opto: guard ON = %+.2f dB, guard OFF = %+.2f dB\n", opto_on, opto_off);
    CHECK(fabs(opto_on) < 1.5, "Opto hiss guard ON should withdraw boost near 0 dB (got %+.2f)", opto_on);
    CHECK(opto_off > 15.0, "Opto hiss guard OFF should preserve boost (got %+.2f)", opto_off);

    const uint8_t p_vca[4] = { 100u, 64u, 40u, 64u }; /* auto makeup boost at -70 dB */
    double vca_on  = measure_comp_gain_db(COMP_VCA, p_vca, 1u, -70.0);
    double vca_off = measure_comp_gain_db(COMP_VCA, p_vca, 0u, -70.0);
    printf("  VCA : guard ON = %+.2f dB, guard OFF = %+.2f dB\n", vca_on, vca_off);
    CHECK(fabs(vca_on) < 1.5, "VCA hiss guard ON should withdraw boost near 0 dB (got %+.2f)", vca_on);
    CHECK(vca_off > vca_on + 8.0, "VCA hiss guard OFF should preserve auto-makeup boost (on=%+.2f, off=%+.2f)", vca_on, vca_off);
}

static void test_ota_feedback_models(void) {
    printf("OTA feedback models (Dyna, Ross) at -70 dBFS\n");
    const uint8_t p_ota[4] = { 100u, 64u, 127u, 64u };
    double dyna_on  = measure_comp_gain_db(COMP_DYNA, p_ota, 1u, -70.0);
    double dyna_off = measure_comp_gain_db(COMP_DYNA, p_ota, 0u, -70.0);
    printf("  Dyna: guard ON = %+.2f dB, guard OFF = %+.2f dB\n", dyna_on, dyna_off);
    CHECK(dyna_on < 11.0, "Dyna hiss guard ON should withdraw 20 dB of boost at -70 dBFS (got %+.2f)", dyna_on);
    CHECK(dyna_off > dyna_on + 16.0, "Dyna hiss guard OFF should preserve boost (on=%+.2f, off=%+.2f)", dyna_on, dyna_off);

    double ross_on  = measure_comp_gain_db(COMP_ROSS, p_ota, 1u, -70.0);
    double ross_off = measure_comp_gain_db(COMP_ROSS, p_ota, 0u, -70.0);
    printf("  Ross: guard ON = %+.2f dB, guard OFF = %+.2f dB\n", ross_on, ross_off);
    CHECK(ross_on < 8.5, "Ross hiss guard ON should withdraw 20 dB of boost at -70 dBFS (got %+.2f)", ross_on);
    CHECK(ross_off > ross_on + 16.0, "Ross hiss guard OFF should preserve boost (on=%+.2f, off=%+.2f)", ross_on, ross_off);
}

static void test_fx_tone_flag_wiring(void) {
    printf("FX_TONE_FLAG_COMP_NO_HISS controls fx_process_comp()\n");
    const uint8_t p_opto[4] = { 100u, 64u, 0u, 64u };
    const uint8_t p_dyna[4] = { 100u, 64u, 127u, 64u };
    double opto_default = measure_fx_comp_gain_db(COMP_OPTO, p_opto, 0u, -70.0);
    double opto_no_hiss = measure_fx_comp_gain_db(COMP_OPTO, p_opto, FX_TONE_FLAG_COMP_NO_HISS, -70.0);
    double dyna_default = measure_fx_comp_gain_db(COMP_DYNA, p_dyna, 0u, -70.0);
    double dyna_no_hiss = measure_fx_comp_gain_db(COMP_DYNA, p_dyna, FX_TONE_FLAG_COMP_NO_HISS, -70.0);
    printf("  fx Opto: flag=0 -> %+.2f dB, flag=NO_HISS -> %+.2f dB\n", opto_default, opto_no_hiss);
    printf("  fx Dyna: flag=0 -> %+.2f dB, flag=NO_HISS -> %+.2f dB\n", dyna_default, dyna_no_hiss);
    CHECK(fabs(opto_default) < 1.5, "default flag keeps Opto hiss guard ON");
    CHECK(opto_no_hiss > 15.0, "NO_HISS flag disables Opto hiss guard");
    CHECK(dyna_no_hiss > dyna_default + 16.0, "NO_HISS flag disables Dyna hiss guard");
}

static void test_clean_blend_100pct_is_unity(void) {
    printf("Clean Blend = 127 (100%% dry) is bit-exact unity for Opto, Blend, Squeezer (#171)\n");
    const struct { uint8_t model; uint8_t blend_idx; const char *name; } cases[3] = {
        { COMP_OPTO, 2u, "Opto" },
        { COMP_BLEND, 1u, "Blend" },
        { COMP_SQUEEZER, 2u, "Squeezer" },
    };
    for (int c = 0; c < 3; c++) {
        for (uint8_t hg = 0u; hg <= 1u; hg++) {
            for (int stereo = 0; stereo <= 1; stereo++) {
                float k[4] = { 127.0f, 127.0f, 127.0f, 127.0f };
                comp_state_t st;
                comp_reset(&st);
                int bad = 0;
                long sample_t = 0;
                for (int blk = 0; blk < 200; blk++) {
                    float l[COMP_BLOCK], r[COMP_BLOCK], dry_l[COMP_BLOCK], dry_r[COMP_BLOCK];
                    for (int i = 0; i < (int)COMP_BLOCK; i++) {
                        float xl = 0.25f * (float)sin(PI2 * 220.0 * (double)(sample_t + i) / SR);
                        float xr = stereo ? 0.18f * (float)cos(PI2 * 330.0 * (double)(sample_t + i) / SR) : xl;
                        dry_l[i] = l[i] = xl;
                        dry_r[i] = r[i] = xr;
                    }
                    comp_process(&st, cases[c].model, k, hg, l, r);
                    if (memcmp(l, dry_l, sizeof(l)) != 0 || memcmp(r, dry_r, sizeof(r)) != 0) {
                        bad = 1;
                    }
                    sample_t += (long)COMP_BLOCK;
                }
                CHECK(!bad, "%s (hiss_guard=%u stereo=%d) Clean Blend=127 was not bit-exact", cases[c].name, hg, stereo);
            }
        }
    }
}

int main(void) {
    test_feedforward_models();
    test_ota_feedback_models();
    test_fx_tone_flag_wiring();
    test_clean_blend_100pct_is_unity();
    printf(g_failed ? "test_comp_hiss_guard: FAILED\n" : "test_comp_hiss_guard: all passed\n");
    return g_failed;
}
