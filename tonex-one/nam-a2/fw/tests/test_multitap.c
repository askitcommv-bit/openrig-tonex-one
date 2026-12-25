/* Host unit tests for the 4-Tap delay's own per-tap settings (v1.3.46) in fw/fx.c:
 *   sh fw/tests/run_host_tests.sh
 * A preset without settings must sound exactly as before; the editable copy of the original
 * taps must sound the same; Free / Sync times, pans and levels must land where they say; and
 * no feedback setting may let the loop run away. fx.c is included directly so its static state
 * can be set up; only the SDRAM delay path runs. */
#include <math.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

#define FX_MTAP_PREFETCH 1 /* also tests the per-block window path (on for the TONEX Pedal) */
#include "../fx.c"
#include "../fx_plate.c" /* fx.c's ITCM section reaches the Studio Plate / Cloud tank */
#include "../fx_spring.c"
#include "../fx_twin.c"
#include "still.h"

int g_ext_itcm = 0;     /* cold.h: the cold blob's ITCM part (no Studio Plate / Cloud here) */

/* ---- stubs ----------------------------------------------------------------------------- */
int sdram_ok(void) { return 1; }
int cold_code_ready(void) { return 1; }
void *sdram_alloc(size_t n) { return calloc(1, n); }

/* ---- helpers --------------------------------------------------------------------------- */
static int g_failed;
#define CHECK(cond) do { if (!(cond)) { printf("  FAIL %s:%d  %s\n", __FILE__, __LINE__, #cond); g_failed = 1; } } while (0)

#define SR      48000
#define BLK     48
#define MODEL_4TAP ((uint8_t)((FXCAT_DELAY << 3) | 6u))

static void setup(void) {
    for (int k = 0; k < FX_TIME_INSTANCES; k++) {
        free(g_dly_sdram_l[k]);
        free(g_dly_sdram_r[k]);
        g_dly_sdram_l[k] = calloc(DELAY_SDRAM_SAMPLES, sizeof(fxs_t));
        g_dly_sdram_r[k] = calloc(DELAY_SDRAM_SAMPLES, sizeof(fxs_t));
        memset(&g_dly[k], 0, sizeof(g_dly[k]));
        memset(&g_mtap[k], 0, sizeof(g_mtap[k]));
    }
    g_dly_sdram_ok = 1u;
    dly_layout_reset();
    g_dly[0].in_slew = 1.0f; /* on for a while: the input ramp of switching on is over */
}

static fx_block_t block(uint8_t time, uint8_t fb, uint8_t mix, uint8_t depth) {
    fx_block_t b = { 1u, MODEL_4TAP, { time, fb, mix, depth } };
    return b;
}

/* Sizes the line like dsp.c does each block, then runs `n` samples (impulse at 0 if `imp`),
 * keeping only the wet part (input subtracted) in out_l / out_r. */
static void run(const fx_block_t *b, const mtap_unit_t *u, int n, int imp, float *out_l, float *out_r) {
    for (int i = 0; i < n; i += BLK) {
        fx_set_mtap(0, u);
        fx_set_delay_needs(fx_delay_need(b, 0), 0u);
        float l[BLK], r[BLK];
        for (int j = 0; j < BLK; j++) l[j] = r[j] = (imp && i + j == 0) ? 0.5f : 0.0f;
        float il[BLK], ir[BLK];
        memcpy(il, l, sizeof l); memcpy(ir, r, sizeof r);
        fx_process_delay(0, l, r, still(b));
        for (int j = 0; j < BLK && i + j < n; j++) {
            if (out_l) out_l[i + j] = l[j] - il[j];
            if (out_r) out_r[i + j] = r[j] - ir[j];
        }
    }
}

static float peak(const float *x, int from, int to) {
    float p = 0.0f;
    for (int i = from; i < to; i++) if (fabsf(x[i]) > p) p = fabsf(x[i]);
    return p;
}

