/* Host unit tests for the Twin Echo (Delay sub-model 8, fw/fx_twin.c) as fw/fx.c plays it:
 *   sh fw/tests/run_host_tests.sh
 * Where the echoes fall, the turned phase, the swing of the modulation, that both feedbacks up can't run away or
 * build up an offset, how loud it is, and that no setting, no change of type (between any two Delays) and no end of a
 * tail clicks. */
#define DSP_BLOCK_SIZE 12 /* as on the pedal */
#include <math.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

#include "../fx.c"
#include "../fx_plate.c"
#include "../fx_spring.c"
#include "../fx_twin.c"
#include "still.h"
#define TT_RO
#include "../type_table.h"
static int g_cold = 1;
int cold_code_ready(void) { return g_cold; }
int g_ext_itcm = 1;

/* ---- stubs (only reached through functions the linker drops) --------------------------- */
int sdram_ok(void) { return 1; }
static int g_no_twin_memory;
/* As after power-up: full of loud noise nobody may hear */
void *sdram_alloc(size_t n) {
    if (g_no_twin_memory && n == TWIN_LINE * sizeof(fxs_t)) return NULL;
    fxs_t *p = malloc(n);
    uint32_t seed = 1u;
    for (size_t i = 0; i < n / sizeof(fxs_t); i++) {
        seed = seed * 1664525u + 1013904223u;
        p[i] = fxs_st((float)(int32_t)seed * (0.9f / 2147483648.0f));
    }
    return p;
}

#define PI 3.14159265358979
static int g_failed;
#define CHECK(cond, ...) do { \
    if (!(cond)) { g_failed++; printf("  FAIL %s:%d: ", __FILE__, __LINE__); printf(__VA_ARGS__); printf("\n"); } \
} while (0)

enum { RATE = 1, SAT = 2, SPACE = 3 };
static const uint8_t PLAIN[4] = { 0, 1, 1, TWIN_3_4 }; /* slowest, no saturation */
static const char *const SPACE_NAME[TWIN_SPACINGS] = { "3/4", "2/3", "1/2", "0.62" };

static fx_block_t twin(uint8_t time, uint8_t fb, uint8_t mix, uint8_t depth) {
    return (fx_block_t){ 1u, FX_MODEL_TWIN_ECHO, { time, fb, mix, depth } };
}

static void setup(const uint8_t ext_p[4]) {
    for (int k = 0; k < FX_TIME_INSTANCES; k++) {
        free(g_dly_sdram_l[k]);   g_dly_sdram_l[k] = NULL;
        free(g_dly_sdram_r[k]);   g_dly_sdram_r[k] = NULL;
        free(g_twin_sdram[k][0]); g_twin_sdram[k][0] = NULL;
        free(g_twin_sdram[k][1]); g_twin_sdram[k][1] = NULL;
    }
    g_dly_sdram_ok = (uint8_t)dly_sdram_claim();
    dly_layout_reset();
    memset(&g_fx_tone, 0, sizeof g_fx_tone);
    memset(&g_dly_lo_bq, 0, sizeof g_dly_lo_bq);
    memset(&g_dly_hi_bq, 0, sizeof g_dly_hi_bq);
    g_time_lvl = g_time_lvl_inv = 1.0f;
    fx_set_delay_needs(1u, 0u);
    fx_delay_set_ext_p(0, ext_p);
}

/* One block of xl / xr through instance 0. Without the dry signal in the output. */
static void block2(const fx_block_t *b, const float *xl, const float *xr, float *wl, float *wr, int input_en) {
    float l[DSP_BLOCK_SIZE], r[DSP_BLOCK_SIZE];
    memcpy(l, xl, sizeof l);
    memcpy(r, xr, sizeof r);
    fx_process_delay_trails(0, l, r, still(b), input_en);
    for (int i = 0; i < DSP_BLOCK_SIZE; i++) {
        wl[i] = l[i] - xl[i];
        wr[i] = r[i] - xr[i];
    }
}
static void block(const fx_block_t *b, const float *x, float *wl, float *wr, int input_en) { block2(b, x, x, wl, wr, input_en); }

static void run(const fx_block_t *b, const float *x, float *wl, float *wr, int n) {
    for (int o = 0; o + DSP_BLOCK_SIZE <= n; o += DSP_BLOCK_SIZE) block(b, x + o, wl + o, wr + o, 1);
}

static float *zeros(int n) { return calloc((size_t)n, sizeof(float)); }

/* A 4 ms burst of 1 kHz */
static void burst(float *x, int at, float level) {
    for (int i = 0; i < 192; i++) x[at + i] = level * (float)(sin(2.0 * PI * 1000.0 * i / 48000.0) * sin(PI * i / 192.0));
}

/* How much of the burst is in w around `at` (1 = the burst as it went in, negative: phase turned) and where */
static double find(const float *w, const float *x, int from, int at, int reach, int *where) {
    double best = 0.0, own = 0.0;
    for (int i = 0; i < 192; i++) own += (double)x[from + i] * x[from + i];
    for (int d = at - reach; d <= at + reach; d++) {
        double s = 0.0;
        for (int i = 0; i < 192; i++) s += (double)w[d + i] * x[from + i];
        if (fabs(s) > fabs(best)) { best = s; *where = d; }
    }
    return best / own;
}

static double rms(const float *x, int n) {
    double s = 0.0;
    for (int i = 0; i < n; i++) s += (double)x[i] * x[i];
    return sqrt(s / n);
}

/* The loudest thing over 5 kHz on either side, and how loud the whole gets: a click against the note */
typedef struct { double x[2][6], y[2][6], peak, note; } ear_t;
static void listen(ear_t *h, const float *l, const float *r) {
    const double a = 1.0 / (1.0 + 2.0 * PI * 5000.0 / 48000.0);
    for (int i = 0; i < DSP_BLOCK_SIZE; i++) {
        for (int c = 0; c < 2; c++) {
            double w = c ? r[i] : l[i];
            h->note = fmax(h->note, fabs(w));
            for (int p = 0; p < 6; p++) {
                const double y = a * (h->y[c][p] + w - h->x[c][p]);
                h->x[c][p] = w; h->y[c][p] = y; w = y;
            }
            h->peak = fmax(h->peak, fabs(w));
        }
    }
}
static double click(const ear_t *h) { return 20.0 * log10((h->peak + 1e-12) / (h->note + 1e-9)); }

/* A held note, another one on each side */
static void held_note(long blk, float level, float *l, float *r) {
    for (int i = 0; i < DSP_BLOCK_SIZE; i++) {
        const double t = (double)(blk * DSP_BLOCK_SIZE + i) / 48000.0;
        l[i] = level * (float)sin(2.0 * PI * 220.0 * t);
        r[i] = level * (float)sin(2.0 * PI * 331.0 * t);
    }
}

static fx_block_t delay(uint8_t type, uint8_t time, uint8_t fb, uint8_t mix, uint8_t p3) {
    return (fx_block_t){ 1u, type == FXDLY_TWIN ? FX_MODEL_TWIN_ECHO : (uint8_t)((FXCAT_DELAY << 3) | type), { time, fb, mix, p3 } };
}

/* ---- the number it goes by --------------------------------------------------------------- */

