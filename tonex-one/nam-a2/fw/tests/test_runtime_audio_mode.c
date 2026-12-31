/* Host unit tests for runtime DSP audio mode switching (12-sample Low Latency <-> 48-sample High Headroom):
 *   sh fw/tests/run_host_tests.sh
 * Exercises:
 *   - dsp_block.h runtime globals and tempo beat-clock scaling across 12 <-> 48 sample modes
 *   - fx_twin.c (Twin Echo) under 12 and 48 sample blocks with max modulation, all spacings, and time swaps
 *   - cab_ir.c dual-mode NUPC (12 smp) <-> uniform FFT (48 smp) exact impulse response for:
 *       * custom 1024-sample IR (both units)
 *       * long 2048-sample IR (validates 44-partition pool aliasing with NUPC head buffers in slots 41..43)
 *       * dual 1024-sample custom IR mix
 *       * built-in cab synthesis via cab_ir_switch_begin / cab_ir_switch_step
 *   - freeze.c and spillover.h across mode transitions */
#define DSP_RUNTIME_AUDIO_MODE 1

#include <math.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

#include "../dsp_block.h"

uint8_t  g_dsp_audio_mode   = AUDIO_MODE_LOW_LATENCY;
uint32_t g_dsp_block_size   = 12u;
uint32_t g_dsp_blk_per_ms   = 4u;
float    g_dsp_blk_ms_scale = 0.25f;
float    g_dsp_blk_inv      = (1.0f / 12.0f);

void dsp_audio_mode_set_vars(uint8_t mode) {
    uint8_t m = (mode == AUDIO_MODE_HIGH_HEADROOM) ? AUDIO_MODE_HIGH_HEADROOM : AUDIO_MODE_LOW_LATENCY;
    g_dsp_audio_mode   = m;
    g_dsp_block_size   = (m == AUDIO_MODE_LOW_LATENCY) ? 12u : 48u;
    g_dsp_blk_per_ms   = (m == AUDIO_MODE_LOW_LATENCY) ? 4u : 1u;
    g_dsp_blk_ms_scale = (m == AUDIO_MODE_LOW_LATENCY) ? 0.25f : 1.0f;
    g_dsp_blk_inv      = (m == AUDIO_MODE_LOW_LATENCY) ? (1.0f / 12.0f) : (1.0f / 48.0f);
}

static int g_cold = 1;
int cold_code_ready(void) { return g_cold; }
int g_ext_itcm = 1;
int sdram_ok(void) { return 1; }
void *sdram_alloc(size_t n) { return calloc(1u, n); }

#include "../tempo.h"
#include "../spillover.h"
#include "../fx.c"
#include "../fx_plate.c"
#include "../fx_spring.c"
#include "../fx_twin.c"
#include "../cab_ir.c"
#include "../freeze.c"
#include "still.h"

#define PI 3.14159265358979323846
static int g_failed;
#define CHECK(cond, ...) do { \
    if (!(cond)) { g_failed++; printf("  FAIL %s:%d: ", __FILE__, __LINE__); printf(__VA_ARGS__); printf("\n"); } \
} while (0)

static void setup_delay(const uint8_t ext_p[4]) {
    for (int k = 0; k < FX_TIME_INSTANCES; k++) {
        free(g_dly_sdram_l[k]);   g_dly_sdram_l[k] = NULL;
        free(g_dly_sdram_r[k]);   g_dly_sdram_r[k] = NULL;
        free(g_twin_sdram[k][0]); g_twin_sdram[k][0] = NULL;
        free(g_twin_sdram[k][1]); g_twin_sdram[k][1] = NULL;
    }
    g_dly_sdram_ok = (uint8_t)dly_sdram_claim();
    dly_layout_reset();
    memset(&g_fx_tone, 0, sizeof g_fx_tone);
    memset(&g_dly_lo_bq, 0, sizeof g_dly_lo_bq);
    memset(&g_dly_hi_bq, 0, sizeof g_dly_hi_bq);
    g_time_lvl = g_time_lvl_inv = 1.0f;
    fx_set_delay_needs(1u, 0u);
    fx_delay_set_ext_p(0, ext_p);
}

