/* Host unit test for Drop Tune (Pitch model 5, drop_tune_block in fw/fx.c), built with the host gcc:
 *   sh fw/tests/run_host_tests.sh
 * A held chord must come out a true chord: every note at the dropped pitch, at a steady level (two
 * copies of the signal playing together make the notes swell and fade), nothing left at the old
 * pitch. An attack must come through soon, and other Pitch models before it must not matter. */
#include <math.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

#include "../fx.c"
#include "../fx_plate.c"
#include "../fx_spring.c"
#include "../fx_twin.c"
#include "still.h"

int g_ext_itcm = 1;
int cold_code_ready(void) { return 1; }
int sdram_ok(void) { return 0; }
void *sdram_alloc(size_t n) { (void)n; return NULL; }

static int g_failed;
#define CHECK(cond) do { if (!(cond)) { printf("  FAIL %s:%d  %s\n", __FILE__, __LINE__, #cond); g_failed = 1; } } while (0)

#define INST 1 /* instance 0's ring sits at a fixed device address */
enum { N = 48000 * 6 };
static float g_in[N], g_out[N];
static const double k_chord[] = { 82.41, 123.47, 164.81, 196.0, 246.94 }; /* open E minor */
enum { NOTES = 5 };

static void reset(void) {
    memset(g_pitch, 0, sizeof(g_pitch));
    memset(g_pitch_buf_b, 0, sizeof(g_pitch_buf_b));
    g_pitch[INST].buf = g_pitch_buf_b;
}

static void play(uint8_t sub, uint8_t p0, uint8_t p1, int from, int to) {
    fx_block_t b = { 1u, (uint8_t)((FXCAT_PITCH << 3) | sub), { p0, p1, 127u, 127u } };
    for (int k = from; k + DSP_BLOCK_SIZE <= to; k += DSP_BLOCK_SIZE) {
        float l[DSP_BLOCK_SIZE], r[DSP_BLOCK_SIZE];
        memcpy(l, g_in + k, sizeof l);
        memcpy(r, g_in + k, sizeof r);
        fx_process_pitch(9, INST, l, r, still(&b));
        memcpy(g_out + k, l, sizeof l);
    }
}

/* Level of one frequency over W samples (Hann) from sample `at` */
static double level(const float *x, int at, double f, int W) {
    double re = 0.0, im = 0.0;
    for (int i = 0; i < W; i++) {
        double w = 0.5 - 0.5 * cos(6.283185307 * i / W), a = 6.283185307 * f * i / 48000.0;
        re += w * x[at + i] * cos(a);
        im += w * x[at + i] * sin(a);
    }
    return 4.0 * sqrt(re * re + im * im) / W;
}

static void test_chord_is_steady(int drop, uint8_t tracking, double max_rms_db) {
    for (int i = 0; i < N; i++) {
        double y = 0.0;
        for (int n = 0; n < NOTES; n++) y += 0.08 * sin(6.283185307 * k_chord[n] * i / 48000.0 + n);
        g_in[i] = (float)y;
    }
    reset();
    play(5u, (uint8_t)((drop * 127 + 6) / 12), tracking, 0, N);
    const double ratio = pow(2.0, -drop / 12.0);
    double sum = 0.0, old = 0.0;
    int cnt = 0;
    for (int at = 24000; at + 4800 < N; at += 1200) {
        for (int n = 0; n < NOTES; n++) {
            double db = 20.0 * log10(level(g_out, at, k_chord[n] * ratio, 4800) / 0.08 + 1e-9);
            sum += db * db;
            cnt++;
        }
    }
    old = level(g_out, 24000, k_chord[NOTES - 1], 240000); /* the top note at its old pitch, over 5 s */
    double rms = sqrt(sum / cnt);
    printf("  %2d st, tracking %3u: notes off their level by %.2f dB rms, old pitch at %.0f dB\n", -drop, tracking, rms,
           20.0 * log10(old / 0.08 + 1e-9));
    CHECK(rms < max_rms_db);
    CHECK(old < 0.08 * 0.1);
}