static void test_number(void) {
    printf("one number is the Twin Echo in every slot (another the IR Reverb), and every other number is what it was\n");
    for (int blk = 0; blk < FX_NUM_BLOCKS; blk++) {
        const uint8_t def = fx_default_cat((uint8_t)blk);
        for (int m = 0; m < 128; m++) {
            const uint8_t cat = fx_effective_cat((uint8_t)blk, (uint8_t)m), sub = fx_sub_model((uint8_t)m);
            if (m == FX_MODEL_TWIN_ECHO) {
                CHECK(sub == FXDLY_TWIN && cat == (def ? FXCAT_DELAY : 0u), "block %d", blk);
                continue;
            }
            if (m == FX_MODEL_IR_REVERB) {
                CHECK(sub == FXEXT_CONV_REVERB && cat == (def ? FXCAT_EXT : 0u), "block %d IR Reverb", blk);
                continue;
            }
            const uint8_t ov = (uint8_t)(m >> 3);
            CHECK(sub == (m & 7) && cat == (def == 0u ? 0u : ov ? ov : def), "block %d model %d", blk, m);
        }
    }
    CHECK(fx_type_of(FX_DELAY, 3u) == ((FXCAT_DELAY << 3) | 3u), "own category");
    for (int blk = 0; blk < FX_NUM_BLOCKS; blk++) {
        if (!fx_default_cat((uint8_t)blk)) continue;
        for (int m = 0; m < 256; m++) {
            const uint8_t raw = (uint8_t)m, seven = raw & 127u, type = fx_type_of((uint8_t)blk, raw);
            CHECK(type < 128u && type == fx_type_of((uint8_t)blk, seven), "block %d byte %d: seven bits", blk, m);
            CHECK((type == FX_MODEL_TWIN_ECHO) == (seven == FX_MODEL_TWIN_ECHO), "block %d byte %d: only its own number", blk, m);
            const uint8_t spelt = seven >> 3 ? seven : (uint8_t)(fx_default_cat((uint8_t)blk) << 3 | seven);
            CHECK((type == FX_MODEL_IR_REVERB) == (seven == FX_MODEL_IR_REVERB), "block %d byte %d: only the IR Reverb's number", blk, m);
            const int no_gate = seven != FX_MODEL_TWIN_ECHO && seven != FX_MODEL_IR_REVERB && spelt >> 3 == FXCAT_GATE &&
                                (spelt & 7) > 2 && (spelt & 7) != FXGATE_SOFT;
            CHECK(type == (no_gate ? FXCAT_GATE << 3 : spelt), "block %d byte %d is type %d", blk, m, type);
        }
    }
}

/* ---- where the echoes fall --------------------------------------------------------------- */

static void test_pattern(void) {
    printf("without Feedback: echo 1, echo 2 and echo 1 once more through echo 2\n");
    static const double AT[TWIN_SPACINGS] = { 0.75, 2.0 / 3.0, 0.5, 0.618034 };
    for (uint8_t s = 0; s < TWIN_SPACINGS; s++) {
        const uint8_t ep[4] = { 0, 1, 1, s };
        setup(ep);
        const fx_block_t b = twin(40, 0, 127, 0);
        const int T = (int)(dly_time_ms(&b) * 48.0f), n = 3 * T / 12 * 12;
        float *x = zeros(n), *l = zeros(n), *r = zeros(n);
        for (int i = 0; i < 2400; i += 12) block(&b, x, l, r, 1); /* the mix is up */
        burst(x, 0, 0.1f);
        run(&b, x, l, r, n);
        const double want[3] = { AT[s] * T, T, (1.0 + AT[s]) * T };
        printf("  %-4s", SPACE_NAME[s]);
        for (int e = 0; e < 3; e++) {
            int at = 0;
            const double g = find(l, x, 0, (int)want[e], 480, &at) / TWIN_OUT;
            printf("  %6.1f ms %+.2f", at / 48.0, g);
            CHECK(fabs(at - want[e]) < 12.0, "%s echo %d at %d, not %.0f", SPACE_NAME[s], e, at, want[e]);
            CHECK(e == 0 ? (g > 0.7 && g < 1.1) : e == 1 ? (g < -0.6 && g > -1.1) : (g < -0.35 && g > -0.60),
                  "%s echo %d: %.2f", SPACE_NAME[s], e, g);
        }
        printf("\n");
        CHECK(rms(l, (int)want[0] - 480) == 0.0, "nothing before the first echo");
        free(x); free(l); free(r);
    }
}

static void test_sides(void) {
    printf("left and right stay apart\n");
    for (int side = 0; side < 2; side++) {
        setup(PLAIN);
        const fx_block_t b = twin(40, 60, 127, 0);
        const int T = (int)(dly_time_ms(&b) * 48.0f), n = 3 * T / 12 * 12;
        float *x = zeros(n), *none = zeros(n), *w[2] = { zeros(n), zeros(n) };
        for (int i = 0; i < 2400; i += 12) block(&b, none, w[0], w[1], 1);
        burst(x, 0, 0.1f);
        for (int o = 0; o < n; o += 12) block2(&b, side ? none + o : x + o, side ? x + o : none + o, w[0] + o, w[1] + o, 1);
        int at;
        CHECK(find(w[side], x, 0, (int)(0.75 * T), 96, &at) > 0.3, "side %d plays its own", side);
        CHECK(rms(w[1 - side], n) == 0.0, "side %d is heard on the other", side);
        free(x); free(none); free(w[0]); free(w[1]);
    }
}

static void test_feedback(void) {
    printf("Feedback repeats each echo in its own time\n");
    setup(PLAIN);
    const fx_block_t b = twin(30, 64, 127, 0);
    const int T = (int)(dly_time_ms(&b) * 48.0f), n = 5 * T / 12 * 12;
    float *x = zeros(n), *l = zeros(n), *r = zeros(n);
    for (int i = 0; i < 4800; i += 12) block(&b, x, l, r, 1);
    burst(x, 0, 0.1f);
    run(&b, x, l, r, n);
    int at;
    const double once = find(l, x, 0, (int)(0.75 * T), 96, &at), twice = find(l, x, 0, (int)(1.5 * T), 96, &at);
    printf("  echo 1 %.2f, then %.2f\n", once, twice);
    CHECK(twice > 0.35 * once && twice < 0.55 * once, "a feedback of 48 %%");
    free(x); free(l); free(r);
    /* it moves within a block, too: echoes held at one level go into the lines as a slope */
    twin_t *T1 = &g_dly[0].twin;
    twin_line_t one = { g_twin_sdram[0][0], g_twin_sdram[0][1], TWIN_LINE, 0, 0 };
    twin_line_t two = { g_dly_sdram_l[0], g_dly_sdram_r[0], DELAY_SDRAM_SAMPLES, 0, 0 };
    const float none[DSP_BLOCK_SIZE] = { 0 };
    twin_wet_t wet;
    for (int k = 0; k < 4 * DSP_BLOCK_SIZE; k++) wet[k / 24][k / 12 % 2][k % 12] = 0.4f;
    memset(T1, 0, sizeof *T1);
    twin_write(T1, &one, &two, none, none, wet, 0.0f, 0.9f, 1.0f);
    for (int i = 1; i < DSP_BLOCK_SIZE; i++) {
        CHECK(fabsf(one.l[i] - one.l[i - 1] - 0.03f) < 0.002f && fabsf(two.r[i] - two.r[i - 1] - 0.03f) < 0.002f, "sample %d", i);
    }
}

