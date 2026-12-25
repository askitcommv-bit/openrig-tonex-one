/* Host unit tests for the Feedbacker (FXCAT_FEEDBACK, v1.3.46): fw/feedback.c driven by the real
 * tuner YIN (fw/tuner.c) on a plucked-string model, the way the pedal runs it.
 *   sh fw/tests/run_host_tests.sh
 * Nothing before Onset, a full bloom after it, on pitch at each harmonic; it lets go when the
 * string is muted, moves to a new note, ignores hiss, Hold follows the trigger, and switching it off
 * mid-howl fades out with no click. */
#include <math.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

#include "../tuner.c"

static int g_held;
int freeze_trigger_held(void) { return g_held; }

#include "../feedback.c"
#include "still.h"

static int g_failed;
#define CHECK(cond) do { if (!(cond)) { printf("  FAIL %s:%d  %s\n", __FILE__, __LINE__, #cond); g_failed = 1; } } while (0)

#define SR  48000
#define BLK 48
#define SEC 4
#define N   (SR * SEC)
#define PI2 6.283185307179586

static float g_y[N];     /* what the Feedbacker added (output - input) */
static float g_in[N];

static fx_block_t blk(uint8_t sub, uint8_t lvl, uint8_t onset, uint8_t sens, uint8_t drift) {
    fx_block_t b = { 1u, (uint8_t)((FXCAT_FEEDBACK << 3) | sub), { lvl, onset, sens, drift } };
    return b;
}

/* A plucked string: harmonics 1..4, decaying `decay_db` per second, from t0 (s) to t1 (s). */
static void pluck(double hz, double amp, double t0, double t1, double decay_db) {
    for (int i = (int)(t0 * SR); i < (int)(t1 * SR) && i < N; i++) {
        double t = (double)i / SR - t0;
        double e = amp * pow(10.0, -decay_db * t / 20.0);
        double ph = PI2 * hz * t;
        g_in[i] += (float)(e * (sin(ph) + 0.5 * sin(2 * ph) + 0.25 * sin(3 * ph) + 0.12 * sin(4 * ph)) / 1.6);
    }
}

typedef struct { double t; int on; int held; } event_t;

/* Runs the input through a fresh tuner + Feedbacker slot. `ev` (until t < 0): from time t on, the
 * block is on / off and the trigger held / not. */
static void run(const fx_block_t *b, const event_t *ev) {
    tuner_init();
    feedback_reset_slot(0);
    int on = 1;
    g_held = 0;
    for (int i = 0; i < N; i += BLK) {
        for (const event_t *e = ev; e && e->t >= 0.0; e++) {
            if ((int)(e->t * SR) == i) { on = e->on; g_held = e->held; }
        }
        float l[BLK], r[BLK], dry[BLK];
        for (int j = 0; j < BLK; j++) l[j] = r[j] = dry[j] = g_in[i + j];
        tuner_process_48(dry);
        if (on || feedback_ringing(0)) feedback_process(0, l, r, still(b), on);
        for (int j = 0; j < BLK; j++) {
            CHECK(l[j] == r[j]);
            g_y[i + j] = l[j] - g_in[i + j];
        }
    }
}

static double rms(double t0, double t1) {
    double s = 0;
    int a = (int)(t0 * SR), z = (int)(t1 * SR);
    for (int i = a; i < z; i++) s += (double)g_y[i] * g_y[i];
    return sqrt(s / (z - a));
}

/* Share of the added signal's power within +-1.5 % of hz (Goertzel over a few bins). */
static double share_at(double hz, double t0, double t1) {
    int a = (int)(t0 * SR), z = (int)(t1 * SR), n = z - a;
    double best = 0;
    for (double f = hz * 0.985; f <= hz * 1.015; f += 0.25) {  /* 1 s Hann: main lobe +-2 Hz */
        double re = 0, im = 0;
        for (int i = 0; i < n; i++) {
            double w = 0.5 - 0.5 * cos(PI2 * i / n);
            re += g_y[a + i] * w * cos(PI2 * f * i / SR);
            im += g_y[a + i] * w * sin(PI2 * f * i / SR);
        }
        double p = (re * re + im * im) * 8.0 / ((double)n * n); /* Hann: the sine's power A^2 / 2 */
        if (p > best) best = p;
    }
    double r = rms(t0, t1);
    return best / (r * r + 1e-20);
}

static double db(double x) { return 20.0 * log10(x > 1e-12 ? x : 1e-12); }

static void clear_in(void) { memset(g_in, 0, sizeof g_in); }

static void blooms_after_onset_on_a_held_note(void) {
    clear_in();
    pluck(110.0, 0.4, 0.1, SEC, 4.0);
    fx_block_t b = blk(0, 100, 51, 110, 0);      /* Onset ~400 ms */
    run(&b, NULL);
    double early = rms(0.1, 0.45), late = rms(1.6, 2.4);
    printf("  bloom: before onset %.1f dB, after %.1f dB\n", db(early), db(late));
    CHECK(early < 1e-4);
    CHECK(late > 0.08);
    CHECK(share_at(110.0, 1.6, 2.4) > 0.75);  /* on pitch: mostly the fundamental */
}

