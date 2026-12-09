/* Host unit tests for the NAM output DC blocker (fw/nam_dcb.h), built with the host gcc:
 *   sh fw/tests/run_host_tests.sh
 * GitHub #25: a capture's level at silence reached a cleared cab as a step at a switch. These check
 * that a seeded blocker hands on no step, that it removes an offset that appears later, and that
 * it leaves guitar frequencies alone. */
#include <math.h>
#include <stdio.h>

#include "../nam_dcb.h"

static int g_failed;
#define CHECK(cond) do { if (!(cond)) { printf("  FAIL %s:%d  %s\n", __FILE__, __LINE__, #cond); g_failed = 1; } } while (0)

#define BLOCK 48
#define PI 3.14159265f

static void test_seeded_level_gives_no_step(void) {
    printf("seeded at a capture's level at silence: nothing comes out, from the first sample\n");
    const float level = 0.03f; /* a high gain capture's offset, about -30 dBFS */
    nam_dcb_t s;
    nam_dcb_seed(&s, level);
    float worst = 0.0f;
    for (int b = 0; b < 100; b++) {
        float buf[BLOCK];
        for (int i = 0; i < BLOCK; i++) buf[i] = level;
        nam_dcb_run(&s, buf, BLOCK);
        for (int i = 0; i < BLOCK; i++) if (fabsf(buf[i]) > worst) worst = fabsf(buf[i]);
    }
    printf("  largest output %.2e\n", worst);
    CHECK(worst < 1e-7f);
}

static void test_later_offset_dies_away(void) {
    printf("an offset that appears later dies away within half a second\n");
    nam_dcb_t s;
    nam_dcb_seed(&s, 0.0f);
    float last = 1.0f;
    for (int b = 0; b < 500; b++) { /* 0.5 s */
        float buf[BLOCK];
        for (int i = 0; i < BLOCK; i++) buf[i] = 0.03f;
        nam_dcb_run(&s, buf, BLOCK);
        last = buf[BLOCK - 1];
    }
    printf("  left after 0.5 s: %.2e (of 3.0e-02)\n", last);
    CHECK(fabsf(last) < 0.03f * 1e-6f);
}

static void test_guitar_band_untouched(void) {
    printf("low E (82 Hz) and up pass at full level\n");
    const float freqs[] = { 82.4f, 110.0f, 440.0f, 2000.0f };
    for (unsigned k = 0; k < sizeof(freqs) / sizeof(freqs[0]); k++) {
        nam_dcb_t s;
        nam_dcb_seed(&s, 0.0f);
        double in2 = 0.0, out2 = 0.0;
        for (int n = 0; n < 48000 * 2; n++) {
            float x = sinf(2.0f * PI * freqs[k] * (float)(n % 48000) / 48000.0f);
            float y = x;
            nam_dcb_run(&s, &y, 1);
            if (n >= 48000) { in2 += (double)x * x; out2 += (double)y * y; }
        }
        double db = 10.0 * log10(out2 / in2);
        printf("  %6.1f Hz: %+.3f dB\n", freqs[k], db);
        CHECK(fabs(db) < 0.02);
    }
}

int main(void) {
    test_seeded_level_gives_no_step();
    test_later_offset_dies_away();
    test_guitar_band_untouched();
    printf(g_failed ? "nam_dcb: FAILED\n" : "nam_dcb: all passed\n");
    return g_failed;
}
