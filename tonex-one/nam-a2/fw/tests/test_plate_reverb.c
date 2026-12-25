/* Host unit tests for Reverb models 5 Studio Plate, 6 Cloud and 7 Shimmer Plate (fx_plate.c, run from fx.c),
 * built with the host gcc:  sh fw/tests/run_host_tests.sh
 * They check that both make a stereo tail that decays, Cloud much longer than Studio Plate, that
 * Cloud at full Decay stays bounded, that the level sits near the classic Plate's, that changing
 * between the Freeverb types and these never plays the other layout's memory, and that without
 * the cold blob's ITCM part the types fall back to the classic ones. Shimmer Plate (#63): its tail
 * climbs (or falls) by the preset's interval, stays bounded at full Decay and full Shimmer for every
 * interval, and at Shimmer 0 adds no new pitches. Only reverb A (DTCM) runs:
 * reverb B's tank sits at a fixed device address. */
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

static int g_failed;
#define CHECK(cond) do { if (!(cond)) { printf("  FAIL %s:%d  %s\n", __FILE__, __LINE__, #cond); g_failed = 1; } } while (0)

static float g_test_plate_mem[PLATE_SLOW_SAMPLES];

static void setup(void) {
    memset(g_rev, 0, sizeof(g_rev));
    memset(&g_rev_ram, 0, sizeof(g_rev_ram));
    memset(g_test_plate_mem, 0, sizeof(g_test_plate_mem));
    g_rev[0].t = &REVRAM->rev_a;
    g_rev[0].plate_mem = g_test_plate_mem;
}

static fx_block_t rev(uint8_t model, uint8_t decay, uint8_t damp, uint8_t mix, uint8_t width) {
    fx_block_t b = { 1u, model, { decay, damp, mix, width } };
    return b;
}

/* Runs n blocks; x(i) is the input (mono, both sides). Writes the wet part to wl / wr if given. */
static void run(const fx_block_t *b, int blocks, float (*x)(int), float *wl, float *wr, int *t) {
    float l[48], r[48];
    for (int k = 0; k < blocks; k++) {
        for (int i = 0; i < 48; i++) l[i] = r[i] = x ? x(*t + i) : 0.0f;
        float d[48];
        memcpy(d, l, sizeof(d));
        fx_process_reverb_trails(0, l, r, still(b), 1);
        for (int i = 0; i < 48; i++) {
            if (wl) wl[k * 48 + i] = l[i] - d[i];
            if (wr) wr[k * 48 + i] = r[i] - d[i];
        }
        *t += 48;
    }
}

static float impulse(int i) { return (i < 48) ? 0.5f : 0.0f; }
static float noise_burst(int i) { return (i < 9600) ? 0.3f * ((float)(rand() % 2001) / 1000.0f - 1.0f) : 0.0f; }

static float rms(const float *w, int from, int to) {
    double e = 0.0;
    for (int i = from; i < to; i++) e += (double)w[i] * w[i];
    return (float)sqrt(e / (double)(to - from));
}

/* Time (s) for the wet level, in 50 ms windows, to fall 30 dB below its loudest window. */
static float t30(const float *w, int n) {
    const int W = 2400;
    float peak = 0.0f;
    int ipk = 0;
    for (int o = 0; o + W <= n; o += W) {
        float v = rms(w, o, o + W);
        if (v > peak) { peak = v; ipk = o; }
    }
    for (int o = ipk; o + W <= n; o += W) {
        if (rms(w, o, o + W) < peak * 0.0316f) return (float)(o - ipk) / 48000.0f;
    }
    return (float)n / 48000.0f;
}