static void test_longest(void) {
    printf("two seconds with all of the modulation fit both lines\n");
    const uint8_t ep[4] = { 0, 127, 1, TWIN_3_4 };
    setup(ep);
    const fx_block_t b = twin(127, 100, 127, 127);
    CHECK(g_dly[0].len == DELAY_SDRAM_SAMPLES, "line");
    CHECK(0.75f * 96000.0f + 0.5f * TWIN_SWING1 + 2.0f * 48.0f <= (float)TWIN_LINE, "echo 1");
    CHECK(96000.0f + 0.5f * TWIN_SWING2 + 2.0f * 48.0f <= (float)DELAY_SDRAM_SAMPLES, "echo 2");
    const int n = 6 * 48000;
    float *x = zeros(n), *l = zeros(n), *r = zeros(n);
    burst(x, 0, 0.3f);
    run(&b, x, l, r, n); /* the address sanitizer watches */
    CHECK(rms(l + 72000 - 480, 1440) > 0.01, "echo 1 at 1.5 s");
    CHECK(rms(l + 4800, 60000) < 1e-5, "nothing before it");
    free(x); free(l); free(r);
}

/* ---- modulation --------------------------------------------------------------------------- */

/* The delay a held tone has in each line, from its phase: mean, how far it swings and how far the right side is
 * from the left in the swing's own cycle */
static void swing(uint8_t rate, uint8_t depth, int echo, double *ms, double *hz, double *apart) {
    const uint8_t ep[4] = { 0, rate, 1, TWIN_3_4 };
    setup(ep);
    const fx_block_t b = twin(20, 0, 127, depth);
    const float t2 = (float)(uint32_t)(dly_time_ms(&b) * 48.0f);
    twin_t *T = &g_dly[0].twin;
    T->set = g_dly[0].twin_to; /* no Delay runs around it here */
    static float hist[2][48000 * 12 / 12];
    /* read the line back: a ramp in it shows the delay itself */
    twin_line_t one = { g_twin_sdram[0][0], g_twin_sdram[0][1], TWIN_LINE, 0, 0 };
    twin_line_t two = { g_dly_sdram_l[0], g_dly_sdram_r[0], DELAY_SDRAM_SAMPLES, 0, DELAY_SDRAM_SAMPLES };
    twin_wet_t wet;
    twin_read(T, &one, &two, (uint32_t)t2, depth / 127.0f, wet);
    const int blocks = 48000 * 11 / 12;
    for (int k = 0; k < blocks; k++) {
        T->heard = TWIN_LINE; /* the ramp is all its own */
        const twin_line_t *ln = echo ? &two : &one;
        const uint32_t w = echo ? 0u : T->wr;
        for (uint32_t d = 1000; d < 12000; d++) { /* the value is how old it is */
            const uint32_t p = (w + ln->len - d) % ln->len;
            if (k == 0) ln->l[p] = ln->r[p] = fxs_st((float)d * (1.0f / 16384.0f));
        }
        for (int e = 0; e < 2; e++) for (int c = 0; c < 2; c++) T->lp[e][c] = 0.0f;
        twin_read(T, &one, &two, (uint32_t)t2, depth / 127.0f, wet);
        for (int c = 0; c < 2; c++) hist[c][k] = wet[echo][c][0] / TWIN_LP * 16384.0f;
    }
    double lo = 1e9, hi = -1e9;
    for (int k = 0; k < blocks; k++) { if (hist[0][k] < lo) lo = hist[0][k]; if (hist[0][k] > hi) hi = hist[0][k]; }
    *ms = (hi - lo) / 48.0;
    const double mid = 0.5 * (hi + lo);
    int up[2] = { -1, -1 }, last = -1, count = 0;
    for (int c = 0; c < 2; c++) {
        for (int k = 1; k < blocks; k++) {
            if (hist[c][k - 1] <= mid && hist[c][k] > mid) {
                if (c == 0) { if (up[0] < 0) up[0] = k; last = k; count++; }
                else if (up[1] < 0 && k >= up[0]) up[1] = k;
            }
        }
    }
    *hz = (count > 1) ? (count - 1) * 4000.0 / (last - up[0]) : 0.0;
    *apart = (*hz > 0.0) ? 360.0 * (up[1] - up[0]) / 4000.0 * *hz : -1.0;
}

static void test_modulation(void) {
    printf("Mod Depth swings echo 1 by 4.5 ms and echo 2 by 7.5, Mod Rate from 0.1 to 10 Hz\n");
    double ms, hz, apart;
    static const uint8_t RATES[] = { 1, 33, 45, 64, 96, 127 };
    for (unsigned i = 0; i < sizeof RATES; i++) {
        const double want = 0.1 * pow(100.0, (RATES[i] - 1) / 126.0);
        for (int e = 0; e < 2; e++) {
            swing(RATES[i], 127, e, &ms, &hz, &apart);
            printf("  Rate %3d echo %d: %5.2f ms, %5.2f Hz, sides %3.0f degrees apart\n", RATES[i], e + 1, ms, hz, apart);
            CHECK(fabs(ms - (e ? 7.5 : 4.5)) < 0.2, "swing %.2f", ms);
            if (RATES[i] > 1) CHECK(fabs(hz / want - 1.0) < 0.03, "rate %.2f, not %.2f", hz, want);
            if (RATES[i] == 1) continue; /* too slow to tell */
            const double part = e ? 0.5 - 0.5 * cos(4.0 * PI * (RATES[i] - 1) / 126.0) : 1.0; /* of a quarter turn */
            const double off = fmod(fabs(apart - (e ? 360.0 - 90.0 * part : 90.0)) , 360.0);
            CHECK(fmin(off, 360.0 - off) < 8.0, "echo %d: %.0f degrees, part %.2f", e + 1, apart, part);
        }
    }
    swing(64, 0, 1, &ms, &hz, &apart);
    CHECK(ms < 0.01, "Depth 0 stands still: %.3f", ms);
}

/* ---- saturation --------------------------------------------------------------------------- */

/* First echo of a held tone at `level`: its level, dB */
static double held(uint8_t sat, double hz, float level) {
    const uint8_t ep[4] = { 0, 1, sat, TWIN_3_4 };
    setup(ep);
    const fx_block_t b = twin(20, 0, 127, 0);
    const int T = (int)(dly_time_ms(&b) * 48.0f), n = T / 12 * 12;
    float *x = zeros(n), *l = zeros(n), *r = zeros(n);
    for (int i = 0; i < n; i++) x[i] = level * (float)sin(2.0 * PI * hz * i / 48000.0);
    run(&b, x, l, r, n);
    const double e = 20.0 * log10(rms(l + n - 960, 960) * sqrt(2.0) / (level * TWIN_OUT) + 1e-9);
    free(x); free(l); free(r);
    return e;
}

