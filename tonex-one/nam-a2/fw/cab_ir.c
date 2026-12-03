#include "cab_ir.h"
#include <stddef.h>

extern void *memset(void *dst, int c, size_t n);
extern void *memcpy(void *dst, const void *src, size_t n);
extern int   memcmp(const void *a, const void *b, size_t n);

#define CAB_FFT_N      128u
#define CAB_FFT_HALF   64u
#define CAB_PART_LEN   48u
#define CAB_NUM_PARTS  22u  /* 22 * 48 = 1056 >= 1024 samples (one unit, normal layout) */
#define CAB_POOL_PARTS (CAB_NUM_PARTS * CAB_NUM_UNITS) /* both units' partitions: 44 */
#define CAB_LONG_PARTS 43u  /* 43 * 48 = 2064 >= 2048: a long IR on CAB 1 uses both units' partitions */
#define CAB_BINS       65u  /* N/2 + 1 = 65 complex frequency bins */
#define CAB_ALIGN_MAX  256u /* up to 5.33 ms @ 48 kHz */
#define CAB_ALIGN_MASK (CAB_ALIGN_MAX - 1u)

#define PI_F   3.14159265358979323846f
#define TWO_PI 6.28318530717958647692f

static inline float cab_sin(float x) {
    while (x > PI_F)  x -= TWO_PI;
    while (x < -PI_F) x += TWO_PI;
    if (x > 1.5707963268f)  x = PI_F - x;
    if (x < -1.5707963268f) x = -PI_F - x;
    float x2 = x * x;
    return x * (1.0f - x2 * (0.16666667f - x2 * (0.0083333338f - x2 * 0.0001984127f)));
}

static inline float cab_cos(float x) {
    return cab_sin(x + 1.5707963268f);
}

static inline float cab_exp(float x) {
    if (x < -20.0f) return 0.0f;
    if (x > 6.0f)   x = 6.0f;
    float k = x * 1.4426950408889634f;
    int ki = (k >= 0.0f) ? (int)(k + 0.5f) : (int)(k - 0.5f);
    float f = x - (float)ki * 0.6931471805599453f;
    float p = 1.0f + f * (1.0f + f * (0.5f + f * (0.16666667f + f * 0.04166667f)));
    union { float fl; uint32_t u; } s;
    s.u = (uint32_t)(ki + 127) << 23;
    return p * s.fl;
}

static inline float cab_pow2(float x) {
    return cab_exp(x * 0.6931471805599453f);
}

/* Precomputed tables for 64-pt complex FFT + 128-pt real-FFT unpack */
static float   g_tw64_re[32]  __attribute__((section(".dtcm")));
static float   g_tw64_im[32]  __attribute__((section(".dtcm")));
static float   g_tw128_re[64] __attribute__((section(".dtcm")));
static float   g_tw128_im[64] __attribute__((section(".dtcm")));
static uint8_t g_bitrev64[64] __attribute__((section(".dtcm")));
static uint8_t g_tables_ready = 0u;

/* IR spectra and input delay lines for both units, as one pool of partitions: normally unit 0
 * uses [0, 22) and unit 1 [22, 44); with a long (2048-sample) IR on unit 0 it uses [0, 43) and
 * unit 1 passes audio through untouched. Same memory as two separate units. */
static float g_h_re[CAB_POOL_PARTS][CAB_BINS]   __attribute__((section(".dtcm")));
static float g_h_im[CAB_POOL_PARTS][CAB_BINS]   __attribute__((section(".dtcm")));
static float g_fdl_re[CAB_POOL_PARTS][CAB_BINS] __attribute__((section(".dtcm")));
static float g_fdl_im[CAB_POOL_PARTS][CAB_BINS] __attribute__((section(".dtcm")));
static uint8_t g_long_mode = 0u; /* 1: unit 0 runs a long IR over the whole pool */

typedef struct {
    uint32_t      part0;  /* first pool partition */
    uint32_t      nparts; /* partitions in use (0: unit passes audio through) */
    float         overlap[CAB_PART_LEN];
    float         align_buf[CAB_ALIGN_MAX];
    uint32_t      align_wr;
    uint32_t      fdl_pos;
    float         hp_z1, hp_z2;
    float         lp_z1, lp_z2;
    cab_mic_cfg_t mic_cfg;
    uint8_t       loaded_model;
    uint8_t       has_custom;
    uint8_t       custom_active;
} cab_engine_t;

static cab_engine_t g_cab[CAB_NUM_UNITS] __attribute__((section(".dtcm")));

/* Shared DTCM scratch buffers (single-threaded DSP loop) */
static float g_fft_re[CAB_FFT_HALF]   __attribute__((section(".dtcm")));
static float g_fft_im[CAB_FFT_HALF]   __attribute__((section(".dtcm")));
static float g_acc_re[CAB_BINS]       __attribute__((section(".dtcm")));
static float g_acc_im[CAB_BINS]       __attribute__((section(".dtcm")));
static float g_time_out[CAB_FFT_N]    __attribute__((section(".dtcm")));
static float g_synth_ir[CAB_IR_SAMPLES] __attribute__((section(".dtcm")));
static float g_mic_ir1[CAB_IR_SAMPLES]  __attribute__((section(".dtcm")));
static float g_mic_ir2[CAB_IR_SAMPLES]  __attribute__((section(".dtcm")));

