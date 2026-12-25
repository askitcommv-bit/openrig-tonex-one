/* Host unit tests for Audio Freeze (fw/freeze.c, v1.3.68 grain cloud with Motion):
 *   sh fw/tests/run_host_tests.sh
 * Verifies:
 *   1. A strummed chord frozen 1.2 s after the strum sustains at the level it had at the press,
 *      with no periodic throb beyond the chord's own beating (v1.3.67's spectral freeze: a 93.75 Hz
 *      amplitude modulation 46 dB over the rest, heard as a robotic fast loop) and no big swells.
 *   2. Motion: 0 % is the same in both channels, 100 % is wide.
 *   3. Momentary release fades out to silence.
 *   4. A fresh freeze after a loud one leaks nothing old and starts without a click; a new
 *      freeze while the old pad is still fading crossfades without a click.
 *   5. No audio block does more than a small, fixed amount of slow SDRAM work at any Motion, the
 *      pad starts within a few blocks, and alignment searches finish before their grains start. */
#include <math.h>
#include <stdio.h>
#include <stdlib.h>
#include <stdint.h>
#include <string.h>

/* Stub SDRAM + EXT_ITCM for host execution */
static uint8_t g_fake_sdram[1024 * 1024];
static size_t  g_fake_sdram_off = 0;
int sdram_ok(void) { return 1; }
void *sdram_alloc(size_t bytes) {
    size_t aligned = (bytes + 31u) & ~(size_t)31u;
    if (g_fake_sdram_off + aligned > sizeof(g_fake_sdram)) return NULL;
    void *p = &g_fake_sdram[g_fake_sdram_off];
    g_fake_sdram_off += aligned;
    return p;
}
int g_ext_itcm = 1;

/* SDRAM transactions per audio block (freeze.c marks each one with FRZ_SD) */
static uint32_t g_sd_count;
#define FRZ_SD(n) (g_sd_count += (uint32_t)(n))

#include "../freeze.c"
#include "still.h"

/* Motion byte the tests pass to freeze_process (the preset's fx_tone.frz_motion_cc on the pedal) */
static uint8_t g_motion_cc_test = 0u;
static void freeze_set_motion(uint8_t cc) { g_motion_cc_test = cc; }
#define freeze_process(l, r, b) freeze_process((l), (r), still(b), g_motion_cc_test)

static int g_failed = 0;
#define CHECK(cond, ...) do { if (!(cond)) { printf("  FAIL %s:%d ", __FILE__, __LINE__); printf(__VA_ARGS__); printf("\n"); g_failed = 1; } } while (0)

#define SR  48000
#define BLK DSP_BLOCK_SIZE
#define PI2 6.283185307179586

static fx_block_t make_freeze_blk(uint8_t mode, uint8_t lvl, uint8_t rise, uint8_t fall, uint8_t tone) {
    fx_block_t b = { 1u, (uint8_t)((FXCAT_FREEZE << 3) | (mode & 1u)), { lvl, rise, fall, tone } };
    return b;
}

static double db(double x) { return 20.0 * log10(x > 1e-12 ? x : 1e-12); }

/* Motion in percent -> the preset byte (1..127 = 0..100 %). */
static uint8_t motion_cc(int pct) { return (uint8_t)(1 + (pct * 126 + 50) / 100); }

/* Strummed 6-string Em9 (strings 15 ms apart, decaying harmonics, soft clip) at time t after the strum. */
static double strum(double t) {
    static const double freqs[6]  = { 82.41, 123.47, 164.81, 196.00, 246.94, 369.99 };
    double x = 0.0;
    for (int s = 0; s < 6; s++) {
        double dt = t - 0.015 * s;
        if (dt < 0.0) continue;
        for (int h = 1; h <= 6; h++) {
            double tau = 0.9 / pow((double)h, 0.65);
            double amp = (0.20 / pow((double)h, 0.9)) * exp(-dt / tau);
            x += amp * sin(PI2 * freqs[s] * (double)h * dt + (double)(s * 1.1 + h * 0.7));
        }
    }
    return tanh(x * 1.3) * 0.40;
}

typedef struct { float *l, *r; int n; double press_rms; } run_t;

/* 0.3 s of silence, a strum, freeze pressed `press_s` after it, input muted from the press on
 * (so the output is the pad alone), `hold_s` of pad. */
