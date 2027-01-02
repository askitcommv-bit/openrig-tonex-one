/* Host unit tests for the brickwall C1 soft-knee output limiter (fw/out_lim.h).
 * Built & run via: sh fw/tests/run_host_tests.sh */
#include <math.h>
#include <stdio.h>

#include "../out_lim.h"

static int g_failed;
#define CHECK(cond, ...) do { \
    if (!(cond)) { printf("  FAIL %s:%d ", __FILE__, __LINE__); printf(__VA_ARGS__); printf("\n"); g_failed = 1; } \
} while (0)

static void test_linear_below_knee_and_c1_knee(void) {
    printf("output limiter is bit-linear below 0.85 * ceil and C1-smooth across knee\n");
    const float ceil_v = 0.89125f; /* -1.0 dBFS */
    const float knee = ceil_v * OUT_LIM_KNEE_RATIO;

    /* Strictly unity gain up to and including knee_lo */
    for (int i = 0; i <= 100; i++) {
        float am = knee * ((float)i / 100.0f);
        float g = 1.0f;
        uint16_t hold = 0u;
        float out_g = out_lim_step(am, ceil_v, &g, &hold);
        CHECK(out_g == 1.0f && g == 1.0f && hold == 0u,
              "below-knee am=%.6f got g=%.7f hold=%u", am, out_g, (unsigned)hold);
    }

    /* Check C1 slope continuity at knee_lo: d(eff)/d(am) -> 1.0 from right */
    const float eps = 1e-4f;
    float g = 1.0f;
    uint16_t hold = 0u;
    float g_hi = out_lim_step(knee + eps, ceil_v, &g, &hold);
    float eff_hi = (knee + eps) * g_hi;
    float slope = (eff_hi - knee) / eps;
    CHECK(fabsf(slope - 1.0f) < 0.005f, "knee right slope = %.6f (expected ~1.0)", slope);
    CHECK(eff_hi <= ceil_v, "knee+eps eff %.7f exceeded ceil %.7f", eff_hi, ceil_v);
}

static void test_zero_overshoot_on_sample_zero(void) {
    printf("sudden hot transients never overshoot ceiling on sample 0\n");
    static const float ceils[]  = { 0.25f, 0.50f, 0.89125f, 1.0f };
    static const float spikes[] = { 1.0f, 2.0f, 4.0f, 16.0f, 100.0f };
    for (unsigned c = 0; c < sizeof ceils / sizeof ceils[0]; c++) {
        for (unsigned s = 0; s < sizeof spikes / sizeof spikes[0]; s++) {
            float g = 1.0f;
            uint16_t hold = 0u;
            float out_g = out_lim_step(spikes[s], ceils[c], &g, &hold);
            float peak = spikes[s] * out_g;
            CHECK(peak <= ceils[c] * (1.0f + 1e-6f),
                  "ceil=%.5f spike=%.1f overshot to %.7f", ceils[c], spikes[s], peak);
            CHECK(hold == OUT_LIM_HOLD_SAMPLES,
                  "ceil=%.5f spike=%.1f hold=%u (expected %u)",
                  ceils[c], spikes[s], (unsigned)hold, (unsigned)OUT_LIM_HOLD_SAMPLES);
        }
    }

    /* Zero ceiling defensive guard (no NaN / div-by-zero) */
    float g = 1.0f;
    uint16_t hold = 0u;
    float out_g = out_lim_step(1.5f, 0.0f, &g, &hold);
    CHECK(out_g == 0.0f && isfinite(out_g), "zero ceil produced %.6f", out_g);
}

