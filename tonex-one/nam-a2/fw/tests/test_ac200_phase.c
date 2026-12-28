/* Host unit tests for 200 ms (9,600-sample) Acoustic IR NUPC engine + 6-slot flash persistence (fw v1.4.37).
 * Built and run in both 48-sample High Headroom and 12-sample Low Latency modes via run_host_tests.sh. */
#include <math.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

#include "../cab_ir_ac200.c"
#include "../cab_ir.c"

static int g_fail;
#define CHECK(cond, what) do { \
    if (!(cond)) { \
        fprintf(stderr, "FAIL [%s:%d] (blk=%d): %s\n", __FILE__, __LINE__, (int)DSP_BLOCK_SIZE, (what)); \
        g_fail = 1; \
    } \
} while (0)

static fx_run_t flat_cab_block(void) {
    fx_run_t b;
    memset(&b, 0, sizeof(b));
    b.enabled = 1u;
    b.model   = CAB_MODEL_CUSTOM;
    b.p[0]    = 0u;   /* Low Cut OFF */
    b.p[1]    = 127u; /* High Cut OFF */
    b.p[2]    = 64u;  /* 0 dB unity level */
    b.p[3]    = 0u;   /* 0 ms align delay */
    b.k[0]    = 0.0f;
    b.k[1]    = 127.0f;
    b.k[2]    = 63.5f; /* exact 0.5 -> pow2(0) = 1.0f unity gain */
    b.k[3]    = 0.0f;
    return b;
}

static void make_test_ir(int16_t pcm[CAB_AC200_SAMPLES], float *scale_out) {
    /* Rich decaying multi-tap acoustic body IR spanning the full 9,600 samples (0..199.98 ms)
     * with distinct peaks in head (0..1919) and every single tail partition (1920..9599). */
    *scale_out = 1.0f / 32767.0f;
    for (uint32_t i = 0u; i < CAB_AC200_SAMPLES; i++) {
        float env = expf(-(float)i / 3500.0f);
        float w = 0.45f * sinf(0.11f * (float)i) + 0.35f * cosf(0.37f * (float)i);
        if (i == 0u) w = 0.9f;
        if (i == 95u || i == 96u || i == 1919u || i == 1920u || i == 2879u || i == 2880u || i == 9599u) {
            w = 0.8f;
        }
        float v = w * env;
        int iv = (int)lrintf(v * 32767.0f);
        if (iv > 32767) iv = 32767;
        if (iv < -32767) iv = -32767;
        pcm[i] = (int16_t)iv;
    }
}

static void run_impulse_at(const int16_t pcm[CAB_AC200_SAMPLES], float scale, uint32_t t0, int use_sliced) {
    cab_ir_init();
    if (use_sliced) {
        cab_ir_switch_begin_custom_ac200(pcm, scale);
        int guard = 0;
        while (!cab_ir_switch_step() && guard < 200) guard++;
        CHECK(guard < 200 && !cab_ir_switch_busy(), "sliced AC200 build finishes promptly");
    } else {
        cab_ir_load_ac200(pcm, scale);
    }
    CHECK(cab_ir_long_active() == 1, "AC200 uses long layout (Cab 2 off)");
    CHECK(cab_ir_ac200_active() == 1, "AC200 tail engine active");

    fx_run_t b = flat_cab_block();
    const uint32_t total = t0 + CAB_AC200_SAMPLES + 1920u;
    float max_err = 0.0f;
    uint32_t worst_n = 0u;
    for (uint32_t pos = 0u; pos < total; pos += (uint32_t)DSP_BLOCK_SIZE) {
        float l[DSP_MAX_BLOCK_SIZE], r[DSP_MAX_BLOCK_SIZE];
        for (uint32_t i = 0u; i < (uint32_t)DSP_BLOCK_SIZE; i++) {
            float x = (pos + i == t0) ? 1.0f : 0.0f;
            l[i] = x;
            r[i] = x;
        }
        cab_ir_process(0, l, r, &b);
        for (uint32_t i = 0u; i < (uint32_t)DSP_BLOCK_SIZE; i++) {
            uint32_t n = pos + i;
            float want = 0.0f;
            if (n >= t0 && (n - t0) < CAB_AC200_SAMPLES) {
                want = (float)pcm[n - t0] * scale;
            }
            float err = fabsf(l[i] - want);
            if (err > max_err) { max_err = err; worst_n = n; }
        }
    }
    if (max_err >= 1e-4f) {
        fprintf(stderr, "  impulse t0=%u sliced=%d worst_n=%u max_err=%.6g\n", t0, use_sliced, worst_n, max_err);
    }
    CHECK(max_err < 1e-4f, "exact 9600-sample linear convolution across head and all 8 tail partitions");
}

