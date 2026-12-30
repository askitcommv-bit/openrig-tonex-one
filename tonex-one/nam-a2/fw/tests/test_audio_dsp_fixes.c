/* Host regression tests for PR 1 audio DSP fixes:
 *   1. Pade [3/2] fast_tanh and v16_tanh smooth clamp at +-2.98 (exact +-1, strictly in [-1, 1]).
 *   2. Tape (mode 0) and BBD Analog (mode 3) delay LPF-state unity gain & dark-tone stability.
 *   3. Reverb 10 s trails 200 ms smoothstep fadeout + post-cap tank clear (Freeverb + Cloud,
 *      with Wet Cuts active, mid-fade recovery, post-cap silence, and audio mode change reset)
 *      at DSP_BLOCK_SIZE = 48 & 12.
 *
 * Built & run via: sh fw/tests/run_host_tests.sh */
#include <math.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

#ifndef DSP_BLOCK_SIZE
#define DSP_BLOCK_SIZE 48
#endif

#include "../fx.h"
volatile uint32_t g_beat_phase = 0u;
volatile uint32_t g_beat_inc = 0u;
volatile uint8_t  g_beat_held = 0u;
uint8_t           g_fx_beat_cycles[FX_ASSIGNABLE_SLOTS];

#include "../fx.c"
#include "../fx_plate.c"
#include "../fx_spring.c"
#include "../fx_twin.c"
#include "../fx_v16.c"
#include "still.h"

int g_ext_itcm = 1;
static uint8_t g_mock_sdram[2u * 1024u * 1024u];
static size_t  g_mock_off = 0u;
int sdram_ok(void) { return 1; }
int cold_code_ready(void) { return 1; }
void *sdram_alloc(size_t bytes) {
    size_t p = (g_mock_off + 31u) & ~31u;
    if (p + bytes > sizeof(g_mock_sdram)) return NULL;
    g_mock_off = p + bytes;
    return &g_mock_sdram[p];
}
void comp_reset(comp_state_t *st) { memset(st, 0, sizeof *st); }
void acoustic_reset_slot(int s) { (void)s; }
void acoustic_set_ext_p(int s, uint8_t d, uint8_t a) { (void)s; (void)d; (void)a; }
void feedback_reset_slot(int s) { (void)s; }
void dyneq_reset_slot(int s) { (void)s; }

static int g_failed = 0;
#define CHECK(cond, ...) do { \
    if (!(cond)) { g_failed++; printf("  FAIL %s:%d: ", __FILE__, __LINE__); printf(__VA_ARGS__); printf("\n"); } \
} while (0)

static fxs_t g_test_dly_l[8192], g_test_dly_r[8192];
static float g_test_plate_mem[PLATE_SLOW_SAMPLES];

static void setup_dly(void) {
    fx_tone_cfg_t t;
    fx_tone_default(&t);
    fx_set_tone_cfg(&t);
    memset(g_dly, 0, sizeof(g_dly));
    memset(g_test_dly_l, 0, sizeof(g_test_dly_l));
    memset(g_test_dly_r, 0, sizeof(g_test_dly_r));
    g_dly[0].buf_l = g_test_dly_l;
    g_dly[0].buf_r = g_test_dly_r;
    g_dly[0].anchor = 0u;
    g_dly[0].dir = 1;
    g_dly[0].max_len = 8192u;
    g_dly[0].len = 8192u;
}

static void setup_rev(int with_wet_cuts) {
    fx_tone_cfg_t t;
    fx_tone_default(&t);
    if (with_wet_cuts) {
        t.rev_lo_cc = 40u;  /* active Low Cut biquad */
        t.rev_hi_cc = 70u;  /* active High Cut biquad */
    }
    fx_set_tone_cfg(&t);
    memset(g_rev, 0, sizeof(g_rev));
    memset(&g_rev_ram, 0, sizeof(g_rev_ram));
    memset(g_test_plate_mem, 0, sizeof(g_test_plate_mem));
    g_rev[0].t = &REVRAM->rev_a;
    g_rev[0].plate_mem = g_test_plate_mem;
}