static void test_both_ring_in_stereo_and_cloud_is_longer(void) {
    printf("Studio Plate and Cloud ring out in stereo; Cloud rings far longer\n");
    const int blocks = 1000 * 12, n = blocks * 48; /* 12 s */
    float *wl = calloc((size_t)n, sizeof(float)), *wr = calloc((size_t)n, sizeof(float));
    float tp, tc;
    int t = 0;

    setup();
    fx_block_t b = rev(5u, 64u, 40u, 127u, 127u);
    run(&b, blocks, impulse, wl, wr, &t);
    tp = t30(wl, n);
    double cross = 0.0, el = 0.0, er = 0.0;
    for (int i = 0; i < 48000; i++) { cross += (double)wl[i] * wr[i]; el += (double)wl[i] * wl[i]; er += (double)wr[i] * wr[i]; }
    float corr = (float)(cross / sqrt(el * er + 1e-20));
    printf("  Studio Plate: 30 dB down after %.2f s, L/R correlation %.2f\n", tp, corr);
    CHECK(el > 1e-6 && er > 1e-6);
    CHECK(fabsf(corr) < 0.5f);      /* two different sides, not one copied */
    CHECK(tp > 0.4f && tp < 4.0f);

    setup();
    t = 0;
    b = rev(6u, 64u, 40u, 127u, 127u);
    run(&b, blocks, impulse, wl, wr, &t);
    tc = t30(wl, n);
    printf("  Cloud: 30 dB down after %.2f s\n", tc);
    CHECK(tc > 2.0f * tp);
    free(wl); free(wr);
}

static void test_cloud_at_full_decay_stays_bounded(void) {
    printf("Cloud at full Decay with no damping holds a long wash and never runs away\n");
    setup();
    const int blocks = 1000 * 30, n = blocks * 48; /* 30 s */
    float *wl = calloc((size_t)n, sizeof(float));
    int t = 0;
    fx_block_t b = rev(6u, 127u, 0u, 127u, 127u);
    run(&b, blocks, noise_burst, wl, NULL, &t);
    float pk = 0.0f;
    for (int i = 0; i < n; i++) if (fabsf(wl[i]) > pk) pk = fabsf(wl[i]);
    float early = rms(wl, 48000, 96000), late = rms(wl, n - 48000, n);
    printf("  peak %.3f, level at 1-2 s %.4f, at 29-30 s %.4f\n", pk, early, late);
    CHECK(pk < 3.0f);                 /* a 0.3 burst: loud wash, no runaway */
    CHECK(late < early);              /* still decaying */
    CHECK(late > early * 0.01f);      /* but a long wash: under 40 dB down after half a minute */
    free(wl);
}

static void test_level_matches_the_classic_plate(void) {
    printf("a noise burst comes out within a few dB of the classic Plate\n");
    const int blocks = 3000, n = blocks * 48;
    float *w = calloc((size_t)n, sizeof(float));
    float lv[3];
    const uint8_t models[3] = { 1u, 5u, 6u };
    for (int m = 0; m < 3; m++) {
        setup();
        srand(7);
        int t = 0;
        fx_block_t b = rev(models[m], 64u, 40u, 127u, 127u);
        run(&b, blocks, noise_burst, w, NULL, &t);
        lv[m] = rms(w, 4800, 14400);
    }
    float dp = 20.0f * log10f(lv[1] / lv[0]), dc = 20.0f * log10f(lv[2] / lv[0]);
    printf("  vs classic Plate: Studio Plate %+.1f dB, Cloud %+.1f dB\n", dp, dc);
    CHECK(fabsf(dp) < 4.0f);
    CHECK(fabsf(dc) < 6.0f);
    free(w);
}

static void test_changing_type_never_plays_the_other_layout(void) {
    printf("Hall -> Studio Plate -> Hall: each starts clean, no burst from the other's memory\n");
    setup();
    const int blocks = 2000, n = blocks * 48;
    float *w = calloc((size_t)n, sizeof(float));
    int t = 0;
    fx_block_t hall = rev(0u, 120u, 20u, 127u, 127u), plate = rev(5u, 120u, 20u, 127u, 127u);
    run(&hall, blocks, noise_burst, w, NULL, &t);      /* Hall's tank full of tail */
    run(&plate, 200, NULL, w, NULL, &t);               /* no input: should be silent */
    printf("  after the switch to Studio Plate: %.2e\n", rms(w, 0, 200 * 48));
    CHECK(rms(w, 0, 200 * 48) < 1e-6f);
    run(&plate, blocks, noise_burst, w, NULL, &t);     /* now the plate's tank is full */
    t = 0;
    run(&hall, 200, NULL, w, NULL, &t);
    CHECK(rms(w, 0, 200 * 48) < 1e-6f);
    CHECK(g_rev[0].pl.mode == 0u);
    free(w);
}