__attribute__((section(".itcm")))
static void fft64_complex(float re[64], float im[64], int inv) {
    for (uint32_t i = 0u; i < 64u; i++) {
        uint32_t j = g_bitrev64[i];
        if (i < j) {
            float tr = re[i]; re[i] = re[j]; re[j] = tr;
            float ti = im[i]; im[i] = im[j]; im[j] = ti;
        }
    }
    const float sign = inv ? 1.0f : -1.0f;
    for (uint32_t len = 2u; len <= 64u; len <<= 1u) {
        uint32_t half = len >> 1u;
        uint32_t step = 64u / len;
        for (uint32_t i = 0u; i < 64u; i += len) {
            uint32_t tw = 0u;
            for (uint32_t k = 0u; k < half; k++) {
                float wr = g_tw64_re[tw];
                float wi = sign * g_tw64_im[tw];
                tw += step;
                uint32_t a = i + k;
                uint32_t b = a + half;
                float br = re[b], bi = im[b];
                float tr = wr * br - wi * bi;
                float ti = wr * bi + wi * br;
                float ar = re[a], ai = im[a];
                re[a] = ar + tr;
                im[a] = ai + ti;
                re[b] = ar - tr;
                im[b] = ai - ti;
            }
        }
    }
}

__attribute__((section(".itcm")))
static void rfft128_fwd(const float x[128], float out_re[65], float out_im[65]) {
    for (uint32_t k = 0u; k < 64u; k++) {
        g_fft_re[k] = x[2u * k];
        g_fft_im[k] = x[2u * k + 1u];
    }
    fft64_complex(g_fft_re, g_fft_im, 0);

    out_re[0]  = g_fft_re[0] + g_fft_im[0];
    out_im[0]  = 0.0f;
    out_re[64] = g_fft_re[0] - g_fft_im[0];
    out_im[64] = 0.0f;

    for (uint32_t k = 1u; k < 32u; k++) {
        uint32_t nk = 64u - k;
        float xr_k = g_fft_re[k],  xi_k = g_fft_im[k];
        float xr_n = g_fft_re[nk], xi_n = g_fft_im[nk];

        float er  = 0.5f * (xr_k + xr_n);
        float ei  = 0.5f * (xi_k - xi_n);
        float or_ = 0.5f * (xi_k + xi_n);
        float oi  = -0.5f * (xr_k - xr_n);

        float wr = g_tw128_re[k];
        float wi = -g_tw128_im[k];
        float tr = wr * or_ - wi * oi;
        float ti = wr * oi  + wi * or_;

        out_re[k]  = er + tr;
        out_im[k]  = ei + ti;
        out_re[nk] = er - tr;
        out_im[nk] = -(ei - ti);
    }
    out_re[32] = g_fft_re[32];
    out_im[32] = -g_fft_im[32];
}

__attribute__((section(".itcm")))
static void rfft128_inv(const float in_re[65], const float in_im[65], float y[128]) {
    g_fft_re[0] = 0.5f * (in_re[0] + in_re[64]);
    g_fft_im[0] = 0.5f * (in_re[0] - in_re[64]);

    for (uint32_t k = 1u; k < 32u; k++) {
        uint32_t nk = 64u - k;
        float ar = in_re[k],  ai = in_im[k];
        float br = in_re[nk], bi = -in_im[nk];

        float er = 0.5f * (ar + br);
        float ei = 0.5f * (ai + bi);
        float dr = 0.5f * (ar - br);
        float di = 0.5f * (ai - bi);

        float wr = g_tw128_re[k];
        float wi = g_tw128_im[k];
        float mr = wr * dr - wi * di;
        float mi = wr * di + wi * dr;
        float tr = -mi;
        float ti =  mr;

        g_fft_re[k]  = er + tr;
        g_fft_im[k]  = ei + ti;
        g_fft_re[nk] = er - tr;
        g_fft_im[nk] = -(ei - ti);
    }
    g_fft_re[32] = in_re[32];
    g_fft_im[32] = -in_im[32];

    fft64_complex(g_fft_re, g_fft_im, 1);

    const float inv_n = 1.0f / 64.0f;
    for (uint32_t k = 0u; k < 64u; k++) {
        y[2u * k]      = g_fft_re[k] * inv_n;
        y[2u * k + 1u] = g_fft_im[k] * inv_n;
    }
}

/* ============================================================================
 * 16 Iconic Real-World Speaker Cabinet + 8 Studio Microphone + Positioning IR Synthesizer!
 * Uses exact cascaded RBJ Audio EQ Biquads on a unit impulse (zero +30 dB resonant boom,
 * textbook Celestion/Jensen/Ampeg response at ~0.0 dB unity passband gain!).
 * Runs only when user picks a cabinet or moves a mic (~0.08 ms -> ZERO extra audio CPU!)
 * ============================================================================ */
static void bq_run_ir(float ir[CAB_IR_SAMPLES], float b0, float b1, float b2, float a1, float a2) {
    float x1 = 0.0f, x2 = 0.0f, y1 = 0.0f, y2 = 0.0f;
    for (uint32_t n = 0u; n < CAB_IR_SAMPLES; n++) {
        float x = ir[n];
        float y = b0 * x + b1 * x1 + b2 * x2 - a1 * y1 - a2 * y2;
        x2 = x1; x1 = x;
        y2 = y1; y1 = y;
        ir[n] = y;
    }
}

static void bq_hpf_ir(float ir[CAB_IR_SAMPLES], float fc, float q) {
    if (fc < 20.0f) fc = 20.0f;
    if (fc > 18000.0f) fc = 18000.0f;
    float w = TWO_PI * fc * (1.0f / 48000.0f);
    float c = cab_cos(w), s = cab_sin(w);
    float al = s / (2.0f * q);
    float inv = 1.0f / (1.0f + al);
    float b0 = (1.0f + c) * 0.5f * inv;
    float b1 = -(1.0f + c) * inv;
    float b2 = b0;
    float a1 = -2.0f * c * inv;
    float a2 = (1.0f - al) * inv;
    bq_run_ir(ir, b0, b1, b2, a1, a2);
}