static run_t run_strum(int motion_pct, double press_s, double hold_s) {
    freeze_reset();
    freeze_set_motion(motion_cc(motion_pct));
    fx_block_t b = make_freeze_blk(0u, 85u, 15u, 40u, 127u);
    const int pre = (int)(0.3 * SR);
    const int press = pre + ((int)(press_s * SR) / BLK) * BLK;
    run_t o;
    o.n = press + (int)(hold_s * SR);
    o.n -= o.n % BLK;
    o.l = (float *)calloc((size_t)o.n, sizeof(float));
    o.r = (float *)calloc((size_t)o.n, sizeof(float));
    double acc = 0.0;
    for (int i = 0; i < o.n; i += BLK) {
        if (i == press) freeze_set_trigger(1);
        if (i == press + BLK) freeze_set_trigger(0);
        float l[BLK], r[BLK];
        for (int j = 0; j < BLK; j++) {
            int n = i + j;
            double x = (n >= pre && n < press) ? strum((double)(n - pre) / SR) : 0.0;
            if (n >= press - SR / 20 && n < press) acc += x * x;
            l[j] = r[j] = (float)x;
        }
        freeze_process(l, r, &b);
        memcpy(&o.l[i], l, sizeof(l));
        memcpy(&o.r[i], r, sizeof(r));
    }
    o.press_rms = sqrt(acc / (SR / 20));
    return o;
}

static double rms(const float *x, int n) {
    double s = 0.0;
    for (int i = 0; i < n; i++) s += (double)x[i] * x[i];
    return sqrt(s / n);
}

/* Strongest periodic amplitude modulation between 20 and 400 Hz, in dB over the median of that
 * band of the envelope's spectrum (plain DFT of the per-block RMS envelope). */
static double envelope_mod_peak_db(const float *x, int n) {
    int ne = n / BLK;
    double *e = (double *)malloc(sizeof(double) * (size_t)ne);
    double mean = 0.0;
    for (int k = 0; k < ne; k++) {
        double s = 0.0;
        for (int j = 0; j < BLK; j++) s += (double)x[k * BLK + j] * x[k * BLK + j];
        e[k] = sqrt(s / BLK);
        mean += e[k];
    }
    mean /= ne;
    for (int k = 0; k < ne; k++) e[k] -= mean;
    /* Per-block RMS envelope rate: 1000 Hz at BLK=48, 2000 Hz at BLK=24. */
    const double env_fs = (double)SR / (double)BLK;
    double mags[381];
    for (int f = 20; f <= 400; f++) {
        double re = 0.0, im = 0.0;
        for (int k = 0; k < ne; k++) {
            double w = 0.5 - 0.5 * cos(PI2 * k / (ne - 1));
            re += e[k] * w * cos(PI2 * f * k / env_fs);
            im -= e[k] * w * sin(PI2 * f * k / env_fs);
        }
        mags[f - 20] = sqrt(re * re + im * im);
    }
    double sorted[381];
    memcpy(sorted, mags, sizeof(mags));
    for (int a = 0; a < 381; a++)
        for (int c = a + 1; c < 381; c++)
            if (sorted[c] < sorted[a]) { double t = sorted[a]; sorted[a] = sorted[c]; sorted[c] = t; }
    double mx = 0.0;
    for (int a = 0; a < 381; a++) if (mags[a] > mx) mx = mags[a];
    free(e);
    return db(mx) - db(sorted[190]);
}