static void burst(float *x, int at, float level) {
    for (int i = 0; i < 192; i++) {
        x[at + i] = level * (float)(sin(2.0 * PI * 1000.0 * i / 48000.0) * sin(PI * i / 192.0));
    }
}

static double find_corr(const float *w, const float *x, int from, int at, int reach, int *where) {
    double best = 0.0, own = 0.0;
    for (int i = 0; i < 192; i++) own += (double)x[from + i] * x[from + i];
    for (int d = at - reach; d <= at + reach; d++) {
        double s = 0.0;
        for (int i = 0; i < 192; i++) s += (double)w[d + i] * x[from + i];
        if (fabs(s) > fabs(best)) { best = s; *where = d; }
    }
    return best / own;
}

static void run_delay_blocks(const fx_block_t *b, const float *xl, const float *xr, float *wl, float *wr, int n) {
    int blk = DSP_BLOCK_SIZE;
    for (int o = 0; o + blk <= n; o += blk) {
        float l[DSP_MAX_BLOCK_SIZE], r[DSP_MAX_BLOCK_SIZE];
        memcpy(l, xl + o, (size_t)blk * sizeof(float));
        memcpy(r, xr + o, (size_t)blk * sizeof(float));
        fx_process_delay_trails(0, l, r, still(b), 1);
        for (int i = 0; i < blk; i++) {
            CHECK(isfinite(l[i]) && isfinite(r[i]), "non-finite Twin Echo sample at %d (blk=%d)", o + i, blk);
            wl[o + i] = l[i] - xl[o + i];
            wr[o + i] = r[i] - xr[o + i];
        }
    }
}

static void test_block_vars_and_tempo(void) {
    printf("runtime block vars and tempo scaling (12 <-> 48)\n");
    CHECK(dsp_audio_mode_supported_mask() == 0x03u, "mask=0x%02x", dsp_audio_mode_supported_mask());

    dsp_audio_mode_set_vars(AUDIO_MODE_LOW_LATENCY);
    CHECK(DSP_AUDIO_MODE == AUDIO_MODE_LOW_LATENCY && DSP_IS_LOW_LATENCY, "low latency flags");
    CHECK(DSP_BLOCK_SIZE == 12 && DSP_BLK_PER_MS == 4u, "blk=%d per_ms=%u", DSP_BLOCK_SIZE, DSP_BLK_PER_MS);
    CHECK(fabsf(DSP_BLK_MS_SCALE - 0.25f) < 1e-6f && fabsf(DSP_BLK_INV - (1.0f / 12.0f)) < 1e-6f, "scales 12");
    uint32_t inc12 = beat_clock_inc(1200u);

    dsp_audio_mode_set_vars(AUDIO_MODE_HIGH_HEADROOM);
    CHECK(DSP_AUDIO_MODE == AUDIO_MODE_HIGH_HEADROOM && !DSP_IS_LOW_LATENCY, "high headroom flags");
    CHECK(DSP_BLOCK_SIZE == 48 && DSP_BLK_PER_MS == 1u, "blk=%d per_ms=%u", DSP_BLOCK_SIZE, DSP_BLK_PER_MS);
    CHECK(fabsf(DSP_BLK_MS_SCALE - 1.0f) < 1e-6f && fabsf(DSP_BLK_INV - (1.0f / 48.0f)) < 1e-6f, "scales 48");
    uint32_t inc48 = beat_clock_inc(1200u);

    int64_t diff = (int64_t)inc48 - 4LL * (int64_t)inc12;
    CHECK(llabs(diff) <= 4LL, "beat_clock_inc(120 BPM) 12=%u 48=%u", inc12, inc48);

    dsp_audio_mode_set_vars(AUDIO_MODE_LOW_LATENCY);
}