static void test_pade_tanh_c2(void) {
    printf("Pade [3/2] fast_tanh and v16_tanh are smooth and strictly in [-1, 1] at +-2.98\n");
    CHECK(fast_tanh(0.0f) == 0.0f && v16_tanh(0.0f) == 0.0f, "zero mismatch");
    CHECK(fast_tanh(2.98f) == 1.0f && fast_tanh(-2.98f) == -1.0f, "fast_tanh(+-2.98) != +-1");
    CHECK(v16_tanh(2.98f) == 1.0f && v16_tanh(-2.98f) == -1.0f, "v16_tanh(+-2.98) != +-1");
    CHECK(fast_tanh(4.0f) == 1.0f && fast_tanh(-4.0f) == -1.0f, "fast_tanh clamp failed");
    CHECK(v16_tanh(4.0f) == 1.0f && v16_tanh(-4.0f) == -1.0f, "v16_tanh clamp failed");

    float prev = fast_tanh(-3.5f);
    for (int k = -3500; k <= 3500; k++) {
        float x = (float)k * 0.001f;
        float y1 = fast_tanh(x);
        float y2 = v16_tanh(x);
        CHECK(y1 == y2, "fast_tanh(%.3f)=%.7f != v16_tanh=%.7f", x, y1, y2);
        CHECK(y1 >= -1.0f && y1 <= 1.0f, "fast_tanh(%.3f) out of [-1, 1]: %.8f", x, y1);
        CHECK(y1 + 2e-7f >= prev, "non-monotone at x=%.3f: %.7f < %.7f", x, y1, prev);
        CHECK((y1 - prev) <= 0.0015f, "discontinuity at x=%.3f: %.7f -> %.7f", x, prev, y1);
        prev = y1;
    }

    /* No kink at +-2.5 and near-zero slope approaching +-2.98 */
    float slope_25_l = (fast_tanh(2.5f) - fast_tanh(2.49f)) / 0.01f;
    float slope_25_r = (fast_tanh(2.51f) - fast_tanh(2.5f)) / 0.01f;
    CHECK(fabsf(slope_25_r - slope_25_l) < 0.002f, "kink at 2.5: L=%.5f R=%.5f", slope_25_l, slope_25_r);
    float slope_clamp = (fast_tanh(2.98f) - fast_tanh(2.97f)) / 0.01f;
    CHECK(slope_clamp >= 0.0f && slope_clamp < 1e-4f, "slope near 2.98 = %.6f", slope_clamp);
}

