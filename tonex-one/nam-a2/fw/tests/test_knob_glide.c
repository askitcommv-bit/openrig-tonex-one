/* A knob under an expression pedal (fx_run.h, #170): it glides to each new setting, ends exactly on it,
 * and the steps of the pedal make no clicks:   sh fw/tests/run_host_tests.sh
 *
 * The effects are the firmware's own. Each knob is swept the way a pedal that sends every fifth value
 * does it, once with the knob jumping there (as before) and once gliding. */
#define NOTE_HZ 227.0 /* no whole number of half waves in the 25 ms between two steps: a step at a zero crossing is silent */
#define DSP_BLOCK_SIZE 12 /* as on the pedal: a knob takes a step every 0.25 ms */
#include <math.h>
#include <stddef.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

#include "../fx.c"
#include "../fx_plate.c"
#include "../fx_spring.c"
#include "../fx_twin.c"
#include "../comp.c"
#include "../cab_ir.c"
#include "../fx_run.h"
#include "../tuner.h"
#include "still.h"
int cold_code_ready(void) { return 0; } /* no cold image on the PC: fx.c leaves fx_v16 alone */

int g_ext_itcm = 0;
int sdram_ok(void) { return 0; }
void *sdram_alloc(size_t bytes) { (void)bytes; return NULL; }
void acoustic_reset_slot(int slot_idx) { (void)slot_idx; }
void feedback_reset_slot(int slot_idx) { (void)slot_idx; }
void dyneq_reset_slot(int slot_idx) { (void)slot_idx; }

#define PI 3.14159265358979
static int g_failed = 0;
static double g_peak_at;
#define CHECK(cond, ...) do { \
    if (!(cond)) { g_failed++; printf("  FAIL %s:%d: ", __FILE__, __LINE__); printf(__VA_ARGS__); printf("\n"); } \
} while (0)

static double ms_of(int blocks) { return 1000.0 * blocks * DSP_BLOCK_SIZE / 48000.0; }

static void a_turned_knob_goes_there_and_stops(void) {
    fx_block_t b = { 1, 0, { 10, 20, 127, 0 } };
    fx_run_t r;
    fx_run_set(&r, &b);
    CHECK(r.k[0] == 10.0f && r.k[2] == 127.0f && !r.moving, "in place at once");
    b.p[0] = 127;
    b.p[2] = 0;
    int blocks = 0, half = 0;
    float up = r.k[0], down = r.k[2], first = 0.0f, most = 0.0f;
    do {
        fx_run_follow(&r, &b);
        CHECK(r.k[0] >= up && r.k[0] <= 127.0f, "up without a bump");
        CHECK(r.k[2] <= down && r.k[2] >= 0.0f, "down without a bump");
        if (!blocks) first = r.k[0] - up;
        if (r.k[0] - up > most) most = r.k[0] - up;
        up = r.k[0];
        down = r.k[2];
        blocks++;
        if (!half && r.k[0] > 68.5f) half = blocks;
    } while (r.moving && blocks < 10000);
    CHECK(r.k[0] == 127.0f && r.k[2] == 0.0f, "ends exactly there");
    CHECK(r.k[1] == 20.0f && r.k[3] == 0.0f, "the others stay");
    CHECK(ms_of(half) < 12.0, "half way in %.1f ms", ms_of(half));
    CHECK(ms_of(blocks) < 90.0, "there in %.1f ms", ms_of(blocks));
    CHECK(first < 0.2f * most, "starts gently: %.2f, later %.2f", first, most);
    b.enabled = 0;
    fx_run_follow(&r, &b);
    CHECK(!r.enabled && r.set.p[0] == 127u, "off, with its settings");
}