static void bq_lpf_ir(float ir[CAB_IR_SAMPLES], float fc, float q) {
    if (fc < 200.0f) fc = 200.0f;
    if (fc > 19500.0f) fc = 19500.0f;
    float w = TWO_PI * fc * (1.0f / 48000.0f);
    float c = cab_cos(w), s = cab_sin(w);
    float al = s / (2.0f * q);
    float inv = 1.0f / (1.0f + al);
    float b0 = (1.0f - c) * 0.5f * inv;
    float b1 = (1.0f - c) * inv;
    float b2 = b0;
    float a1 = -2.0f * c * inv;
    float a2 = (1.0f - al) * inv;
    bq_run_ir(ir, b0, b1, b2, a1, a2);
}

static void bq_peak_ir(float ir[CAB_IR_SAMPLES], float fc, float q, float db) {
    if (db > -0.15f && db < 0.15f) return;
    if (fc < 30.0f) fc = 30.0f;
    if (fc > 18000.0f) fc = 18000.0f;
    float A = cab_pow2(db * (1.0f / 12.0412f)); /* 10^(db/40) */
    float w = TWO_PI * fc * (1.0f / 48000.0f);
    float c = cab_cos(w), s = cab_sin(w);
    float al = s / (2.0f * q);
    float inv = 1.0f / (1.0f + al / A);
    float b0 = (1.0f + al * A) * inv;
    float b1 = -2.0f * c * inv;
    float b2 = (1.0f - al * A) * inv;
    float a1 = b1;
    float a2 = (1.0f - al / A) * inv;
    bq_run_ir(ir, b0, b1, b2, a1, a2);
}

static void bq_lowshelf_ir(float ir[CAB_IR_SAMPLES], float fc, float db) {
    if (db > -0.15f && db < 0.15f) return;
    float A = cab_pow2(db * (1.0f / 12.0412f));
    float w = TWO_PI * fc * (1.0f / 48000.0f);
    float c = cab_cos(w), s = cab_sin(w);
    float sqA = cab_pow2(db * (1.0f / 24.0824f));
    float beta = 1.41421356f * sqA * s;
    float ap1 = A + 1.0f, am1 = A - 1.0f;
    float inv = 1.0f / (ap1 + am1 * c + beta);
    float b0 = A * (ap1 - am1 * c + beta) * inv;
    float b1 = 2.0f * A * (am1 - ap1 * c) * inv;
    float b2 = A * (ap1 - am1 * c - beta) * inv;
    float a1 = -2.0f * (am1 + ap1 * c) * inv;
    float a2 = (ap1 + am1 * c - beta) * inv;
    bq_run_ir(ir, b0, b1, b2, a1, a2);
}

typedef struct {
    float hpf_hz;
    float res_hz, res_db;        /* Cabinet enclosure low resonance (+2..+6 dB) */
    float dip_hz, dip_db;        /* Boxy lower-mid notch (-2..-7 dB) */
    float mid_hz, mid_db, mid_q; /* Iconic speaker midrange voice! */
    float hi_hz,  hi_db;         /* Upper cone presence / breakup peak */
    float lpf_hz;                /* 24 dB/oct speaker cone HF rolloff */
    int   r1_s; float r1_g;      /* Subtle cab interior early reflection 1 */
    int   r2_s; float r2_g;      /* Subtle cab interior early reflection 2 */
} cab_voice_t;