static void test_attack_comes_soon(void) {
    printf("an attack out of a ringing note comes through within 15 ms\n");
    double ph = 0.0;
    for (int i = 0; i < N; i++) {
        ph += 6.283185307 * 146.8 / 48000.0;
        int since = i % 31000; /* attacks at every place of the splice cycle */
        g_in[i] = (float)(0.4 * exp(-since / 9000.0) * sin(ph));
    }
    reset();
    play(5u, 11u, 127u, 0, N);
    int worst = 0;
    for (int a = 31000; a + 4800 < N; a += 31000) {
        int i = a;
        while (i < a + 4800 && fabsf(g_out[i]) < 0.2f) i++;
        if (i - a > worst) worst = i - a;
    }
    printf("  latest %.1f ms (the note itself needs up to 3 ms)\n", worst / 48.0);
    CHECK(worst < 15 * 48);
}

static void test_other_models_before_it(void) {
    printf("another Pitch model before or after it changes nothing\n");
    static float want[N];
    for (int i = 0; i < N; i++) g_in[i] = (float)(0.3 * sin(6.283185307 * 196.0 * i / 48000.0));
    for (int sub = 0; sub < 8; sub++) {
        if (sub == 5) continue;
        reset();
        play((uint8_t)sub, 100u, 100u, 0, 48000);
        play(5u, 11u, 127u, 48000, 96000);
        memcpy(want, g_out, sizeof want);
        float pk = 0.0f, step = 0.0f;
        for (int i = 48000 + 2400; i < 95900; i++) {
            if (fabsf(want[i]) > pk) pk = fabsf(want[i]);
            if (fabsf(want[i] - want[i - 1]) > step) step = fabsf(want[i] - want[i - 1]);
        }
        CHECK(pk > 0.25f && pk < 0.36f);
        CHECK(step < 0.012f); /* the sine's own is 0.0073 */
        play((uint8_t)sub, 100u, 100u, 96000, 144000);
        for (int i = 96000; i < 143900; i++) if (!(fabsf(g_out[i]) < 1.5f)) { CHECK(!"finite"); break; }
        CHECK(g_pitch[INST].v1.inited != DROP_OWNS);
    }
}

/* The Drop knob through standard tuning and back, a semitone at a time and in one go: no step in the
 * sound, and at 0 the signal itself again, to the bit. */
static void test_knob_through_standard_tuning(void) {
    printf("the Drop knob to 0 and back is a fade, not a cut\n");
    static const uint8_t k_knob[] = { 0, 11, 0, 21, 11, 0, 127, 0, 53, 0 };
    enum { PART = 9600, FADE = 480 };
    for (int i = 0; i < N; i++) g_in[i] = (float)(0.3 * sin(6.283185307 * 196.0 * i / 48000.0));
    reset();
    for (int k = 0; k < (int)sizeof k_knob; k++) play(5u, k_knob[k], 127u, k * PART, (k + 1) * PART);
    float corner = 0.0f;
    for (int i = PART; i < (int)sizeof k_knob * PART; i++) {
        const float d2 = fabsf(g_out[i] - 2.0f * g_out[i - 1] + g_out[i - 2]);
        if (d2 > corner) corner = d2;
    }
    printf("  sharpest corner %.5f (the note's own 0.0002, an octave's change of slope 0.004)\n", (double)corner);
    CHECK(corner < 0.005f);
    for (int k = 0; k < (int)sizeof k_knob; k++) {
        if (k_knob[k] == 0u) CHECK(!memcmp(g_out + k * PART + FADE, g_in + k * PART + FADE, (PART - FADE) * sizeof(float)));
    }
}

int main(void) {
    printf("a held E minor chord\n");
    test_chord_is_steady(1, 127u, 1.2);
    test_chord_is_steady(1, 0u, 1.8);
    test_chord_is_steady(2, 127u, 2.2);
    test_chord_is_steady(5, 127u, 3.0);
    test_attack_comes_soon();
    test_other_models_before_it();
    test_knob_through_standard_tuning();
    puts(g_failed ? "test_drop_tune: FAILED" : "test_drop_tune: all passed");
    return g_failed;
}