static void test_twin_echo_runtime_12_and_48(void) {
    printf("Twin Echo across 12 <-> 48 runtime mode switches, all spacings, and max modulation\n");
    static const double AT[TWIN_SPACINGS] = { 0.75, 2.0 / 3.0, 0.5, 0.618034 };
    const uint8_t modes[3] = { AUDIO_MODE_LOW_LATENCY, AUDIO_MODE_HIGH_HEADROOM, AUDIO_MODE_LOW_LATENCY };

    for (int m_idx = 0; m_idx < 3; m_idx++) {
        dsp_audio_mode_set_vars(modes[m_idx]);
        fx_on_audio_mode_change();
        for (uint8_t sp = 0; sp < TWIN_SPACINGS; sp++) {
            const uint8_t ep[4] = { 0, 1, 1, sp };
            setup_delay(ep);
            const fx_block_t b = { 1u, FX_MODEL_TWIN_ECHO, { 40, 0, 127, 0 } };
            const int T = (int)(dly_time_ms(&b) * 48.0f);
            const int n = ((3 * T) / 48) * 48;
            float *x = calloc((size_t)n, sizeof(float));
            float *zero = calloc((size_t)n, sizeof(float));
            float *wl = calloc((size_t)n, sizeof(float));
            float *wr = calloc((size_t)n, sizeof(float));

            /* Warm mix ramp */
            run_delay_blocks(&b, zero, zero, wl, wr, 2400);
            burst(x, 0, 0.1f);
            run_delay_blocks(&b, x, zero, wl, wr, n);

            const double want[3] = { AT[sp] * T, (double)T, (1.0 + AT[sp]) * T };
            for (int e = 0; e < 3; e++) {
                int at = 0;
                double g = find_corr(wl, x, 0, (int)want[e], 480, &at) / TWIN_OUT;
                CHECK(fabs(at - want[e]) < 48.0, "mode=%u sp=%u echo %d at %d vs %.0f", modes[m_idx], sp, e, at, want[e]);
                CHECK(e == 0 ? (g > 0.7 && g < 1.1) : e == 1 ? (g < -0.6 && g > -1.1) : (g < -0.35 && g > -0.60),
                      "mode=%u sp=%u echo %d gain %.2f", modes[m_idx], sp, e, g);
            }
            /* Stereo isolation: nothing fed to R */
            double r_e = 0.0;
            for (int i = 0; i < n; i++) r_e += (double)wr[i] * wr[i];
            CHECK(r_e == 0.0, "mode=%u sp=%u right channel leaked (%.6g)", modes[m_idx], sp, r_e);

            free(x); free(zero); free(wl); free(wr);
        }

        /* Stress worst-case modulation swing (rate=127, depth=127, time=127 -> time=10 swap) under ASan/UBSan */
        const uint8_t ep_max[4] = { 0, 127, 127, TWIN_3_4 };
        setup_delay(ep_max);
        const fx_block_t b_long  = { 1u, FX_MODEL_TWIN_ECHO, { 127, 110, 127, 127 } };
        const fx_block_t b_short = { 1u, FX_MODEL_TWIN_ECHO, {  10, 110, 127, 127 } };
        const int n_stress = 48000;
        float *x = calloc((size_t)n_stress, sizeof(float));
        float *wl = calloc((size_t)n_stress, sizeof(float));
        float *wr = calloc((size_t)n_stress, sizeof(float));
        burst(x, 0, 0.25f);
        run_delay_blocks(&b_long, x, x, wl, wr, n_stress / 2);
        run_delay_blocks(&b_short, x + n_stress / 2, x + n_stress / 2, wl + n_stress / 2, wr + n_stress / 2, n_stress / 2);
        free(x); free(wl); free(wr);
    }
}

static fx_run_t cab_flat_run(uint8_t model) {
    fx_block_t b = { 1u, model, { 0u, 127u, 64u, 0u } };
    return *still(&b);
}

