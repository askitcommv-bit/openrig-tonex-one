/* Host unit & physics tests for stereo expanding & doubler blocks in fw/fx_v16.c:
 *   - FXMOD_MODERN_STEREO   (FXCAT_MOD, sub 5)
 *   - FXMOD_CLASSIC_STEREO  (FXCAT_MOD, sub 6)
 *   - FXMOD_STEREO_EXPANDER (FXCAT_MOD, sub 7)
 *   - FXEXT_DOUBLER         (FXCAT_EXT, sub 7)
 *
 * Compiled and run via fw/tests/run_host_tests.sh (and optionally with
 * -DDSP_BLOCK_SIZE=24 or -DDSP_BLOCK_SIZE=12 for ik129 block-size invariance).
 * Pass --dump-parity to emit deterministic stereo float vectors for C-vs-Rust parity.
 */
#include <assert.h>
#include <math.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

#include "../fx.h"
volatile uint32_t g_beat_phase = 0u;
volatile uint32_t g_beat_inc = 0u;
volatile uint8_t  g_beat_held = 0u;
uint8_t           g_fx_beat_cycles[FX_ASSIGNABLE_SLOTS];

#include "../fx_v16.c"

static uint8_t g_mock_sdram[4u * 1024u * 1024u];
static size_t  g_mock_off = 0u;

int sdram_ok(void) { return 1; }

void *sdram_alloc(size_t bytes) {
    size_t p = (g_mock_off + 31u) & ~31u;
    if (p + bytes > sizeof(g_mock_sdram)) return NULL;
    g_mock_off = p + bytes;
    return &g_mock_sdram[p];
}

static fx_run_t make_run(const fx_block_t *b) {
    fx_run_t run;
    memset(&run, 0, sizeof(run));
    run.set = *b;
    for (int i = 0; i < 4; i++) run.k[i] = (float)b->p[i];
    return run;
}

static void run_blocks(int which, int sidx, float *l, float *r, int nframes, const fx_block_t *b) {
    assert(nframes % DSP_BLOCK_SIZE == 0);
    fx_run_t run = make_run(b);
    for (int off = 0; off < nframes; off += DSP_BLOCK_SIZE) {
        fx_v16_begin_block();
        if (which == 5)      fx_v16_process_modern_stereo(sidx, l + off, r + off, &run);
        else if (which == 6) fx_v16_process_classic_stereo(sidx, l + off, r + off, &run);
        else                 fx_v16_process_stereo_expander(sidx, l + off, r + off, &run);
    }
}

static void run_doubler_blocks(int sidx, float *l, float *r, const float *sc, int nframes, const fx_block_t *b) {
    assert(nframes % DSP_BLOCK_SIZE == 0);
    fx_run_t run = make_run(b);
    for (int off = 0; off < nframes; off += DSP_BLOCK_SIZE) {
        fx_v16_begin_block();
        fx_v16_process_doubler(sidx, l + off, r + off, sc ? (sc + off) : NULL, &run);
    }
}

static float rms_range(const float *x, int start, int end) {
    double s = 0.0;
    for (int i = start; i < end; i++) s += (double)x[i] * (double)x[i];
    return (float)sqrt(s / (double)(end - start));
}

static int argmax_abs(const float *x, int start, int end) {
    int best = start;
    float best_v = -1.0f;
    for (int i = start; i < end; i++) {
        float a = fabsf(x[i]);
        if (a > best_v) { best_v = a; best = i; }
    }
    return best;
}

static void test_cc_anchors(void) {
    assert(fabsf(v16_unit_cc(0u) - 0.0f) < 1e-7f);
    assert(fabsf(v16_unit_cc(64u) - 0.5f) < 1e-7f);
    assert(fabsf(v16_unit_cc(127u) - 1.0f) < 1e-7f);

    assert(fabsf(v16_expander_width_cc(0u) - 0.0f) < 1e-7f);
    assert(fabsf(v16_expander_width_cc(21u) - 0.5f) < 1e-7f);
    assert(fabsf(v16_expander_width_cc(42u) - 1.0f) < 1e-7f);
    assert(fabsf(v16_expander_width_cc(85u) - 2.0f) < 1e-7f);
    assert(fabsf(v16_expander_width_cc(127u) - 3.0f) < 1e-7f);

    printf("  cc anchor curves OK\n");
}