static void test_saturation(void) {
    printf("Saturation presses loud notes together and takes the top off, at about the same loudness\n");
    static const uint8_t SATS[] = { 1, 38, 64, 127 };
    double comp[4], top[4];
    for (int i = 0; i < 4; i++) {
        const double quiet = held(SATS[i], 440.0, 0.03f), mid = held(SATS[i], 440.0, 0.3f), loud = held(SATS[i], 440.0, 0.9f);
        comp[i] = quiet - loud;
        top[i] = held(SATS[i], 5000.0, 0.03f) - quiet;
        printf("  %3d: at 0.03 %+5.1f dB, at 0.3 %+5.1f, at 0.9 %+5.1f; 5 kHz %+5.1f\n", SATS[i], quiet, mid, loud, top[i]);
        CHECK(fabs(mid) < 1.6, "a normal note keeps its level: %.1f", mid);
        CHECK(quiet < 8.5, "hiss: %.1f", quiet);
    }
    CHECK(comp[0] < 2.0, "none at the bottom: %.1f", comp[0]);
    CHECK(comp[1] > comp[0] && comp[2] > comp[1] && comp[3] > comp[2] + 1.0, "more and more");
    CHECK(top[0] > -9.0 && top[0] < -6.0 && top[3] < top[0] - 3.0 && top[2] < top[1], "the low-pass closes");
    /* The guitar's low-pass (6.0 .. 2.0 kHz) and the echo's own (3.1 kHz) in a row */
    static const struct { uint8_t sat; double hz; } CORNER[] = { { 1, 6000.0 }, { 64, 3464.1 }, { 127, 2000.0 } };
    for (int i = 0; i < 3; i++) {
        const double c = TWIN_LP, w = 2.0 * PI * CORNER[i].hz / 48000.0;
        const double own = 20.0 * log10(c / sqrt(1.0 - 2.0 * (1.0 - c) * cos(w) + (1.0 - c) * (1.0 - c)));
        const double down = held(CORNER[i].sat, CORNER[i].hz, 0.003f) - held(CORNER[i].sat, 100.0, 0.003f) - own;
        printf("  %3d: guitar %.2f dB at %.0f Hz, echo's own %.2f\n", CORNER[i].sat, down, CORNER[i].hz, own);
        CHECK(fabs(down + 3.01) < 0.15, "%.2f dB at %.0f Hz", down, CORNER[i].hz);
    }
    {
        const double c = TWIN_LP, w = 2.0 * PI * 3101.0 / 48000.0;
        const double own = 20.0 * log10(c / sqrt(1.0 - 2.0 * (1.0 - c) * cos(w) + (1.0 - c) * (1.0 - c)));
        CHECK(fabs(own + 3.01) < 0.03, "loop LP -3 dB at 3101 Hz: %.2f dB", own);
        const double def_tilt = held(TWIN_SAT_DEFAULT, 4750.0, 0.003f) - held(TWIN_SAT_DEFAULT, 500.0, 0.003f);
        printf("  default sat %u: 1st repeat 4750 vs 500 Hz = %+.2f dB\n", TWIN_SAT_DEFAULT, def_tilt);
        CHECK(def_tilt > -9.5 && def_tilt < -7.0, "default tilt %.2f dB", def_tilt);
    }
    const uint8_t unset[4] = { 0, 0, 0, 0 }, set[4] = { 0, TWIN_RATE_DEFAULT, TWIN_SAT_DEFAULT, TWIN_3_4 };
    const fx_block_t b = twin(20, 60, 100, 60);
    const int n = 24000;
    float *x = zeros(n), *l = zeros(n), *r = zeros(n), *l2 = zeros(n);
    burst(x, 0, 0.3f);
    setup(unset); run(&b, x, l, r, n);
    setup(set);   run(&b, x, l2, r, n);
    CHECK(!memcmp(l, l2, (size_t)n * sizeof(float)), "never set = the defaults");
    free(x); free(l); free(r); free(l2);
}

/* ---- it can't run away ---------------------------------------------------------------------- */

static void test_stable(void) {
    printf("full Feedback with loud chords stays in bounds, holds no offset and dies away\n");
    for (uint8_t s = 0; s < TWIN_SPACINGS; s++) {
        const uint8_t ep[4] = { 0, 64, 127, s };
        setup(ep);
        const fx_block_t b = twin(20, 127, 127, 64);
        float x[DSP_BLOCK_SIZE], l[DSP_BLOCK_SIZE], r[DSP_BLOCK_SIZE];
        double peak = 0.0, mean = 0.0, end = 0.0;
        long k = 0;
        const int play = 20 * 4000, all = 80 * 4000;
        for (int blk = 0; blk < all; blk++) {
            for (int i = 0; i < DSP_BLOCK_SIZE; i++, k++) {
                double v = 0.0;
                if (blk < play) for (int h = 0; h < 4; h++) v += 0.24 * sin(2.0 * PI * (110.0 + 83.0 * h) * k / 48000.0);
                x[i] = (float)(v + (blk < play ? 0.02 : 0.0));
            }
            block(&b, x, l, r, 1);
            for (int i = 0; i < DSP_BLOCK_SIZE; i++) {
                if (fabsf(l[i]) > peak) peak = fabsf(l[i]);
                if (blk >= play - 4000 && blk < play) mean += l[i] / 48000.0;
                if (blk >= all - 4000 && fabsf(l[i]) > end) end = fabsf(l[i]);
            }
        }
        printf("  %-4s peak %.2f, offset %+.4f, a minute later %.5f\n", SPACE_NAME[s], peak, mean, end);
        CHECK(peak < 2.0 && isfinite(peak), "%.2f", peak);
        CHECK(fabs(mean) < 0.03 * peak, "offset %.4f", mean); /* what the ceiling itself makes of a lopsided wave */
        CHECK(end < 0.01, "it dies away");
    }
}

static void test_offset(void) {
    printf("a lopsided wave held at full Feedback leaves no offset\n");
    for (uint8_t s = 0; s < TWIN_SPACINGS; s++) {
        const uint8_t ep[4] = { 0, 45, 38, s };
        setup(ep);
        const fx_block_t b = twin(20, 127, 127, 0);
        double mean = 0.0, in_line = 0.0;
        for (long blk = 0; blk < 120000; blk++) {
            float x[DSP_BLOCK_SIZE], l[DSP_BLOCK_SIZE], r[DSP_BLOCK_SIZE];
            for (int i = 0; i < DSP_BLOCK_SIZE; i++) x[i] = fmod((blk * 12 + i) * 110.0 / 48000.0, 1.0) < 0.25 ? 0.4f : -0.4f / 3.0f;
            block(&b, x, l, r, 1);
            for (int i = 0; i < DSP_BLOCK_SIZE && blk >= 100000; i++) mean += l[i] / 240000.0;
        }
        for (int i = 0; i < 90000; i++) in_line += g_dly[0].buf_l[i] / 90000.0;
        printf("  %-4s heard %+.4f, in the line %+.4f\n", SPACE_NAME[s], mean, in_line);
        CHECK(fabs(mean) < 0.003 && fabs(in_line) < 0.003, "offset");
    }
}