static const cab_voice_t CAB_VOICES[16] = {
    /* 1: Mesa Boogie Rectifier 4x12 (Celestion V30 - tight 100 Hz thump, scooped 520 Hz, iconic +6 dB @ 2.45 kHz!) */
    { 78.0f, 102.0f, 4.5f,  520.0f, -4.5f, 2450.0f,  5.5f, 1.5f, 4100.0f,  2.0f, 5200.0f, 26, -0.09f, 58,  0.06f },
    /* 2: Marshall 1960A 4x12 (Celestion Greenback G12M - woody 1.6 kHz bark, warm rolled top @ 4.4 kHz) */
    { 88.0f, 118.0f, 3.5f,  420.0f, -2.5f, 1620.0f,  5.5f, 1.3f, 3200.0f,  1.5f, 4450.0f, 22, -0.10f, 51,  0.07f },
    /* 3: Marshall 1960B 4x12 (Celestion G12T-75 - deep 95 Hz bass, deep -6.5 dB @ 950 Hz scoop, +5 dB sizzle @ 4.6 kHz) */
    { 72.0f,  95.0f, 5.5f,  950.0f, -6.5f, 2800.0f,  1.5f, 1.4f, 4600.0f,  5.0f, 5900.0f, 28, -0.08f, 62,  0.06f },
    /* 4: EVH 5150 III 4x12 (Celestion G12EVH - razor-tight 108 Hz, aggressive +5.5 dB @ 2.15 kHz & 3.9 kHz) */
    { 86.0f, 108.0f, 3.8f,  600.0f, -4.0f, 2150.0f,  5.5f, 1.5f, 3950.0f,  3.2f, 5350.0f, 24, -0.09f, 55,  0.06f },
    /* 5: Orange PPC412 4x12 (thick dark birch cab, huge 88 Hz weight, dark 3.8 kHz rolloff) */
    { 66.0f,  88.0f, 5.5f,  780.0f, -3.5f, 1850.0f,  3.8f, 1.4f, 3000.0f, -1.5f, 3950.0f, 31, -0.11f, 68,  0.07f },
    /* 6: Bogner Uberkab 4x12 (V30 + G12T-75 X-pattern - tight punch + wide scooped top sparkle) */
    { 74.0f,  98.0f, 4.8f,  740.0f, -5.2f, 2350.0f,  4.0f, 1.5f, 4450.0f,  4.0f, 5650.0f, 27, -0.09f, 60,  0.06f },
    /* 7: Friedman 4x12 (Greenback top + V30 bottom - lush woody 1.9 kHz mids + smooth top) */
    { 80.0f, 106.0f, 4.0f,  480.0f, -3.5f, 1950.0f,  5.0f, 1.3f, 3700.0f,  2.2f, 4950.0f, 25, -0.09f, 56,  0.06f },
    /* 8: Fender '65 Twin 2x12 Open-Back (Jensen C12K - glassy scooped 650 Hz, sparkly 4.2 kHz chime, open to 6.8 kHz!) */
    { 85.0f, 125.0f, 2.5f,  650.0f, -4.5f, 2200.0f,  1.2f, 1.2f, 4300.0f,  5.0f, 6800.0f, 17,  0.10f, 39, -0.08f },
    /* 9: Vox AC30 2x12 Open-Back (Celestion Alnico Blue - unmistakable +6.5 dB bell-like 2.9 kHz chime!) */
    { 96.0f, 132.0f, 2.2f,  550.0f, -3.5f, 2900.0f,  6.5f, 1.7f, 4600.0f,  3.5f, 5750.0f, 19,  0.10f, 43, -0.07f },
    /* 10: Mesa Boogie 2x12 Horizontal (Celestion V30 - focused compact modern punch) */
    { 86.0f, 112.0f, 3.8f,  540.0f, -4.2f, 2500.0f,  5.2f, 1.6f, 4050.0f,  2.2f, 5250.0f, 21, -0.09f, 48,  0.06f },
    /* 11: Roland JC-120 2x12 Open-Back (ultra-clean wide flat hi-fi studio shimmer up to 8.2 kHz!) */
    { 74.0f, 110.0f, 1.5f,  500.0f, -1.5f, 2400.0f,  0.8f, 1.0f, 5400.0f,  4.2f, 8200.0f, 15,  0.07f, 35, -0.05f },
    /* 12: Fender '59 Bassman 4x10 Open-Back (Jensen P10R - warm snappy 1.5 kHz midrange punch) */
    { 86.0f, 122.0f, 3.2f,  620.0f, -2.8f, 1580.0f,  4.2f, 1.3f, 3500.0f,  3.0f, 5600.0f, 20,  0.09f, 46, -0.07f },
    /* 13: Fender Tweed Deluxe 1x12 Open-Back (Jensen P12Q - boxy vintage blues 1.4 kHz bark) */
    { 98.0f, 140.0f, 3.0f,  460.0f, -1.8f, 1420.0f,  5.0f, 1.4f, 3100.0f,  2.5f, 5000.0f, 15,  0.11f, 36, -0.08f },
    /* 14: Boutique 1x12 (Celestion Creamback G12M-65 - warm creamy studio fusion all-rounder) */
    { 84.0f, 116.0f, 3.5f,  480.0f, -3.0f, 1750.0f,  4.5f, 1.3f, 3550.0f,  1.8f, 4850.0f, 18, -0.09f, 44,  0.06f },
    /* 15: Ampeg SVT-810E 8x10 Fridge (deep 75 Hz chest punch, warm rock 750 Hz growl, zero tweeter fizz!) */
    { 40.0f,  75.0f, 5.5f,  320.0f, -3.0f,  750.0f,  4.0f, 1.2f, 2200.0f, -2.5f, 3500.0f, 34, -0.07f, 72,  0.05f },
    /* 16: Modern 4x10 + Tweeter Bass Cab (deep 55 Hz sub, scooped 480 Hz, crisp +4.5 dB horn clank @ 4.4 kHz!) */
    { 36.0f,  58.0f, 5.2f,  480.0f, -4.5f, 1800.0f,  1.5f, 1.2f, 4400.0f,  4.8f, 7800.0f, 30, -0.07f, 64,  0.05f },
};

/* 8 Studio Microphone Capsule Profiles (Real dB EQ curves!):
 *   { hp_hz, lp_hz, pres_hz, pres_db, body_hz, body_db, prox_max_db } */
typedef struct {
    float hp_hz;       /* Natural low-end rolloff */
    float lp_hz;       /* Natural capsule high-frequency rolloff */
    float pres_hz;     /* Presence peak frequency */
    float pres_db;     /* Presence peak/cut in dB (-3..+5 dB) */
    float body_hz;     /* Low-mid body resonance */
    float body_db;     /* Low-mid body boost/cut in dB (-2..+4 dB) */
    float prox_max_db; /* Close-mic proximity bass shelf boost (dB at 0" grille!) */
} mic_profile_t;

static const mic_profile_t MIC_PROFILES[MIC_COUNT] = {
    /* 0: Shure SM57 (tight 115 Hz HPF, iconic +4.5 dB @ 3.8 kHz presence bite!) */
    { 115.0f, 11500.0f, 3800.0f,  4.5f, 280.0f, -1.0f, 2.5f },
    /* 1: Royer R-121 Ribbon (huge warm +5 dB proximity bass, smooth dark 6.2 kHz ribbon top!) */
    {  45.0f,  6200.0f, 2200.0f, -2.5f, 180.0f,  3.5f, 5.2f },
    /* 2: Sennheiser MD421 (scooped lower-mids, punchy bass, crisp +4 dB @ 4.6 kHz metal bite!) */
    {  70.0f, 12800.0f, 4600.0f,  4.0f, 340.0f, -2.5f, 3.2f },
    /* 3: Neumann U87 Condenser (wide studio air, silky +2.5 dB @ 5.5 kHz sheen) */
    {  42.0f, 15800.0f, 5500.0f,  2.5f, 210.0f,  1.2f, 2.2f },
    /* 4: Sennheiser e906 (balanced modern +3.2 dB @ 3.2 kHz bite, tight lows) */
    {  90.0f, 12000.0f, 3200.0f,  3.2f, 260.0f,  0.5f, 2.4f },
    /* 5: AKG C414 Condenser (extended airy +3.2 dB @ 6.5 kHz sparkle, crisp transient) */
    {  50.0f, 16800.0f, 6500.0f,  3.2f, 200.0f,  0.0f, 1.8f },
    /* 6: Shure SM7B (thick broadcast dynamic, warm +2.5 dB @ 220 Hz, smooth rolled top) */
    {  62.0f,  8400.0f, 2800.0f,  1.2f, 220.0f,  2.5f, 3.6f },
    /* 7: Beyerdynamic M160 (hypercardioid ribbon - creamy vocal mids, controlled lows) */
    {  72.0f,  7800.0f, 2600.0f,  1.8f, 230.0f,  2.2f, 3.0f },
};

