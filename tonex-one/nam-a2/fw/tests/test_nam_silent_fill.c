/* Host unit tests for closed-form NAM A2-Lite silent-state fill (nam_a2lite_ws.c):
 *   sh fw/tests/run_host_tests.sh
 * Verifies sliced analytic silent fill from dirty RAM matches the 6,347-sample reference
 * prewarm across silence and guitar-like excitation, plus a cold-engine negative control. */
#include <math.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

#include "../nam_a2lite_ws.c"

static int g_failed;
#define CHECK(cond, ...) do { if (!(cond)) { printf("  FAIL %s:%d ", __FILE__, __LINE__); printf(__VA_ARGS__); printf("\n"); g_failed = 1; } } while (0)

static uint32_t g_rng = 0x12345678u;
static float next_f(float scale) {
    g_rng = g_rng * 1664525u + 1013904223u;
    int32_t s = (int32_t)(g_rng >> 8) - (1 << 23);
    return ((float)s * (1.0f / (float)(1 << 23))) * scale;
}

static int load_namb_file(const char *path, float out_w[1871]) {
    FILE *f = fopen(path, "rb");
    if (!f) return 0;
    uint32_t hdr[5];
    if (fread(hdr, 4, 5, f) != 5 || hdr[0] != 0x4E414D42u || hdr[4] != 1871u) {
        fclose(f);
        return 0;
    }
    if (fseek(f, (long)hdr[3], SEEK_SET) != 0 || fread(out_w, 4, 1871, f) != 1871) {
        fclose(f);
        return 0;
    }
    fclose(f);
    return 1;
}

static void run_case(const char *label, const float raw_w[1871], uint32_t slice_cols) {
    static nam_a2lite_weights_t W;
    static nam_a2lite_state_t sa, sb, sc;
    static nam_a2lite_t a, b, c;

    CHECK(nam_a2lite_load_weights(&W, raw_w, 1871) == 0, "%s: load_weights", label);

    nam_a2lite_init(&a, &W, &sa);
    nam_a2lite_prewarm(&a);

    /* Dirty RAM: analytic fill must not require a prior memset(0). */
    memset(&sb, 0x55, sizeof(sb));
    memset(&b, 0x55, sizeof(b));
    b.state = &sb;
    nam_a2lite_set_weights(&b, &W);
    nam_a2lite_silent_t sol;
    nam_a2lite_silent_begin(&b, &sol);
    for (int l = 0; l < 23; l++) {
        CHECK(b.la0_layers[l].wp == 0, "%s: silent_begin zeroed layer %d wp", label, l);
    }
    int steps = 0;
    while (!nam_a2lite_silent_step(&b, &sol, slice_cols)) {
        steps++;
        if (steps > 10000) break;
    }
    CHECK(steps < 10000, "%s: silent_step terminated (%d steps)", label, steps);

    /* Cold (un-warmed) control. */
    nam_a2lite_init(&c, &W, &sc);

    const int N = NAM_A2LITE_MAX_BUFFER_SIZE;
    float in[64], ya[64], yb[64], yc[64];
    const float *ip[1] = { in };
    float *pa[1] = { ya }, *pb[1] = { yb }, *pc[1] = { yc };

    float max_diff_sil = 0.0f, max_diff_sig = 0.0f, max_dc_err = 0.0f, cold_diff = 0.0f;
    for (int t = 0; t < 7200; t += N) {
        for (int i = 0; i < N; i++) {
            int s = t + i;
            if (s < 2400) {
                in[i] = 0.0f;
            } else {
                float q = (float)(s - 2400) * (1.0f / 48000.0f);
                in[i] = 0.14f * (sinf(518.0f * q) + sinf(1035.0f * q) + sinf(1552.0f * q));
            }
        }
        nam_a2lite_process(&a, ip, pa, N);
        nam_a2lite_process(&b, ip, pb, N);
        nam_a2lite_process(&c, ip, pc, N);
        for (int i = 0; i < N; i++) {
            float d = fabsf(ya[i] - yb[i]);
            if (t + i < 2400) {
                if (d > max_diff_sil) max_diff_sil = d;
                float dce = fabsf(yb[i] - sol.dc_out);
                if (dce > max_dc_err) max_dc_err = dce;
                float cd = fabsf(yc[i] - ya[i]);
                if (cd > cold_diff) cold_diff = cd;
            } else {
                if (d > max_diff_sig) max_diff_sig = d;
            }
        }
    }
    printf("  %-22s steps=%3d sil_diff=%.2e dc_err=%.2e sig_diff=%.2e cold_err=%.2e\n",
           label, steps, max_diff_sil, max_dc_err, max_diff_sig, cold_diff);
    CHECK(max_diff_sil < 1e-5f, "%s: silent diff %.3e", label, max_diff_sil);
    CHECK(max_dc_err < 1e-5f, "%s: dc_out err %.3e", label, max_dc_err);
    CHECK(max_diff_sig < 1e-5f, "%s: signal diff %.3e", label, max_diff_sig);
    CHECK(cold_diff > 1e-4f, "%s: cold control must show transient (%.3e)", label, cold_diff);
}

int main(void) {
    printf("nam_a2lite analytic silent-state fill vs 6347-sample prewarm\n");
    static float w[1871];
    if (load_namb_file("deps/tone3000-embedded/weights/a2lite.namb", w) ||
        load_namb_file("../../deps/tone3000-embedded/weights/a2lite.namb", w) ||
        load_namb_file("../deps/tone3000-embedded/weights/a2lite.namb", w) ||
        load_namb_file("../software/assets/firmware/a2lite.namb", w) ||
        load_namb_file("../../../software/assets/firmware/a2lite.namb", w) ||
        load_namb_file("software/assets/firmware/a2lite.namb", w)) {
        run_case("factory-a2lite-s512", w, 512u);
        run_case("factory-a2lite-s37", w, 37u);
    } else {
        printf("  (factory a2lite.namb not in cwd; running synthetic captures)\n");
    }

    for (int seed = 0; seed < 3; seed++) {
        g_rng = 0x51A70001u + (uint32_t)seed * 9973u;
        for (int i = 0; i < 1871; i++) w[i] = next_f(0.18f);
        w[1870] = 0.85f; /* head_scale */
        char nm[32];
        snprintf(nm, sizeof(nm), "synth-%d", seed);
        run_case(nm, w, seed == 0 ? 512u : (seed == 1 ? 73u : 0xFFFFFFFFu));
    }

    printf(g_failed ? "test_nam_silent_fill: FAILED\n" : "test_nam_silent_fill: all passed\n");
    return g_failed;
}