static void run_cab_impulse(int unit, uint8_t model, float *out, int total_samples) {
    int blk = DSP_BLOCK_SIZE;
    fx_run_t r = cab_flat_run(model);
    for (int o = 0; o + blk <= total_samples; o += blk) {
        float l[DSP_MAX_BLOCK_SIZE] = { 0 };
        float rr[DSP_MAX_BLOCK_SIZE] = { 0 };
        if (o == 0) { l[0] = 1.0f; rr[0] = 1.0f; }
        cab_ir_process(unit, l, rr, &r);
        for (int i = 0; i < blk; i++) {
            CHECK(isfinite(l[i]) && isfinite(rr[i]), "non-finite cab out at %d (blk=%d)", o + i, blk);
            out[o + i] = l[i];
        }
    }
}

static void test_cab_ir_dual_mode_impulse_exact(void) {
    printf("Cab IR custom 1024-sample exact impulse response in 12-smp (NUPC) and 48-smp (FFT)\n");
    int16_t pcm[CAB_IR_SAMPLES];
    memset(pcm, 0, sizeof pcm);
    const struct { uint32_t idx; int16_t val; } taps[] = {
        {   0u,  20000 },
        {  17u, -12000 },
        {  95u,  15000 }, /* last NUPC head sample */
        {  96u, -14000 }, /* first NUPC FFT tail sample */
        { 200u,   9000 },
        { 900u,  -7500 },
        { 1023u,  5000 },
    };
    const float scale = 1.0f / 32768.0f;
    for (size_t k = 0; k < sizeof(taps) / sizeof(taps[0]); k++) pcm[taps[k].idx] = taps[k].val;

    /* Unit 0 and Unit 1 across Mode 0 -> Mode 1 -> Mode 0 */
    const uint8_t modes[3] = { AUDIO_MODE_LOW_LATENCY, AUDIO_MODE_HIGH_HEADROOM, AUDIO_MODE_LOW_LATENCY };
    float out[1152];
    for (int m_idx = 0; m_idx < 3; m_idx++) {
        dsp_audio_mode_set_vars(modes[m_idx]);
        if (m_idx == 0) cab_ir_init();
        else            cab_ir_on_audio_mode_change();

        for (int u = 0; u < 2; u++) {
            cab_ir_load_i16(u, pcm, scale);
            memset(out, 0, sizeof out);
            run_cab_impulse(u, CAB_MODEL_CUSTOM, out, 1152);
            double max_err = 0.0;
            int worst = -1;
            for (int i = 0; i < 1152; i++) {
                float want = (i < (int)CAB_IR_SAMPLES) ? (float)pcm[i] * scale : 0.0f;
                /* CAB level cc=64: (64/127 - 0.5)*4 = +0.015748 -> 2^(...) = 1.010975 */
                float lvl_gain = powf(2.0f, (64.0f / 127.0f - 0.5f) * 4.0f);
                want *= lvl_gain;
                double err = fabs((double)out[i] - (double)want);
                if (err > max_err) { max_err = err; worst = i; }
            }
            CHECK(max_err < 5e-4, "mode=%u unit=%d custom 1024 max_err=%.6g at %d", modes[m_idx], u, max_err, worst);
        }
    }
}