/* Apply one microphone's biquad capsule EQ + Cap/Edge beaming + 0/45/90 deg angle + Close/Far distance + room */
static void apply_mic_to_ir(const float base_ir[CAB_IR_SAMPLES], float out_ir[CAB_IR_SAMPLES],
                            uint8_t mic_type, uint8_t pos_cc, uint8_t angle, uint8_t dist_cc,
                            float room_amt) {
    const mic_profile_t *mp = &MIC_PROFILES[mic_type & 7u];
    const float pos  = (float)(pos_cc & 0x7Fu) * (1.0f / 127.0f);  /* 0=Cap, 0.5=Edge, 1.0=Cone */
    const float dist = (float)(dist_cc & 0x7Fu) * (1.0f / 127.0f); /* 0=Close 0", 1.0=Far 24" */

    /* Physical distance time-of-arrival delay (0..42 samples = ~0..0.9 ms relative to grille) */
    uint32_t d_samp = (uint32_t)(dist * 36.0f + pos * 6.0f);
    if (d_samp > 64u) d_samp = 64u;
    memset(out_ir, 0, CAB_IR_SAMPLES * sizeof(float));
    for (uint32_t n = d_samp; n < CAB_IR_SAMPLES; n++) {
        out_ir[n] = base_ir[n - d_samp];
    }

    /* 1. Mic capsule HPF + Close-Mic Proximity Effect Low-Shelf (strongest at grille 0", gone in room!) */
    bq_hpf_ir(out_ir, mp->hp_hz, 0.707f);
    float prox_db = mp->prox_max_db * (1.0f - dist) * (1.0f - dist) * ((angle == 2u) ? 0.5f : 1.0f);
    if (prox_db > 0.25f) {
        bq_lowshelf_ir(out_ir, 130.0f, prox_db);
    }

    /* 2. Mic capsule Presence Peak & Low-Mid Body EQ (presence softens smoothly as you move off-axis!) */
    float pres_scale = (1.0f - 0.55f * pos) * ((angle == 0u) ? 1.0f : ((angle == 1u) ? 0.55f : 0.15f));
    bq_peak_ir(out_ir, mp->pres_hz, 1.4f, mp->pres_db * pres_scale);
    bq_peak_ir(out_ir, mp->body_hz, 1.2f, mp->body_db);

    /* 3. Speaker cone beaming (Cap -> Edge -> Cone) + Mic Angle (0 deg / 45 deg / 90 deg off-axis) */
    float angle_mul = (angle == 0u) ? 1.0f : ((angle == 1u) ? 0.66f : 0.42f);
    float pos_mul   = 1.0f - 0.60f * pos;
    float eff_lp    = mp->lp_hz * pos_mul * angle_mul;
    if (eff_lp < 1600.0f) eff_lp = 1600.0f;
    if (eff_lp > 17500.0f) eff_lp = 17500.0f;
    bq_lpf_ir(out_ir, eff_lp, 0.707f);
    if (angle == 2u) {
        bq_lpf_ir(out_ir, eff_lp * 1.15f, 0.707f);
    }

    /* 4. Natural studio room early reflections (subtle, musical — zero comb ringing!) */
    float er_g = (0.02f + 0.14f * dist + 0.18f * room_amt);
    if (er_g > 0.015f) {
        static const uint16_t ER_TAPS[6] = { 137u, 229u, 331u, 449u, 593u, 761u };
        static const float    ER_G[6]    = { 0.28f, -0.22f, 0.18f, -0.14f, 0.11f, -0.08f };
        for (int t = 0; t < 6; t++) {
            uint32_t off = (uint32_t)ER_TAPS[t];
            float g = er_g * ER_G[t];
            for (uint32_t n = CAB_IR_SAMPLES - 1u; n >= off; n--) {
                out_ir[n] += g * base_ir[n - off];
            }
        }
    }
}

