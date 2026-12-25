/* Host test for fw/nam_rest.h: an engine brought to rest plays like one that has heard
 * NAM_A2LITE_PREWARM_SAMPLES of silence, whatever it held before, in slices of any size. */
#define NAM_A2LITE_MAX_BUFFER_SIZE 12
#include <math.h>
#include <stdio.h>
#include <stdlib.h>
#include "../nam_a2lite_ws.c"
#include "../namb_guard.h"
#include "../../deps/tone3000-embedded/namb/namb_reader.c"

static int g_fails = 0;
#define CHECK(c, ...) do { if (!(c)) { printf("FAIL %s:%d ", __FILE__, __LINE__); printf(__VA_ARGS__); puts(""); g_fails++; } } while (0)

static nam_a2lite_weights_t W;
static nam_a2lite_state_t SA, SB;
static nam_a2lite_t A, B;

static void play(nam_a2lite_t *e, const float *x, float *y, int n) {
    for (int k = 0; k < n; k += NAM_A2LITE_MAX_BUFFER_SIZE) {
        const float *ip[1] = { x + k };
        float *op[1] = { y + k };
        nam_a2lite_process(e, ip, op, NAM_A2LITE_MAX_BUFFER_SIZE);
    }
}

/* What was in the engine: loud noise */
static void dirty(nam_a2lite_t *e, nam_a2lite_state_t *s, unsigned seed) {
    nam_a2lite_init(e, &W, s);
    static float x[12000], y[12000];
    srand(seed);
    for (int i = 0; i < 12000; i++) x[i] = (float)rand() / (float)RAND_MAX - 0.5f;
    play(e, x, y, 6000 + 12 * (int)(seed % 400u));
}

static void compare(const char *what, int slice) {
    static float zero[NAM_A2LITE_PREWARM_SAMPLES + 12], x[9600], ya[9600], yb[9600], z[NAM_A2LITE_PREWARM_SAMPLES + 12];
    dirty(&A, &SA, 11u);
    dirty(&B, &SB, 77u);
    play(&A, zero, z, NAM_A2LITE_PREWARM_SAMPLES + 1); /* 6348: whole blocks */
    nam_rest_t j;
    nam_rest_begin(&j);
    int steps = 1;
    while (!nam_rest_step(&B, &j, slice)) steps++;
    CHECK(steps >= 6883 / slice, "%s: %d steps of %d columns", what, steps, slice);
    /* a guitar-like signal, from its first sample on */
    float pk = 0.0f, d = 0.0f, d0 = 0.0f;
    for (int i = 0; i < 9600; i++) x[i] = (i < 600) ? 0.0f : 0.4f * sinf(0.021f * (float)i) + 0.2f * sinf(0.057f * (float)i);
    play(&A, x, ya, 9600);
    play(&B, x, yb, 9600);
    for (int i = 0; i < 9600; i++) {
        const float e = fabsf(ya[i] - yb[i]);
        if (fabsf(ya[i]) > pk) pk = fabsf(ya[i]);
        if (e > d) d = e;
        if (i < 600 && e > d0) d0 = e;
    }
    CHECK(pk > 1e-4f, "%s: no sound", what);
    CHECK(d <= 2e-5f * pk, "%s, slice %d: off by %g of %g", what, slice, (double)d, (double)pk);
    CHECK(d0 <= 2e-5f * pk, "%s, slice %d: silence off by %g of %g", what, slice, (double)d0, (double)pk);
}

int main(void) {
    static uint32_t file[65536];
    FILE *f = fopen("../../deps/tone3000-embedded/weights/a2lite.namb", "rb");
    CHECK(f != NULL, "no capture");
    if (!f) return 1;
    const uint32_t n = (uint32_t)fread(file, 1, sizeof(file), f);
    fclose(f);
    namb_model_t m;
    CHECK(namb_safe_parse(file, n, &m) == NAMB_OK, "capture");
    CHECK(nam_a2lite_load_weights(&W, m.weights, (int)m.weight_count) == 0, "weights");
    static const int slices[] = { 1, 7, 256, 1000, 100000 };
    for (int k = 0; k < 5; k++) compare("capture", slices[k]);

    /* other networks: every weight moved, biases included */
    for (unsigned s = 1u; s <= 20u; s++) {
        static float w[1871];
        srand(s);
        for (int i = 0; i < 1871; i++) w[i] = m.weights[i] * (0.8f + 0.4f * (float)rand() / (float)RAND_MAX) + 0.01f * ((float)rand() / (float)RAND_MAX - 0.5f);
        nam_a2lite_load_weights(&W, w, 1871);
        char name[24];
        snprintf(name, sizeof(name), "network %u", s);
        compare(name, 256);
    }

    if (g_fails == 0) puts("nam_rest: ok");
    return g_fails != 0;
}
