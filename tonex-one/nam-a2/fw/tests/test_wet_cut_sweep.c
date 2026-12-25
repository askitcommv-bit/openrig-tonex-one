/* Host unit tests for moving the Wet Low Cut and Wet High Cut of a Delay or Reverb (wet_cut_step, fw/fx.c):
 *   sh fw/tests/run_host_tests.sh
 * With a controller on it a cut goes through all its values while a note rings. No step may click, and least of
 * all the one between off and on. */
#define DSP_BLOCK_SIZE 12 /* as on the pedal */
#include <math.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

#include "../fx.c"
#include "../fx_plate.c"
#include "../fx_spring.c"
#include "../fx_twin.c"
#include "still.h"

/* ---- stubs (only reached through functions the linker drops) --------------------------- */
int g_ext_itcm = 1;
int cold_code_ready(void) { return 1; }
int sdram_ok(void) { return 1; }
void *sdram_alloc(size_t n) { return calloc(1, n); }

#define PI 3.14159265358979
static int g_failed;
#define CHECK(cond, ...) do { \
    if (!(cond)) { g_failed++; printf("  FAIL %s:%d: ", __FILE__, __LINE__); printf(__VA_ARGS__); printf("\n"); } \
} while (0)

static fx_tone_cfg_t g_tone;
static float g_plate_mem[PLATE_SLOW_SAMPLES];

static void setup(void) {
    if (!g_dly_sdram_ok) g_dly_sdram_ok = (uint8_t)dly_sdram_claim();
    dly_layout_reset();
    memset(g_rev, 0, sizeof g_rev);
    memset(&g_rev_ram, 0, sizeof g_rev_ram);
    memset(g_plate_mem, 0, sizeof g_plate_mem);
    g_rev[0].t = &REVRAM->rev_a;
    g_rev[0].plate_mem = g_plate_mem;
    g_time_lvl = g_time_lvl_inv = 1.0f;
    fx_tone_default(&g_tone);
    fx_set_tone_cfg(&g_tone);
    fx_set_delay_needs(1u, 0u);
}

/* One block of a held note through a Delay or Reverb type; w: the wet sound, left */
static void play(int reverb, uint8_t type, double hz, long blk, float w[DSP_BLOCK_SIZE]) {
    static const uint8_t KILL_DRY[4] = { DLY_KILL_DRY_ON, 1, 1, 0 };
    const uint8_t model = reverb ? type : type == FXDLY_TWIN ? FX_MODEL_TWIN_ECHO : (uint8_t)((FXCAT_DELAY << 3) | type);
    const fx_block_t b = { 1u, model, { reverb ? 64 : 20, 50, 127, 20 } }; /* a Reverb at 127 has no dry signal */
    float r[DSP_BLOCK_SIZE];
    for (int i = 0; i < DSP_BLOCK_SIZE; i++) w[i] = r[i] = 0.2f * (float)sin(2.0 * PI * hz * (double)(blk * DSP_BLOCK_SIZE + i) / 48000.0);
    if (reverb) {
        fx_process_reverb_trails(0, w, r, still(&b), 1);
    } else {
        fx_delay_set_ext_p(0, KILL_DRY);
        fx_process_delay_trails(0, w, r, still(&b), 1);
    }
}

/* The loudest thing over 5 kHz while the cut goes from one value to another in steps of `by`, one every `every`
 * blocks, in dB against the wet note */
static double sweep(int reverb, uint8_t type, int high, double hz, int from, int to, int by, int every) {
    const double a = 1.0 / (1.0 + 2.0 * PI * 5000.0 / 48000.0);
    double x[6] = { 0 }, y[6] = { 0 }, peak = 0.0, note = 0.0;
    uint8_t *cc = reverb ? (high ? &g_tone.rev_hi_cc : &g_tone.rev_lo_cc) : (high ? &g_tone.dly_hi_cc : &g_tone.dly_lo_cc);
    const long start = 6000, steps = (abs(to - from) + by - 1) / by, end = start + steps * every + 1200;
    setup();
    *cc = (uint8_t)from;
    fx_set_tone_cfg(&g_tone);
    for (long blk = 0; blk < end; blk++) {
        if (blk >= start && (blk - start) % every == 0 && *cc != to) {
            const int left = to - *cc;
            *cc = (uint8_t)(*cc + (abs(left) < by ? left : left > 0 ? by : -by));
            fx_set_tone_cfg(&g_tone);
        }
        float w[DSP_BLOCK_SIZE];
        play(reverb, type, hz, blk, w);
        for (int i = 0; i < DSP_BLOCK_SIZE; i++) {
            double v = w[i];
            if (blk > start - 1000) note = fmax(note, fabs(v));
            for (int p = 0; p < 6; p++) {
                const double q = a * (y[p] + v - x[p]);
                x[p] = v; y[p] = q; v = q;
            }
            if (blk > start - 1000) peak = fmax(peak, fabs(v));
        }
    }
    CHECK(note > 0.001, "%s %d is heard", reverb ? "Reverb" : "Delay", type);
    return 20.0 * log10(peak / note);
}