static void synthesize_cab_with_mics(uint8_t model, const cab_mic_cfg_t *mic, float ir[CAB_IR_SAMPLES]) {
    memset(ir, 0, CAB_IR_SAMPLES * sizeof(float));
    uint8_t idx = (model >= 1u && model < CAB_NUM_MODELS) ? (model - 1u) : 0u;
    const cab_voice_t *v = &CAB_VOICES[idx];

    /* 1. Synthesize studio-calibrated speaker + cabinet impulse via exact cascaded RBJ Biquads! */
    ir[0] = 1.0f;
    bq_hpf_ir(ir, v->hpf_hz, 0.707f);
    bq_peak_ir(ir, v->res_hz, 1.8f, v->res_db);
    bq_peak_ir(ir, v->dip_hz, 1.4f, v->dip_db);
    bq_peak_ir(ir, v->mid_hz, v->mid_q, v->mid_db);
    bq_peak_ir(ir, v->hi_hz,  1.8f, v->hi_db);
    bq_lpf_ir(ir, v->lpf_hz, 0.707f);
    bq_lpf_ir(ir, v->lpf_hz * 1.12f, 0.707f);

    /* Subtle cabinet interior reflections (adds 3D box air without resonance boom) */
    memcpy(g_mic_ir1, ir, CAB_IR_SAMPLES * sizeof(float));
    if (v->r1_s > 0 && v->r1_s < (int)CAB_IR_SAMPLES) {
        for (uint32_t n = (uint32_t)v->r1_s; n < CAB_IR_SAMPLES; n++) {
            ir[n] += v->r1_g * g_mic_ir1[n - (uint32_t)v->r1_s];
        }
    }
    if (v->r2_s > 0 && v->r2_s < (int)CAB_IR_SAMPLES) {
        for (uint32_t n = (uint32_t)v->r2_s; n < CAB_IR_SAMPLES; n++) {
            ir[n] += v->r2_g * g_mic_ir1[n - (uint32_t)v->r2_s];
        }
    }

    /* 2. Apply Mic 1 (and optional Dual-Mic 2 with blend & phase!) */
    float room_amt = (float)(mic->room_mix & 0x7Fu) * (1.0f / 127.0f);
    apply_mic_to_ir(ir, g_mic_ir1, mic->mic1_type, mic->mic1_pos, mic->mic1_angle, mic->mic1_dist, room_amt);

    if (mic->mic2_type >= 1u && mic->mic2_type <= MIC_COUNT) {
        apply_mic_to_ir(ir, g_mic_ir2, (uint8_t)(mic->mic2_type - 1u),
                        mic->mic2_pos, mic->mic2_angle, mic->mic2_dist, room_amt);
        float b = (float)(mic->mic_blend & 0x7Fu) * (1.0f / 127.0f);
        float g1 = 1.0f - b;
        float g2 = (mic->mic2_phase & 1u) ? -b : b;
        for (uint32_t n = 0u; n < CAB_IR_SAMPLES; n++) {
            ir[n] = g1 * g_mic_ir1[n] + g2 * g_mic_ir2[n];
        }
    } else {
        memcpy(ir, g_mic_ir1, CAB_IR_SAMPLES * sizeof(float));
    }

    /* Smooth window fade-out on final 64 samples */
    for (uint32_t n = CAB_IR_SAMPLES - 64u; n < CAB_IR_SAMPLES; n++) {
        float w = (float)(CAB_IR_SAMPLES - 1u - n) * (1.0f / 63.0f);
        ir[n] *= w;
    }

    /* Exact studio unity calibration (-2 dB trim so +4..+5 dB presence peaks average ~0 dB unity!) */
    for (uint32_t n = 0u; n < CAB_IR_SAMPLES; n++) {
        ir[n] *= 0.78f;
    }
}

void cab_ir_default_mic(cab_mic_cfg_t *m, int unit) {
    if (!m) return;
    if (unit == 0) {
        /* CAB 1 Studio Classic: Shure SM57 Cap Edge (0 deg Close) + Royer R-121 Off-Axis 45 deg (35% blend)! */
        m->mic1_type  = MIC_SM57;
        m->mic1_pos   = 32u;  /* Cap Edge */
        m->mic1_angle = 0u;   /* Straight 0 deg */
        m->mic1_dist  = 8u;   /* Close Grille */
        m->mic2_type  = MIC_R121 + 1u; /* Royer R-121 ON */
        m->mic2_pos   = 72u;  /* Cone */
        m->mic2_angle = 1u;   /* Angled 45 deg */
        m->mic2_dist  = 24u;  /* ~2" back */
        m->mic_blend  = 44u;  /* 65% SM57 / 35% R-121 */
        m->mic2_phase = 0u;
        m->room_mix   = 18u;
        m->reserved   = 0u;
    } else {
        /* CAB 2 Default: Sennheiser MD421 Close + Off */
        m->mic1_type  = MIC_MD421;
        m->mic1_pos   = 44u;
        m->mic1_angle = 0u;
        m->mic1_dist  = 12u;
        m->mic2_type  = 0u;   /* Single Mic */
        m->mic2_pos   = 64u;
        m->mic2_angle = 1u;
        m->mic2_dist  = 32u;
        m->mic_blend  = 48u;
        m->mic2_phase = 0u;
        m->room_mix   = 18u;
        m->reserved   = 0u;
    }
}

void cab_ir_init(void) {
    if (!g_tables_ready) {
        for (uint32_t k = 0u; k < 32u; k++) {
            float ang = TWO_PI * (float)k * (1.0f / 64.0f);
            g_tw64_re[k] = cab_cos(ang);
            g_tw64_im[k] = cab_sin(ang);
        }
        for (uint32_t k = 0u; k < 64u; k++) {
            float ang = TWO_PI * (float)k * (1.0f / 128.0f);
            g_tw128_re[k] = cab_cos(ang);
            g_tw128_im[k] = cab_sin(ang);
        }
        for (uint32_t i = 0u; i < 64u; i++) {
            uint32_t r = 0u;
            for (uint32_t b = 0u; b < 6u; b++) r = (r << 1u) | ((i >> b) & 1u);
            g_bitrev64[i] = (uint8_t)r;
        }
        g_tables_ready = 1u;
    }
    memset(g_cab, 0, sizeof(g_cab));
    g_long_mode = 0u;
    g_cab[0].part0 = 0u;             g_cab[0].nparts = CAB_NUM_PARTS;
    g_cab[1].part0 = CAB_NUM_PARTS;  g_cab[1].nparts = CAB_NUM_PARTS;
    cab_ir_default_mic(&g_cab[0].mic_cfg, 0);
    cab_ir_default_mic(&g_cab[1].mic_cfg, 1);
    cab_ir_load_builtin(0, CAB_MODEL_MESA_412_V30);
    cab_ir_load_builtin(1, CAB_MODEL_MARSH_412_GB);
}