typedef void (*effect_t)(int slot, float *l, float *r, const fx_run_t *b);
static void eq(int s, float *l, float *r, const fx_run_t *b)     { fx_process_eq(s, l, r, b); }
static void drive(int s, float *l, float *r, const fx_run_t *b)  { fx_process_drive(s, l, r, b); }
static void drive2(int s, float *l, float *r, const fx_run_t *b) { fx_process_drive2(s, l, r, b); }
static void comp(int s, float *l, float *r, const fx_run_t *b)   { fx_process_comp(s, l, r, b); }
static void filter(int s, float *l, float *r, const fx_run_t *b) { fx_process_filter(s, l, r, b); }
static void cab(int s, float *l, float *r, const fx_run_t *b)    { cab_ir_process(s, l, r, b); }
static void mod2(int s, float *l, float *r, const fx_run_t *b)   { fx_process_mod2(s, l, r, b); }

/* The settings besides the knobs that live in this file (the others: test_extra_sweep.c) */
static fxs_t g_line_l[96128], g_line_r[96128];
static float g_plate_mem[PLATE_SLOW_SAMPLES];
static void delay(int s, float *l, float *r, const fx_run_t *b)  { (void)s; fx_process_delay_trails(0, l, r, b, 1); }
static void reverb(int s, float *l, float *r, const fx_run_t *b) { (void)s; fx_process_reverb_trails(0, l, r, b, 1); }
static void set_tone(size_t at, uint8_t cc) {
    fx_tone_cfg_t t = g_fx_tone;
    ((uint8_t *)&t)[at] = cc;
    fx_set_tone_cfg(&t);
}
static void dly_low(uint8_t cc)  { set_tone(offsetof(fx_tone_cfg_t, dly_lo_cc), cc); }
static void dly_high(uint8_t cc) { set_tone(offsetof(fx_tone_cfg_t, dly_hi_cc), cc); }
static void ducking(uint8_t cc)  { set_tone(offsetof(fx_tone_cfg_t, dly_duck_cc), cc); }
static void rev_low(uint8_t cc)  { set_tone(offsetof(fx_tone_cfg_t, rev_lo_cc), cc); }
static void rev_high(uint8_t cc) { set_tone(offsetof(fx_tone_cfg_t, rev_hi_cc), cc); }
static void spring(uint8_t cc)   { fx_reverb_set_ext_p(0, cc ? cc : 1u, 64u); }
static void eq_level(uint8_t cc) {
    eq_ext_cfg_t c;
    fx_eq_ext_default(&c);
    c.level_cc = cc;
    fx_set_eq_ext_block(0, &c);
}

static void setup_time_fx(void) {
    fx_tone_cfg_t t;
    fx_tone_default(&t);
    fx_set_tone_cfg(&t);
    memset(g_dly, 0, sizeof(g_dly));
    g_dly[0].buf_l = g_line_l;
    g_dly[0].buf_r = g_line_r;
    g_dly[0].dir = 1;
    g_dly[0].len = g_dly[0].max_len = 96128u;
    memset(g_rev, 0, sizeof(g_rev));
    memset(&g_rev_ram, 0, sizeof(g_rev_ram));
    memset(g_plate_mem, 0, sizeof(g_plate_mem));
    g_rev[0].t = &REVRAM->rev_a;
    g_rev[0].plate_mem = g_plate_mem;
}

/* The loudest treble of a held 227 Hz note while knob `n` sweeps. A 6-pole high-pass at 5 kHz leaves
 * the note's own overtones low and a click almost whole. */
