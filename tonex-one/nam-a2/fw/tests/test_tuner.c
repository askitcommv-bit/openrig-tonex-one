/* Host test: the tuner reads true pitch (v1.3.53). Before, its log2 polynomial put G strings 7
 * cents sharp and low / high E 3 cents sharp, so tuning to the pedal left them flat. */
#include <math.h>
#include <stdio.h>
#include <stdlib.h>

#ifndef M_PI /* -std=c11 hides it in glibc */
#define M_PI 3.14159265358979323846
#endif

#include "../tuner.c"

static int fails;

#define CHECK(cond, ...)                                  \
    do {                                                  \
        if (!(cond)) {                                    \
            printf("FAIL %s:%d: ", __FILE__, __LINE__);   \
            printf(__VA_ARGS__);                          \
            printf("\n");                                 \
            fails++;                                      \
        }                                                 \
    } while (0)

/* Plays a sine into a fresh tuner for `blocks` ms and returns its reading. */
static tuner_state_t play(double hz, double amp, int blocks) {
    tuner_init();
    tuner_set_active(1);
    float blk[48];
    double ph = 0.0, inc = 2.0 * M_PI * hz / 48000.0;
    for (int b = 0; b < blocks; b++) {
        for (int i = 0; i < 48; i++) {
            blk[i] = (float)(amp * sin(ph));
            ph += inc;
            if (ph > 2.0 * M_PI) ph -= 2.0 * M_PI;
        }
        tuner_process_48(blk);
    }
    return *tuner_state();
}

static void log2_is_exact(void) {
    double worst = 0.0;
    for (int i = 0; i <= 20000; i++) {
        double x = (38.0 / 440.0) * pow(1350.0 / 38.0, i / 20000.0);
        double err = fabs((double)tuner_log2f((float)x) - log2(x));
        if (err > worst) worst = err;
    }
    CHECK(worst * 1200.0 < 0.001, "log2 off by %.4f cents", worst * 1200.0);
    printf("log2 worst error %.5f cents over 38..1350 Hz\n", worst * 1200.0);
}

static void open_strings_read_zero(void) {
    static const struct { const char *name; double hz; int note; } s[] = {
        { "E2", 82.4069, 40 }, { "A2", 110.0, 45 }, { "D3", 146.8324, 50 },
        { "G3", 195.9977, 55 }, { "G#3", 207.6523, 56 }, { "B3", 246.9417, 59 }, { "E4", 329.6276, 64 },
    };
    for (unsigned i = 0; i < sizeof s / sizeof s[0]; i++) {
        tuner_state_t t = play(s[i].hz, 0.3, 600);
        CHECK(t.locked && t.midi_note == s[i].note, "%s: note %d", s[i].name, t.midi_note);
        CHECK(t.cents >= -1 && t.cents <= 1, "%s: %d cents", s[i].name, t.cents);
        printf("%-4s %3d cents\n", s[i].name, t.cents);
    }
}

static void detuned_reads_its_offset(void) {
    static const int offs[] = { -40, -20, -7, 7, 20, 40 };
    for (unsigned i = 0; i < sizeof offs / sizeof offs[0]; i++) {
        double hz = 195.9977 * pow(2.0, offs[i] / 1200.0); /* G3, the string that read sharpest */
        tuner_state_t t = play(hz, 0.3, 600);
        CHECK(t.locked && t.midi_note == 55, "G3 %+d: note %d", offs[i], t.midi_note);
        CHECK(abs(t.cents - offs[i]) <= 1, "G3 %+d: read %d", offs[i], t.cents);
    }
}

int main(void) {
    log2_is_exact();
    open_strings_read_zero();
    detuned_reads_its_offset();
    if (fails) {
        printf("test_tuner: %d failed\n", fails);
        return 1;
    }
    printf("test_tuner: all passed\n");
    return 0;
}