static void test_modern_physics(void) {
    enum { N = 4800 };
    static float l[N], r[N], in[N];

    /* 1. Mono-sum exact cancellation: (L + R) == 2*x at unity output, arbitrary Width/Depth/Cuts */
    fx_v16_reset_all();
    uint8_t ep0[4] = { 0u, 0u, 0u, 0u };
    fx_v16_set_ext_p(0, ep0);
    fx_block_t b = { 1u, FXMOD_MODERN_STEREO, { 127u, 127u, 64u, 64u } };
    for (int i = 0; i < N; i++) {
        float x = 0.6f * sinf(2.0f * 3.14159265f * 440.0f * (float)i / 48000.0f)
                + 0.35f * sinf(2.0f * 3.14159265f * 2300.0f * (float)i / 48000.0f);
        in[i] = l[i] = r[i] = x;
    }
    run_blocks(5, 0, l, r, N, &b);
    float max_mono_err = 0.0f;
    float side_energy = 0.0f;
    for (int i = 1200; i < N; i++) {
        float mono = 0.5f * (l[i] + r[i]);
        float err = fabsf(mono - in[i]);
        if (err > max_mono_err) max_mono_err = err;
        float side = 0.5f * (l[i] - r[i]);
        side_energy += side * side;
    }
    assert(max_mono_err < 1e-5f);
    assert(side_energy > 10.0f);

    /* 2. Impulse delay alignment at Width=0% (96 smp = 2.0 ms) and Width=100% (960 smp = 20.0 ms) */
    const uint8_t widths[2] = { 0u, 127u };
    const int expect_pk[2]  = { 96, 960 };
    for (int k = 0; k < 2; k++) {
        fx_v16_reset_all();
        fx_v16_set_ext_p(0, ep0);
        fx_block_t bi = { 1u, FXMOD_MODERN_STEREO, { widths[k], 127u, 0u, 0u } };
        memset(l, 0, sizeof(l));
        memset(r, 0, sizeof(r));
        l[0] = r[0] = 1.0f;
        run_blocks(5, 0, l, r, 1440, &bi);
        /* Dry impulse at i=0, delayed opposite-polarity wet peak near expect_pk[k] */
        assert(fabsf(l[0] - 1.0f) < 1e-5f && fabsf(r[0] - 1.0f) < 1e-5f);
        int pk_l = argmax_abs(l, 20, 1400);
        int pk_r = argmax_abs(r, 20, 1400);
        assert(abs(pk_l - expect_pk[k]) <= 2);
        assert(pk_l == pk_r);
        assert(l[pk_l] < -0.5f && r[pk_r] > 0.5f);
    }

    /* 3. Low Cut & High Cut attenuation on wet side channel */
    const float freqs[2] = { 80.0f, 10000.0f };
    float side_open[2], side_cut[2];
    for (int f = 0; f < 2; f++) {
        for (int cut = 0; cut < 2; cut++) {
            fx_v16_reset_all();
            fx_v16_set_ext_p(0, ep0);
            uint8_t lo_cc = (f == 0 && cut) ? 127u : 0u;
            uint8_t hi_cc = (f == 1 && cut) ? 127u : 0u;
            fx_block_t bf = { 1u, FXMOD_MODERN_STEREO, { 64u, 127u, lo_cc, hi_cc } };
            for (int i = 0; i < N; i++) {
                float x = 0.5f * sinf(2.0f * 3.14159265f * freqs[f] * (float)i / 48000.0f);
                l[i] = r[i] = x;
            }
            run_blocks(5, 0, l, r, N, &bf);
            float side[N];
            for (int i = 0; i < N; i++) side[i] = 0.5f * (r[i] - l[i]);
            float rms = rms_range(side, 2400, N);
            if (cut == 0) side_open[f] = rms;
            else side_cut[f] = rms;
        }
    }
    /* At 80 Hz with Low Cut 400 Hz (12 dB/oct), wet drops > 20 dB; at 10 kHz with High Cut 2 kHz, > 20 dB */
    assert(side_cut[0] < side_open[0] * 0.10f);
    assert(side_cut[1] < side_open[1] * 0.10f);

    /* 4. Exact unity dry path when Depth = 0% */
    fx_v16_reset_all();
    fx_block_t bo = { 1u, FXMOD_MODERN_STEREO, { 64u, 0u, 64u, 64u } };
    for (int i = 0; i < 480; i++) l[i] = r[i] = 0.5f;
    run_blocks(5, 0, l, r, 480, &bo);
    assert(fabsf(l[479] - 0.5f) < 1e-5f);
    assert(fabsf(r[479] - 0.5f) < 1e-5f);

    /* 5. High post-amp/cab headroom (> 1.0, e.g. 2.5 peak) stays linear with zero Q15 clipping */
    fx_v16_reset_all();
    fx_v16_set_ext_p(0, ep0);
    fx_block_t bh = { 1u, FXMOD_MODERN_STEREO, { 64u, 0u, 64u, 64u } };
    for (int i = 0; i < 480; i++) l[i] = r[i] = 2.5f;
    run_blocks(5, 0, l, r, 480, &bh);
    assert(fabsf(l[479] - 2.5f) < 1e-5f);

    printf("  modern stereo widener physics OK (mono_err=%.2e, hi_atten=%.1f dB, lo_atten=%.1f dB)\n",
           max_mono_err,
           20.0f * log10f(side_cut[1] / side_open[1]),
           20.0f * log10f(side_cut[0] / side_open[0]));
}