static void test_loudness(void) {
    printf("at the same knobs it is as loud as the other Delays\n");
    double db[9], low = 0.0, high = -99.0;
    for (int t = 0; t < 9; t++) {
        setup((const uint8_t[4]){ 0 });
        const fx_block_t b = delay((uint8_t)t, 48, 54, 127, 40);
        double sum = 0.0;
        long k = 0;
        for (int blk = 0; blk < 48000; blk++) { /* plucks, 2.5 a second */
            float x[DSP_BLOCK_SIZE], l[DSP_BLOCK_SIZE], r[DSP_BLOCK_SIZE];
            for (int i = 0; i < DSP_BLOCK_SIZE; i++, k++) {
                const double at = (double)(k % 19200) / 48000.0;
                x[i] = (float)(0.5 * exp(-5.0 * at) * (sin(2.0 * PI * 196.0 * at) + 0.4 * sin(2.0 * PI * 392.0 * at)));
            }
            block(&b, x, l, r, 1);
            for (int i = 0; i < DSP_BLOCK_SIZE && blk >= 12000; i++) sum += l[i] * l[i] / (36000.0 * 12.0);
        }
        db[t] = 10.0 * log10(sum);
        printf(" %.1f", db[t]);
        if (t < 8 && t != 6) { low = fmin(low, db[t]); high = fmax(high, db[t]); } /* a 4-Tap shares it out */
    }
    printf(" dB\n");
    CHECK(db[8] > low - 0.1 && db[8] < high + 0.1, "%.1f, the others %.1f .. %.1f", db[8], low, high);
}

static void test_level(void) {
    printf("behind a turned-down Volume it does the same, only quieter\n");
    const uint8_t ep[4] = { 0, 64, 90, TWIN_3_4 };
    const fx_block_t b = twin(20, 110, 127, 40);
    const int n = 96000;
    float *x = zeros(n), *l = zeros(n), *q = zeros(n), *r = zeros(n);
    for (int i = 0; i < n; i++) x[i] = (i < 48000) ? 0.6f * (float)sin(2.0 * PI * 196.0 * i / 48000.0) : 0.0f;
    setup(ep);
    run(&b, x, l, r, n);
    setup(ep);
    g_time_lvl = 0.1f; g_time_lvl_inv = 10.0f;
    for (int i = 0; i < n; i++) x[i] *= 0.1f;
    run(&b, x, q, r, n);
    double worst = 0.0;
    for (int i = 0; i < n; i++) { const double d = fabs(q[i] * 10.0 - l[i]); if (d > worst) worst = d; }
    printf("  apart by %.4f of %.2f\n", worst, rms(l, n));
    CHECK(worst < 0.01, "%.4f", worst);
    free(x); free(l); free(q); free(r);
}

/* ---- no clicks ------------------------------------------------------------------------------- */

typedef struct { const char *name; int idx; int knob, values, from, to; } sweep_t;

/* The loudest thing over 5 kHz in the echoes of a held note while one setting moves. still_at >= 0: held there. */
static ear_t sweep(const sweep_t *s, int still_at) {
    uint8_t ep[4] = { 0, 45, 20, TWIN_3_4 };
    setup(ep);
    fx_block_t b = twin(20, 50, 127, 40);
    ear_t h = { 0 };
    const int settle = 4000, step = 400, steps = 52; /* 100 ms: what a pedal sends slowly */
    for (int blk = 0; blk < settle + (steps + 4) * step; blk++) {
        int at = (blk < settle) ? 0 : (blk - settle) / step;
        if (at >= steps) at = steps - 1;
        const int up = (at < steps / 2) ? at : steps - 1 - at;
        const int v = still_at >= 0 ? still_at : s->values ? (at % s->values) : s->from + (s->to - s->from) * up / (steps / 2 - 1);
        if (s->knob) b.p[s->idx] = (uint8_t)v; else ep[s->idx] = (uint8_t)v;
        fx_delay_set_ext_p(0, ep);
        float xl[DSP_BLOCK_SIZE], xr[DSP_BLOCK_SIZE], l[DSP_BLOCK_SIZE], r[DSP_BLOCK_SIZE];
        held_note(blk, 0.05f, xl, xr);
        block2(&b, xl, xr, l, r, 1);
        if (blk == settle / 2) h.peak = h.note = 0.0;
        listen(&h, l, r);
    }
    return h;
}

static void test_no_clicks(void) {
    printf("moving a setting while a note is held makes no click\n");
    static const sweep_t S[] = {
        { "Mod Rate",   RATE,  0, 0, 1, 127 },
        { "Saturation", SAT,   0, 0, 1, 127 },
        { "Spacing",    SPACE, 0, TWIN_SPACINGS, 0, 3 },
        { "Mod Depth",  3,     1, 0, 0, 127 },
        { "Time",       0,     1, 0, 5, 60 },
        { "Feedback",   1,     1, 0, 0, 100 },
    };
    for (unsigned i = 0; i < sizeof S / sizeof *S; i++) {
        double rest = 0.0;
        for (int v = S[i].from; v <= S[i].to; v += S[i].values ? 1 : (S[i].to - S[i].from) / 3) rest = fmax(rest, sweep(&S[i], v).peak);
        const ear_t moved = sweep(&S[i], -1);
        const double over = 20.0 * log10(moved.peak / (rest + 1e-9)), level = click(&moved);
        printf("  %-10s %+6.1f dB over held still, %6.1f dB against the note\n", S[i].name, over, level);
        CHECK(over < 6.0 || level < -60.0, "%s clicks", S[i].name);
    }
}

static void test_rate_jumps(void) {
    printf("Mod Rate set to anywhere at once at full Mod Depth: no click on either side\n");
    static const uint8_t MOVE[][2] = { { 45, 46 }, { 45, 60 }, { 20, 100 }, { 1, 127 }, { 127, 1 }, { 33, 64 } };
    for (unsigned m = 0; m < sizeof MOVE / sizeof *MOVE; m++) {
        uint8_t ep[4] = { 0, MOVE[m][0], 1, TWIN_3_4 };
        setup(ep);
        const fx_block_t b = twin(20, 50, 127, 127);
        ear_t h = { 0 };
        for (int blk = 0; blk < 24000; blk++) {
            float xl[DSP_BLOCK_SIZE], xr[DSP_BLOCK_SIZE], l[DSP_BLOCK_SIZE], r[DSP_BLOCK_SIZE];
            if (blk == 16000) { h.peak = h.note = 0.0; ep[RATE] = MOVE[m][1]; fx_delay_set_ext_p(0, ep); }
            held_note(blk, 0.2f, xl, xr);
            block2(&b, xl, xr, l, r, 1);
            listen(&h, l, r);
        }
        printf("  %3d -> %3d %6.1f dB\n", MOVE[m][0], MOVE[m][1], click(&h));
        CHECK(click(&h) < -70.0, "%.1f dB", click(&h));
    }
}

/* From type a to type z while a note is held, and on for 2 s: what was in the line comes back out */
static double type_change(uint8_t a, uint8_t z, int back_after) {
    setup((const uint8_t[4]){ 0, 45, 20, TWIN_3_4 });
    const fx_block_t from = delay(a, 20, 50, 127, 20), to = delay(z, 20, 50, 127, 20);
    ear_t h = { 0 };
    for (int blk = 0; blk < 20000; blk++) {
        float xl[DSP_BLOCK_SIZE], xr[DSP_BLOCK_SIZE], l[DSP_BLOCK_SIZE], r[DSP_BLOCK_SIZE];
        if (blk == 11900) h.peak = h.note = 0.0;
        held_note(blk, 0.3f, xl, xr);
        block2(blk < 12000 || (back_after && blk >= 12000 + back_after) ? &from : &to, xl, xr, l, r, 1);
        listen(&h, l, r);
    }
    return click(&h);
}