static void test_without_the_itcm_part_the_classic_types_play(void) {
    printf("without the cold blob's ITCM part: Studio Plate plays Plate, Cloud Hall, Shimmer Plate Ambient Shimmer\n");
    const int blocks = 400, n = blocks * 48;
    float *a = calloc((size_t)n, sizeof(float)), *c = calloc((size_t)n, sizeof(float));
    const uint8_t pairs[3][2] = { { 5u, 1u }, { 6u, 0u }, { 7u, 4u } };
    g_ext_itcm = 0;
    for (int k = 0; k < 3; k++) {
        int t = 0;
        setup(); srand(3);
        fx_block_t b = rev(pairs[k][0], 80u, 40u, 100u, 100u);
        run(&b, blocks, noise_burst, a, NULL, &t);
        t = 0;
        setup(); srand(3);
        b = rev(pairs[k][1], 80u, 40u, 100u, 100u);
        run(&b, blocks, noise_burst, c, NULL, &t);
        CHECK(memcmp(a, c, (size_t)n * sizeof(float)) == 0);
    }
    g_ext_itcm = 1;
    free(a); free(c);
}

static float sine440(int i) {
    float t = (float)i / 48000.0f;
    return (t < 1.5f) ? (0.40f * expf(-1.2f * t) * sinf(2.0f * 3.14159265f * 440.0f * t)) : 0.0f;
}

/* Regression test for v1.3.57: storing the 12-line high-feedback tank in 32-bit float instead of
 * fp16 eliminates the +21 dB signal-dependent 6-12 kHz quantization hiss on Cloud tails. */
static void test_cloud_has_low_quantization_hiss(void) {
    printf("Cloud on a pure 440 Hz sine has negligible high-frequency quantization hiss\n");
    setup();
    const int blocks = 2500, n = blocks * 48; /* 2.5 s */
    float *wl = calloc((size_t)n, sizeof(float));
    int t = 0;
    fx_block_t b = rev(6u, 108u, 25u, 127u, 127u);
    run(&b, blocks, sine440, wl, NULL, &t);
    /* Measure tail [1.5..2.5s] at full 48 kHz: 4th finite difference / 16 isolates > 6 kHz hiss
     * and any ultrasonic aliasing / mirror image (24 kHz linear upsampling was -61.5 dB!). */
    double sig_sq = 0.0, hf_sq = 0.0;
    int a = 72000, end = n;
    for (int i = a + 4; i < end; i++) {
        double x = wl[i];
        sig_sq += x * x;
        double d4 = (wl[i] - 4.0 * wl[i - 1] + 6.0 * wl[i - 2] - 4.0 * wl[i - 3] + wl[i - 4]) * (1.0 / 16.0);
        hf_sq += d4 * d4;
    }
    int cnt = end - (a + 4);
    float rel_db = (float)(10.0 * log10((hf_sq / cnt + 1e-24) / (sig_sq / cnt + 1e-24)));
    printf("  48 kHz HF hiss/aliasing (d4/16) relative to 440 Hz tail: %.1f dB (24 kHz fp16 was -61.5 dB)\n", rel_db);
    CHECK(rel_db < -95.0f);
    free(wl);
}

/* Energy near f Hz (the strongest of f -1 %, f, f +1 %) over w[from..to), by Goertzel. */
static double tone_energy(const float *w, int from, int to, float f) {
    double best = 0.0;
    for (int k = -1; k <= 1; k++) {
        double c = 2.0 * cos(2.0 * 3.14159265358979 * (double)f * (1.0 + 0.01 * k) / 48000.0);
        double s1 = 0.0, s2 = 0.0;
        for (int i = from; i < to; i++) {
            double s0 = w[i] + c * s1 - s2;
            s2 = s1;
            s1 = s0;
        }
        double e = s1 * s1 + s2 * s2 - c * s1 * s2;
        if (e > best) best = e;
    }
    return best;
}