static void test_cab_ir_long_2048_pool_alias(void) {
    printf("Cab IR long 2048-sample IR across 12 <-> 48 mode switches (pool slots 41..43 alias check)\n");
    int16_t head[CAB_IR_SAMPLES], tail[CAB_IR_SAMPLES];
    memset(head, 0, sizeof head);
    memset(tail, 0, sizeof tail);
    head[10]   =  18000;
    head[95]   = -12000;
    head[96]   =  11000;
    head[512]  =  -9000;
    head[1023] =   8000;
    tail[0]    =  -8500; /* sample 1024 */
    tail[476]  =   7000; /* sample 1500 */
    tail[926]  =  -6500; /* sample 1950 (in partition 40/41) */
    tail[1016] =   6000; /* sample 2040 (in partition 42 - aliased over NUPC head storage!) */
    const float scale = 1.0f / 32768.0f;
    const float lvl_gain = powf(2.0f, (64.0f / 127.0f - 0.5f) * 4.0f);

    const uint8_t modes[3] = { AUDIO_MODE_LOW_LATENCY, AUDIO_MODE_HIGH_HEADROOM, AUDIO_MODE_LOW_LATENCY };
    float out[2208];
    for (int m_idx = 0; m_idx < 3; m_idx++) {
        dsp_audio_mode_set_vars(modes[m_idx]);
        cab_ir_on_audio_mode_change();
        cab_ir_load_long(head, tail, scale);
        CHECK(cab_ir_long_active() == 1, "mode=%u long active", modes[m_idx]);
        memset(out, 0, sizeof out);
        run_cab_impulse(0, CAB_MODEL_CUSTOM, out, 2208);

        double max_err = 0.0;
        int worst = -1;
        for (int i = 0; i < 2208; i++) {
            int16_t s = (i < 1024) ? head[i] : (i < 2048 ? tail[i - 1024] : 0);
            float want = (float)s * scale * lvl_gain;
            double err = fabs((double)out[i] - (double)want);
            if (err > max_err) { max_err = err; worst = i; }
        }
        CHECK(max_err < 2e-4, "mode=%u long 2048 max_err=%.6g at %d", modes[m_idx], max_err, worst);
    }
}

static void test_cab_ir_builtin_and_dual_mix_parity(void) {
    printf("Cab IR built-in synthesis & dual-IR mix parity between 12-smp and 48-smp modes\n");
    cab_mic_cfg_t mc;
    cab_ir_default_mic(&mc, 0);

    float out12[1152], out48[1152];
    dsp_audio_mode_set_vars(AUDIO_MODE_LOW_LATENCY);
    cab_ir_on_audio_mode_change();
    cab_ir_switch_begin(0, &mc, CAB_MODEL_MESA_412_V30);
    int steps12 = 0;
    while (!cab_ir_switch_step()) { steps12++; CHECK(steps12 < 64, "switch_step 12 runaway"); }
    CHECK(!cab_ir_switch_busy(), "switch 12 finished");
    run_cab_impulse(0, CAB_MODEL_MESA_412_V30, out12, 1152);

    dsp_audio_mode_set_vars(AUDIO_MODE_HIGH_HEADROOM);
    cab_ir_on_audio_mode_change();
    cab_ir_switch_begin(0, &mc, CAB_MODEL_MESA_412_V30);
    int steps48 = 0;
    while (!cab_ir_switch_step()) { steps48++; CHECK(steps48 < 64, "switch_step 48 runaway"); }
    CHECK(!cab_ir_switch_busy(), "switch 48 finished");
    run_cab_impulse(0, CAB_MODEL_MESA_412_V30, out48, 1152);

    double energy = 0.0, max_diff = 0.0;
    for (int i = 0; i < 1152; i++) {
        energy += (double)out12[i] * out12[i];
        double d = fabs((double)out12[i] - (double)out48[i]);
        if (d > max_diff) max_diff = d;
    }
    CHECK(energy > 0.01, "built-in cab produced audio (energy=%.6g)", energy);
    CHECK(max_diff < 2e-4, "built-in cab 12 vs 48 parity max_diff=%.6g", max_diff);

    /* Dual 1024-sample custom IR mix parity */
    int16_t ir1[CAB_IR_SAMPLES], ir2[CAB_IR_SAMPLES];
    memset(ir1, 0, sizeof ir1);
    memset(ir2, 0, sizeof ir2);
    ir1[12] = 20000; ir1[300] = -10000;
    ir2[40] = 16000; ir2[500] =  12000;
    mc.mic_blend = 64u;
    mc.mic2_phase = 1u;
    mc.reserved = CAB_FLAG_DUAL_IR_MIX;

    dsp_audio_mode_set_vars(AUDIO_MODE_LOW_LATENCY);
    cab_ir_on_audio_mode_change();
    cab_ir_load_dual_i16(ir1, 1.0f / 32768.0f, ir2, 1.0f / 32768.0f, &mc);
    run_cab_impulse(0, CAB_MODEL_CUSTOM, out12, 1152);

    dsp_audio_mode_set_vars(AUDIO_MODE_HIGH_HEADROOM);
    cab_ir_on_audio_mode_change();
    cab_ir_load_dual_i16(ir1, 1.0f / 32768.0f, ir2, 1.0f / 32768.0f, &mc);
    run_cab_impulse(0, CAB_MODEL_CUSTOM, out48, 1152);

    max_diff = 0.0;
    for (int i = 0; i < 1152; i++) {
        double d = fabs((double)out12[i] - (double)out48[i]);
        if (d > max_diff) max_diff = d;
    }
    CHECK(max_diff < 2e-4, "dual IR mix 12 vs 48 parity max_diff=%.6g", max_diff);
}