static int argmax(const float *x, int from, int to) {
    int k = from;
    for (int i = from; i < to; i++) if (fabsf(x[i]) > fabsf(x[k])) k = i;
    return k;
}

/* One tap only, the others silent */
static void one_tap(mtap_unit_t *u, int free_ms_mode, uint32_t time, uint8_t pan, uint8_t lvl, uint8_t fb) {
    memset(u, 0, sizeof *u);
    u->block = FX_DELAY;
    u->flags = free_ms_mode ? MTAP_FLAG_FREE : 0u;
    u->tap[0].time_hi = (uint8_t)((time >> 7) & 0x7Fu);
    u->tap[0].time_lo = (uint8_t)(time & 0x7Fu);
    u->tap[0].pan_cc = pan;
    u->tap[0].lvl_cc = lvl;
    u->tap[0].fb_cc = fb;
}

/* ---- tests ----------------------------------------------------------------------------- */
static void test_no_settings_is_the_original(void) {
    printf("a preset without per-tap settings plays the original fixed taps\n");
    setup();
    CHECK(fx_delay_need(&(fx_block_t){ 1u, MODEL_4TAP, { 40, 0, 127, 0 } }, 0) ==
          (uint32_t)(dly_time_ms(&(fx_block_t){ 1u, MODEL_4TAP, { 40, 0, 127, 0 } }) * 48.0f) + DLY_MARGIN);
    mtap_cfg_t c;
    mtap_cfg_default(&c);
    CHECK(c.magic == MTAP_MAGIC);
    CHECK(mtap_find(&c, FX_DELAY) == NULL);
    fx_set_mtap(0, NULL);
    CHECK(g_mtap[0].custom == 0u);
}

static void test_editable_defaults_sound_the_same(void) {
    printf("the original taps as editable settings sound like the original\n");
    const int n = SR; /* 1 s */
    fx_block_t b = block(40, 60, 127, 0); /* ~350 ms, some feedback, no swirl */
    float *al = calloc(n, sizeof(float)), *ar = calloc(n, sizeof(float));
    float *bl = calloc(n, sizeof(float)), *br = calloc(n, sizeof(float));
    setup();
    run(&b, NULL, n, 1, al, ar);
    mtap_unit_t u;
    mtap_unit_default(&u, FX_DELAY);
    CHECK(mtap_unit_valid(&u));
    setup();
    run(&b, &u, n, 1, bl, br);
    float ref = peak(al, 0, n), err = 0.0f;
    for (int i = 0; i < n; i++) {
        float e = fmaxf(fabsf(al[i] - bl[i]), fabsf(ar[i] - br[i]));
        if (e > err) err = e;
    }
    printf("  original peak %.4f, largest difference %.5f (%.1f dB down)\n", ref, err, 20.0f * log10f(err / ref + 1e-12f));
    CHECK(ref > 0.05f);
    CHECK(err < ref * 0.02f); /* 7-bit pan / level steps: within -34 dB */
    free(al); free(ar); free(bl); free(br);
}

static void test_free_time_lands_in_ms(void) {
    printf("Free: a tap set to 300 ms echoes 300 ms later, whatever Time says\n");
    const int n = SR / 2;
    float *l = calloc(n, sizeof(float));
    fx_block_t b = block(100, 0, 127, 0); /* Time far longer than the tap */
    mtap_unit_t u;
    one_tap(&u, 1, (uint32_t)(300.0f * 16383.0f / MTAP_FREE_MS_MAX + 0.5f), 0, 127, 0);
    setup();
    run(&b, &u, n, 1, l, NULL);
    int at = argmax(l, 0, n);
    printf("  echo at %.2f ms\n", at * 1000.0f / SR);
    CHECK(abs(at - 300 * 48) <= 4);
    CHECK(fx_delay_need(&b, 0) < (uint32_t)(dly_time_ms(&b) * 48.0f)); /* the line is sized for 300 ms */
    free(l);
}

