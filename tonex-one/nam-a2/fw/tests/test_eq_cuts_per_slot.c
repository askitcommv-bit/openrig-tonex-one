/* Host unit tests for per-slot independent EQ Low/High Cuts (FW v1.3.62):
 * Verifies two 3-band EQ instances in separate assignable slots apply independent
 * HP/LP cutoffs and slopes without mirroring each other.
 */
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

static float measure_gain_db(int slot_idx, float freq_hz) {
    memset(&g_slot_fx[slot_idx], 0, sizeof(g_slot_fx[slot_idx]));
    fx_block_t b = { 1u, (uint8_t)((FXCAT_EQ << 3) | 0u), { 64u, 64u, 64u, 42u } }; /* flat 3-band */
    /* Wait: Presence p3 = 42 gives g_pres = 0.5 + 42*1.5/127 ~= 1.00 */
    double in_sq = 0.0, out_sq = 0.0;
    long t = 0;
    for (int blk = 0; blk < 160; blk++) {
        float l[48], r[48];
        for (int i = 0; i < 48; i++) {
            float x = 0.3f * sinf(6.2831853f * freq_hz * (float)(t + i) / 48000.0f);
            l[i] = r[i] = x;
            if (blk >= 60) in_sq += (double)x * (double)x;
        }
        fx_process_eq(slot_idx, l, r, still(&b));
        if (blk >= 60) {
            for (int i = 0; i < 48; i++) out_sq += (double)l[i] * (double)l[i];
        }
        t += 48;
    }
    return (float)(10.0 * log10((out_sq + 1e-18) / (in_sq + 1e-18)));
}

int main(void) {
    printf("per-slot independent EQ HP/LP cuts\n");
    fx_tone_cfg_t tone;
    fx_tone_default(&tone);
    fx_set_tone_cfg(&tone);
    fx_reset_extra_eq_cuts();

    int s_primary = fx_slot_index(FX_EQ);     /* slot 3 */
    int s_second  = fx_slot_index(FX_DRIVE);  /* slot 2 */

    /* Primary EQ (slot 3): HPF ~500 Hz (cc=120 -> 502 Hz), LPF Off (cc=127), 12 dB/oct */
    fx_set_eq_cut(120u, 127u);
    /* Second EQ (slot 2): HPF Off (cc=0), LPF ~1500 Hz (cc=0 -> 1500 Hz), 24 dB/oct (slope=3) */
    fx_set_eq_cut_slot(s_second, 0u, 0u, 0u, 3u);

    float p_lo = measure_gain_db(s_primary, 80.0f);
    float p_hi = measure_gain_db(s_primary, 6000.0f);
    float s_lo = measure_gain_db(s_second,  80.0f);
    float s_hi = measure_gain_db(s_second,  6000.0f);

    printf("  primary EQ (HP=500Hz, LP=Off):  80 Hz = %+5.1f dB, 6 kHz = %+5.1f dB\n", p_lo, p_hi);
    printf("  second  EQ (HP=Off, LP=1.5kHz): 80 Hz = %+5.1f dB, 6 kHz = %+5.1f dB\n", s_lo, s_hi);

    CHECK(p_lo < -25.0f);
    CHECK(fabsf(p_hi) < 2.0f);
    CHECK(fabsf(s_lo) < 2.0f);
    CHECK(s_hi < -35.0f);

    /* Clearing extra cuts removes second EQ's LP cut without touching primary EQ's HP cut */
    fx_reset_extra_eq_cuts();
    float p_lo_after = measure_gain_db(s_primary, 80.0f);
    float s_hi_after = measure_gain_db(s_second,  6000.0f);
    printf("  after reset extra cuts: primary 80 Hz = %+5.1f dB, second 6 kHz = %+5.1f dB\n", p_lo_after, s_hi_after);
    CHECK(p_lo_after < -25.0f);
    CHECK(fabsf(s_hi_after) < 2.0f);

    printf(g_failed ? "FAILED\n" : "ALL PASSED\n");
    return g_failed;
}
