/* Host unit test for the Harmonizer's second voice (fw/fx.c, Pitch model 6, fx_ext_p[0..2]):
 *   sh fw/tests/run_host_tests.sh
 * Steady notes in A major with a 3rd up and a 4th down: each voice must play its scale note, from the
 * dry guitar (two Harmonizer blocks in a row would shift each other's output too). Balance and Spread
 * must do what they say, and Balance at voice 1 must give exactly the one-voice Harmonizer.
 * Pitch instance 1 runs here (instance 0's ring sits at a fixed device address). */
#include <math.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

#include "../fx.c"
#include "../fx_plate.c"
#include "../fx_spring.c"

int g_ext_itcm = 1;
int sdram_ok(void) { return 0; }
void *sdram_alloc(size_t n) { (void)n; return NULL; }
int cold_code_ready(void) { return 0; }
void acoustic_set_ext_p(int slot_idx, uint8_t depth_cc, uint8_t attack_cc) { (void)slot_idx; (void)depth_cc; (void)attack_cc; }

static int g_failed;
#define CHECK(cond) do { if (!(cond)) { printf("  FAIL %s:%d  %s\n", __FILE__, __LINE__, #cond); g_failed = 1; } } while (0)

#define INST 1
#define SLOT 7
enum { SAMPLES = 48000, SETTLED = 24000 }; /* 1 s, measured over the last half */
static float g_l[SAMPLES], g_r[SAMPLES], g_l1[SAMPLES], g_r1[SAMPLES];

enum { KEY_A = 104, MAJOR = 0, UP_3RD = 73, WET = 127, DUAL = 64 };
enum { V2_OFF = 0, V2_DOWN_4TH = 3, V2_UP_6TH = 8 };

static void play(double hz, uint8_t interval, uint8_t mix, uint8_t v2, uint8_t balance, uint8_t spread, float *l, float *r) {
    fx_block_t b = { 1u, (uint8_t)((FXCAT_PITCH << 3) | 6), { KEY_A, MAJOR, interval, mix } };
    const uint8_t ext[4] = { v2, balance, spread, 0 };
    memset(g_pitch, 0, sizeof(g_pitch));
    memset(g_pitch_buf_b, 0, sizeof(g_pitch_buf_b));
    g_pitch[INST].buf = g_pitch_buf_b;
    fx_set_ext_p(SLOT, ext);
    for (int i = 0; i < SAMPLES; i++) l[i] = r[i] = (float)(0.25 * sin(6.283185307179586 * hz * i / 48000.0));
    for (int i = 0; i + DSP_BLOCK_SIZE <= SAMPLES; i += DSP_BLOCK_SIZE) fx_process_pitch(SLOT, INST, l + i, r + i, &b);
}

/* Level at `hz` against the input's 0.25, over a Hann window */
static double level(const float *x, double hz) {
    double re = 0.0, im = 0.0;
    const int n = SAMPLES - SETTLED;
    for (int i = 0; i < n; i++) {
        double w = 1.0 - cos(6.283185307179586 * i / n), a = 6.283185307179586 * hz * i / 48000.0;
        re += w * x[SETTLED + i] * cos(a);
        im += w * x[SETTLED + i] * sin(a);
    }
    return 2.0 * sqrt(re * re + im * im) / n / 0.25;
}
static double note(int midi) { return 440.0 * pow(2.0, (midi - 69) / 12.0); }