static void test_type_change(void) {
    printf("to and from every other type while it rings, on both sides:");
    for (uint8_t t = 0; t < 8; t++) {
        const double in = type_change(t, FXDLY_TWIN, 0), out = type_change(FXDLY_TWIN, t, 0);
        printf(" %.0f/%.0f", in, out);
        CHECK(in < -75.0 && out < -75.0, "type %d: %.1f in, %.1f out", t, in, out);
    }
    printf(" dB\n");
    static const int BACK[] = { 1, 9, 20, 21, 30, 45, 400 }; /* and back again, also halfway */
    for (unsigned i = 0; i < sizeof BACK / sizeof *BACK; i++) {
        const double d = type_change(2, FXDLY_TWIN, BACK[i]), t = type_change(FXDLY_TWIN, 2, BACK[i]);
        CHECK(d < -60.0 && t < -60.0, "back after %d blocks: %.1f, %.1f", BACK[i], d, t);
    }

    const float sil[DSP_BLOCK_SIZE] = { 0 };
    float x[DSP_BLOCK_SIZE], xr[DSP_BLOCK_SIZE], l[DSP_BLOCK_SIZE], r[DSP_BLOCK_SIZE];
    for (uint8_t t = 0; t < 8; t++) { /* filters that last heard something long ago keep it to themselves */
        setup(PLAIN);
        const fx_block_t a = delay(t, 20, 50, 127, 20), b = twin(20, 50, 127, 20);
        for (int blk = 0; blk < 4000; blk++) { held_note(blk, 0.5f, x, xr); block2(&a, x, xr, l, r, 1); }
        for (int blk = 0; blk < 60000; blk++) block(&b, sil, l, r, 1);
        CHECK(!fx_delay_has_tail(0), "silent");
        g_dly[0].flp_l = g_dly[0].flp_r = 0.3f; /* what a 4-Tap with its own Feedback per tap left */
        double e = 0.0;
        for (int blk = 0; blk < 4000; blk++) {
            block(&a, sil, l, r, 1);
            if (blk == 0) CHECK(g_dly[0].type == t, "a silent Delay goes over at once");
            if (blk == 0 && t != 6) CHECK(g_dly[0].flp_l == 0.0f && g_dly[0].flp_r == 0.0f, "the 4-Tap's own filter");
            e += rms(l, 12) + rms(r, 12);
        }
        CHECK(e == 0.0, "type %d pops back out of silence: %g", t, e);
    }

    /* Before the cold code is there it goes over at once */
    g_cold = 0;
    setup(PLAIN);
    for (uint8_t t = 0; t < 8; t++) {
        const fx_block_t b1 = delay(t, 20, 50, 127, 20);
        for (int blk = 0; blk < 200; blk++) {
            held_note(blk, 0.3f, x, xr);
            block2(&b1, x, xr, l, r, 1);
            CHECK(g_dly[0].type == t && g_dly[0].turning == 0u && g_dly[0].out == 0.0f, "type %d, block %d", t, blk);
        }
    }
    g_cold = 1;

    /* Away and back: what echo 1's line held before is not part of the Twin Echo that starts */
    setup(PLAIN);
    const fx_block_t a = delay(2, 40, 0, 127, 20), b = twin(40, 0, 127, 0);
    const int T = (int)(dly_time_ms(&b) * 48.0f) / 12;
    for (int blk = 0; blk < T / 4; blk++) { held_note(blk, 0.3f, x, xr); block2(&b, x, xr, l, r, 1); }
    for (int blk = 0; blk < T / 4; blk++) block(&a, sil, l, r, 1);
    double e = 0.0;
    for (int blk = 0; blk < T * 9 / 20; blk++) { block(&b, sil, l, r, 1); e += rms(l, 12) + rms(r, 12); }
    CHECK(e < 1e-3, "echo 1 came back: %g", e);
}

/* What comes along with a type besides its number */
typedef struct { const char *what; int p3_from, p3_to; uint8_t ext_from[4], ext_to[4]; int low_cut; } along_t;

/* From one type to another with a note held: the treble of the change against the note, until all that was in the
 * line has come out */
static double own_type_change(uint8_t a, uint8_t z, const along_t *g) {
    const tt_info_t *ia = a == FXDLY_TWIN ? &TT_FX[1][3] : &TT_FX[FXCAT_DELAY][a];
    const tt_info_t *iz = z == FXDLY_TWIN ? &TT_FX[1][3] : &TT_FX[FXCAT_DELAY][z];
    fx_block_t from = delay(a, ia->p[0], ia->p[1], 127, ia->p[3]), to = delay(z, iz->p[0], iz->p[1], 127, iz->p[3]);
    if (g->p3_from >= 0) {
        from = delay(a, 20, 50, 127, (uint8_t)g->p3_from);
        to   = delay(z, 20, 50, 127, (uint8_t)g->p3_to);
    }
    setup(g->ext_from);
    ear_t h = { 0 };
    for (int blk = 0; blk < 5000; blk++) {
        float x[DSP_BLOCK_SIZE], xr[DSP_BLOCK_SIZE], l[DSP_BLOCK_SIZE], r[DSP_BLOCK_SIZE];
        if (blk == 2440) h.peak = h.note = 0.0;
        if (blk == 2500) {
            fx_delay_set_ext_p(0, g->ext_to);
            if (g->low_cut) cut_design_2nd(&g_dly_lo_bq, 600.0f, 1, 0.7071f);
        }
        held_note(blk, 0.3f, x, xr);
        memcpy(l, x, sizeof l);
        memcpy(r, xr, sizeof r);
        fx_process_delay_trails(0, l, r, still(blk < 2500 ? &from : &to), 1);
        listen(&h, l, r); /* with the dry signal: Kill Dry changes it */
        if (blk == 2510) { /* on its way out: all it had */
            const dly_inst_t *D = &g_dly[0];
            CHECK(D->type == a && !memcmp(&D->ran.set, &from, sizeof from), "%d to %d: the old type has its knobs", a, z);
            CHECK(D->twin.set.rate == g->ext_from[1] && D->twin.set.sat == g->ext_from[2] && D->twin.set.spacing == g->ext_from[3],
                  "%d to %d: the old type has its other settings", a, z);
        }
        if (blk == 2550) {
            const dly_inst_t *D = &g_dly[0];
            CHECK(D->type == z && D->turning == 0u && D->out == 0.0f, "%d to %d not done: type %d, turning %d, out %.2f", a, z, D->type, D->turning, D->out);
            CHECK(D->cut == (dly_kill_dry_active(D) ? 1.0f : 0.0f) && D->dcut == 0.0f, "%d to %d: dry signal at %.3f", a, z, D->cut);
        }
    }
    return click(&h);
}