static void test_sync_share_counts_from_full_time(void) {
    printf("Sync: a tap at half of Time echoes at half of Time even when it is the longest tap\n");
    const int n = SR;
    float *l = calloc(n, sizeof(float));
    fx_block_t b = block(60, 0, 127, 0);
    mtap_unit_t u;
    one_tap(&u, 0, MTAP_SYNC_ONE / 2u, 0, 127, 0);
    setup();
    run(&b, &u, n, 1, l, NULL);
    int at = argmax(l, 0, n);
    float want = dly_time_ms(&b) * 48.0f * 0.5f;
    printf("  Time %.1f ms, echo at %.2f ms\n", dly_time_ms(&b), at * 1000.0f / SR);
    CHECK(fabsf((float)at - want) <= 4.0f);
    free(l);
}

static void test_pan_and_level(void) {
    printf("pan hard left stays left; level 0 is silent\n");
    const int n = SR / 4;
    float *l = calloc(n, sizeof(float)), *r = calloc(n, sizeof(float));
    fx_block_t b = block(20, 0, 127, 0);
    mtap_unit_t u;
    one_tap(&u, 1, 2000u, 0, 127, 0);
    setup();
    run(&b, &u, n, 1, l, r);
    CHECK(peak(l, 0, n) > 0.03f); /* a Free time can fall between samples: the echo splits over two */
    CHECK(peak(r, 0, n) < 1e-6f);
    one_tap(&u, 1, 2000u, 64, 0, 0);
    setup();
    run(&b, &u, n, 1, l, r);
    CHECK(peak(l, 0, n) < 1e-6f && peak(r, 0, n) < 1e-6f);
    free(l); free(r);
}

static void test_feedback_never_runs_away(void) {
    printf("every tap loud, full feedback share, Feedback at max: the repeats still die away\n");
    const int n = SR * 20;
    float *l = calloc(n, sizeof(float)), *r = calloc(n, sizeof(float));
    fx_block_t b = block(10, 127, 127, 127); /* short time = many trips round the loop */
    mtap_unit_t u;
    memset(&u, 0, sizeof u);
    u.block = FX_DELAY;
    for (int t = 0; t < (int)MTAP_TAPS; t++) {
        uint32_t v = (uint32_t)((t + 1) * (MTAP_SYNC_ONE / 4));
        u.tap[t].time_hi = (uint8_t)(v >> 7); u.tap[t].time_lo = (uint8_t)(v & 0x7F);
        u.tap[t].pan_cc = (uint8_t)(t & 1 ? 127 : 0); u.tap[t].lvl_cc = 127; u.tap[t].fb_cc = 127;
    }
    setup();
    run(&b, &u, n, 1, l, r);
    float early = fmaxf(peak(l, 0, SR), peak(r, 0, SR));
    float late = fmaxf(peak(l, n - SR, n), peak(r, n - SR, n));
    printf("  first second %.4f, last second %.6f\n", early, late);
    CHECK(early > 0.05f);
    CHECK(late < early * 0.05f);
    /* uneven shares (the separate feedback path) must be just as safe */
    u.tap[1].fb_cc = 30; u.tap[3].fb_cc = 90;
    setup();
    run(&b, &u, n, 1, l, r);
    late = fmaxf(peak(l, n - SR, n), peak(r, n - SR, n));
    printf("  uneven shares, last second %.6f\n", late);
    CHECK(g_mtap[0].uniform_fb == 0u);
    CHECK(late < early * 0.05f);
    free(l); free(r);
}