static void test_sweeps(void) {
    printf("a Wet Cut swept up and down while a note rings, as a controller does: treble against the note\n");
    for (int reverb = 0; reverb < 2; reverb++) {
        for (uint8_t t = 0; t < (reverb ? 8 : 9); t++) {
            printf("  %s %d:", reverb ? "Reverb" : "Delay ", t);
            for (int high = 0; high < 2; high++) {
                double worst = -200.0;
                worst = fmax(worst, sweep(reverb, t, high, 220.0, 0, 127, 1, 22)); /* every value, 5.5 ms each */
                worst = fmax(worst, sweep(reverb, t, high, 220.0, 127, 0, 1, 22));
                worst = fmax(worst, sweep(reverb, t, high, 220.0, 0, 127, 5, 100)); /* steps of 5, 25 ms each */
                worst = fmax(worst, sweep(reverb, t, high, 220.0, 127, 0, 5, 100));
                printf(" %s Cut %.1f dB", high ? "High" : "Low", worst);
                CHECK(worst < -70.0, "%s %d clicks: %.1f dB", reverb ? "Reverb" : "Delay", t, worst);
            }
            printf("\n");
        }
    }
}

static void test_off_and_on(void) {
    printf("a Low Cut that goes off or on at once, from anywhere:");
    static const uint8_t AT[] = { 1, 5, 40, 90, 127 };
    static const double HZ[] = { 82.4, 220.0, 660.0 };
    for (unsigned n = 0; n < sizeof AT; n++) {
        for (unsigned f = 0; f < sizeof HZ / sizeof *HZ; f++) {
            const double off = sweep(0, 0, 0, HZ[f], AT[n], 0, 127, 1), on = sweep(0, 0, 0, HZ[f], 0, AT[n], 127, 1);
            if (f == 1) printf(" %d: %.0f/%.0f", AT[n], off, on);
            const double most = AT[n] <= 40 ? -80.0 : -65.0;
            CHECK(off < most && on < most, "%d at %.0f Hz: off %.1f dB, on %.1f dB", AT[n], HZ[f], off, on);
        }
    }
    printf(" dB\n");
}

/* Off costs nothing, also after it was on */
static void test_off_is_off(void) {
    printf("a cut that went off stops running, and the sound is what it is without one\n");
    for (int high = 0; high < 2; high++) {
        static float want[4000 * DSP_BLOCK_SIZE], got[4000 * DSP_BLOCK_SIZE];
        for (int cut = 0; cut < 2; cut++) {
            setup();
            int blk = 0, off = 0;
            for (; blk < 24000; blk++) {
                float w[DSP_BLOCK_SIZE];
                uint8_t *cc = high ? &g_tone.dly_hi_cc : &g_tone.dly_lo_cc;
                if (cut && blk == 1000) { *cc = high ? 100 : 1; fx_set_tone_cfg(&g_tone); }
                if (cut && blk == 4000) { *cc = high ? 127 : 0; fx_set_tone_cfg(&g_tone); }
                play(0, 2, 110.0, blk, w);
                if (cut && blk == 3999) CHECK(g_dly[0].lo.active || g_dly[0].hi.active, "it is on");
                if (cut && blk >= 4000 && !off && !g_dly[0].lo.active && !g_dly[0].hi.active) off = blk - 3999;
                if (blk >= 20000) memcpy((cut ? got : want) + (blk - 20000) * DSP_BLOCK_SIZE, w, sizeof w);
            }
            if (!cut) continue;
            printf("  %s Cut: %.0f ms\n", high ? "High" : "Low", off / 4.0);
            CHECK(off > 0 && off < 2000, "still runs");
        }
        double e = 0.0;
        for (int i = 0; i < 4000 * DSP_BLOCK_SIZE; i++) e = fmax(e, fabs(got[i] - want[i]));
        CHECK(e < 1e-4, "it sounds different: %g", e);
    }
}