static void test_every_type_change(void) {
    printf("every type to every other, each with its own settings, while it rings:\n");
    static const along_t G[] = {
        { "default knobs",       -1,   0, { 0, 45, 20, TWIN_3_4 }, { 0, 45, 20, TWIN_3_4 }, 0 },
        { "knob 4 up",            0, 127, { 0, 1, 127, TWIN_3_4 }, { 0, 120, 1, 2 }, 0 },
        { "knob 4 down",        127,   0, { DLY_KILL_DRY_ON, 45, 20, 0 }, { DLY_KILL_DRY_OFF, 45, 20, 0 }, 0 },
        { "Kill Dry, Low Cut",   -1,   0, { DLY_KILL_DRY_OFF, 45, 20, 0 }, { DLY_KILL_DRY_ON, 45, 20, 0 }, 1 },
    };
    for (unsigned g = 0; g < sizeof G / sizeof *G; g++) {
        double worst = -200.0;
        for (uint8_t a = 0; a < 9; a++) {
            for (uint8_t z = 0; z < 9; z++) {
                if (a == z) continue;
                const double c = own_type_change(a, z, &G[g]);
                CHECK(c < -70.0, "%s: %d to %d clicks, %.1f dB", G[g].what, a, z, c);
                worst = fmax(worst, c);
            }
        }
        printf("  %-18s %.1f dB at most\n", G[g].what, worst);
    }
}

static void test_cleared_change(void) {
    printf("a clear or a let-go in the middle of a change ends the change\n");
    static const uint8_t WET[4] = { DLY_KILL_DRY_ON, 1, 1, 0 }, DRY[4] = { DLY_KILL_DRY_OFF, 1, 1, 0 };
    for (int n = 0; n < 4; n++) {
        const int let_go = n & 1, back = n >> 1; /* back: the next note is for the old type again */
        for (int at = 1; at < 40; at++) {
            float x[DSP_BLOCK_SIZE], xr[DSP_BLOCK_SIZE], l[DSP_BLOCK_SIZE], r[DSP_BLOCK_SIZE];
            const fx_block_t a = twin(20, 60, 127, 40), z = delay(2, 20, 60, 127, 40);
            setup(WET);
            for (int blk = 0; blk < 1000 + at; blk++) {
                if (blk == 1000) fx_delay_set_ext_p(0, DRY);
                held_note(blk, 0.3f, x, xr);
                block2(blk < 1000 ? &a : &z, x, xr, l, r, 1);
            }
            dly_inst_t *D = &g_dly[0];
            CHECK(D->turning, "in the middle after %d blocks", at);
            if (let_go) { fx_delay_let_go(0); fx_set_delay_needs(1u, 0u); }
            else        fx_delay_request_clear(0);
            for (int blk = 0; blk < 100; blk++) { /* the next note */
                held_note(blk, 0.3f, x, xr);
                block2(back ? &a : &z, x, xr, l, r, 1);
                CHECK(D->type == (back ? FXDLY_TWIN : 2u) && !D->turning && D->out == 0.0f && D->cut == 0.0f && D->dcut == 0.0f,
                      "%s after %d blocks: type %d, turning %d, out %.2f, dry %.2f", let_go ? "let go" : "cleared", at, D->type,
                      D->turning, D->out, D->cut);
            }
            CHECK(rms(l, DSP_BLOCK_SIZE) == 0.0, "the dry signal is whole, and no echo yet");
        }
    }
}

/* The second Delay without SDRAM: its line runs backwards from the end of the shared memory */
static void test_backward_line(void) {
    printf("a type change on a line that runs backwards touches its own memory only, without a click\n");
    enum { LEN = 9600, REST = 480 };
    static fxs_t bl[LEN + REST], br[LEN + REST];
    setup(PLAIN);
    dly_inst_t *D = &g_dly[0];
    for (int i = 0; i < REST; i++) bl[i] = br[i] = fxs_st(0.25f);
    D->buf_l = bl; D->buf_r = br;
    D->anchor = LEN + REST - 1;
    D->dir = -1;
    D->len = D->max_len = LEN;
    D->heard = D->wr = 0u;
    ear_t h = { 0 };
    for (int blk = 0; blk < 9000; blk++) {
        float x[DSP_BLOCK_SIZE], xr[DSP_BLOCK_SIZE], l[DSP_BLOCK_SIZE], r[DSP_BLOCK_SIZE];
        const fx_block_t b = delay((uint8_t)(blk < 3000 ? 2 : blk < 6000 ? 4 : 1), 5, 50, 127, 20);
        if (blk == 2900) h.peak = h.note = 0.0;
        held_note(blk, 0.3f, x, xr);
        block2(&b, x, xr, l, r, 1);
        listen(&h, l, r);
    }
    printf("  %.1f dB\n", click(&h));
    CHECK(click(&h) < -70.0, "%.1f dB", click(&h));
    for (int i = 0; i < REST; i++) CHECK(bl[i] == fxs_st(0.25f) && br[i] == fxs_st(0.25f), "wrote outside its line at %d", i);
    setup(PLAIN);
}

static void test_clear_and_switch(void) {
    printf("a clear is silence, off and on is not a click\n");
    const float sil[DSP_BLOCK_SIZE] = { 0 };
    float x[DSP_BLOCK_SIZE], xr[DSP_BLOCK_SIZE], l[DSP_BLOCK_SIZE], r[DSP_BLOCK_SIZE];
    const fx_block_t b = twin(20, 100, 127, 40);
    setup(PLAIN);
    for (int blk = 0; blk < 8000; blk++) { held_note(blk, 0.3f, x, xr); block2(&b, x, xr, l, r, 1); }
    CHECK(rms(l, 12) > 0.01, "rings");
    fx_delay_request_clear(0);
    double e = 0.0;
    for (int blk = 0; blk < 12000; blk++) { block(&b, sil, l, r, 1); e += rms(l, 12) + rms(r, 12); }
    CHECK(e == 0.0, "still heard after a clear: %g", e);

    setup(PLAIN);
    const fx_block_t soft = twin(20, 60, 127, 40); /* below the lines' ceiling, whose harmonics are no click */
    ear_t h = { 0 };
    for (int blk = 0; blk < 24000; blk++) {
        if (blk == 7000) h.peak = h.note = 0.0;
        held_note(blk, 0.1f, x, xr);
        block2(&soft, x, xr, l, r, blk < 8000 || blk >= 12003);
        listen(&h, l, r);
    }
    printf("  off and on %.1f dB\n", click(&h));
    CHECK(click(&h) < -80.0, "%.1f dB", click(&h));
}

static void test_sparse_tail(void) {
    printf("without Feedback a tail lasts through the silence to its last echo\n");
    for (uint8_t time = 60; time < 128; time += 67) {
        setup(PLAIN);
        const fx_block_t b = twin(time, 0, 127, 0);
        const double T = dly_time_ms(&b) * 48.0;
        const int n = (int)(3.0 * T) / 12 * 12, hit = 2400;
        float *x = zeros(n + hit), *l = zeros(n + hit), *r = zeros(n + hit);
        burst(x, hit, 0.3f);
        for (int o = 0; o < n + hit; o += 12) {
            if (o < hit + 240) block(&b, x + o, l + o, r + o, 1);
            else if (fx_delay_has_tail(0)) block(&b, x + o, l + o, r + o, 0);
        }
        const double want[3] = { 0.75 * T, T, 1.75 * T };
        for (int e = 0; e < 3; e++) {
            int at;
            const double g = find(l, x, hit, hit + (int)want[e], 96, &at) / TWIN_OUT;
            CHECK(fabs(g) > 0.4, "Time %d echo %d: %.2f", time, e, g);
        }
        CHECK(!fx_delay_has_tail(0), "it ends");
        free(x); free(l); free(r);
    }
}