static void test_classic_physics(void) {
    enum { N = 1920 };
    static float l[N], r[N];
    uint8_t ep0[4] = { 0u, 0u, 0u, 0u };

    /* 1. Impulse delay alignment: Width=0% (0 smp), Width=50% (480 smp = 10 ms), Width=100% (960 smp = 20 ms, NO wrap-around!) */
    const uint8_t widths[3] = { 0u, 64u, 127u };
    const int expect_l[3]   = { 0, 480, 960 };
    for (int k = 0; k < 3; k++) {
        fx_v16_reset_all();
        fx_v16_set_ext_p(0, ep0);
        /* Phase Rev = 0 (+/+), Delayed = 50% (64), Direct = 50% (64) => unity 1.0x */
        fx_block_t b = { 1u, FXMOD_CLASSIC_STEREO, { widths[k], 0u, 64u, 64u } };
        memset(l, 0, sizeof(l));
        memset(r, 0, sizeof(r));
        l[0] = r[0] = 1.0f;
        run_blocks(6, 0, l, r, N, &b);
        /* Direct R fires at sample 0 with exact +1.0 */
        assert(fabsf(r[0] - 1.0f) < 1e-5f);
        assert(fabsf(r[1]) < 1e-6f);
        /* Delayed L fires at expect_l[k] with exact +1.0 and ZERO wrap-around */
        if (expect_l[k] > 0) assert(fabsf(l[0]) < 1e-6f);
        int pk = argmax_abs(l, 0, N);
        assert(pk == expect_l[k]);
        assert(fabsf(l[expect_l[k]] - 1.0f) < 1e-5f);
    }

    /* 2. 4-way Phase Rev polarity matrix */
    const uint8_t pol_cc[4] = { 0u, 42u, 85u, 127u };
    const float exp_a[4]    = {  1.0f, -1.0f,  1.0f, -1.0f };
    const float exp_b[4]    = {  1.0f,  1.0f, -1.0f, -1.0f };
    for (int p = 0; p < 4; p++) {
        fx_v16_reset_all();
        fx_v16_set_ext_p(0, ep0);
        fx_block_t b = { 1u, FXMOD_CLASSIC_STEREO, { 0u, pol_cc[p], 64u, 64u } };
        for (int i = 0; i < 240; i++) l[i] = r[i] = 0.5f;
        run_blocks(6, 0, l, r, 240, &b);
        assert(fabsf(l[239] - 0.5f * exp_a[p]) < 1e-5f);
        assert(fabsf(r[239] - 0.5f * exp_b[p]) < 1e-5f);
    }

    /* 3. Delayed Lvl and Direct Lvl linear scaling: L = 2*del*aSign*D(inL), R = 2*dir*bSign*inR */
    fx_v16_reset_all();
    fx_block_t bg = { 1u, FXMOD_CLASSIC_STEREO, { 0u, 0u, 127u, 64u } }; /* del=1.0 -> 2.0x, dir=0.5 -> 1.0x */
    for (int i = 0; i < 240; i++) l[i] = r[i] = 0.75f;
    run_blocks(6, 0, l, r, 240, &bg);
    assert(fabsf(l[239] - 1.5f) < 1e-5f);
    assert(fabsf(r[239] - 0.75f) < 1e-5f);

    printf("  classic haas widener physics OK (max tap 960 smp clean, 4-way phase exact)\n");
}