static void chord_sustains_naturally(int motion_pct) {
    run_t o = run_strum(motion_pct, 1.2, 4.0);
    int a = o.n - (int)(3.0 * SR);           /* the last 3 s of the pad */
    double pad = rms(&o.l[a], o.n - a);
    double lo = 1e9, hi = 0.0;
    for (int s = a; s + SR / 4 <= o.n; s += SR / 8) {
        double v = rms(&o.l[s], SR / 4);
        if (v < lo) lo = v;
        if (v > hi) hi = v;
    }
    double mod = envelope_mod_peak_db(&o.l[a], o.n - a);
    /* the chord's own beating, from its ringing part (0.6 to 1.2 s after the strum) */
    float *dry = (float *)malloc(sizeof(float) * (size_t)(SR * 6 / 10));
    for (int i = 0; i < SR * 6 / 10; i++) dry[i] = (float)strum(0.6 + (double)i / SR);
    double dry_mod = envelope_mod_peak_db(dry, SR * 6 / 10);
    free(dry);
    printf("  motion %3d%%   : pad %.1f dB vs %.1f dB at the press, 250 ms level range %.2f dB, periodic throb %.1f dB (chord's own %.1f dB)\n",
           motion_pct, db(pad), db(o.press_rms), db(hi) - db(lo), mod, dry_mod);
    CHECK(fabs(db(pad) - db(o.press_rms)) < 4.0, "motion %d: pad %.1f dB, press %.1f dB", motion_pct, db(pad), db(o.press_rms));
    /* slow beating like held strings, 2-5 dB in the prototype players chose; no big swells or gaps */
    CHECK(db(hi) - db(lo) < 6.0, "motion %d: level swings %.2f dB over 250 ms windows", motion_pct, db(hi) - db(lo));
    CHECK(mod < dry_mod + 6.0, "motion %d: periodic amplitude modulation %.1f dB (chord's own %.1f dB)", motion_pct, mod, dry_mod);
    free(o.l);
    free(o.r);
}

static double corr(const float *a, const float *b, int n) {
    double ab = 0.0, aa = 0.0, bb = 0.0;
    for (int i = 0; i < n; i++) { ab += (double)a[i] * b[i]; aa += (double)a[i] * a[i]; bb += (double)b[i] * b[i]; }
    return ab / sqrt(aa * bb + 1e-30);
}

static void motion_sets_the_stereo_width(void) {
    run_t o0 = run_strum(0, 1.2, 2.0);
    run_t o1 = run_strum(100, 1.2, 2.0);
    int a0 = o0.n - SR, a1 = o1.n - SR;
    double c0 = corr(&o0.l[a0], &o0.r[a0], SR), c1 = corr(&o1.l[a1], &o1.r[a1], SR);
    printf("  stereo        : L/R correlation %.3f at Motion 0 %%, %.3f at 100 %%\n", c0, c1);
    CHECK(c0 > 0.999, "Motion 0 is not mono (%.3f)", c0);
    CHECK(c1 < 0.9, "Motion 100 is not wide (%.3f)", c1);
    free(o0.l); free(o0.r); free(o1.l); free(o1.r);
}

static void momentary_fades_out_cleanly(void) {
    freeze_reset();
    freeze_set_motion(0u);
    fx_block_t b = make_freeze_blk(1u, 85u, 15u, 30u, 100u); /* Momentary */
    const int feed_n = (int)(0.60 * SR);
    const int rel_n  = (int)(1.40 * SR);
    const int total  = (int)(2.40 * SR);
    double held_s = 0.0, tail_s = 0.0;
    int held_c = 0, tail_c = 0;

    for (int i = 0; i < total; i += BLK) {
        if (i == feed_n) freeze_set_trigger(1);
        if (i == rel_n)  freeze_set_trigger(0);
        float l[BLK], r[BLK];
        for (int j = 0; j < BLK; j++) {
            int n = i + j;
            float x = (n < feed_n) ? (float)(0.3 * sin(PI2 * 196.0 * (double)n / SR)) : 0.0f;
            l[j] = r[j] = x;
        }
        freeze_process(l, r, &b);
        for (int j = 0; j < BLK; j++) {
            int n = i + j;
            if (n >= feed_n + SR / 5 && n < rel_n) { held_s += l[j] * l[j]; held_c++; }
            if (n >= total - SR / 5)                { tail_s += l[j] * l[j]; tail_c++; }
        }
    }
    double held = sqrt(held_s / held_c);
    double tail = sqrt(tail_s / tail_c);
    printf("  momentary     : held=%.1f dB, 1 s after release=%.1f dB\n", db(held), db(tail));
    CHECK(held > 0.08, "momentary held too quiet");
    CHECK(db(tail) - db(held) < -45.0, "momentary did not fade out");
}