static void test_longest_tail(void) {
    printf("a tail that never dies fades out after 10 s, and nothing of it is left\n");
    for (uint8_t t = 0; t < 9; t++) {
        setup((const uint8_t[4]){ 0, 45, 38, 0 });
        const fx_block_t b = delay(t, 42, 127, 127, 64);
        const float sil[DSP_BLOCK_SIZE] = { 0 };
        float x[DSP_BLOCK_SIZE], xr[DSP_BLOCK_SIZE], l[DSP_BLOCK_SIZE], r[DSP_BLOCK_SIZE];
        ear_t before = { 0 }, h = { 0 };
        for (int blk = 0; blk < 12000; blk++) { held_note(blk, 0.4f, x, xr); block2(&b, x, xr, l, r, 1); }
        int k = 0;
        double last = 0.0;
        for (; k < 48000 && fx_delay_has_tail(0); k++) {
            block(&b, sil, l, r, 0);
            if (k == 38000) before.peak = before.note = 0.0;
            if (k == 40000) { h = before; h.peak = h.note = 0.0; }
            listen(k < 40000 ? &before : &h, l, r);
            last = rms(l, 12) + rms(r, 12);
        }
        for (int i = 0; i < 200; i++) listen(&h, sil, sil);
        const double more = 20.0 * log10((h.peak + 1e-9) / (before.note + 1e-9)), was = click(&before);
        printf("  type %d: %.2f s, level %.3f, treble %.1f dB, was %.1f\n", t, k / 4000.0, before.note, more, was);
        if (t == 5) { CHECK(k < 40000, "a Slapback dies on its own"); continue; }
        CHECK(k >= 40190 && k <= 40400, "%d blocks", k);
        CHECK(before.note > 0.005, "it still rang");
        CHECK(last < 1e-4 && (more < was + 6.0 || more < -70.0), "a cut: %.1f dB", more);
        double e = 0.0;
        for (int blk = 0; blk < 8000; blk++) { block(&b, sil, l, r, 1); e += rms(l, 12) + rms(r, 12); }
        CHECK(e == 0.0, "type %d: the old sound comes back: %g", t, e);
    }
    /* On again while it fades: up again, no click */
    setup(PLAIN);
    const fx_block_t b = twin(20, 127, 127, 40);
    float x[DSP_BLOCK_SIZE], xr[DSP_BLOCK_SIZE], l[DSP_BLOCK_SIZE], r[DSP_BLOCK_SIZE];
    ear_t h = { 0 };
    for (int blk = 0; blk < 49000; blk++) {
        if (blk == 47000) h.peak = h.note = 0.0;
        held_note(blk, 0.05f, x, xr);
        block2(&b, x, xr, l, r, blk < 8000 || blk >= 48100);
        listen(&h, l, r);
    }
    printf("  on again while it fades %.1f dB\n", click(&h));
    CHECK(rms(l, 12) > 0.01 && click(&h) < -70.0, "on again: %.1f dB", click(&h));
}

/* ---- it is a Delay ----------------------------------------------------------------------------- */

static void test_is_a_delay(void) {
    printf("Mix 0 is dry, Kill Dry, trails, ducking and the Wet Cuts work as in every Delay\n");
    const int n = 48000;
    float *x = zeros(n), *l = zeros(n), *r = zeros(n);
    for (int i = 0; i < n; i++) x[i] = 0.3f * (float)sin(2.0 * PI * 220.0 * i / 48000.0);

    fx_block_t b = twin(20, 60, 0, 60);
    setup(PLAIN);
    run(&b, x, l, r, n);
    CHECK(rms(l, n) == 0.0, "Mix 0: %g", rms(l, n));

    const uint8_t dead[4] = { DLY_KILL_DRY_ON, 1, 1, 0 };
    setup(dead);
    run(&b, x, l, r, n);
    for (int i = 4800; i < n; i++) l[i] += x[i];
    CHECK(rms(l + 4800, n - 4800) < 1e-6, "Kill Dry with Mix 0 is silence");

    b.p[2] = 127;
    setup(PLAIN);
    run(&b, x, l, r, n);
    const double loud = rms(l + 24000, 24000);
    float sil[DSP_BLOCK_SIZE] = { 0 }, a[DSP_BLOCK_SIZE], c[DSP_BLOCK_SIZE];
    CHECK(fx_delay_has_tail(0), "rings");
    double e = 0.0;
    int blocks = 0;
    for (; blocks < 4000 * 30 && fx_delay_has_tail(0); blocks++) {
        block(&b, sil, a, c, 0);
        if (blocks < 1000) e += a[0] * a[0];
    }
    printf("  the tail ends after %.1f s\n", blocks / 4000.0);
    CHECK(e > 0.0 && blocks > 1000 && blocks < 4000 * 12, "%d", blocks);

    setup(PLAIN);
    g_fx_tone.dly_duck_cc = 127u;
    run(&b, x, l, r, n);
    CHECK(rms(l + 24000, 24000) < 0.4 * loud, "ducks: %.3f of %.3f", rms(l + 24000, 24000), loud);

    for (int hi = 0; hi < 2; hi++) { /* on both echoes: 220 Hz against a 1 kHz low cut, 4 kHz against a high cut */
        setup(PLAIN);
        for (int i = 0; i < n; i++) x[i] = 0.1f * (float)sin(2.0 * PI * (hi ? 4000.0 : 220.0) * i / 48000.0);
        run(&b, x, l, r, n);
        const double open = rms(l + 24000, 24000);
        setup(PLAIN);
        cut_design_2nd(hi ? &g_dly_hi_bq : &g_dly_lo_bq, 1000.0f, !hi, 0.7071f);
        run(&b, x, l, r, n);
        printf("  Wet %s Cut: %.1f dB\n", hi ? "High" : "Low", 20.0 * log10(rms(l + 24000, 24000) / open));
        CHECK(rms(l + 24000, 24000) < 0.15 * open, "cut %d", hi);
    }
    free(x); free(l); free(r);
}

static void test_without_memory(void) {
    printf("no room for its first echo: it plays as the Modulated Delay\n");
    const int n = 48000;
    float *x = zeros(n), *l = zeros(n), *m = zeros(n), *r = zeros(n);
    burst(x, 0, 0.3f);
    g_no_twin_memory = 1;
    setup(PLAIN);
    fx_block_t b = twin(20, 60, 100, 60);
    run(&b, x, l, r, n);
    setup(PLAIN);
    b.model = (uint8_t)((FXCAT_DELAY << 3) | 4u);
    run(&b, x, m, r, n);
    g_no_twin_memory = 0;
    CHECK(rms(l, n) > 0.0 && !memcmp(l, m, (size_t)n * sizeof(float)), "the same");
    free(x); free(l); free(m); free(r);
}

int main(void) {
    test_number();
    test_pattern();
    test_sides();
    test_feedback();
    test_longest();
    test_modulation();
    test_saturation();
    test_stable();
    test_offset();
    test_loudness();
    test_level();
    test_no_clicks();
    test_rate_jumps();
    test_type_change();
    test_every_type_change();
    test_cleared_change();
    test_backward_line();
    test_clear_and_switch();
    test_sparse_tail();
    test_longest_tail();
    test_is_a_delay();
    test_without_memory();
    if (g_failed) { printf("%d check(s) failed\n", g_failed); return 1; }
    printf("OK\n");
    return 0;
}