static void test_expander_physics(void) {
    float l[96], r[96];

    /* 1. Exact M/S matrix weights at 0%, 50%, 100%, 200%, 300% */
    const uint8_t w_cc[5] = { 0u, 21u, 42u, 85u, 127u };
    const float exp_a[5]  = { 0.5f, 0.75f, 1.0f, 0.5f * (1.0f / 1.08f + 1.80f), 0.5f * (1.0f / 1.16f + 2.60f) };
    const float exp_b[5]  = { 0.5f, 0.25f, 0.0f, 0.5f * (1.0f / 1.08f - 1.80f), 0.5f * (1.0f / 1.16f - 2.60f) };
    for (int k = 0; k < 5; k++) {
        fx_v16_reset_all();
        fx_block_t b = { 1u, FXMOD_STEREO_EXPANDER, { w_cc[k], 0u, 0u, 0u } };
        /* Feed impulse (1, 0) to directly measure matrix column (a, b) with zero latency */
        memset(l, 0, sizeof(l));
        memset(r, 0, sizeof(r));
        l[0] = 1.0f;
        r[0] = 0.0f;
        run_blocks(7, 0, l, r, 96, &b);
        assert(fabsf(l[0] - exp_a[k]) < 1e-5f);
        assert(fabsf(r[0] - exp_b[k]) < 1e-5f);
        /* Zero latency: sample 1 must be exact 0 */
        assert(l[1] == 0.0f && r[1] == 0.0f);
    }

    /* 2. Mono collapse at Width=0%: L == R == (inL + inR) / 2 */
    fx_v16_reset_all();
    fx_block_t bm = { 1u, FXMOD_STEREO_EXPANDER, { 0u, 0u, 0u, 0u } };
    for (int i = 0; i < 96; i++) { l[i] = 0.8f; r[i] = -0.2f; }
    run_blocks(7, 0, l, r, 96, &bm);
    assert(fabsf(l[0] - 0.3f) < 1e-6f && fabsf(r[0] - 0.3f) < 1e-6f);

    printf("  stereo expander physics OK (zero-latency M/S matrix exact)\n");
}

static void fill_pluck_burst(float *dst, int total, int s0, int dur, float f0) {
    for (int k = 0; k < dur && (s0 + k) < total; k++) {
        float t = (float)k / 48000.0f;
        float pick = 0.18f * sinf((float)k * 1.7321f + (float)s0 * 0.01f) * expf(-t / 0.0025f);
        float body = (0.10f * sinf(2.0f * 3.14159265f * f0 * t)
                    + 0.06f * sinf(2.0f * 3.14159265f * 2.0f * f0 * t + 0.4f)
                    + 0.04f * sinf(2.0f * 3.14159265f * 3.0f * f0 * t + 0.9f))
                   * (1.0f - expf(-t / 0.0004f)) * expf(-t / 0.085f);
        dst[s0 + k] += pick + body;
    }
}

static int best_lag(const float *a, const float *b, int start, int len, int min_lag, int max_lag, float *out_gain, float *out_corr) {
    double aa = 0.0;
    for (int i = 0; i < len; i++) aa += (double)a[start + i] * (double)a[start + i];
    int best = min_lag;
    double best_c = -2.0;
    double best_g = 0.0;
    for (int lag = min_lag; lag <= max_lag; lag++) {
        double ab = 0.0, bb = 0.0;
        for (int i = 0; i < len; i++) {
            double x = a[start + i];
            double y = b[start + i + lag];
            ab += x * y;
            bb += y * y;
        }
        double denom = sqrt(aa * bb + 1e-30);
        double c = ab / denom;
        if (c > best_c) {
            best_c = c;
            best = lag;
            best_g = ab / (aa + 1e-30);
        }
    }
    *out_gain = (float)best_g;
    *out_corr = (float)best_c;
    return best;
}