static float sine220(int i) {
    float t = (float)i / 48000.0f;
    return (t < 0.5f) ? (0.40f * sinf(2.0f * 3.14159265f * 220.0f * t)) : 0.0f;
}

/* The tail at 1.0..2.5 s of a 220 Hz note into Shimmer Plate: energy at `f` over energy at 220 Hz. */
static double shimmer_ratio(uint8_t interval, uint8_t shimmer, float f) {
    const int blocks = 2500, n = blocks * 48;
    float *w = calloc((size_t)n, sizeof(float));
    int t = 0;
    setup();
    fx_set_rev_ext((uint8_t)(REV_EXT_MAGIC | interval));
    fx_block_t b = rev(7u, 110u, 30u, 127u, shimmer);
    run(&b, blocks, sine220, w, NULL, &t);
    double r = tone_energy(w, 48000, n, f) / (tone_energy(w, 48000, n, 220.0f) + 1e-30);
    free(w);
    return r;
}

static void test_shimmer_climbs_by_its_interval(void) {
    printf("Shimmer Plate: a 220 Hz note's tail gains the preset's interval, and only with Shimmer up\n");
    const struct { uint8_t iv; float f; const char *name; } cases[] = {
        { REV_SHIM_OCT, 440.0f, "+1 octave (440 Hz)" },
        { REV_SHIM_FIFTH, 329.6f, "+5th (330 Hz)" },
        { REV_SHIM_OCT_FIFTH, 440.0f, "+1 oct & +5th: the octave (440 Hz)" },
        { REV_SHIM_OCT_FIFTH, 329.6f, "+1 oct & +5th: the fifth (330 Hz)" },
        { REV_SHIM_OCT_DOWN, 110.0f, "-1 octave (110 Hz)" },
    };
    for (unsigned k = 0; k < sizeof(cases) / sizeof(cases[0]); k++) {
        double on = shimmer_ratio(cases[k].iv, 127u, cases[k].f), off = shimmer_ratio(cases[k].iv, 0u, cases[k].f);
        double gain_db = 10.0 * log10((on + 1e-30) / (off + 1e-30));
        printf("  %-38s vs 220 Hz: Shimmer 0 %6.1f dB, Shimmer max %6.1f dB (+%.0f dB)\n", cases[k].name,
               10.0 * log10(off + 1e-30), 10.0 * log10(on + 1e-30), gain_db);
        CHECK(gain_db > 20.0);          /* the shifted pitch is really there */
        CHECK(10.0 * log10(on) > -20.0); /* and loud enough to hear: within 20 dB of the note */
    }
    /* The other interval's pitch does not appear: +1 octave alone adds no fifth. */
    double fifth_in_oct = shimmer_ratio(REV_SHIM_OCT, 127u, 329.6f);
    double fifth_in_fifth = shimmer_ratio(REV_SHIM_FIFTH, 127u, 329.6f);
    printf("  fifth (330 Hz) in +1 octave %.1f dB, in +5th %.1f dB\n", 10.0 * log10(fifth_in_oct + 1e-30), 10.0 * log10(fifth_in_fifth + 1e-30));
    CHECK(fifth_in_fifth > 30.0 * fifth_in_oct);
}

static void test_shimmer_rings_as_long_as_cloud(void) {
    printf("Shimmer Plate rings about as long as Cloud at the same Decay (the shimmer doesn't cut it short)\n");
    const int blocks = 1000 * 14, n = blocks * 48;
    float *w = calloc((size_t)n, sizeof(float));
    float tc, ts;
    int t = 0;
    setup(); srand(5);
    fx_block_t b = rev(6u, 100u, 40u, 127u, 127u);
    run(&b, blocks, noise_burst, w, NULL, &t);
    tc = t30(w, n);
    setup(); srand(5); t = 0;
    fx_set_rev_ext(REV_EXT_DEFAULT);
    b = rev(7u, 100u, 40u, 127u, 127u);
    run(&b, blocks, noise_burst, w, NULL, &t);
    ts = t30(w, n);
    printf("  30 dB down after: Cloud %.2f s, Shimmer Plate (full Shimmer) %.2f s\n", tc, ts);
    CHECK(ts > 0.7f * tc);
    free(w);
}