static double sweep_treble(effect_t fx, fx_block_t b, int n, int from, int glide) {
    fx_reset_slot_state(0);
    cab_ir_reset(0);
    fx_run_t r;
    b.p[n] = (uint8_t)from;
    fx_run_set(&r, &b);
    double z[6] = { 0 }, x1[6] = { 0 }, peak = 0.0;
    const double a = 1.0 / (1.0 + 2.0 * PI * 5000.0 / 48000.0);
    const int settle = 48000 / DSP_BLOCK_SIZE, step = 1200 / DSP_BLOCK_SIZE; /* 25 ms */
    long t = 0;
    for (int blk = 0; blk < settle + 16 * step; blk++) {
        if (blk >= settle && (blk - settle) % step == 0) b.p[n] = (uint8_t)((b.p[n] + 5u < 127u) ? b.p[n] + 5u : 127u);
        if (glide) fx_run_follow(&r, &b); else fx_run_set(&r, &b);
        float l[DSP_BLOCK_SIZE], rr[DSP_BLOCK_SIZE];
        for (int i = 0; i < DSP_BLOCK_SIZE; i++) l[i] = rr[i] = 0.05f * (float)sin(2.0 * PI * NOTE_HZ * (double)t++ / 48000.0);
        fx(0, l, rr, &r);
        for (int i = 0; i < DSP_BLOCK_SIZE; i++) {
            double v = l[i];
            for (int k = 0; k < 6; k++) {
                const double y = a * (z[k] + v - x1[k]);
                x1[k] = v;
                z[k] = y;
                v = y;
            }
            if (blk > settle / 2 && fabs(v) > peak) peak = fabs(v);
        }
    }
    return 20.0 * log10(peak + 1e-12);
}

/* The same while `set` goes from 0 up to 127 and back, or stands at `held` (>= 0); `note`: the loudest sample */
static double setting_treble(effect_t fx, fx_block_t b, void (*set)(uint8_t), int held, double *note) {
    fx_reset_slot_state(0);
    setup_time_fx();
    const fx_run_t *r = still(&b);
    double z[6] = { 0 }, x1[6] = { 0 }, peak = 0.0;
    const double a = 1.0 / (1.0 + 2.0 * PI * 5000.0 / 48000.0);
    const int settle = 96000 / DSP_BLOCK_SIZE, step = 1200 / DSP_BLOCK_SIZE; /* 2 s, 25 ms */
    long t = 0;
    int last = -1;
    *note = 0.0;
    for (int blk = 0; blk < settle + 72 * step; blk++) {
        const int k = (blk < settle) ? 0 : (blk - settle) / step;
        int cc = (held >= 0) ? held : (k < 26) ? k * 5 : (k < 28) ? 127 : (k < 54) ? (53 - k) * 5 : 0;
        if (cc != last) set((uint8_t)cc);
        last = cc;
        float l[DSP_BLOCK_SIZE], rr[DSP_BLOCK_SIZE];
        for (int i = 0; i < DSP_BLOCK_SIZE; i++) l[i] = rr[i] = 0.05f * (float)sin(2.0 * PI * NOTE_HZ * (double)t++ / 48000.0);
        fx(0, l, rr, r);
        for (int i = 0; i < DSP_BLOCK_SIZE; i++) {
            double v = l[i];
            for (int p = 0; p < 6; p++) {
                const double y = a * (z[p] + v - x1[p]);
                x1[p] = v;
                z[p] = y;
                v = y;
            }
            if (blk <= settle * 3 / 4) continue;
            if (fabs(v) > peak) { peak = fabs(v); g_peak_at = (blk - settle) * DSP_BLOCK_SIZE / 1200.0; }
            if (fabs(l[i]) > *note) *note = fabs(l[i]);
        }
    }
    return 20.0 * log10(peak + 1e-12);
}

static void settings_besides_the_knobs(void) {
    static const struct { const char *name; effect_t fx; fx_block_t b; void (*set)(uint8_t); } T[] = {
        { "Delay Low Cut",      delay,  { 1, 2, { 60, 60, 100, 0 } },  dly_low },
        { "Delay High Cut",     delay,  { 1, 2, { 60, 60, 100, 0 } },  dly_high },
        { "Tape High Cut",      delay,  { 1, 0, { 60, 60, 100, 0 } },  dly_high },
        { "Delay Ducking",      delay,  { 1, 2, { 60, 60, 100, 0 } },  ducking },
        { "Reverb Low Cut",     reverb, { 1, 0, { 64, 64, 64, 64 } },  rev_low },
        { "Reverb High Cut",    reverb, { 1, 0, { 64, 64, 64, 64 } },  rev_high },
        { "Spring Modulation",  reverb, { 1, 2, { 64, 64, 64, 0 } },   spring },
        { "10-band EQ level",   eq,     { 1, 5, { 64, 64, 64, 64 } },  eq_level },
    };
    g_ext_itcm = 1;
    for (unsigned i = 0; i < sizeof T / sizeof *T; i++) {
        double still_db = -240.0, note;
        for (int v = 0; v < 128; v = (v == 126) ? 127 : v + 21) {
            const double h = setting_treble(T[i].fx, T[i].b, T[i].set, v, &note);
            if (h > still_db) still_db = h;
        }
        const double db = setting_treble(T[i].fx, T[i].b, T[i].set, -1, &note), level = db - 20.0 * log10(note);
        printf("  %-18s %+6.1f dB over held still, %6.1f dB against the note (at step %.2f)\n", T[i].name, db - still_db, level, g_peak_at);
        CHECK(db < still_db + 6.0 || level < -60.0, "%s clicks", T[i].name);
    }
    g_ext_itcm = 0;
}