/* Feeds `n` samples of `x(t)` (or silence) with optional trigger pulses at sample offsets. */
static void feed(fx_block_t *b, int n, double freq, double amp, int press_at, float *out_l, double *max_dx, float *prev) {
    for (int i = 0; i < n; i += BLK) {
        if (i == press_at) freeze_set_trigger(1);
        if (i == press_at + BLK) freeze_set_trigger(0);
        float l[BLK], r[BLK];
        for (int j = 0; j < BLK; j++) {
            float x = (float)(amp * sin(PI2 * freq * (double)(i + j) / SR));
            l[j] = r[j] = x;
        }
        freeze_process(l, r, b);
        for (int j = 0; j < BLK; j++) {
            float pad = l[j] - (float)(amp * sin(PI2 * freq * (double)(i + j) / SR));
            if (out_l) out_l[i + j] = pad;
            if (max_dx && (i + j) > 0) {  /* the first sample has no predecessor here */
                double dx = fabs((double)pad - (double)*prev);
                if (dx > *max_dx) *max_dx = dx;
            }
            if (prev) *prev = pad;
        }
    }
}

/* A fresh freeze of silence after a loud freeze has faded leaks nothing old and has no step. */
static void retrigger_after_fade_is_clean(void) {
    freeze_reset();
    freeze_set_motion(0u);
    fx_block_t b = make_freeze_blk(0u, 100u, 0u, 0u, 127u); /* fastest rise (5 ms) and fall (20 ms) */
    feed(&b, (int)(0.6 * SR), 440.0, 0.45, (int)(0.5 * SR), NULL, NULL, NULL);    /* freeze a loud tone */
    feed(&b, (int)(0.4 * SR), 0.0, 0.0, 0, NULL, NULL, NULL);                     /* unfreeze, fade out */
    feed(&b, (int)(0.6 * SR), 0.0, 0.0, -BLK, NULL, NULL, NULL);                  /* silence fills the ring */
    float out[(int)(0.3 * SR)];
    double max_dx = 0.0;
    float prev = 0.0f;
    feed(&b, (int)(0.3 * SR), 0.0, 0.0, 0, out, &max_dx, &prev);                 /* freeze silence */
    double leak = 0.0;
    for (int i = 0; i < (int)(0.3 * SR); i++) if (fabs(out[i]) > leak) leak = fabs(out[i]);
    printf("  retrigger     : old pad leak %.6f, step %.6f\n", leak, max_dx);
    CHECK(leak < 1e-4, "old pad leaked %.5f into a fresh freeze", leak);
    CHECK(max_dx < 1e-4, "step %.5f on a fresh freeze", max_dx);
}

/* A new freeze while the old pad is still fading: the old grains fade over 50 ms while the new
 * pad rises, with no click (largest sample step close to what a 440 Hz sine of that level has). */
static void retrigger_during_fade_crossfades(void) {
    freeze_reset();
    freeze_set_motion(motion_cc(25));
    fx_block_t b = make_freeze_blk(0u, 100u, 30u, 90u, 127u); /* rise ~15 ms, fall ~0.8 s */
    feed(&b, (int)(0.7 * SR), 220.0, 0.3, (int)(0.6 * SR), NULL, NULL, NULL);    /* freeze 220 Hz */
    feed(&b, (int)(0.2 * SR), 330.0, 0.3, 0, NULL, NULL, NULL);                  /* unfreeze while playing 330 Hz */
    const int n = (int)(1.0 * SR);
    float *out = (float *)calloc((size_t)n, sizeof(float));
    double max_dx = 0.0;
    float prev = 0.0f;
    feed(&b, n, 330.0, 0.3, (int)(0.1 * SR), out, &max_dx, &prev);               /* freeze 330 Hz mid-fade */
    double lvl = rms(&out[n / 2], n / 2);
    double sine_dx = lvl * sqrt(2.0) * PI2 * 330.0 / SR;
    printf("  crossfade     : largest step %.4f vs %.4f for a sine of the pad's level\n", max_dx, sine_dx);
    CHECK(lvl > 0.05, "new pad too quiet after a crossfade (%.4f)", lvl);
    CHECK(max_dx < 3.0 * sine_dx, "click on a new freeze during a fade (step %.4f)", max_dx);
    free(out);
}

/* No audio block may do more than a small, fixed amount of slow SDRAM work (v1.3.67 did up to
 * ~12,000 transactions in one block, 1.2-2.4 ms at ~120 cycles each). */