static void test_tape_bbd_lpf_unity_and_stability(void) {
    printf("Tape (mode 0) and BBD (mode 3) keep unity DC gain at darkest tone (DSP_BLOCK_SIZE=%d)\n",
           DSP_BLOCK_SIZE);
    static const uint8_t modes[2] = { 0u, 3u };
    const int blk_per_ms = (int)DSP_BLK_PER_MS;

    for (unsigned m = 0; m < 2u; m++) {
        uint8_t mode = modes[m];

        /* 1. Single-repeat DC/LF gain: fb=0, mix=100%, tone=0 (darkest LPF).
         * Old bug boosted BBD by +5.73 dB (0.05 -> 0.097) and Tape by +2.40 dB! */
        setup_dly();
        fx_block_t b = { 1u, mode, { 10u, 0u, 127u, 0u } };
        float wet_pk = 0.0f;
        for (int blk = 0; blk < 400 * blk_per_ms; blk++) {
            float l[DSP_MAX_BLOCK_SIZE], r[DSP_MAX_BLOCK_SIZE], d[DSP_MAX_BLOCK_SIZE];
            float x = (blk < 150 * blk_per_ms) ? 0.05f : 0.0f;
            for (int i = 0; i < DSP_BLOCK_SIZE; i++) l[i] = r[i] = d[i] = x;
            fx_process_delay_trails(0, l, r, still(&b), 1);
            if (blk >= 200 * blk_per_ms) {
                for (int i = 0; i < DSP_BLOCK_SIZE; i++) {
                    float w = fabsf(l[i] - d[i]);
                    if (w > wet_pk) wet_pk = w;
                }
            }
        }
        CHECK(wet_pk <= 0.052f, "mode %u dark LPF boosted repeat above unity: wet_pk=%.5f (in=0.05)",
              (unsigned)mode, wet_pk);
        CHECK(wet_pk >= 0.035f, "mode %u dark wet repeat missing: wet_pk=%.5f",
              (unsigned)mode, wet_pk);

        /* 2. Moderate feedback (60%, p1=76) on darkest tone: distinct 2nd repeat + clean decay. */
        setup_dly();
        fx_block_t b_fb = { 1u, mode, { 10u, 76u, 127u, 0u } };
        float rep1_pk = 0.0f, rep2_pk = 0.0f, late_pk = 0.0f;
        for (int blk = 0; blk < 2000 * blk_per_ms; blk++) {
            float l[DSP_MAX_BLOCK_SIZE], r[DSP_MAX_BLOCK_SIZE], d[DSP_MAX_BLOCK_SIZE];
            float x = (blk < 20 * blk_per_ms) ? 0.05f : 0.0f;
            for (int i = 0; i < DSP_BLOCK_SIZE; i++) l[i] = r[i] = d[i] = x;
            fx_process_delay_trails(0, l, r, still(&b_fb), 1);
            for (int i = 0; i < DSP_BLOCK_SIZE; i++) {
                float w = fabsf(l[i] - d[i]);
                if (blk >= 50 * blk_per_ms && blk < 110 * blk_per_ms) {
                    if (w > rep1_pk) rep1_pk = w;
                } else if (blk >= 115 * blk_per_ms && blk < 190 * blk_per_ms) {
                    if (w > rep2_pk) rep2_pk = w;
                } else if (blk >= 1600 * blk_per_ms) {
                    if (w > late_pk) late_pk = w;
                }
            }
        }
        CHECK(rep1_pk > 0.015f, "mode %u first repeat missing (rep1=%.5f)", (unsigned)mode, rep1_pk);
        CHECK(rep2_pk > rep1_pk * 0.20f && rep2_pk < rep1_pk * 0.85f,
              "mode %u second repeat out of feedback range (rep1=%.5f rep2=%.5f)",
              (unsigned)mode, rep1_pk, rep2_pk);
        CHECK(late_pk < rep1_pk * 0.10f, "mode %u dark feedback failed to decay: rep1=%.5f late=%.5f",
              (unsigned)mode, rep1_pk, late_pk);

        /* 3. Max feedback (127) across dark/bright tones and non-unity g_time_lvl stays bounded,
         * and quarter-level scaling matches normalized unity-level repeats. */
        static const uint8_t tones[3] = { 0u, 127u, 0u };
        static const float   lvls[3]  = { 1.0f, 1.0f, 0.25f };
        float dark_unity_r1 = 0.0f, dark_unity_r2 = 0.0f;
        for (unsigned c = 0; c < 3u; c++) {
            setup_dly();
            g_time_lvl = lvls[c];
            g_time_lvl_inv = 1.0f / lvls[c];
            fx_block_t b_max = { 1u, mode, { 10u, 127u, 127u, tones[c] } };
            float r1_pk = 0.0f, r2_pk = 0.0f, max_early = 0.0f, max_late = 0.0f;
            for (int blk = 0; blk < 6000 * blk_per_ms; blk++) {
                float l[DSP_MAX_BLOCK_SIZE], r[DSP_MAX_BLOCK_SIZE], d[DSP_MAX_BLOCK_SIZE];
                float x = (blk < 20 * blk_per_ms) ? (0.08f * lvls[c]) : 0.0f;
                for (int i = 0; i < DSP_BLOCK_SIZE; i++) l[i] = r[i] = d[i] = x;
                fx_process_delay_trails(0, l, r, still(&b_max), 1);
                for (int i = 0; i < DSP_BLOCK_SIZE; i++) {
                    float w = fabsf(l[i] - d[i]);
                    if (blk >= 50 * blk_per_ms && blk < 110 * blk_per_ms) {
                        if (w > r1_pk) r1_pk = w;
                    } else if (blk >= 115 * blk_per_ms && blk < 190 * blk_per_ms) {
                        if (w > r2_pk) r2_pk = w;
                    }
                    if (blk >= 50 * blk_per_ms && blk < 300 * blk_per_ms) {
                        if (w > max_early) max_early = w;
                    } else if (blk >= 5500 * blk_per_ms) {
                        if (w > max_late) max_late = w;
                    }
                }
            }
            CHECK(max_early > 0.01f * lvls[c] && max_late < max_early * 0.5f,
                  "mode %u tone=%u lvl=%.2f max feedback runaway: early=%.5f late=%.5f",
                  (unsigned)mode, (unsigned)tones[c], lvls[c], max_early, max_late);
            if (c == 0u) {
                dark_unity_r1 = r1_pk;
                dark_unity_r2 = r2_pk;
            } else if (c == 2u) {
                float norm_r1 = r1_pk / lvls[c];
                float norm_r2 = r2_pk / lvls[c];
                CHECK(fabsf(norm_r1 - dark_unity_r1) < 0.002f &&
                      fabsf(norm_r2 - dark_unity_r2) < 0.002f,
                      "mode %u quarter-level scaling mismatch: r1=%.5f vs %.5f, r2=%.5f vs %.5f",
                      (unsigned)mode, norm_r1, dark_unity_r1, norm_r2, dark_unity_r2);
            }
        }
        g_time_lvl = 1.0f;
        g_time_lvl_inv = 1.0f;
    }
}