static void test_doubler_physics(void) {
    enum { N = 48000 * 3 };
    static float sc[N], l[N], r[N], orig[N];

    /* 1. Left identity, monotonic spread lags (3 / 6 / 20 ms), settled +1.3 dB gain, corr > 0.9999 */
    const uint8_t spread_ccs[3] = { 0u, 22u, 127u };
    float mean_lags[3] = { 0.0f, 0.0f, 0.0f };
    for (int sp = 0; sp < 3; sp++) {
        fx_v16_reset_all();
        memset(orig, 0, sizeof(orig));
        const float notes[6] = { 110.0f, 130.81f, 146.83f, 164.81f, 196.0f, 220.0f };
        for (int k = 0; k < 6; k++) {
            fill_pluck_burst(orig, N, 9600 + k * 14400, 10000, notes[k]);
        }
        memcpy(l, orig, sizeof(orig));
        memcpy(r, orig, sizeof(orig));
        memcpy(sc, orig, sizeof(orig));
        fx_block_t b = { 1u, (uint8_t)((FXCAT_EXT << 3) | FXEXT_DOUBLER), { spread_ccs[sp], 94u, 0u, 0u } };
        run_doubler_blocks(0, l, r, sc, N, &b);

        /* Left channel must be bit-exact identity (0 latency, 0 gain change) */
        for (int i = 0; i < N; i++) {
            assert(l[i] == orig[i]);
            assert(isfinite(r[i]));
        }

        int lags[6];
        float sum_lag = 0.0f;
        float want_gain = v16_exp2((-12.0f + 94.0f * (18.0f / 127.0f)) * 0.166096405f);
        for (int k = 0; k < 6; k++) {
            float g = 0.0f, c = 0.0f;
            lags[k] = best_lag(l, r, 9600 + k * 14400 + 3600, 3200, 40, 1800, &g, &c);
            assert(c > 0.9999f);
            assert(fabsf(g - want_gain) < 0.01f);
            sum_lag += (float)lags[k];
        }
        /* Distinct pseudo-random draws across attacks */
        int distinct = 0;
        for (int k = 1; k < 6; k++) if (lags[k] != lags[k - 1]) distinct++;
        assert(distinct >= 3);
        mean_lags[sp] = sum_lag / 6.0f;
    }
    assert(mean_lags[0] < mean_lags[1] && mean_lags[1] < mean_lags[2]);

    /* 2. 100 ms refractory holdoff: 60 ms spacing holds identical lags in pairs; 120 ms retriggers */
    fx_v16_reset_all();
    memset(orig, 0, sizeof(orig));
    for (int k = 0; k < 4; k++) {
        fill_pluck_burst(orig, N, 4800 + k * 2880, 2400, 146.83f); /* 60 ms spacing */
    }
    memcpy(l, orig, sizeof(orig));
    memcpy(r, orig, sizeof(orig));
    fx_block_t bh = { 1u, (uint8_t)((FXCAT_EXT << 3) | FXEXT_DOUBLER), { 22u, 94u, 0u, 0u } };
    fx_run_t r_bh = make_run(&bh);
    int trig_lags_60[4];
    for (int off = 0; off < 24000; off += DSP_BLOCK_SIZE) {
        fx_v16_begin_block();
        fx_v16_process_doubler(0, l + off, r + off, orig + off, &r_bh);
        for (int k = 0; k < 4; k++) {
            int probe = 4800 + k * 2880 + 1600;
            if (off <= probe && probe < off + DSP_BLOCK_SIZE) {
                trig_lags_60[k] = g_v16->dbl[0].cur_delay_samples;
            }
        }
    }
    assert(trig_lags_60[0] > 120);
    assert(trig_lags_60[1] == trig_lags_60[0]); /* blocked by 100 ms holdoff */
    assert(trig_lags_60[2] != trig_lags_60[0]); /* retriggered at +120 ms */
    assert(trig_lags_60[3] == trig_lags_60[2]); /* blocked again at +180 ms */

    /* 3. Clean Input sidechain detects attacks even when block audio is crushed flat */
    fx_v16_reset_all();
    memset(sc, 0, sizeof(sc));
    fill_pluck_burst(sc, 24000, 2400, 6000, 130.81f);
    fill_pluck_burst(sc, 24000, 12000, 6000, 164.81f);
    for (int i = 0; i < 24000; i++) {
        l[i] = r[i] = 0.25f * sinf(2.0f * 3.14159265f * 220.0f * (float)i / 48000.0f); /* steady drone, no attack */
    }
    fx_block_t b_sc = { 1u, (uint8_t)((FXCAT_EXT << 3) | FXEXT_DOUBLER), { 22u, 94u, 0u, 0u } };
    run_doubler_blocks(0, l, r, sc, 24000, &b_sc);
    int lag_with_sc = g_v16->dbl[0].cur_delay_samples;
    assert(lag_with_sc > 120);

    /* Same steady drone with Block Input (p[2]=127) should NOT retrigger on the second half */
    fx_v16_reset_all();
    for (int i = 0; i < 24000; i++) {
        l[i] = r[i] = 0.25f * sinf(2.0f * 3.14159265f * 220.0f * (float)i / 48000.0f);
    }
    fx_block_t b_blk = { 1u, (uint8_t)((FXCAT_EXT << 3) | FXEXT_DOUBLER), { 22u, 94u, 127u, 0u } };
    run_doubler_blocks(0, l, r, sc, 9600, &b_blk);
    int lag_before = g_v16->dbl[0].cur_delay_samples;
    run_doubler_blocks(0, l + 9600, r + 9600, sc + 9600, 14400, &b_blk);
    assert(g_v16->dbl[0].cur_delay_samples == lag_before);

    /* 4. Multi-slot stacking + NaN recovery + dirty clear */
    fx_v16_reset_all();
    float la[480], ra[480], lb[480], rb[480];
    for (int i = 0; i < 480; i++) {
        la[i] = ra[i] = (i == 50) ? NAN : 0.2f * sinf(0.05f * (float)i);
        lb[i] = rb[i] = (i == 70) ? INFINITY : 0.2f * cosf(0.07f * (float)i);
    }
    fx_run_t r_sc = make_run(&b_sc);
    for (int off = 0; off < 480; off += DSP_BLOCK_SIZE) {
        fx_v16_begin_block();
        fx_v16_process_doubler(3, la + off, ra + off, la + off, &r_sc);
        fx_v16_process_doubler(8, lb + off, rb + off, lb + off, &r_sc);
    }
    assert(g_v16->dbl[3].inited == 1u);
    assert(g_v16->dbl[8].inited == 1u);
    for (int i = 0; i < 480; i++) {
        assert(isfinite(la[i]) && isfinite(ra[i]) && isfinite(lb[i]) && isfinite(rb[i]));
    }

    printf("  attack doubler physics OK (mean lags %.1f / %.1f / %.1f smp, holdoff & sidechain exact)\n",
           mean_lags[0], mean_lags[1], mean_lags[2]);
}