static void every_block_stays_within_budget(int motion_pct, uint32_t limit) {
    freeze_reset();
    freeze_set_motion(motion_cc(motion_pct));
    fx_block_t b = make_freeze_blk(0u, 85u, 15u, 40u, 100u);
    const int pre = (int)(0.3 * SR);
    const int press = pre + (int)(1.2 * SR) / BLK * BLK;
    const int total = press + 6 * SR;
    uint32_t max_sd = 0u, sum_sd = 0u, nblk = 0u;
    int ready_blk = -1;
    g_frz_late = 0u;
    for (int i = 0; i < total; i += BLK) {
        if (i == press) freeze_set_trigger(1);
        if (i == press + BLK) freeze_set_trigger(0);
        float l[BLK], r[BLK];
        for (int j = 0; j < BLK; j++) {
            int n = i + j;
            float x = (n >= pre && n < press) ? (float)strum((double)(n - pre) / SR) : 0.0f;
            l[j] = r[j] = x;
        }
        g_sd_count = 0u;
        freeze_process(l, r, &b);
        if (i >= press) {
            if (g_sd_count > max_sd) max_sd = g_sd_count;
            sum_sd += g_sd_count;
            nblk++;
            if (ready_blk < 0 && g_prep_step >= FRZ_PREP_DONE) ready_blk = (i - press) / BLK;
        }
    }
    double avg = (double)sum_sd / (double)nblk;
    printf("  budget %3d%%   : max %u SDRAM transactions/block, avg %.0f, pad ready after %d blocks, late alignments %u\n",
           motion_pct, max_sd, avg, ready_blk, g_frz_late);
    CHECK(max_sd <= limit, "motion %d: a block did %u SDRAM transactions (limit %u)", motion_pct, max_sd, limit);
    CHECK(motion_pct >= 55 || g_frz_late == 0u, "motion %d: %u grains started before their alignment", motion_pct, g_frz_late);
    const int max_ready_blk = 8 * (48 / BLK);
    CHECK(ready_blk > 0 && ready_blk <= max_ready_blk, "pad ready after %d blocks (limit %d)", ready_blk, max_ready_blk);
}

/* After 32-bit g_wr wraps past 0xFFFFFFFF (~24.9 h at 48 kHz), RMS history must still advance
 * monotonically every 48 samples with no skipped or repeated block slots (#12). */
static void rms_history_survives_wr_wrap(void) {
    freeze_reset();
    fx_block_t b = make_freeze_blk(0u, 85u, 15u, 40u, 100u);
    g_wr = 0xFFFFFFF0u;
    g_lvl_blk = 0u;
    g_rms_pos = 0u;
    g_rms_sq = 0.0f;
    g_lvl_word = 0u;
    uint32_t target_word = 0u;
    memset(g_lvl[g_live_idx], 0, FRZ_LWORDS * sizeof(uint64_t));
    const int nblk = 16 * (48 / BLK);
    for (int blk = 0; blk < nblk; blk++) {
        float l[BLK], r[BLK];
        for (int j = 0; j < BLK; j++) l[j] = r[j] = 0.5f;
        freeze_process(l, r, &b);
    }
    uint32_t expect_ms = (uint32_t)(((uint32_t)nblk * (uint32_t)BLK) / 48u);
    CHECK(g_lvl_blk == expect_ms, "g_lvl_blk advanced to %u across wr wrap (expected %u)", g_lvl_blk, expect_ms);
    CHECK(g_rms_pos == 0u, "g_rms_pos aligned at %u after wr wrap", g_rms_pos);
    uint64_t w = g_lvl[g_live_idx][target_word];
    CHECK(w != 0u, "RMS history word written across wr wrap");
    printf("  wr_wrap       : g_wr=0x%08X, g_lvl_blk=%u, g_rms_pos=%u, word0=0x%016llX\n",
           g_wr, g_lvl_blk, g_rms_pos, (unsigned long long)w);
}

int main(void) {
    printf("test_freeze\n");
    freeze_init();
    chord_sustains_naturally(0);
    chord_sustains_naturally(25);
    chord_sustains_naturally(100);
    motion_sets_the_stereo_width();
    momentary_fades_out_cleanly();
    retrigger_after_fade_is_clean();
    retrigger_during_fade_crossfades();
    every_block_stays_within_budget(0, 200u);
    every_block_stays_within_budget(25, 200u);
    every_block_stays_within_budget(100, 280u);
    rms_history_survives_wr_wrap();
    printf(g_failed ? "test_freeze: FAILED\n" : "test_freeze: all passed\n");
    return g_failed;
}