static void test_settings_reach_the_runtime_only_when_changed(void) {
    printf("unchanged settings are not worked out again; a change is picked up at once\n");
    setup();
    mtap_unit_t u;
    mtap_unit_default(&u, FX_DELAY);
    fx_set_mtap(0, &u);
    g_mtap[0].fb_max = -1.0f; /* marker: survives while the settings stay the same */
    fx_set_mtap(0, &u);
    CHECK(g_mtap[0].fb_max == -1.0f);
    u.tap[2].lvl_cc = 10;
    fx_set_mtap(0, &u);
    CHECK(g_mtap[0].fb_max > 0.0f);
    CHECK(fabsf(g_mtap[0].gl[2] + g_mtap[0].gr[2] - 10.0f * MTAP_LEVEL_MAX / 127.0f) < 1e-6f);
}

static void test_delay_ducking_ducks_while_playing_and_blooms_in_pauses(void) {
    printf("Delay Ducking attenuates wet while playing and blooms in pauses without killing feedback\n");
    const int n = SR * 2;
    float *wl_off = calloc(n, sizeof(float)), *wl_on = calloc(n, sizeof(float));
    fx_block_t b = { 1u, (uint8_t)((FXCAT_DELAY << 3) | 2u), { 28u, 76u, 127u, 127u } }; /* Crisp Digital ~180 ms */
    for (int pass = 0; pass < 2; pass++) {
        setup();
        fx_tone_cfg_t t;
        fx_tone_default(&t);
        t.dly_duck_cc = pass ? 127u : 0u;
        fx_set_tone_cfg(&t);
        fx_set_delay_needs(fx_delay_need(&b, 0), 0u);
        float *dst = pass ? wl_on : wl_off;
        for (int i = 0; i < n; i += BLK) {
            float l[BLK], r[BLK], dry[BLK];
            for (int j = 0; j < BLK; j++) {
                int s = i + j;
                /* Play steady chord for first 0.7 s, then stop so repeats bloom */
                float x = (s < (int)(0.7f * SR)) ? 0.35f * sinf(6.2831853f * 330.0f * (float)s / SR) : 0.0f;
                l[j] = r[j] = dry[j] = x;
            }
            fx_process_delay(0, l, r, still(&b));
            for (int j = 0; j < BLK && i + j < n; j++) dst[i + j] = l[j] - dry[j];
        }
    }
    /* Measure RMS during active playing (0.35..0.65 s) vs pause bloom (0.95..1.25 s) */
    double play_off = 0.0, play_on = 0.0, tail_off = 0.0, tail_on = 0.0;
    for (int i = (int)(0.35f * SR); i < (int)(0.65f * SR); i++) {
        play_off += wl_off[i] * wl_off[i];
        play_on  += wl_on[i]  * wl_on[i];
    }
    for (int i = (int)(0.95f * SR); i < (int)(1.25f * SR); i++) {
        tail_off += wl_off[i] * wl_off[i];
        tail_on  += wl_on[i]  * wl_on[i];
    }
    double duck_db = 10.0 * log10((play_on + 1e-12) / (play_off + 1e-12));
    double bloom_db = 10.0 * log10((tail_on + 1e-12) / (tail_off + 1e-12));
    printf("  while playing: %+.1f dB | during pause bloom: %+.1f dB\n", duck_db, bloom_db);
    CHECK(duck_db < -12.0);
    CHECK(bloom_db > -3.5);
    fx_tone_cfg_t t;
    fx_tone_default(&t);
    fx_set_tone_cfg(&t);
    free(wl_off); free(wl_on);
}

/* The per-block window prefetch (g_mt_prefetch) must give exactly the per-sample reads' output:
 * noise through original, custom, Free, modulated, split-feedback and very short taps, long enough
 * for the line to wrap many times. */
static uint32_t g_rng = 12345u;
static float noise(void) { g_rng = g_rng * 1664525u + 1013904223u; return ((float)(g_rng >> 8) / 16777216.0f - 0.5f) * 0.6f; }

