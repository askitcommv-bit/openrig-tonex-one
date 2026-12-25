/* Host unit tests for Pitch model 7 (Pitch Glide) in fw/fx.c, built with the host gcc:
 *   sh fw/tests/run_host_tests.sh
 * Switching the block on glides a note up to the Interval over the Rise time; switching it off
 * glides back over the Fall time, then the block goes quiet and the dry signal is untouched.
 * Neither end clicks, no old audio is heard, and without the cold blob's ITCM part the block
 * plays dry. Pitch instance
 * 1 runs here (instance 0's ring sits at a fixed device address). */
#include <math.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

#include "../fx.c"
#include "../fx_plate.c"
#include "../fx_spring.c"
#include "../fx_twin.c"
#include "still.h"
int cold_code_ready(void) { return 0; } /* no cold image on the PC: fx.c leaves fx_v16 alone */

int g_ext_itcm = 1;
int sdram_ok(void) { return 0; }
void *sdram_alloc(size_t n) { (void)n; return NULL; }

static int g_failed;
#define CHECK(cond) do { if (!(cond)) { printf("  FAIL %s:%d  %s\n", __FILE__, __LINE__, #cond); g_failed = 1; } } while (0)

#define INST 1
static long g_t;

static void setup(void) {
    memset(g_pitch, 0, sizeof(g_pitch));
    memset(g_pitch_buf_b, 0, sizeof(g_pitch_buf_b));
    g_pitch[INST].buf = g_pitch_buf_b;
    g_t = 0;
}

/* p0 for a whole number of semitones (-24..+24) */
static uint8_t interval(int semi) { return (uint8_t)(((semi + 24) * 127 + 24) / 48); }

/* Runs n blocks of a 220 Hz sine through the block, on or off (dsp.c calls an Off Pitch Glide
 * too). Output (left) goes to out. */
static void run(fx_block_t *b, int blocks, float *out) {
    float l[48], r[48];
    for (int k = 0; k < blocks; k++) {
        for (int i = 0; i < 48; i++) l[i] = r[i] = 0.4f * sinf(6.2831853f * 220.0f * (float)(g_t + i) / 48000.0f);
        fx_process_pitch(7, INST, l, r, still(b));
        if (out) memcpy(out + k * 48, l, sizeof(l));
        g_t += 48;
    }
}

/* Frequency from rising zero crossings over [from, to). */
static float freq(const float *x, int from, int to) {
    int first = -1, last = -1, n = 0;
    for (int i = from + 1; i < to; i++) {
        if (x[i - 1] < 0.0f && x[i] >= 0.0f) {
            if (first < 0) first = i;
            last = i;
            n++;
        }
    }
    return (n > 1) ? (float)(n - 1) * 48000.0f / (float)(last - first) : 0.0f;
}

static float max_step(const float *x, int from, int to) {
    float m = 0.0f;
    for (int i = from + 1; i < to; i++) {
        float d = fabsf(x[i] - x[i - 1]);
        if (d > m) m = d;
    }
    return m;
}

static void test_glides_up_and_back_down(void) {
    printf("on: a 220 Hz note glides an octave up; off: back down, then the block rests\n");
    setup();
    fx_block_t b = { 1u, 7u, { interval(12), 40u, 40u, 127u } }; /* rise / fall ~200 ms */
    float *y = calloc(48 * 1000, sizeof(float));
    run(&b, 600, y);                         /* 600 ms on */
    float up = freq(y, 400 * 48, 600 * 48);
    printf("  held: %.1f Hz\n", up);
    CHECK(fabsf(up - 440.0f) < 6.0f);
    /* half way through the rise the pitch is in between */
    float mid = freq(y, 120 * 48, 140 * 48);
    printf("  during the rise: %.1f Hz\n", mid);
    CHECK(mid > 250.0f && mid < 420.0f);

    b.enabled = 0u;
    run(&b, 1000, y);                        /* 1 s off */
    CHECK(!g_pitch[INST].glide_active);
    float down = freq(y, 600 * 48, 1000 * 48);
    printf("  after the fall: %.1f Hz\n", down);
    CHECK(fabsf(down - 220.0f) < 3.0f);
    /* resting: exactly the dry sine */
    float l[48], r[48];
    for (int i = 0; i < 48; i++) l[i] = r[i] = 0.4f * sinf(6.2831853f * 220.0f * (float)(g_t + i) / 48000.0f);
    float d0 = l[5];
    fx_process_pitch(7, INST, l, r, still(&b));
    CHECK(l[5] == d0);
    free(y);
}

static void test_no_click_at_either_end(void) {
    printf("no click where the glide starts or where it hands back to the dry signal\n");
    setup();
    fx_block_t b = { 1u, 7u, { interval(-12), 30u, 30u, 127u } };
    float *y = calloc(48 * 1500, sizeof(float));
    float *z = calloc(48 * 1500, sizeof(float));
    run(&b, 500, y);
    b.enabled = 0u;
    run(&b, 1000, y + 500 * 48);
    /* a 220 Hz sine at 0.4 steps at most 0.0115 per sample; an octave down even less */
    float worst = max_step(y, 1, 1500 * 48);
    printf("  largest step %.4f\n", worst);
    CHECK(worst < 0.03f);
    (void)z;
    free(y); free(z);
}

static void test_old_audio_is_never_heard(void) {
    printf("switched on again later: no scrap of the audio from the last time\n");
    setup();
    fx_block_t b = { 1u, 7u, { interval(7), 10u, 10u, 127u } };
    run(&b, 300, NULL);
    b.enabled = 0u;
    run(&b, 300, NULL);
    /* then silence while off, and on again: only that silence may come out */
    float l[48], r[48], pk = 0.0f;
    for (int k = 0; k < 200; k++) {
        memset(l, 0, sizeof(l)); memset(r, 0, sizeof(r));
        fx_process_pitch(7, INST, l, r, still(&b));
    }
    b.enabled = 1u;
    for (int k = 0; k < 100; k++) {
        memset(l, 0, sizeof(l)); memset(r, 0, sizeof(r));
        fx_process_pitch(7, INST, l, r, still(&b));
        for (int i = 0; i < 48; i++) if (fabsf(l[i]) > pk) pk = fabsf(l[i]);
    }
    printf("  peak with silence in: %.5f\n", pk);
    CHECK(pk < 1e-4f);
}

static void test_without_the_itcm_part_it_plays_dry(void) {
    printf("without the cold blob's ITCM part: dry\n");
    setup();
    g_ext_itcm = 0;
    fx_block_t b = { 1u, 7u, { interval(12), 10u, 10u, 127u } };
    float l[48], r[48];
    for (int i = 0; i < 48; i++) l[i] = r[i] = 0.1f * (float)i;
    fx_process_pitch(7, INST, l, r, still(&b));
    for (int i = 0; i < 48; i++) CHECK(l[i] == 0.1f * (float)i);
    CHECK(!g_pitch[INST].glide_active);
    g_ext_itcm = 1;
}

int main(void) {
    test_glides_up_and_back_down();
    test_no_click_at_either_end();
    test_old_audio_is_never_heard();
    test_without_the_itcm_part_it_plays_dry();
    printf(g_failed ? "test_pitch_glide: FAILED\n" : "test_pitch_glide: all passed\n");
    return g_failed;
}