/* Under a loud note rounding keeps a little in the memory of a filter at 20 Hz: off comes all the same */
static void test_off_in_time(void) {
    printf("a Low Cut stops in time under a loud note, on both paths, and nobody hears it stop:\n");
    static const uint8_t EXT[4] = { DLY_KILL_DRY_ON, 45, 20, 0 }, FROM[] = { 1, 5, 40, 127 };
    static const double HZ[] = { 82.4, 220.0, 1000.0 };
    for (int split = 0; split < 2; split++) { /* a Twin Echo, and a 4-Tap whose taps send different shares back */
        int longest = 0;
        double most = 0.0;
        for (unsigned n = 0; n < 3u * (unsigned)sizeof FROM; n++) {
            const double hz = HZ[n % 3u];
            const fx_block_t b = { 1u, split ? (uint8_t)((FXCAT_DELAY << 3) | 6u) : FX_MODEL_TWIN_ECHO, { 20, 50, 127, 20 } };
            mtap_unit_t u;
            setup();
            mtap_unit_default(&u, FX_DELAY);
            for (int t = 0; t < (int)MTAP_TAPS; t++) u.tap[t].fb_cc = (uint8_t)(127 - 30 * t);
            fx_set_mtap(0, split ? &u : NULL);
            fx_delay_set_ext_p(0, EXT);
            g_tone.dly_lo_cc = FROM[n / 3u];
            fx_set_tone_cfg(&g_tone);
            int off = 0;
            for (int blk = 0; blk < 6000 && !off; blk++) {
                float l[DSP_BLOCK_SIZE], r[DSP_BLOCK_SIZE];
                if (blk == 5000) { g_tone.dly_lo_cc = 0u; fx_set_tone_cfg(&g_tone); }
                for (int i = 0; i < DSP_BLOCK_SIZE; i++) l[i] = r[i] = 0.9f * (float)sin(2.0 * PI * hz * (double)(blk * DSP_BLOCK_SIZE + i) / 48000.0);
                double left = 0.0; /* what it would still have added */
                const dly_inst_t *D = &g_dly[0];
                for (int c = 0; c < 2; c++) left = fmax(left, fmax(fabs(D->lo_z[c][0]), fabs(D->flo_z[c][0])));
                fx_process_delay_trails(0, l, r, still(&b), 1);
                if (blk < 5000 || D->lo.active) continue;
                off  = blk - 4999;
                most = fmax(most, left);
            }
            CHECK(off > 0 && off <= 500, "%s from %d at %.0f Hz: %d blocks", split ? "4-Tap" : "Twin Echo", FROM[n / 3u], hz, off);
            longest = off > longest ? off : longest;
        }
        printf("  %-9s %.0f ms at most, with %.1f dB left\n", split ? "4-Tap" : "Twin Echo", longest / 4.0, 20.0 * log10(most));
        CHECK(most < 1e-3, "it stops too early: %g left", most);
        fx_set_mtap(0, NULL);
    }
}

static void test_on_in_between(void) {
    printf("on for a moment while it is about to stop: it starts its count again\n");
    setup();
    float w[DSP_BLOCK_SIZE];
    int blk = 0, off = 0;
    g_tone.dly_lo_cc = 40u; fx_set_tone_cfg(&g_tone);
    for (; blk < 4000; blk++) play(0, 2, 110.0, blk, w);
    g_tone.dly_lo_cc = 0u; fx_set_tone_cfg(&g_tone);
    for (; g_dly[0].lo.active < 200u && blk < 5000; blk++) play(0, 2, 110.0, blk, w);
    CHECK(blk < 5000, "it counts");
    g_tone.dly_lo_cc = 40u; fx_set_tone_cfg(&g_tone);
    for (int i = 0; i < 20; i++) play(0, 2, 110.0, blk++, w);
    g_tone.dly_lo_cc = 0u; fx_set_tone_cfg(&g_tone);
    for (; g_dly[0].lo.active && off < 1000; off++) play(0, 2, 110.0, blk++, w);
    CHECK(off > WET_CUT_REST && off < 500, "%d blocks", off);
}

int main(void) {
    test_sweeps();
    test_off_and_on();
    test_off_is_off();
    test_off_in_time();
    test_on_in_between();
    if (g_failed) { printf("%d check(s) failed\n", g_failed); return 1; }
    printf("OK\n");
    return 0;
}