static void test_smooth_nan_stack_and_dirty_clear(void) {
    /* 1. Multi-slot stacking: Classic (slot 4) -> Stereo Expander (slot 9) + independent Modern (slot 2) */
    fx_v16_reset_all();
    uint8_t ep0[4] = { 0u, 0u, 0u, 0u };
    fx_v16_set_ext_p(2, ep0);
    fx_v16_set_ext_p(4, ep0);
    fx_block_t bm = { 1u, FXMOD_MODERN_STEREO, { 127u, 64u, 64u, 64u } };
    fx_block_t bc = { 1u, FXMOD_CLASSIC_STEREO, { 64u, 42u, 64u, 64u } };
    fx_block_t be = { 1u, FXMOD_STEREO_EXPANDER, { 85u, 127u, 0u, 0u } };

    float l1[480], r1[480], l2[480], r2[480];
    for (int i = 0; i < 480; i++) {
        float x = 0.4f * sinf(2.0f * 3.14159265f * 330.0f * (float)i / 48000.0f);
        l1[i] = r1[i] = x;
        l2[i] = r2[i] = x;
    }
    /* Stack Classic -> Expander on (l1, r1), Modern on (l2, r2) */
    fx_run_t r_bm = make_run(&bm);
    fx_run_t r_bc = make_run(&bc);
    fx_run_t r_be = make_run(&be);
    for (int off = 0; off < 480; off += DSP_BLOCK_SIZE) {
        fx_v16_begin_block();
        fx_v16_process_classic_stereo(4, l1 + off, r1 + off, &r_bc);
        fx_v16_process_stereo_expander(9, l1 + off, r1 + off, &r_be);
        fx_v16_process_modern_stereo(2, l2 + off, r2 + off, &r_bm);
    }
    for (int i = 0; i < 480; i++) {
        assert(isfinite(l1[i]) && isfinite(r1[i]) && isfinite(l2[i]) && isfinite(r2[i]));
    }
    /* Verify dirty_mask tracks all 3 regions and stepped clear cleans them completely */
    assert((g_v16->dirty_mask & V16_DIRTY_SLOT(V16_REG_MOD_STEREO)) != 0u);
    assert((g_v16->dirty_mask & V16_DIRTY_SLOT(V16_REG_CLS_STEREO)) != 0u);
    assert((g_v16->dirty_mask & V16_DIRTY_SLOT(V16_REG_EXPANDER)) != 0u);
    uint32_t reg = 0u, off = 0u;
    int steps = 0;
    while (!fx_v16_clear_dirty_step(&reg, &off, 4096u)) {
        assert(++steps < 200);
    }
    assert(g_v16->dirty_mask == 0u);
    assert(g_v16->mod_stereo[2].inited == 0u);
    assert(g_v16->cls_stereo[4].inited == 0u);
    assert(g_v16->expander[9].inited == 0u);

    /* 1b. Per-slot Attack Doubler stacking (3 concurrent slots) + targeted reset leaves unrelated pools intact */
    fx_v16_reset_all();
    {
        float dl[DSP_BLOCK_SIZE], dr[DSP_BLOCK_SIZE], dsc[DSP_BLOCK_SIZE];
        fx_block_t bd = { 1u, (uint8_t)((FXCAT_EXT << 3) | FXEXT_DOUBLER), { 22u, 94u, 0u, 0u } };
        fx_block_t blfd = { 1u, (uint8_t)((FXCAT_EXT << 3) | FXEXT_LOFI_DELAY), { 54u, 58u, 0u, 64u } };
        fx_run_t r_bd = make_run(&bd);
        fx_run_t r_blfd = make_run(&blfd);
        for (int i = 0; i < DSP_BLOCK_SIZE; i++) { dl[i] = 0.25f; dr[i] = 0.25f; dsc[i] = 0.25f; }
        fx_v16_begin_block();
        fx_v16_process_lofi_delay(1, dl, dr, &r_blfd);
        fx_v16_process_doubler(0, dl, dr, dsc, &r_bd);
        fx_v16_process_doubler(2, dl, dr, dsc, &r_bd);
        fx_v16_process_doubler(5, dl, dr, dsc, &r_bd);
        assert(g_v16->dbl[0].inited == 1u && g_v16->dbl[2].inited == 1u && g_v16->dbl[5].inited == 1u);
        assert(g_v16->slot_inst[V16_POOL_LOFI_DLY][1] == 0);
        fx_v16_reset_doubler_slot(1);
        assert(g_v16->slot_inst[V16_POOL_LOFI_DLY][1] == 0);
        fx_v16_reset_doubler_slot(2);
        assert(g_v16->dbl[0].inited == 1u && g_v16->dbl[2].inited == 0u && g_v16->dbl[5].inited == 1u);
    }

    /* 2. NaN / Inf injection recovery across all 3 engines */
    const int subs[3] = { 5, 6, 7 };
    for (int k = 0; k < 3; k++) {
        fx_v16_reset_all();
        fx_v16_set_ext_p(0, ep0);
        fx_block_t b = { 1u, (uint8_t)subs[k], { 85u, 64u, 64u, 64u } };
        float l[DSP_BLOCK_SIZE], r[DSP_BLOCK_SIZE];
        for (int blk = 0; blk < 40; blk++) {
            for (int i = 0; i < DSP_BLOCK_SIZE; i++) {
                l[i] = (blk == 5 && i == 0) ? NAN : ((blk == 6 && i == 0) ? INFINITY : 0.25f);
                r[i] = (blk == 5 && i == 1) ? -INFINITY : 0.25f;
            }
            run_blocks(subs[k], 0, l, r, DSP_BLOCK_SIZE, &b);
            for (int i = 0; i < DSP_BLOCK_SIZE; i++) {
                assert(isfinite(l[i]) && isfinite(r[i]));
            }
        }
    }

    /* 3. Smooth tap/width sweeps produce zero huge jumps */
    for (int k = 0; k < 3; k++) {
        fx_v16_reset_all();
        fx_v16_set_ext_p(0, ep0);
        float prev = 0.0f, max_dy = 0.0f;
        for (int blk = 0; blk < 120; blk++) {
            uint8_t p0 = (blk < 40) ? 20u : 110u;
            fx_block_t b = { 1u, (uint8_t)subs[k], { p0, (subs[k] == 7 ? 127u : 64u), 64u, 64u } };
            float l[DSP_BLOCK_SIZE], r[DSP_BLOCK_SIZE];
            for (int i = 0; i < DSP_BLOCK_SIZE; i++) {
                int n = blk * DSP_BLOCK_SIZE + i;
                l[i] = 0.35f * sinf(2.0f * 3.14159265f * 220.0f * (float)n / 48000.0f);
                r[i] = 0.35f * sinf(2.0f * 3.14159265f * 220.0f * (float)n / 48000.0f + 0.4f);
            }
            run_blocks(subs[k], 0, l, r, DSP_BLOCK_SIZE, &b);
            for (int i = 0; i < DSP_BLOCK_SIZE; i++) {
                if (blk > 2) {
                    float dy = fabsf(l[i] - prev);
                    if (dy > max_dy) max_dy = dy;
                }
                prev = l[i];
            }
        }
        assert(max_dy < 0.25f);
    }

    printf("  stacking, dirty clear, NaN recovery, and smooth sweeps OK (DSP_BLOCK_SIZE=%d)\n", DSP_BLOCK_SIZE);
}