void cab_ir_reset(int unit) {
    if (unit < 0 || unit >= (int)CAB_NUM_UNITS) return;
    cab_engine_t *e = &g_cab[unit];
    if (e->nparts) {
        memset(g_fdl_re[e->part0], 0, e->nparts * sizeof(g_fdl_re[0]));
        memset(g_fdl_im[e->part0], 0, e->nparts * sizeof(g_fdl_im[0]));
    }
    memset(e->overlap, 0, sizeof(e->overlap));
    memset(e->align_buf, 0, sizeof(e->align_buf));
    e->align_wr = 0u;
    e->fdl_pos  = 0u;
    e->hp_z1 = e->hp_z2 = 0.0f;
    e->lp_z1 = e->lp_z2 = 0.0f;
}

void cab_ir_reset_all(void) {
    cab_ir_reset(0);
    cab_ir_reset(1);
}

/* Normal (two 1024-sample units) or long (unit 0 over the whole pool) layout. Switching resets
 * both units' delay lines; the unit that loses or regains its partitions must load again (it
 * reports "nothing loaded", so cab_ir_process reloads a built-in cab and dsp.c a custom IR). */
static void set_layout(uint8_t long_mode) {
    if (g_long_mode == long_mode) return;
    g_long_mode = long_mode;
    g_cab[0].nparts = long_mode ? CAB_LONG_PARTS : CAB_NUM_PARTS;
    g_cab[1].nparts = long_mode ? 0u : CAB_NUM_PARTS;
    g_cab[1].loaded_model  = 0xFFu;
    g_cab[1].has_custom    = 0u;
    g_cab[1].custom_active = 0u;
    if (!long_mode) {
        g_cab[0].loaded_model  = 0xFFu;
        g_cab[0].has_custom    = 0u;
        g_cab[0].custom_active = 0u;
    }
    cab_ir_reset(0);
    cab_ir_reset(1);
}

int cab_ir_long_active(void) {
    return g_long_mode;
}

/* Spectra of `n` samples (float `ir`, or int16 `pcm` x `scale`, or two int16 halves) into the
 * unit's partitions; samples past `n` are zero. */
static void load_ir_partitions(cab_engine_t *e, const float *ir, const int16_t *pcm, const int16_t *pcm_tail,
                               float scale, uint32_t n) {
    float tmp[CAB_FFT_N];
    for (uint32_t p = 0u; p < e->nparts; p++) {
        memset(tmp, 0, sizeof(tmp));
        uint32_t base = p * CAB_PART_LEN;
        for (uint32_t i = 0u; i < CAB_PART_LEN; i++) {
            uint32_t idx = base + i;
            float v = 0.0f;
            if (idx < n) {
                if (ir) v = ir[idx];
                else if (idx < CAB_IR_SAMPLES) v = (float)pcm[idx] * scale;
                else v = (float)pcm_tail[idx - CAB_IR_SAMPLES] * scale;
            }
            tmp[i] = v;
        }
        rfft128_fwd(tmp, g_h_re[e->part0 + p], g_h_im[e->part0 + p]);
    }
}

static void mark_custom(cab_engine_t *e) {
    e->has_custom    = 1u;
    e->custom_active = 1u;
    e->loaded_model  = CAB_MODEL_CUSTOM;
}

void cab_ir_load_float(int unit, const float ir[CAB_IR_SAMPLES]) {
    if (unit < 0 || unit >= (int)CAB_NUM_UNITS) return;
    if (unit == 0) set_layout(0u);
    else if (g_long_mode) return; /* unit 1 has no partitions while unit 0 runs a long IR */
    cab_engine_t *e = &g_cab[unit];
    load_ir_partitions(e, ir, 0, 0, 1.0f, CAB_IR_SAMPLES);
    mark_custom(e);
}

void cab_ir_load_i16(int unit, const int16_t pcm[CAB_IR_SAMPLES], float scale) {
    if (unit < 0 || unit >= (int)CAB_NUM_UNITS) return;
    if (unit == 0) set_layout(0u);
    else if (g_long_mode) return;
    cab_engine_t *e = &g_cab[unit];
    load_ir_partitions(e, 0, pcm, 0, scale, CAB_IR_SAMPLES);
    mark_custom(e);
}

void cab_ir_load_long(const int16_t head[CAB_IR_SAMPLES], const int16_t tail[CAB_IR_SAMPLES], float scale) {
    set_layout(1u);
    cab_engine_t *e = &g_cab[0];
    load_ir_partitions(e, 0, head, tail, scale, CAB_LONG_SAMPLES);
    mark_custom(e);
}

void cab_ir_load_builtin(int unit, uint8_t model) {
    if (unit < 0 || unit >= (int)CAB_NUM_UNITS) return;
    uint8_t m = (model >= 1u && model < CAB_NUM_MODELS) ? model : CAB_MODEL_MESA_412_V30;
    if (unit == 0) set_layout(0u);
    else if (g_long_mode) return;
    cab_engine_t *e = &g_cab[unit];
    synthesize_cab_with_mics(m, &e->mic_cfg, g_synth_ir);
    load_ir_partitions(e, g_synth_ir, 0, 0, 1.0f, CAB_IR_SAMPLES);
    e->loaded_model  = m;
    e->custom_active = 0u;
}

void cab_ir_set_mic_cfg(int unit, const cab_mic_cfg_t *cfg) {
    if (unit < 0 || unit >= (int)CAB_NUM_UNITS || !cfg) return;
    cab_engine_t *e = &g_cab[unit];
    cab_mic_cfg_t c = *cfg;
    c.mic1_type  &= 7u;
    c.mic1_pos   &= 0x7Fu;
    if (c.mic1_angle > 2u) c.mic1_angle = 2u;
    c.mic1_dist  &= 0x7Fu;
    if (c.mic2_type > MIC_COUNT) c.mic2_type = MIC_COUNT;
    c.mic2_pos   &= 0x7Fu;
    if (c.mic2_angle > 2u) c.mic2_angle = 2u;
    c.mic2_dist  &= 0x7Fu;
    c.mic_blend  &= 0x7Fu;
    c.mic2_phase &= 1u;
    c.room_mix   &= 0x7Fu;
    c.reserved    = 0u;

    int changed = (memcmp(&e->mic_cfg, &c, sizeof(c)) != 0);
    e->mic_cfg = c;
    if (changed && !e->custom_active) {
        cab_ir_load_builtin(unit, e->loaded_model);
    }
}