static void test_hold_release_and_reset(void) {
    printf("4 ms peak hold prevents LF ripple and release/reset recover cleanly\n");
    const float ceil_v = 0.89125f;
    float g = 1.0f;
    uint16_t hold = 0u;

    /* Trigger attenuation on sample 0 */
    float g0 = out_lim_step(2.0f, ceil_v, &g, &hold);
    CHECK(g0 < 0.5f && hold == OUT_LIM_HOLD_SAMPLES, "initial attack g=%.5f hold=%u", g0, (unsigned)hold);

    /* During all 192 hold samples with silence input, gain must stay locked at g0 */
    for (unsigned i = 0; i < OUT_LIM_HOLD_SAMPLES; i++) {
        float gi = out_lim_step(0.0f, ceil_v, &g, &hold);
        CHECK(gi == g0, "gain drifted during hold sample %u: %.6f != %.6f", i, gi, g0);
    }
    CHECK(hold == 0u, "hold should reach 0 after %u samples, got %u",
          (unsigned)OUT_LIM_HOLD_SAMPLES, (unsigned)hold);

    /* First sample after hold must begin releasing smoothly toward 1.0 */
    float g_prev = g;
    float g_next = out_lim_step(0.0f, ceil_v, &g, &hold);
    CHECK(g_next > g_prev && (g_next - g_prev) < 0.001f,
          "release step unexpected: %.6f -> %.6f", g_prev, g_next);

    /* After ~625 ms (~9.6 tau) of silence, gain must snap back to exact 1.0f (bit-linear below knee) */
    for (int i = 0; i < 30000; i++) {
        (void)out_lim_step(0.0f, ceil_v, &g, &hold);
    }
    CHECK(g == 1.0f, "gain after 625 ms release = %.7f (expected exact 1.0)", g);

    /* Self-heal reset clears both gain and hold immediately */
    (void)out_lim_step(4.0f, ceil_v, &g, &hold);
    CHECK(g < 0.3f && hold == OUT_LIM_HOLD_SAMPLES, "pre-reset state invalid");
    out_lim_reset(&g, &hold);
    CHECK(g == 1.0f && hold == 0u, "out_lim_reset failed: g=%.6f hold=%u", g, (unsigned)hold);
}

static void test_steady_equal_peaks_no_pumping(void) {
    printf("near-equal consecutive peaks reload peak hold across 125..440 Hz and fuzz\n");
    const float ceil_v = 0.89125f; /* -1.0 dBFS */
    const float amp = ceil_v * 2.0f; /* +6 dB over ceiling */
    const double pi2 = 6.283185307179586;

    /* Sweep integer (125 Hz) and non-integer sampled periods (126, 147, 196, 440 Hz) */
    static const double freqs[] = { 125.0, 126.0, 147.0, 196.0, 440.0 };
    for (unsigned fi = 0; fi < sizeof freqs / sizeof freqs[0]; fi++) {
        float g = 1.0f;
        uint16_t hold = 0u;
        float g_min = 1.0f, g_max = 0.0f;
        for (int n = 0; n < 4800; n++) {
            float x = fabsf((float)(amp * sin(pi2 * freqs[fi] * (double)n / 48000.0)));
            float cur = out_lim_step(x, ceil_v, &g, &hold);
            if (n >= 1000) {
                if (cur < g_min) g_min = cur;
                if (cur > g_max) g_max = cur;
            }
        }
        float ripple_db = 20.0f * log10f(g_max / g_min);
        CHECK(ripple_db < 0.01f, "%.1f Hz sine pumping ripple = %.4f dB (expected < 0.01 dB)",
              freqs[fi], ripple_db);
    }

    /* Silence recovery from g = 0.999f must never get trapped by the 0.2% hold tolerance */
    {
        float g = 0.999f;
        uint16_t hold = 0u;
        for (int n = 0; n < 8000; n++) (void)out_lim_step(0.0f, ceil_v, &g, &hold);
        CHECK(g == 1.0f && hold == 0u,
              "silence release trapped near unity: g=%.7f hold=%u", g, (unsigned)hold);
    }

    /* Flat-topped fuzz/square sustain at 125 Hz */
    float g = 1.0f;
    uint16_t hold = 0u;
    float g_min = 1.0f, g_max = 0.0f;
    for (int n = 0; n < 4800; n++) {
        float x = ((n % 192) < 96) ? amp : 0.0f;
        float cur = out_lim_step(x, ceil_v, &g, &hold);
        if (n >= 1000) {
            if (cur < g_min) g_min = cur;
            if (cur > g_max) g_max = cur;
        }
    }
    float ripple_db = 20.0f * log10f(g_max / g_min);
    CHECK(ripple_db < 0.001f, "125 Hz flat-top sustain ripple = %.4f dB (expected 0)", ripple_db);
}

int main(void) {
    printf("test_out_lim\n");
    test_linear_below_knee_and_c1_knee();
    test_zero_overshoot_on_sample_zero();
    test_hold_release_and_reset();
    test_steady_equal_peaks_no_pumping();
    if (g_failed) {
        printf("test_out_lim: FAILED\n");
        return 1;
    }
    printf("test_out_lim: OK\n");
    return 0;
}