static void run_noise(int pf, const fx_block_t *b, const mtap_unit_t *u, int n, float *out_l, float *out_r) {
    setup();
    g_mt_prefetch = pf;
    g_rng = 777u;
    for (int i = 0; i < n; i += BLK) {
        fx_set_mtap(0, u);
        fx_set_delay_needs(fx_delay_need(b, 0), 0u);
        float l[BLK], r[BLK];
        for (int j = 0; j < BLK; j++) { l[j] = noise(); r[j] = noise(); }
        fx_process_delay(0, l, r, still(b));
        memcpy(out_l + i, l, sizeof l);
        memcpy(out_r + i, r, sizeof r);
    }
    g_mt_prefetch = 1;
}

static void test_prefetch_sounds_the_same(void) {
    printf("4-Tap: reading each tap's window once per block sounds exactly like reading per sample\n");
    enum { N = 48 * 2400 };              /* 2.4 s */
    static float al[N], ar[N], bl[N], br[N];
    struct { uint8_t time, fb, depth; int unit, free_mode, split; uint32_t t0; } cases[] = {
        { 64, 64, 64, 0, 0, 0, 0 },      /* original taps, modulated */
        { 64, 100, 0, 0, 0, 0, 0 },      /* original taps, no modulation */
        { 0, 64, 127, 0, 0, 0, 0 },      /* shortest Time (20 ms: the first tap at 5 ms), deepest modulation */
        { 127, 120, 127, 0, 0, 0, 0 },   /* longest Time, deepest modulation */
        { 50, 90, 40, 1, 0, 1, 0 },      /* own taps (Sync), different feedback shares */
        { 50, 90, 40, 1, 1, 0, 0 },      /* Free times */
        { 50, 90, 90, 1, 1, 1, 0u },     /* Free, split feedback */
        { 50, 90, 90, 1, 1, 0, 3u },     /* Free, first tap 3/16383 of 2 s (18 samples): per-sample */
    };
    for (unsigned c = 0; c < sizeof cases / sizeof cases[0]; c++) {
        fx_block_t b = block(cases[c].time, cases[c].fb, 127, cases[c].depth);
        mtap_unit_t u, *up = NULL;
        if (cases[c].unit) {
            mtap_unit_default(&u, FX_DELAY);
            if (cases[c].free_mode) {
                u.flags = MTAP_FLAG_FREE;
                uint32_t ms[4] = { 90u, 210u, 333u, 480u };
                for (int t = 0; t < 4; t++) {
                    uint32_t v = (uint32_t)((float)ms[t] * 16383.0f / MTAP_FREE_MS_MAX + 0.5f);
                    if (t == 0 && cases[c].t0) v = cases[c].t0;  /* raw 14-bit time */
                    u.tap[t].time_hi = (uint8_t)(v >> 7); u.tap[t].time_lo = (uint8_t)(v & 0x7Fu);
                }
            }
            if (cases[c].split) { u.tap[1].fb_cc = 40u; u.tap[3].fb_cc = 0u; }
            u.tap[2].pan_cc = 0u;
            up = &u;
        }
        run_noise(0, &b, up, N, al, ar);
        run_noise(1, &b, up, N, bl, br);
        int same = memcmp(al, bl, sizeof al) == 0 && memcmp(ar, br, sizeof ar) == 0;
        if (!same) {
            int k = 0;
            while (k < N && al[k] == bl[k] && ar[k] == br[k]) k++;
            printf("  case %u differs from sample %d (%g / %g)\n", c, k, (double)al[k], (double)bl[k]);
        }
        CHECK(same);
    }
}

int main(void) {
    test_no_settings_is_the_original();
    test_editable_defaults_sound_the_same();
    test_free_time_lands_in_ms();
    test_sync_share_counts_from_full_time();
    test_pan_and_level();
    test_feedback_never_runs_away();
    test_settings_reach_the_runtime_only_when_changed();
    test_delay_ducking_ducks_while_playing_and_blooms_in_pauses();
    test_prefetch_sounds_the_same();
    printf(g_failed ? "test_multitap: FAILED\n" : "test_multitap: all passed\n");
    return g_failed;
}
