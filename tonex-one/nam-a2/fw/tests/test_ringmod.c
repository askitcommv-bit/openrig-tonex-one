#include <math.h>
#include <stdio.h>
#include <stdlib.h>
#include "../fx_ringmod.c"
#include "../tuner.h"

static tuner_state_t test_tuner_state;

const tuner_state_t* tuner_state(void) {
    return &test_tuner_state;
}

void tuner_track(void) {
}

#define N 48000
static float out[N];
#define CHECK(c) do { if (!(c)) { printf("FAIL line %d\n", __LINE__); exit(1); } } while (0)
static const uint8_t test_ext[4] = { 0, 0, 1, 0 };

static void run(fx_block_t *b, float f_in, float amp) {
    float l[DSP_BLOCK_SIZE], r[DSP_BLOCK_SIZE];
    ringmod_reset_slot(0);
    for (int n = 0; n + DSP_BLOCK_SIZE <= 2 * N; n += DSP_BLOCK_SIZE) {
        for (int i = 0; i < DSP_BLOCK_SIZE; i++)
            l[i] = r[i] = amp * (float)sin(6.283185307179586 * f_in * (n + i) / 48000.0);
        ringmod_process(0, l, r, b, test_ext);
        if (n >= N) for (int i = 0; i < DSP_BLOCK_SIZE; i++) out[n - N + i] = l[i];
    }
}
static double level(double f) {
    double re = 0, im = 0;
    for (int n = 0; n < N; n++) {
        re += out[n] * cos(6.283185307179586 * f * n / 48000.0);
        im += out[n] * sin(6.283185307179586 * f * n / 48000.0);
    }
    return 2.0 * sqrt(re * re + im * im) / N;
}

/* The firmware's own target (fast_exp2), so the model checks continuity, not the knob curve. */
static double hz(int p) { return 20.0f * fast_exp2((float)p * (7.965784f / 127.0f)); }

/* Distorted low E: harmonics of 82.41 Hz through a soft clipper. */
static float guitar(int n) {
    double v = 0;
    for (int h = 1; h <= 8; h++) v += sin(6.283185307179586 * 82.41 * h * n / 48000.0) / h;
    return (float)(0.5 * tanh(3.0 * v));
}

/* Turns the frequency knob mid-note and compares every sample with a double precision model of a
 * phase continuous carrier. A phase reset, a lost sample at a block edge or an unsmoothed jump
 * leaves the model. The window after the jump is short: float smoothing stops < 0.1 Hz short of
 * the target, which drifts the phase over long runs. */
static void knob_jump(int from, int to) {
    enum { AT = 24000, END = AT + 2400 }; /* AT is a multiple of 12 and 48 */
    fx_block_t b = { .enabled = 1, .p = { (uint8_t)from, 127, 64, 0 } };
    float l[DSP_BLOCK_SIZE], r[DSP_BLOCK_SIZE];
    double ph = 0, f = hz(from), x1 = 0, y1 = 0, prev = 0, err = 0, step = 0;
    ringmod_reset_slot(0);
    for (int n = 0; n < END; n += DSP_BLOCK_SIZE) {
        if (n == AT) b.p[0] = (uint8_t)to;
        for (int i = 0; i < DSP_BLOCK_SIZE; i++) l[i] = r[i] = guitar(n + i);
        ringmod_process(0, l, r, &b, test_ext);
        for (int i = 0; i < DSP_BLOCK_SIZE; i++) {
            double x = guitar(n + i);
            f += (hz(b.p[0]) - f) / 481.0; /* 10 ms one-pole */
            y1 = x - x1 + 0.998691 * y1; x1 = x;
            double want = y1 * sin(ph);
            ph = fmod(ph + 6.283185307179586 * f / 48000.0, 6.283185307179586);
            CHECK(l[i] == r[i]);
            if (n + i > AT - 4800) {
                if (fabs(l[i] - want) > err) err = fabs(l[i] - want);
                if (fabs(l[i] - prev) > step) step = fabs(l[i] - prev);
            }
            prev = l[i];
        }
    }
    printf("ringmod: block %d, p0 %d->%d: max error %.5f, max sample step %.3f\n",
           DSP_BLOCK_SIZE, from, to, err, step);
    CHECK(err < 0.01);
}
static void test_pitch_tracking(void) {
    fx_block_t b = { .enabled = 1, .p = { 64, 127, 64, 0 } };
    const uint8_t ext[4] = { 0, 0, 0, 0 };
    float l[DSP_BLOCK_SIZE] = { 0 };
    float r[DSP_BLOCK_SIZE] = { 0 };

    test_tuner_state.freq_hz = 440.0f;
    test_tuner_state.seq = 1;

    ringmod_reset_slot(0);
    ringmod_process(0, l, r, &b, ext);

    float got_hz = g_rm[0].inc / RM_INC_PER_HZ;
    printf("ringmod: tracking 440 Hz, ratio 0.5 -> %.2f Hz\n", got_hz);
    CHECK(fabsf(got_hz - 220.0f) < 0.1f);
}
int main(void) {
    fx_block_t b = { .enabled = 1, .p = { 64, 127, 64, 0 } };
    double fc = 20.0 * pow(2.0, 64 * 7.965784 / 127.0);

    run(&b, 1000.0f, 0.5f);
    CHECK(fabs(level(1000 - fc) - 0.25) < 0.01 && fabs(level(1000 + fc) - 0.25) < 0.01);
    CHECK(level(1000) < 0.002);
    double h3 = level(3 * fc - 1000) / level(1000 - fc);
    printf("ringmod: fc %.1f Hz, carrier 3rd harmonic product %.1f dB\n", fc, 20 * log10(h3 + 1e-12));
    CHECK(h3 < 0.0025);

    b.p[1] = 0; /* dry */
    run(&b, 1000.0f, 0.5f);
    CHECK(fabs(level(1000) - 0.5) < 0.001);

    /* Level: exact end points (dry path, so only the gain acts) */
    b.p[1] = 0;
    const int lv[3] = { 0, 64, 127 };
    const double db[3] = { -12.0, 0.0, 12.0 };
    for (int i = 0; i < 3; i++) {
        b.p[2] = (uint8_t)lv[i];
        run(&b, 1000.0f, 0.2f);
        double got = 20 * log10(level(1000) / 0.2);
        printf("ringmod: p2=%d -> %+.3f dB\n", lv[i], got);
        CHECK(fabs(got - db[i]) < 0.005);
    }

    knob_jump(0, 127);
    knob_jump(127, 0);
    knob_jump(64, 96);
    test_pitch_tracking();
    puts("ringmod: OK");
    return 0;
}