static void test_shimmer_at_full_decay_stays_bounded(void) {
    printf("Shimmer Plate at full Decay, no damping and full Shimmer never runs away, any interval\n");
    const int blocks = 1000 * 40, n = blocks * 48; /* 40 s */
    float *wl = calloc((size_t)n, sizeof(float)), *wr = calloc((size_t)n, sizeof(float));
    for (uint8_t iv = 0; iv < 4u; iv++) {
        setup();
        srand(11);
        int t = 0;
        fx_set_rev_ext((uint8_t)(REV_EXT_MAGIC | iv));
        fx_block_t b = rev(7u, 127u, 0u, 127u, 127u);
        run(&b, blocks, noise_burst, wl, wr, &t);
        float pk = 0.0f;
        int finite = 1;
        for (int i = 0; i < n; i++) {
            if (!isfinite(wl[i]) || !isfinite(wr[i])) finite = 0;
            if (fabsf(wl[i]) > pk) pk = fabsf(wl[i]);
            if (fabsf(wr[i]) > pk) pk = fabsf(wr[i]);
        }
        float early = rms(wl, 48000, 96000), mid = rms(wl, n / 2 - 48000, n / 2), late = rms(wl, n - 48000, n);
        printf("  interval %u: peak %.3f, level at 1-2 s %.4f, at 19-20 s %.4f, at 39-40 s %.5f\n", iv, pk, early, mid, late);
        CHECK(finite);
        CHECK(pk < 3.0f);
        CHECK(late < mid && mid < early * 2.0f); /* a long wash that settles and decays, never builds up */
    }
    free(wl); free(wr);
}

static void test_shimmer_level_matches_the_classic_plate(void) {
    printf("Shimmer Plate (half Shimmer) comes out within a few dB of the classic Plate\n");
    const int blocks = 3000, n = blocks * 48;
    float *w = calloc((size_t)n, sizeof(float));
    float lv[2];
    const uint8_t models[2] = { 1u, 7u };
    for (int m = 0; m < 2; m++) {
        setup();
        srand(7);
        int t = 0;
        fx_set_rev_ext(REV_EXT_DEFAULT);
        fx_block_t b = rev(models[m], 64u, 40u, 127u, 64u);
        run(&b, blocks, noise_burst, w, NULL, &t);
        lv[m] = rms(w, 4800, 14400);
    }
    float d = 20.0f * log10f(lv[1] / lv[0]);
    printf("  vs classic Plate: Shimmer Plate %+.1f dB\n", d);
    CHECK(fabsf(d) < 6.0f);
    free(w);
}

static void test_reverb_extras_read_older_flash_as_the_default(void) {
    printf("reverb extras: a byte from older flash (0xFF, 0x00) reads as +1 octave\n");
    CHECK(rev_ext_valid(0xFFu) == REV_EXT_DEFAULT);
    CHECK(rev_ext_valid(0x00u) == REV_EXT_DEFAULT);
    CHECK(rev_ext_valid(0xD3u) == REV_EXT_DEFAULT);
    CHECK(rev_ext_valid(REV_EXT_MAGIC | REV_SHIM_OCT_DOWN) == (REV_EXT_MAGIC | REV_SHIM_OCT_DOWN));
}

int main(void) {
    test_shimmer_climbs_by_its_interval();
    test_shimmer_rings_as_long_as_cloud();
    test_shimmer_at_full_decay_stays_bounded();
    test_shimmer_level_matches_the_classic_plate();
    test_reverb_extras_read_older_flash_as_the_default();
    test_both_ring_in_stereo_and_cloud_is_longer();
    test_cloud_at_full_decay_stays_bounded();
    test_level_matches_the_classic_plate();
    test_changing_type_never_plays_the_other_layout();
    test_without_the_itcm_part_the_classic_types_play();
    test_cloud_has_low_quantization_hiss();
    printf(g_failed ? "test_plate_reverb: FAILED\n" : "test_plate_reverb: all passed\n");
    return g_failed;
}