static void test_both_voices_play_their_scale_notes(void) {
    printf("Harmonizer: a 3rd up and a 4th down in A major, each from the dry note\n");
    static const struct { const char *name; int in, up, down; } c[] = {
        { "A3",  57, 61, 52 }, { "B3",  59, 62, 54 }, { "C#4", 61, 64, 56 }, { "D4", 62, 66, 57 },
        { "E4",  64, 68, 59 }, { "F#4", 66, 69, 61 }, { "G#4", 68, 71, 62 }, /* G# down a 4th: D, 6 semitones */
    };
    for (unsigned i = 0; i < sizeof c / sizeof c[0]; i++) {
        play(note(c[i].in), UP_3RD, WET, V2_DOWN_4TH, 0, 0, g_l, g_r);
        const double up = level(g_l, note(c[i].up)), down = level(g_l, note(c[i].down)), dry = level(g_l, note(c[i].in));
        /* what a second Harmonizer after the first would add: the 3rd's own 4th down, near the dry note */
        double other = 0.0;
        for (int m = c[i].down - 7; m <= c[i].up + 7; m++) {
            if (m == c[i].up || m == c[i].down) continue;
            const double v = level(g_l, note(m));
            if (v > other) other = v;
        }
        printf("  %-3s up %.2f  down %.2f  dry %.3f  any other note %.3f\n", c[i].name, up, down, dry, other);
        CHECK(up > 0.8 && up < 1.1);
        CHECK(down > 0.8 && down < 1.1);
        CHECK(dry < 0.05);
        CHECK(other < 0.1);
        CHECK(memcmp(g_l, g_r, sizeof g_l) == 0);
    }
}

static void test_mix_keeps_the_guitar(void) {
    printf("Harmonizer: Mix at half plays the guitar and both voices at full level\n");
    play(note(57), UP_3RD, DUAL, V2_DOWN_4TH, 0, 0, g_l, g_r);
    CHECK(level(g_l, note(57)) > 0.95);
    CHECK(level(g_l, note(61)) > 0.8);
    CHECK(level(g_l, note(52)) > 0.8);
}

static void test_balance(void) {
    printf("Harmonizer: Balance fades one voice, and at voice 1 it is the one-voice Harmonizer exactly\n");
    play(note(57), UP_3RD, DUAL, V2_OFF, 0, 0, g_l1, g_r1);
    play(note(57), UP_3RD, DUAL, V2_DOWN_4TH, 1, 0, g_l, g_r);
    CHECK(memcmp(g_l, g_l1, sizeof g_l) == 0 && memcmp(g_r, g_r1, sizeof g_r) == 0);
    play(note(57), UP_3RD, WET, V2_DOWN_4TH, 127, 0, g_l, g_r);
    CHECK(level(g_l, note(61)) < 0.02);
    CHECK(level(g_l, note(52)) > 0.8);
    play(note(57), UP_3RD, WET, V2_DOWN_4TH, 0, 0, g_l1, g_r1);
    play(note(57), UP_3RD, WET, V2_DOWN_4TH, 64, 0, g_l, g_r); /* 0 = 64 */
    CHECK(memcmp(g_l, g_l1, sizeof g_l) == 0);
}

static void test_spread(void) {
    printf("Harmonizer: Spread at full puts voice 1 left and voice 2 right\n");
    play(note(57), UP_3RD, WET, V2_DOWN_4TH, 0, 127, g_l, g_r);
    CHECK(level(g_l, note(61)) > 0.8 && level(g_l, note(52)) < 0.02);
    CHECK(level(g_r, note(52)) > 0.8 && level(g_r, note(61)) < 0.02);
}

static void test_odd_bytes_are_safe(void) {
    printf("Harmonizer: a voice 2 byte past the last interval plays the last one\n");
    play(note(57), UP_3RD, WET, V2_UP_6TH, 0, 0, g_l1, g_r1);
    play(note(57), UP_3RD, WET, 127, 0, 0, g_l, g_r);
    CHECK(memcmp(g_l, g_l1, sizeof g_l) == 0);
    CHECK(level(g_l, note(66)) > 0.8);
}

int main(void) {
    test_both_voices_play_their_scale_notes();
    test_mix_keeps_the_guitar();
    test_balance();
    test_spread();
    test_odd_bytes_are_safe();
    printf(g_failed ? "test_harmonizer_voices: FAILED\n" : "test_harmonizer_voices: all passed\n");
    return g_failed;
}