static void dump_parity_vectors(void) {
    /* Deterministic C reference vectors for C-vs-Rust parity */
    enum { N = 1440, DN = 9600 };
    static float l[DN], r[DN], sc[DN];
    const int subs[3] = { 5, 6, 7 };
    const fx_block_t blocks[3] = {
        { 1u, FXMOD_MODERN_STEREO,   { 100u, 80u, 52u, 74u } },
        { 1u, FXMOD_CLASSIC_STEREO,  { 96u,  42u, 72u, 58u } },
        { 1u, FXMOD_STEREO_EXPANDER, { 96u,  0u,  0u,  0u  } },
    };

    for (int k = 0; k < 3; k++) {
        fx_v16_reset_all();
        for (int i = 0; i < N; i++) {
            float t = (float)i / 48000.0f;
            l[i] = 0.45f * sinf(2.0f * 3.1415927f * 311.0f * t)
                 + 0.25f * sinf(2.0f * 3.1415927f * 1730.0f * t)
                 + ((i == 17) ? 0.5f : 0.0f);
            r[i] = 0.40f * sinf(2.0f * 3.1415927f * 311.0f * t + 0.55f)
                 + 0.20f * sinf(2.0f * 3.1415927f * 2640.0f * t)
                 + ((i == 29) ? -0.4f : 0.0f);
        }
        /* Mid-stream knob change at block 15 to verify smoother parity too */
        fx_block_t b1 = blocks[k];
        fx_block_t b2 = blocks[k];
        b2.p[0] = (uint8_t)(b2.p[0] > 64u ? b2.p[0] - 40u : b2.p[0] + 40u);
        if (subs[k] == 5) { b2.p[2] = 90u; b2.p[3] = 30u; }
        run_blocks(subs[k], 0, l, r, N / 2, &b1);
        run_blocks(subs[k], 0, l + N / 2, r + N / 2, N / 2, &b2);

        printf("CASE %d %d\n", subs[k], N);
        for (int i = 0; i < N; i++) {
            union { float f; uint32_t u; } ul = { l[i] }, ur = { r[i] };
            printf("%08x %08x\n", ul.u, ur.u);
        }
    }

    /* Case 8: Attack Doubler (FXCAT_EXT sub 7) with clean sidechain bursts */
    fx_v16_reset_all();
    memset(l, 0, sizeof(l));
    memset(r, 0, sizeof(r));
    memset(sc, 0, sizeof(sc));
    for (int burst = 0; burst < 2; burst++) {
        int s0 = 480 + burst * 6000;
        for (int k = 0; k < 3200; k++) {
            int i = s0 + k;
            if (i >= DN) break;
            float t = (float)k / 48000.0f;
            float env = expf(-t / 0.045f);
            float pick = 0.25f * expf(-t / 0.002f) * sinf((float)k * 1.73f);
            float body = 0.20f * sinf(2.0f * 3.1415927f * 146.83f * t) * env;
            float x = pick + body;
            sc[i] = x;
            float d = tanhf(x * 4.0f) * 0.45f;
            l[i] = d;
            r[i] = d;
        }
    }
    fx_block_t bd = { 1u, (uint8_t)((FXCAT_EXT << 3) | FXEXT_DOUBLER), { 22u, 94u, 0u, 0u } };
    run_doubler_blocks(0, l, r, sc, DN, &bd);
    printf("CASE 8 %d\n", DN);
    for (int i = 0; i < DN; i++) {
        union { float f; uint32_t u; } ul = { l[i] }, ur = { r[i] };
        printf("%08x %08x\n", ul.u, ur.u);
    }
}

int main(int argc, char **argv) {
    assert(fx_v16_init() == 1);
    if (argc > 1 && strcmp(argv[1], "--dump-parity") == 0) {
        dump_parity_vectors();
        return 0;
    }

    size_t sz = fx_v16_sdram_bytes();
    size_t limit = (size_t)(2.2 * 1024.0 * 1024.0);
    assert(sz > 0u && sz <= limit);

    test_cc_anchors();
    test_modern_physics();
    test_classic_physics();
    test_expander_physics();
    test_doubler_physics();
    test_smooth_nan_stack_and_dirty_clear();

    printf("ALL test_stereo_expanders CHECKS PASSED! (SDRAM=%.3f MB, blk=%d)\n",
           (double)sz / (1024.0 * 1024.0), DSP_BLOCK_SIZE);
    return 0;
}