void cab_ir_get_mic_cfg(int unit, cab_mic_cfg_t *out) {
    if (unit < 0 || unit >= (int)CAB_NUM_UNITS || !out) return;
    *out = g_cab[unit].mic_cfg;
}

__attribute__((section(".itcm")))
void cab_ir_process(int unit, float l[48], float r[48], const fx_block_t *b) {
    if (unit < 0 || unit >= (int)CAB_NUM_UNITS) return;
    cab_engine_t *e = &g_cab[unit];
    if (e->nparts == 0u) return; /* unit 1 while unit 0 runs a long IR: audio passes through */

    uint8_t want_model = (b->model < CAB_NUM_MODELS) ? b->model : CAB_MODEL_MESA_412_V30;
    if (want_model == CAB_MODEL_CUSTOM) {
        if (!e->custom_active && !e->has_custom && e->loaded_model != CAB_MODEL_MESA_412_V30) {
            cab_ir_load_builtin(unit, CAB_MODEL_MESA_412_V30);
        }
    } else if (e->loaded_model != want_model || e->custom_active) {
        cab_ir_load_builtin(unit, want_model);
    }

    for (uint32_t i = 0u; i < CAB_PART_LEN; i++) {
        g_time_out[i] = 0.5f * (l[i] + r[i]);
    }
    for (uint32_t i = CAB_PART_LEN; i < CAB_FFT_N; i++) {
        g_time_out[i] = 0.0f;
    }

    uint32_t np  = e->nparts;
    uint32_t p0  = e->part0;
    uint32_t pos = e->fdl_pos;
    rfft128_fwd(g_time_out, g_fdl_re[p0 + pos], g_fdl_im[p0 + pos]);

    for (uint32_t k = 0u; k < CAB_BINS; k++) {
        g_acc_re[k] = 0.0f;
        g_acc_im[k] = 0.0f;
    }
    uint32_t f_idx = pos;
    for (uint32_t p = 0u; p < np; p++) {
        const float *xr = g_fdl_re[p0 + f_idx];
        const float *xi = g_fdl_im[p0 + f_idx];
        const float *hr = g_h_re[p0 + p];
        const float *hi = g_h_im[p0 + p];
        for (uint32_t k = 0u; k < CAB_BINS; k++) {
            float ar = xr[k], ai = xi[k];
            float br = hr[k], bi = hi[k];
            g_acc_re[k] += ar * br - ai * bi;
            g_acc_im[k] += ar * bi + ai * br;
        }
        f_idx = (f_idx == 0u) ? (np - 1u) : (f_idx - 1u);
    }
    e->fdl_pos = (pos + 1u >= np) ? 0u : (pos + 1u);

    rfft128_inv(g_acc_re, g_acc_im, g_time_out);

    float p_hp  = (float)b->p[0] * (1.0f / 127.0f);
    float p_lp  = (float)b->p[1] * (1.0f / 127.0f);
    float p_lvl = (float)b->p[2] * (1.0f / 127.0f);
    float p_dly = (float)b->p[3] * (1.0f / 127.0f);

    float fc_hp = 20.0f * cab_pow2(p_hp * 3.9069f);
    float fc_lp = 2000.0f * cab_pow2(p_lp * 3.170f);
    float gain  = cab_pow2((p_lvl - 0.5f) * 4.0f);
    float dly_s = p_dly * 240.0f;

    float a_hp = cab_exp(-TWO_PI * fc_hp * (1.0f / 48000.0f));
    float a_lp = 1.0f - cab_exp(-TWO_PI * fc_lp * (1.0f / 48000.0f));
    int do_hp  = (b->p[0] > 1u);
    int do_lp  = (b->p[1] < 126u);
    int do_dly = (b->p[3] > 0u);

    float hp_z1 = e->hp_z1, hp_z2 = e->hp_z2;
    float lp_z1 = e->lp_z1, lp_z2 = e->lp_z2;
    uint32_t wr = e->align_wr;
    uint32_t d_int = (uint32_t)dly_s;
    float    d_frc = dly_s - (float)d_int;

    for (uint32_t i = 0u; i < CAB_PART_LEN; i++) {
        float y = g_time_out[i] + e->overlap[i];
        e->overlap[i] = g_time_out[CAB_PART_LEN + i];

        if (do_hp) {
            float h1 = a_hp * (hp_z1 + y - hp_z2);
            hp_z2 = y;
            hp_z1 = h1;
            y = h1;
        }
        if (do_lp) {
            lp_z1 += a_lp * (y - lp_z1);
            lp_z2 += a_lp * (lp_z1 - lp_z2);
            y = lp_z2;
        }
        y *= gain;

        if (do_dly) {
            e->align_buf[wr & CAB_ALIGN_MASK] = y;
            uint32_t r0 = (wr - d_int) & CAB_ALIGN_MASK;
            uint32_t r1 = (wr - d_int - 1u) & CAB_ALIGN_MASK;
            y = e->align_buf[r0] * (1.0f - d_frc) + e->align_buf[r1] * d_frc;
            wr++;
        } else {
            e->align_buf[wr & CAB_ALIGN_MASK] = y;
            wr++;
        }

        l[i] = y;
        r[i] = y;
    }
    e->hp_z1 = hp_z1; e->hp_z2 = hp_z2;
    e->lp_z1 = lp_z1; e->lp_z2 = lp_z2;
    e->align_wr = wr;
}