static void test_cab_ir_sliced_custom_exact(void) {
    printf("Cab IR sliced custom loading (single, dual, long) exact vs sync in 12 & 48 modes (#182)\n");
    int16_t ir1[CAB_IR_SAMPLES], ir2[CAB_IR_SAMPLES], tail[CAB_IR_SAMPLES];
    memset(ir1, 0, sizeof ir1);
    memset(ir2, 0, sizeof ir2);
    memset(tail, 0, sizeof tail);
    ir1[12] = 20000; ir1[300] = -10000; ir1[900] = 8000;
    ir2[40] = 16000; ir2[500] =  12000;
    tail[20] = 14000; tail[600] = -9000;
    cab_mic_cfg_t mc;
    cab_ir_default_mic(&mc, 0);
    mc.mic_blend = 64u;
    mc.mic2_phase = 1u;
    mc.reserved = CAB_FLAG_DUAL_IR_MIX;
    const float sc = 1.0f / 32768.0f;

    const uint8_t modes[2] = { AUDIO_MODE_LOW_LATENCY, AUDIO_MODE_HIGH_HEADROOM };
    for (int mi = 0; mi < 2; mi++) {
        float sync_out[2160], sliced_out[2160];
        for (int kind = 0; kind < 3; kind++) {
            dsp_audio_mode_set_vars(modes[mi]);
            cab_ir_on_audio_mode_change();
            if (kind == 0)      cab_ir_load_i16(0, ir1, sc);
            else if (kind == 1) cab_ir_load_dual_i16(ir1, sc, ir2, sc, &mc);
            else                cab_ir_load_long(ir1, tail, sc);
            run_cab_impulse(0, CAB_MODEL_CUSTOM, sync_out, 2160);

            dsp_audio_mode_set_vars(modes[mi]);
            cab_ir_on_audio_mode_change();
            if (kind == 0)      cab_ir_switch_begin_custom_i16(0, ir1, sc);
            else if (kind == 1) cab_ir_switch_begin_custom_dual_i16(ir1, sc, ir2, sc, &mc);
            else                cab_ir_switch_begin_custom_long(ir1, tail, sc);
            cab_ir_switch_begin(0, &mc, CAB_MODEL_CUSTOM); /* must preserve queued custom build */
            CHECK(cab_ir_switch_busy(), "custom switch busy mode=%u kind=%d", modes[mi], kind);
            int steps = 0;
            while (!cab_ir_switch_step()) steps++;
            CHECK(steps > 1, "custom switch sliced across %d steps (mode=%u kind=%d)", steps, modes[mi], kind);
            run_cab_impulse(0, CAB_MODEL_CUSTOM, sliced_out, 2160);

            double max_diff = 0.0;
            for (int i = 0; i < 2160; i++) {
                double d = fabs((double)sync_out[i] - (double)sliced_out[i]);
                if (d > max_diff) max_diff = d;
            }
            CHECK(max_diff == 0.0, "sliced custom IR exact mismatch mode=%u kind=%d max_diff=%.6g", modes[mi], kind, max_diff);
        }

        /* Finding #2: switching from Long CAB 1 to Built-in CAB 1 + Custom CAB 2 keeps CAB 2's custom IR. */
        dsp_audio_mode_set_vars(modes[mi]);
        cab_ir_on_audio_mode_change();
        cab_ir_load_long(ir1, tail, sc);
        CHECK(cab_ir_long_active() == 1, "long active before leave_long");
        cab_ir_switch_cancel(0);
        cab_ir_switch_leave_long();
        CHECK(cab_ir_long_active() == 0, "long cleared by leave_long");
        cab_ir_switch_begin_custom_i16(1, ir2, sc);
        cab_ir_switch_begin(0, &mc, CAB_MODEL_MESA_412_V30);
        cab_ir_switch_begin(1, &mc, CAB_MODEL_CUSTOM);
        CHECK(g_cab[1].build_custom == 1u, "unit 1 custom IR preserved when leaving long mode");
        while (!cab_ir_switch_step()) {}
        CHECK(g_cab[1].custom_active == 1u && g_cab[1].loaded_model == CAB_MODEL_CUSTOM,
              "unit 1 loaded custom IR after leaving long mode");

        /* Finding #3: cancelling stale build_custom prevents loading old IR on unusable slot. */
        cab_ir_switch_begin_custom_i16(0, ir1, sc);
        cab_ir_switch_cancel(0);
        CHECK(g_cab[0].build_custom == 0u, "stale build_custom cleared by cancel");

        /* Regression: cancelling an in-progress sliced build invalidates the partially-overwritten
         * engine so switching back to the previously loaded built-in model forces a rebuild. */
        cab_ir_switch_begin(0, &mc, 5u);
        while (!cab_ir_switch_step()) {}
        CHECK(g_cab[0].loaded_model == 5u && g_cab[0].ir_valid == 1u, "model 5 loaded before interrupt");
        cab_ir_switch_begin_custom_i16(0, ir1, sc);
        CHECK(cab_ir_switch_step() == 0, "sliced custom build stepped once");
        cab_ir_switch_cancel(0);
        CHECK(g_cab[0].build_custom == 0u && g_cab[0].loaded_model == 0xFFu && g_cab[0].ir_valid == 0u,
              "cancel invalidated interrupted engine");
        cab_ir_switch_begin(0, &mc, 5u);
        CHECK(g_cab[0].build_model == 5u, "switching back to model 5 after cancel rebuilds it");
        while (!cab_ir_switch_step()) {}
        CHECK(g_cab[0].loaded_model == 5u && g_cab[0].ir_valid == 1u, "model 5 rebuilt after cancel");

        /* Finding #4: set_layout(1u) clears pending unit 1 build; set_layout(0u) clears both. */
        cab_ir_switch_begin_custom_i16(1, ir2, sc);
        CHECK(g_cab[1].build_custom == 1u, "unit 1 pending before set_layout(1u)");
        cab_ir_load_long(ir1, tail, sc);
        CHECK(g_cab[1].build_custom == 0u && g_cab[1].build_model == 0u && g_cab[1].ir_valid == 0u,
              "set_layout(1u) cleared unit 1 pending build");
        cab_ir_switch_begin_custom_long(ir1, tail, sc);
        CHECK(g_cab[0].build_custom == 3u && cab_ir_long_active() == 1, "unit 0 long pending before set_layout(0u)");
        set_layout(0u);
        CHECK(g_cab[0].build_custom == 0u && g_cab[0].build_model == 0u,
              "set_layout(0u) cleared unit 0 pending build");
    }
}