static void each_harmonic_sings_on_pitch(void) {
    const double want[4] = { 110.0, 220.0, 330.0, 440.0 };
    for (uint8_t h = 0; h < 4; h++) {
        clear_in();
        pluck(110.0, 0.4, 0.1, SEC, 4.0);
        fx_block_t b = blk(h, 100, 20, 110, 0);
        run(&b, NULL);
        double sh = share_at(want[h], 1.5, 2.5);
        printf("  harmonic %d: %.0f%% of the feedback at %.0f Hz\n", h, 100.0 * sh, want[h]);
        CHECK(sh > 0.75);
    }
    /* A high note's two octaves would scream at 3.5 kHz: it drops an octave */
    clear_in();
    pluck(880.0, 0.3, 0.1, SEC, 4.0);
    fx_block_t b = blk(3, 100, 20, 110, 0);
    run(&b, NULL);
    printf("  880 Hz, two octaves: %.1f dB, %.0f%% at 1760 Hz, %.0f%% at 880, %.0f%% at 3520\n", db(rms(1.5, 2.5)),
           100.0 * share_at(1760.0, 1.5, 2.5), 100.0 * share_at(880.0, 1.5, 2.5), 100.0 * share_at(3520.0, 1.5, 2.5));
    CHECK(share_at(1760.0, 1.5, 2.5) > 0.7);
}

static void lets_go_when_the_string_is_muted(void) {
    clear_in();
    pluck(146.83, 0.4, 0.1, 2.0, 3.0);           /* muted at 2 s */
    fx_block_t b = blk(0, 100, 20, 64, 0);
    run(&b, NULL);
    double held = rms(1.5, 1.9), after = rms(2.35, 2.6);
    printf("  mute: %.1f dB sustained, %.1f dB 350 ms after the mute\n", db(held), db(after));
    CHECK(held > 0.05);
    CHECK(db(after) - db(held) < -40.0);
    CHECK(rms(2.6, SEC) < held * 0.001);        /* and never comes back on its own */

    /* High Sensitivity rides the whole natural decay; low lets go early on the same note */
    clear_in();
    pluck(146.83, 0.4, 0.1, SEC, 12.0);          /* fades 12 dB a second */
    fx_block_t hi = blk(0, 100, 20, 127, 0), lo = blk(0, 100, 20, 0, 0);
    run(&hi, NULL);
    double hi_late = rms(3.0, 3.5);
    run(&lo, NULL);
    double lo_late = rms(3.0, 3.5);
    printf("  sensitivity: at 3 s (-35 dB string) high %.1f dB, low %.1f dB\n", db(hi_late), db(lo_late));
    CHECK(hi_late > 0.02);
    CHECK(lo_late < hi_late * 0.001);
}

static void moves_to_a_new_note(void) {
    clear_in();
    pluck(110.0, 0.4, 0.1, 1.6, 3.0);
    pluck(164.81, 0.4, 1.6, SEC, 3.0);           /* E3 picked at 1.6 s */
    fx_block_t b = blk(0, 100, 30, 110, 0);      /* Onset ~170 ms */
    run(&b, NULL);
    double a = share_at(110.0, 1.1, 1.55), e = share_at(164.81, 2.6, 3.4);
    printf("  note change: A %.0f%% before, E %.0f%% after\n", 100.0 * a, 100.0 * e);
    CHECK(a > 0.75);
    CHECK(e > 0.75);
    CHECK(rms(2.6, 3.4) > 0.05);
}

static void hiss_never_feeds_back(void) {
    clear_in();
    srand(7);
    for (int i = 0; i < N; i++) g_in[i] = (float)(0.0003 * ((double)rand() / RAND_MAX - 0.5));
    fx_block_t b = blk(0, 127, 0, 127, 127);
    run(&b, NULL);
    CHECK(rms(0.0, SEC) < 1e-6);
}

static void hold_follows_the_trigger(void) {
    clear_in();
    pluck(110.0, 0.4, 0.1, SEC, 4.0);
    fx_block_t b = blk(FEEDBACK_SUB_HOLD, 100, 20, 110, 0);
    const event_t ev[] = { { 1.0, 1, 1 }, { 2.5, 1, 0 }, { -1, 0, 0 } };
    run(&b, ev);
    double before = rms(0.3, 0.95), during = rms(1.6, 2.4), after = rms(2.9, 3.5);
    printf("  hold: %.1f / %.1f / %.1f dB before / held / released\n", db(before), db(during), db(after));
    CHECK(before < 1e-4);
    CHECK(during > 0.05);
    CHECK(after < during * 0.01);
}

static void switching_off_fades_without_a_click(void) {
    clear_in();
    pluck(110.0, 0.4, 0.1, SEC, 2.0);
    fx_block_t b = blk(0, 127, 10, 127, 60);
    const event_t ev[] = { { 2.0, 0, 0 }, { -1, 0, 0 } };
    run(&b, ev);
    double before = rms(1.8, 1.99);
    double max_step = 0;
    for (int i = (int)(1.99 * SR); i < (int)(2.3 * SR); i++) {
        double d = fabs((double)g_y[i] - g_y[i - 1]);
        if (d > max_step) max_step = d;
    }
    /* a sine of amplitude A at f moves at most A * 2 pi f / SR per sample: no jump bigger */
    double a = before * sqrt(2.0) * 1.4;
    printf("  off: %.1f dB, biggest step %.4f (sine bound %.4f), %.1f dB 200 ms later\n",
           db(before), max_step, a * PI2 * 330.0 / SR, db(rms(2.2, 2.3)));
    CHECK(before > 0.05);
    CHECK(max_step < a * PI2 * 330.0 / SR);
    CHECK(rms(2.2, 2.3) < before * 0.003);
}

int main(void) {
    printf("test_feedback\n");
    blooms_after_onset_on_a_held_note();
    each_harmonic_sings_on_pitch();
    lets_go_when_the_string_is_muted();
    moves_to_a_new_note();
    hiss_never_feeds_back();
    hold_follows_the_trigger();
    switching_off_fades_without_a_click();
    printf(g_failed ? "test_feedback: FAILED\n" : "test_feedback: all passed\n");
    return g_failed;
}