int main(void) {
    a_turned_knob_goes_there_and_stops();
    settings_besides_the_knobs();
    static int16_t ir[CAB_IR_SAMPLES] = { 32767 }; /* a cab that changes nothing: its cuts, level and align delay */
    cab_ir_init();
    cab_ir_load_i16(0, ir, 1.0f / 32767.0f);
    /* db: how much quieter gliding must be; an effect that was as quiet as this already may stay so */
    static const struct { const char *name; effect_t fx; fx_block_t b; int knob; double db; } T[] = {
        { "EQ Bass",          eq,     { 1, 0, { 64, 64, 64, 64 } }, 0, 15.0 },
        { "EQ Mid",           eq,     { 1, 0, { 64, 64, 64, 64 } }, 1, 15.0 },
        { "Drive Level",      drive,  { 1, 0, { 10, 64, 64, 0 } },  2, 12.0 },
        { "Boost Level",      drive2, { 1, 0, { 10, 64, 64, 64 } }, 2, 12.0 },
        { "Comp Sustain",     comp,   { 1, 0, { 56, 48, 20, 64 } }, 0, 15.0 },
        { "Comp Level",       comp,   { 1, 0, { 56, 48, 20, 64 } }, 3, 15.0 },
        { "Comp Ratio",       comp,   { 1, 1, { 90, 64, 40, 64 } }, 1, 12.0 },
        { "FET ratio button", comp,   { 1, 6, { 90, 64, 40, 64 } }, 1, 12.0 },
        { "Cab Low Cut",      cab,    { 1, 0, { 0, 127, 64, 0 } },  0, 15.0 },
        { "Cab High Cut",     cab,    { 1, 0, { 0, 127, 64, 0 } },  1, 15.0 },
        { "Cab Align Delay",  cab,    { 1, 0, { 0, 127, 64, 0 } },  3, 15.0 },
        { "Wah position",     filter, { 1, 2, { 64, 64, 64, 127 } }, 0, 12.0 },
        { "Phaser Mix",       mod2,   { 1, 0, { 10, 64, 64, 40 } }, 2, 12.0 },
    };
    for (unsigned i = 0; i < sizeof T / sizeof *T; i++) {
        const double was = sweep_treble(T[i].fx, T[i].b, T[i].knob, 24, 0), now = sweep_treble(T[i].fx, T[i].b, T[i].knob, 24, 1);
        CHECK(now < was - T[i].db || now < -90.0, "%s: %.1f dB, jumping %.1f dB", T[i].name, now, was);
        printf("  %-16s %6.1f -> %6.1f dB\n", T[i].name, was, now);
    }
    /* A cut that ends where the knob ends */
    const double open = sweep_treble(cab, (fx_block_t){ 1, 0, { 0, 127, 64, 0 } }, 1, 60, 1);
    printf("  Cab High Cut, all the way to off: %.1f dB\n", open);
    CHECK(open < -90.0, "High Cut turned off: %.1f dB", open);
    if (g_failed) { printf("%d check(s) failed\n", g_failed); return 1; }
    printf("OK\n");
    return 0;
}