static void test_arbitrary_signal_convolution(const int16_t pcm[CAB_AC200_SAMPLES], float scale) {
    cab_ir_init();
    cab_ir_load_ac200(pcm, scale);
    fx_run_t b = flat_cab_block();
    const uint32_t N_SIG = 12000u; /* > 9600 so tail wraps FDL ring completely */
    float *x = (float *)calloc(N_SIG, sizeof(float));
    float *y_got = (float *)calloc(N_SIG, sizeof(float));
    CHECK(x && y_got, "alloc signal buffers");
    for (uint32_t n = 0u; n < N_SIG; n++) {
        x[n] = 0.3f * sinf(0.051f * (float)n) + 0.25f * cosf(0.293f * (float)n);
    }
    for (uint32_t pos = 0u; pos < N_SIG; pos += (uint32_t)DSP_BLOCK_SIZE) {
        float l[DSP_MAX_BLOCK_SIZE], r[DSP_MAX_BLOCK_SIZE];
        for (uint32_t i = 0u; i < (uint32_t)DSP_BLOCK_SIZE; i++) {
            l[i] = x[pos + i];
            r[i] = x[pos + i];
        }
        cab_ir_process(0, l, r, &b);
        for (uint32_t i = 0u; i < (uint32_t)DSP_BLOCK_SIZE; i++) {
            y_got[pos + i] = l[i];
        }
    }
    /* Spot-check direct reference convolution across head, boundary, and wrapped tail regions. */
    const uint32_t check_pts[] = { 100u, 1919u, 1920u, 2500u, 5000u, 9599u, 9600u, 11500u };
    float max_err = 0.0f;
    for (size_t c = 0; c < sizeof(check_pts) / sizeof(check_pts[0]); c++) {
        uint32_t n = check_pts[c];
        double ref = 0.0;
        uint32_t kmax = (n < CAB_AC200_SAMPLES) ? n : (CAB_AC200_SAMPLES - 1u);
        for (uint32_t k = 0u; k <= kmax; k++) {
            ref += (double)x[n - k] * ((double)pcm[k] * (double)scale);
        }
        float err = fabsf(y_got[n] - (float)ref);
        if (err > max_err) max_err = err;
    }
    if (max_err >= 2e-3f) {
        fprintf(stderr, "  arbitrary signal max_err=%.6g\n", max_err);
    }
    CHECK(max_err < 2e-3f, "continuous multi-tone convolution matches direct reference across FDL wrap");
    free(x);
    free(y_got);
}

static void test_leave_ac200_restores_cab2(const int16_t pcm[CAB_AC200_SAMPLES], float scale) {
    cab_ir_init();
    cab_ir_load_ac200(pcm, scale);
    CHECK(cab_ir_ac200_active() == 1 && cab_ir_long_active() == 1, "active before leave");

    /* Loading a 1024-sample IR turns off AC200 tail and restores Cab 2 layout. */
    cab_ir_load_i16(0, pcm, scale);
    CHECK(cab_ir_ac200_active() == 0 && cab_ir_long_active() == 0, "1024 IR disables AC200 and restores normal layout");

    /* Re-enter AC200, then load a 2048 long IR -> long active, AC200 off. */
    cab_ir_load_ac200(pcm, scale);
    CHECK(cab_ir_ac200_active() == 1, "re-entered AC200");
    cab_ir_load_long(pcm, pcm + CAB_IR_SAMPLES, scale);
    CHECK(cab_ir_long_active() == 1 && cab_ir_ac200_active() == 0, "2048 IR turns off AC200 tail while keeping long layout");

    /* Re-enter AC200, then load built-in cab -> both off. */
    cab_ir_load_ac200(pcm, scale);
    cab_ir_load_builtin(0, CAB_MODEL_MESA_412_V30);
    CHECK(cab_ir_long_active() == 0 && cab_ir_ac200_active() == 0, "built-in cab turns off AC200 and restores normal layout");
}

int main(void) {
    int16_t pcm[CAB_AC200_SAMPLES];
    float scale = 0.0f;
    make_test_ir(pcm, &scale);

    run_impulse_at(pcm, scale, 0u, 0);
    run_impulse_at(pcm, scale, 500u, 0);
    run_impulse_at(pcm, scale, 959u, 0);
    run_impulse_at(pcm, scale, 333u, 1);
    test_arbitrary_signal_convolution(pcm, scale);
    test_leave_ac200_restores_cab2(pcm, scale);

    if (!g_fail) {
        printf("PASS test_ac200_phase (blk=%d)\n", (int)DSP_BLOCK_SIZE);
    }
    return g_fail ? 1 : 0;
}
