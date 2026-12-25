/* What the computer plays into the rig, mixed to mono (fw/usb_mono.h):   sh fw/tests/run_host_tests.sh */
#define DSP_BLOCK_SIZE 12
#include <math.h>
#include <stdio.h>
#include <string.h>

#include "../usb_mono.h"

#define PI 3.14159265358979
static int g_failed = 0;
#define CHECK(cond, ...) do { \
    if (!(cond)) { g_failed++; printf("  FAIL %s:%d: ", __FILE__, __LINE__); printf(__VA_ARGS__); printf("\n"); } \
} while (0)

typedef struct { double step, off, last; } heard_t; /* the biggest step between samples, and off the expected sum */

/* `seconds` of a tone left and another one right, compared with left * wl + right * wr once `wait` has passed */
static heard_t play(usb_mono_t *m, double left, double right, double seconds, double wait, double wl, double wr) {
    heard_t h = { 0.0, 0.0, 0.0 };
    static double before = 0.0;
    int first = 1;
    long n = 0;
    for (int blk = 0; blk < (int)(seconds * 48000.0 / DSP_BLOCK_SIZE); blk++) {
        float l[DSP_BLOCK_SIZE], r[DSP_BLOCK_SIZE], out[DSP_BLOCK_SIZE];
        for (int i = 0; i < DSP_BLOCK_SIZE; i++, n++) {
            l[i] = (float)(left * sin(2.0 * PI * 220.0 * (double)n / 48000.0));
            r[i] = (float)(right * sin(2.0 * PI * 171.0 * (double)n / 48000.0));
        }
        usb_mono_block(m, l, r, out, DSP_BLOCK_SIZE);
        for (int i = 0; i < DSP_BLOCK_SIZE; i++) {
            if (!first && fabs(out[i] - before) > h.step) h.step = fabs(out[i] - before);
            before = out[i];
            first = 0;
            const double d = fabs(out[i] - (l[i] * wl + r[i] * wr));
            if ((double)blk * DSP_BLOCK_SIZE / 48000.0 >= wait && d > h.off) h.off = d;
        }
    }
    h.last = before;
    return h;
}

int main(void) {
    const double slope = 2.0 * PI * 220.0 / 48000.0; /* the biggest step of a tone of 1.0 */
    static const double volume[] = { 1.0, 0.1, 0.01, 0.001 }; /* the computer's volume changes nothing */
    for (int v = 0; v < 4; v++) {
        const double a = 0.5 * volume[v];
        usb_mono_t m;
        memset(&m, 0, sizeof(m));
        heard_t h = play(&m, a, 0.0, 0.5, 0.0, 1.0, 0.0);
        CHECK(h.off < 1e-6 * a, "left only, at %g: comes through whole", a);

        h = play(&m, a, a, 2.0, 0.05, 0.5, 0.5);
        CHECK(h.off < 1e-6 * a, "both, at %g: half of each, off by %g", a, h.off);
        CHECK(h.step < 1.3 * a * slope, "both, at %g: no step, %g", a, h.step);

        h = play(&m, a, 0.05 * a, 2.0, 0.05, 0.5, 0.5);
        CHECK(h.off < 1e-6 * a && h.step < 1.3 * a * slope, "a quiet right side, at %g, still counts: %g", a, h.off);

        h = play(&m, a, 0.0, 0.2, 0.0, 0.5, 0.0);
        CHECK(h.off < 1e-6 * a, "a rest on the right, at %g, changes nothing", a);

        h = play(&m, a, 0.0, 12.0, 11.0, 1.0, 0.0);
        CHECK(h.off < 1e-6 * a, "right is no longer in use, at %g: left whole again", a);
        CHECK(h.step < 1.3 * a * slope, "and without a step: %g", h.step);

        h = play(&m, a, 0.0005 * a, 2.0, 0.0, 1.0, 0.0);
        CHECK(h.off < 1e-3 * a, "hiss on an open right input, at %g, does not halve left", a);

        h = play(&m, a, a, 1.0, 0.05, 0.5, 0.5);
        CHECK(h.off < 1e-6 * a, "stereo again, at %g", a);
        h = play(&m, 0.0, 0.0, 0.05, 0.0, 0.0, 0.0);
        CHECK(h.last == 0.0, "silence is silence");
        h = play(&m, a, 0.0, 0.5, 0.006, 1.0, 0.0);
        CHECK(h.off < 1e-6 * a, "left only after a pause, at %g: whole at once", a);
        h = play(&m, 0.0, 0.0, 0.05, 0.0, 0.0, 0.0);
        h = play(&m, a, a, 0.5, 0.006, 0.5, 0.5);
        CHECK(h.off < 1e-6 * a, "and stereo after a pause, at %g", a);
    }
    if (g_failed) { printf("%d check(s) failed\n", g_failed); return 1; }
    printf("OK\n");
    return 0;
}
