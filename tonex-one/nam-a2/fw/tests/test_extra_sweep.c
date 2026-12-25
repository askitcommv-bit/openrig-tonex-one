/* A type's setting besides its four knobs under a controller (v1.4.15, #158): no clicks when it moves.
 *      sh fw/tests/run_host_tests.sh
 *
 * The firmware's own effects play a held 227 Hz note while the setting goes up and down the way a pedal sends it.
 * What sounds over 5 kHz meanwhile is compared with the setting held still at each place it passes. */
#define NOTE_HZ 227.0 /* no whole number of half waves in the 25 ms between two steps: a step at a zero crossing is silent */
#define DSP_BLOCK_SIZE 12 /* as on the pedal: a setting takes a step every 0.25 ms */
#include <math.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

#include "../fx.h"
volatile uint32_t g_beat_phase = 0u;
volatile uint32_t g_beat_inc = 0u;
volatile uint8_t  g_beat_held = 0u;
uint8_t           g_fx_beat_cycles[FX_ASSIGNABLE_SLOTS];

#include "../fx_v16.c"
#include "still.h"

static uint8_t g_mock_sdram[4u * 1024u * 1024u];
static size_t  g_mock_off = 0u;
int sdram_ok(void) { return 1; }
void *sdram_alloc(size_t bytes) {
    size_t p = (g_mock_off + 31u) & ~31u;
    if (p + bytes > sizeof(g_mock_sdram)) return NULL;
    g_mock_off = p + bytes;
    return &g_mock_sdram[p];
}

#define PI 3.14159265358979
static int g_failed = 0;
#define CHECK(cond, ...) do { \
    if (!(cond)) { g_failed++; printf("  FAIL %s:%d: ", __FILE__, __LINE__); printf(__VA_ARGS__); printf("\n"); } \
} while (0)

typedef void (*effect_t)(int slot, float *l, float *r, const fx_run_t *b);
static void grabber(int s, float *l, float *r, const fx_run_t *b) { fx_v16_process_grabber(s, l, r, b, 0); }

typedef struct {
    const char *name;
    effect_t    fx;
    int         idx, values; /* which setting; how many choices it has, 0 = a slider */
    uint8_t     p[4];        /* the knobs: what hisses or crushes is down, or a click would hide in it */
} target_t;

#define SETTLE (48000 / DSP_BLOCK_SIZE)      /* 1 s */
#define STEP   (1200 / DSP_BLOCK_SIZE)       /* 25 ms */
#define STEPS  52                            /* 0..127 and back by five */

static uint8_t at_step(const target_t *t, int k) {
    const int up = (k < STEPS / 2) ? k * 5 : (STEPS - 1 - k) * 5;
    return (uint8_t)(t->values ? (up * t->values) / 128 : up);
}

/* The loudest treble (6-pole high-pass, 5 kHz) and the loudest sample, once the note has settled */
static double treble(const target_t *t, int still_at, double *note) {
    fx_v16_reset_all();
    fx_v16_set_preset_flags(0u);
    const fx_block_t b = { 1, 0, { t->p[0], t->p[1], t->p[2], t->p[3] } };
    double z[6] = { 0 }, x1[6] = { 0 }, peak = 0.0;
    const double a = 1.0 / (1.0 + 2.0 * PI * 5000.0 / 48000.0);
    long n = 0;
    *note = 0.0;
    for (int blk = 0; blk < SETTLE + (STEPS + 20) * STEP; blk++) {
        uint8_t ep[4] = { 0, 0, 0, 0 };
        const int k = (blk < SETTLE) ? 0 : (blk - SETTLE) / STEP;
        ep[t->idx] = (still_at >= 0) ? (uint8_t)still_at : at_step(t, (k < STEPS) ? k : STEPS - 1);
        fx_v16_set_ext_p(0, ep);
        float l[DSP_BLOCK_SIZE], r[DSP_BLOCK_SIZE];
        for (int i = 0; i < DSP_BLOCK_SIZE; i++) l[i] = r[i] = 0.05f * (float)sin(2.0 * PI * NOTE_HZ * (double)n++ / 48000.0);
        fx_v16_begin_block();
        t->fx(0, l, r, still(&b));
        for (int i = 0; i < DSP_BLOCK_SIZE; i++) {
            double v = l[i];
            for (int p = 0; p < 6; p++) {
                const double y = a * (z[p] + v - x1[p]);
                x1[p] = v;
                z[p] = y;
                v = y;
            }
            if (blk <= SETTLE / 2) continue;
            if (fabs(v) > peak) peak = fabs(v);
            if (fabs(l[i]) > *note) *note = fabs(l[i]);
        }
    }
    return peak;
}

int main(void) {
    CHECK(fx_v16_init(), "memory");
    static const target_t T[] = {
        { "Galactic Bigness",       fx_v16_process_aw_galactic, 0, 0, { 64, 64, 64, 64 } },
        { "Lo-Fi Reverb Pre-Delay", fx_v16_process_lofi_reverb, 0, 0, { 64, 0, 0, 64 } },
        { "Tape Mode",              fx_v16_process_tape,        1, 3, { 64, 64, 64, 64 } },
        { "Sag Mode",               fx_v16_process_sag,         0, 3, { 64, 64, 64, 64 } },
        { "Volume Collapse",        fx_v16_process_sag,         1, 0, { 64, 64, 64, 64 } },
        { "Micro Looper Grab Mode", grabber,                    0, 3, { 64, 64, 0, 64 } },
        { "Feedback Looper Mode",   fx_v16_process_fb_looper,   0, 3, { 15, 64, 20, 64 } },
        { "Resonator Chord",        fx_v16_process_resonator,   0, 6, { 64, 64, 64, 64 } },
        { "CyberCity Voicing",      fx_v16_process_aw_cybercity, 0, 2, { 64, 64, 0, 64 } },
        { "Slicer Attack / Duty",   fx_v16_process_slicer,      0, 0, { 64, 64, 64, 64 } },
    };
    for (unsigned i = 0; i < sizeof T / sizeof *T; i++) {
        double held = 0.0, note, loud = 0.0;
        for (int v = 0; v < (T[i].values ? T[i].values : 128); v += T[i].values ? 1 : 21) {
            const double h = treble(&T[i], v, &note);
            if (h > held) held = h;
        }
        const double swept = treble(&T[i], -1, &loud);
        const double over = 20.0 * log10(swept / (held + 1e-9)), level = 20.0 * log10(swept / loud);
        printf("  %-24s %+6.1f dB over held still, %6.1f dB against the note\n", T[i].name, over, level);
        CHECK(over < 6.0 || level < -60.0, "%s clicks", T[i].name);
    }
    /* Micro Looper with Scrub up: the loop it froze jumps to other places in itself, and that makes no click either */
    {
        static const target_t scrub = { "Micro Looper Scrub", grabber, 0, 3, { 20, 110, 100, 64 } };
        double note;
        const double level = 20.0 * log10(treble(&scrub, -1, &note) / note);
        printf("  %-24s %6.1f dB against the note\n", scrub.name, level);
        CHECK(level < -55.0, "Scrub clicks");
    }
    if (g_failed) { printf("%d check(s) failed\n", g_failed); return 1; }
    printf("OK\n");
    return 0;
}