static void test_reverb_10s_trails_fadeout(void) {
    printf("Reverb 10 s trails fade out smoothly over 200 ms to exact zero (DSP_BLOCK_SIZE=%d)\n",
           DSP_BLOCK_SIZE);
    static const uint8_t models[2] = { 4u, 6u }; /* 4 = Ambient Shimmer (Freeverb), 6 = Cloud float tank */
    const int blk_per_ms = (int)DSP_BLK_PER_MS;
    const int cap_blocks = 10000 * blk_per_ms;

    for (unsigned m = 0; m < 2u; m++) {
        setup_rev(1); /* include active 12 dB/oct Butterworth Wet Low/High Cuts */
        fx_block_t b = { 1u, models[m], { 127u, 0u, 64u, 127u } }; /* max decay, Mix 50% */

        /* Excite a strong tail over 400 ms */
        uint32_t seed = 42u;
        for (int blk = 0; blk < 400 * blk_per_ms; blk++) {
            float l[DSP_MAX_BLOCK_SIZE], r[DSP_MAX_BLOCK_SIZE];
            for (int i = 0; i < DSP_BLOCK_SIZE; i++) {
                seed = seed * 1103515245u + 12345u;
                float x = 0.45f * ((float)((seed >> 16) & 0x7FFFu) / 16384.0f - 1.0f);
                l[i] = r[i] = x;
            }
            fx_process_reverb_trails(0, l, r, still(&b), 1);
        }
        CHECK(fx_reverb_has_tail(0), "model %u has no tail after excitation", (unsigned)models[m]);

        /* Drain with input_en = 0 until tail stops at exact 10 s cap */
        float pk_pre_fade = 0.0f, last_sample_pk = 0.0f, prev = 0.0f, max_cutoff_jump = 0.0f;
        int n = 0;
        while (fx_reverb_has_tail(0) && n < cap_blocks + 100 * blk_per_ms) {
            float l[DSP_MAX_BLOCK_SIZE], r[DSP_MAX_BLOCK_SIZE];
            memset(l, 0, sizeof(l));
            memset(r, 0, sizeof(r));
            fx_process_reverb_trails(0, l, r, still(&b), 0);
            float blk_pk = 0.0f;
            for (int i = 0; i < DSP_BLOCK_SIZE; i++) {
                float a = fabsf(l[i]);
                if (fabsf(r[i]) > a) a = fabsf(r[i]);
                if (a > blk_pk) blk_pk = a;
            }
            if (n >= 9750 * blk_per_ms && n < 9800 * blk_per_ms) {
                if (blk_pk > pk_pre_fade) pk_pre_fade = blk_pk;
            }
            if (n >= 9995 * blk_per_ms) {
                for (int i = 0; i < DSP_BLOCK_SIZE; i++) {
                    float jump = fabsf(l[i] - prev);
                    if (jump > max_cutoff_jump) max_cutoff_jump = jump;
                    prev = l[i];
                }
            } else {
                prev = l[DSP_BLOCK_SIZE - 1];
            }
            last_sample_pk = fabsf(l[DSP_BLOCK_SIZE - 1]);
            if (fabsf(r[DSP_BLOCK_SIZE - 1]) > last_sample_pk) last_sample_pk = fabsf(r[DSP_BLOCK_SIZE - 1]);
            n++;
        }

        CHECK(!fx_reverb_has_tail(0), "model %u tail never stopped", (unsigned)models[m]);
        CHECK(n == cap_blocks, "model %u expected exact cap at %d blocks, got %d",
              (unsigned)models[m], cap_blocks, n);
        CHECK(pk_pre_fade > 0.002f, "model %u tail died before 9.8 s (pk=%.6f)",
              (unsigned)models[m], pk_pre_fade);
        CHECK(last_sample_pk == 0.0f, "model %u final sample at 10 s cap was not silent (pk=%.7f)",
              (unsigned)models[m], last_sample_pk);
        CHECK(max_cutoff_jump < 1e-4f, "model %u step jump near 10 s cutoff (%.6f)",
              (unsigned)models[m], max_cutoff_jump);
        CHECK(g_rev[0].trail_out == 1.0f, "model %u trail_out expected 1.0 at cap, got %.5f",
              (unsigned)models[m], g_rev[0].trail_out);
        CHECK(g_rev[0].clear_req == 1u, "model %u clear_req not armed at 10 s cap", (unsigned)models[m]);

        /* Background step promotes clear_req immediately while idle (avoids ARM re-enable dropout) */
        while (fx_background_step()) {}
        CHECK(g_rev[0].clear_req == 0u && g_rev[0].tank_dirty == 0u && g_rev[0].plate_dirty == 0u,
              "model %u fx_background_step did not clear idle capped tank (req=%u td=%u pd=%u)",
              (unsigned)models[m], (unsigned)g_rev[0].clear_req,
              (unsigned)g_rev[0].tank_dirty, (unsigned)g_rev[0].plate_dirty);

        /* Post-cap re-enable with silent input must stay completely silent (zero ghost tail!) */
        float ghost_pk = 0.0f;
        for (int blk = 0; blk < 20 * blk_per_ms; blk++) {
            float l[DSP_MAX_BLOCK_SIZE], r[DSP_MAX_BLOCK_SIZE];
            memset(l, 0, sizeof(l));
            memset(r, 0, sizeof(r));
            fx_process_reverb_trails(0, l, r, still(&b), 1);
            for (int i = 0; i < DSP_BLOCK_SIZE; i++) {
                float a = fabsf(l[i]);
                if (fabsf(r[i]) > a) a = fabsf(r[i]);
                if (a > ghost_pk) ghost_pk = a;
            }
        }
        CHECK(ghost_pk == 0.0f, "model %u ghost tail leaked on post-cap re-enable (pk=%.6f)",
              (unsigned)models[m], ghost_pk);
        CHECK(g_rev[0].trail_out == 0.0f, "model %u trail_out not cleared on post-cap re-enable (%.5f)",
              (unsigned)models[m], g_rev[0].trail_out);

        /* Mid-fade re-enable (at ~9900 ms, before cap) smoothly recovers live tail without clearing */
        setup_rev(1);
        seed = 77u;
        for (int blk = 0; blk < 400 * blk_per_ms; blk++) {
            float l[DSP_MAX_BLOCK_SIZE], r[DSP_MAX_BLOCK_SIZE];
            for (int i = 0; i < DSP_BLOCK_SIZE; i++) {
                seed = seed * 1103515245u + 12345u;
                float x = 0.45f * ((float)((seed >> 16) & 0x7FFFu) / 16384.0f - 1.0f);
                l[i] = r[i] = x;
            }
            fx_process_reverb_trails(0, l, r, still(&b), 1);
        }
        g_rev[0].trails_age = 9800u * (uint32_t)blk_per_ms;
        for (int blk = 0; blk < 100 * blk_per_ms; blk++) {
            float l[DSP_MAX_BLOCK_SIZE], r[DSP_MAX_BLOCK_SIZE];
            memset(l, 0, sizeof(l));
            memset(r, 0, sizeof(r));
            fx_process_reverb_trails(0, l, r, still(&b), 0);
        }
        CHECK(g_rev[0].trail_out > 0.45f && g_rev[0].trail_out < 0.55f,
              "model %u mid-fade trail_out expected ~0.5, got %.4f",
              (unsigned)models[m], g_rev[0].trail_out);
        CHECK(g_rev[0].clear_req == 0u, "model %u clear_req armed prematurely mid-fade", (unsigned)models[m]);
        float rec_pk = 0.0f;
        for (int blk = 0; blk < 10 * blk_per_ms; blk++) {
            float l[DSP_MAX_BLOCK_SIZE], r[DSP_MAX_BLOCK_SIZE];
            memset(l, 0, sizeof(l));
            memset(r, 0, sizeof(r));
            fx_process_reverb_trails(0, l, r, still(&b), 1);
            for (int i = 0; i < DSP_BLOCK_SIZE; i++) {
                float a = fabsf(l[i]);
                if (fabsf(r[i]) > a) a = fabsf(r[i]);
                if (a > rec_pk) rec_pk = a;
            }
        }
        CHECK(g_rev[0].trail_out == 0.0f, "model %u mid-fade trail_out did not recover (%.5f)",
              (unsigned)models[m], g_rev[0].trail_out);
        CHECK(rec_pk > 0.005f, "model %u live tail lost on mid-fade recovery (pk=%.6f)",
              (unsigned)models[m], rec_pk);
    }

    /* Quiet Cloud tail at Mix=1 must reach terminal clear and never leak when re-enabled at Mix=127 */
    setup_rev(0);
    {
        fx_block_t b_quiet = { 1u, 6u, { 127u, 0u, 1u, 127u } };
        fx_block_t b_loud  = { 1u, 6u, { 127u, 0u, 127u, 127u } };
        fx_reverb_set_ext_p(0, 1u, 0u);
        for (int blk = 0; blk < 400 * blk_per_ms; blk++) {
            float l[DSP_MAX_BLOCK_SIZE], r[DSP_MAX_BLOCK_SIZE];
            for (int i = 0; i < DSP_BLOCK_SIZE; i++) {
                float t = (float)(blk * DSP_BLOCK_SIZE + i) * (6.2831853f * 110.0f / 48000.0f);
                l[i] = r[i] = 0.03f * sinf(t);
            }
            fx_process_reverb_trails(0, l, r, still(&b_quiet), 1);
        }
        int n = 0;
        while (fx_reverb_has_tail(0) && n < cap_blocks + 100 * blk_per_ms) {
            float l[DSP_MAX_BLOCK_SIZE], r[DSP_MAX_BLOCK_SIZE];
            memset(l, 0, sizeof(l));
            memset(r, 0, sizeof(r));
            fx_process_reverb_trails(0, l, r, still(&b_quiet), 0);
            n++;
        }
        CHECK(!fx_reverb_has_tail(0) && n <= cap_blocks,
              "quiet Cloud tail did not stop by 10 s (n=%d)", n);
        CHECK(g_rev[0].clear_req == 1u,
              "quiet Cloud tail escaped clear_req (n=%d to=%.4f)", n, g_rev[0].trail_out);
        while (fx_background_step()) {}
        float ghost_pk = 0.0f;
        for (int blk = 0; blk < 20 * blk_per_ms; blk++) {
            float l[DSP_MAX_BLOCK_SIZE], r[DSP_MAX_BLOCK_SIZE];
            memset(l, 0, sizeof(l));
            memset(r, 0, sizeof(r));
            fx_process_reverb_trails(0, l, r, still(&b_loud), 1);
            for (int i = 0; i < DSP_BLOCK_SIZE; i++) {
                float a = fabsf(l[i]);
                if (fabsf(r[i]) > a) a = fabsf(r[i]);
                if (a > ghost_pk) ghost_pk = a;
            }
        }
        CHECK(ghost_pk == 0.0f, "quiet Cloud tail leaked on Mix=127 re-enable (pk=%.6f)", ghost_pk);
    }

    /* Redundant clear_req while incremental clear is in progress must preserve clear offsets */
    setup_rev(0);
    {
        g_rev[0].clearing = 1u;
        g_rev[0].tank_dirty = 1u;
        g_rev[0].plate_dirty = 1u;
        g_rev[0].clr_fast_off = 16384u;
        g_rev[0].clr_slow_off = 8192u;
        g_rev[0].clear_req = 1u;
        rev_begin_clear(&g_rev[0], 1);
        CHECK(g_rev[0].clearing == 1u && g_rev[0].clear_req == 0u &&
              g_rev[0].clr_fast_off == 16384u && g_rev[0].clr_slow_off == 8192u,
              "rev_begin_clear restarted in-progress clear (clr=%u req=%u fast=%u slow=%u)",
              (unsigned)g_rev[0].clearing, (unsigned)g_rev[0].clear_req,
              (unsigned)g_rev[0].clr_fast_off, (unsigned)g_rev[0].clr_slow_off);
    }

    /* fx_on_audio_mode_change preserves an active audible reverb tank while clearing a mid-fade tank */
    setup_rev(1);
    {
        fx_block_t b = { 1u, 0u, { 127u, 0u, 127u, 127u } }; /* Hall, Mix 100% */
        uint32_t seed = 515u;
        for (int blk = 0; blk < 300 * blk_per_ms; blk++) {
            float l[DSP_MAX_BLOCK_SIZE], r[DSP_MAX_BLOCK_SIZE];
            for (int i = 0; i < DSP_BLOCK_SIZE; i++) {
                seed = seed * 1103515245u + 12345u;
                float x = 0.45f * ((float)((seed >> 16) & 0x7FFFu) / 16384.0f - 1.0f);
                l[i] = r[i] = x;
            }
            fx_process_reverb_trails(0, l, r, still(&b), 1);
        }
        fx_on_audio_mode_change();
        CHECK(g_rev[0].clear_req == 0u && g_rev[0].tank_dirty == 1u,
              "fx_on_audio_mode_change cleared an active audible reverb (req=%u td=%u)",
              (unsigned)g_rev[0].clear_req, (unsigned)g_rev[0].tank_dirty);
        while (fx_background_step()) {}
        float wet_after = 0.0f;
        for (int blk = 0; blk < 5 * blk_per_ms; blk++) {
            float l[DSP_MAX_BLOCK_SIZE], r[DSP_MAX_BLOCK_SIZE];
            memset(l, 0, sizeof(l));
            memset(r, 0, sizeof(r));
            fx_process_reverb_trails(0, l, r, still(&b), 1);
            for (int i = 0; i < DSP_BLOCK_SIZE; i++) {
                float a = fabsf(l[i]);
                if (fabsf(r[i]) > a) a = fabsf(r[i]);
                if (a > wet_after) wet_after = a;
            }
        }
        CHECK(wet_after > 0.01f, "active Hall wet tail wiped by audio mode change (pk=%.6f)", wet_after);
    }

    /* fx_on_audio_mode_change + fx_background_step clears a mid-fade hot tank (no ghost tail) */
    setup_rev(1);
    {
        fx_block_t b = { 1u, 6u, { 127u, 0u, 64u, 127u } }; /* Cloud */
        uint32_t seed = 313u;
        for (int blk = 0; blk < 300 * blk_per_ms; blk++) {
            float l[DSP_MAX_BLOCK_SIZE], r[DSP_MAX_BLOCK_SIZE];
            for (int i = 0; i < DSP_BLOCK_SIZE; i++) {
                seed = seed * 1103515245u + 12345u;
                float x = 0.45f * ((float)((seed >> 16) & 0x7FFFu) / 16384.0f - 1.0f);
                l[i] = r[i] = x;
            }
            fx_process_reverb_trails(0, l, r, still(&b), 1);
        }
        g_rev[0].trail_out = 0.75f;
        g_rev[0].trails_age = 9900u * DSP_BLK_PER_MS;
        fx_on_audio_mode_change();
        CHECK(g_rev[0].trail_out == 0.0f && g_rev[0].trails_age == 0u && g_rev[0].clear_req == 1u,
              "fx_on_audio_mode_change did not reset/arm clear (to=%.4f age=%u req=%u)",
              g_rev[0].trail_out, (unsigned)g_rev[0].trails_age, (unsigned)g_rev[0].clear_req);
        while (fx_background_step()) {}
        float ghost_pk = 0.0f;
        for (int blk = 0; blk < 10 * blk_per_ms; blk++) {
            float l[DSP_MAX_BLOCK_SIZE], r[DSP_MAX_BLOCK_SIZE];
            memset(l, 0, sizeof(l));
            memset(r, 0, sizeof(r));
            fx_process_reverb_trails(0, l, r, still(&b), 1);
            for (int i = 0; i < DSP_BLOCK_SIZE; i++) {
                float a = fabsf(l[i]);
                if (fabsf(r[i]) > a) a = fabsf(r[i]);
                if (a > ghost_pk) ghost_pk = a;
            }
        }
        CHECK(ghost_pk == 0.0f, "ghost tail leaked after fx_on_audio_mode_change (pk=%.6f)", ghost_pk);
    }
}

int main(void) {
    printf("test_audio_dsp_fixes (DSP_BLOCK_SIZE=%d)\n", DSP_BLOCK_SIZE);
    test_pade_tanh_c2();
    test_tape_bbd_lpf_unity_and_stability();
    test_reverb_10s_trails_fadeout();
    if (g_failed) {
        printf("test_audio_dsp_fixes: FAILED (%d)\n", g_failed);
        return 1;
    }
    printf("test_audio_dsp_fixes: OK\n");
    return 0;
}