static uint32_t stub_clock(void) { static uint32_t c; return c += 100u; }

static void test_freeze_and_spillover_runtime_switch(void) {
    printf("Freeze and Spillover across 12 <-> 48 runtime mode switches\n");
    freeze_init();
    spill_t sp;
    memset(&sp, 0, sizeof sp);

    const fx_block_t fb = { 1u, (uint8_t)((FXCAT_FREEZE << 3) | 0u), { 64, 64, 96, 32 } };
    const fx_block_t db = { 1u, (uint8_t)((FXCAT_DELAY << 3) | 0u), { 50, 90, 96, 0 } };
    const uint8_t zero_ep[4] = { 0, 0, 0, 0 };
    fx_run_t fr = *still(&fb);
    fx_run_t dr = *still(&db);
    fx_run_t last_dly[FX_TIME_INSTANCES] = { 0 };
    fx_run_t last_rev[FX_TIME_INSTANCES] = { 0 };
    last_dly[0] = dr;

    const uint8_t modes[3] = { AUDIO_MODE_LOW_LATENCY, AUDIO_MODE_HIGH_HEADROOM, AUDIO_MODE_LOW_LATENCY };
    for (int m_idx = 0; m_idx < 3; m_idx++) {
        dsp_audio_mode_set_vars(modes[m_idx]);
        fx_on_audio_mode_change();
        setup_delay(zero_ep);
        freeze_reset();
        memset(&sp, 0, sizeof sp);
        int out_blks = spill_out_blocks(1000u, 800u, 4800u);
        CHECK(out_blks >= (int)SPILL_OUT_MIN && out_blks <= (int)SPILL_OUT_MAX,
              "spill_out_blocks=%d mode=%u", out_blks, modes[m_idx]);
        int blk = DSP_BLOCK_SIZE;
        int saw_tail = 0;
        for (int b = 0; b < 400; b++) {
            float l[DSP_MAX_BLOCK_SIZE], r[DSP_MAX_BLOCK_SIZE];
            for (int i = 0; i < blk; i++) {
                float t = (float)(b * blk + i) / 48000.0f;
                float amp = (b < 80) ? 0.3f : 0.0f;
                l[i] = amp * sinf(2.0f * (float)PI * 440.0f * t);
                r[i] = amp * sinf(2.0f * (float)PI * 660.0f * t);
            }
            if (b == 20) freeze_set_trigger(1u);
            if (b == 300) freeze_set_trigger(0u);
            freeze_process(l, r, &fr, 32u);
            spill_begin(&sp, 1.0f, 1.0f);
            if (b < 120) {
                spill_play(&sp, 0, l, r, &dr, 1, 1, 1.0f, 1.0f);
            } else {
                spill_play(&sp, 0, l, r, &dr, 0, 0, 1.0f, 1.0f);
                if (b == 200) spill_send_out(&sp, 1u, out_blks);
            }
            if (spill_has_tail(0)) saw_tail = 1;
            spillover_finish_tails(&sp, 1u, l, r, last_dly, last_rev, stub_clock);
            for (int i = 0; i < blk; i++) {
                CHECK(isfinite(l[i]) && isfinite(r[i]), "freeze/spillover non-finite at mode=%u b=%d i=%d", modes[m_idx], b, i);
            }
        }
        CHECK(saw_tail, "spillover delay tail stayed active in mode=%u", modes[m_idx]);
    }
}

int main(void) {
    test_block_vars_and_tempo();
    test_twin_echo_runtime_12_and_48();
    test_cab_ir_dual_mode_impulse_exact();
    test_cab_ir_long_2048_pool_alias();
    test_cab_ir_builtin_and_dual_mix_parity();
    test_cab_ir_sliced_custom_exact();
    test_freeze_and_spillover_runtime_switch();
    for (int k = 0; k < FX_TIME_INSTANCES; k++) {
        free(g_dly_sdram_l[k]);   g_dly_sdram_l[k] = NULL;
        free(g_dly_sdram_r[k]);   g_dly_sdram_r[k] = NULL;
        free(g_twin_sdram[k][0]); g_twin_sdram[k][0] = NULL;
        free(g_twin_sdram[k][1]); g_twin_sdram[k][1] = NULL;
    }
    if (g_failed) {
        printf("test_runtime_audio_mode: FAILED (%d)\n", g_failed);
        return 1;
    }
    printf("test_runtime_audio_mode: all tests passed.\n");
    return 0;
}
