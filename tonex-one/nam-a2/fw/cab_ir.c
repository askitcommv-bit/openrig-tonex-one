#include "cab_ir.h"
#include "dsp_math.h"
#ifdef __arm__
#include "sdram.h"
#elif !defined(CAB_IR_AC200_INCLUDED)
#include "cab_ir_ac200.c"
#endif
#include <stddef.h>

extern void *memset(void *dst, int c, size_t n);
extern void *memcpy(void *dst, const void *src, size_t n);
extern int   memcmp(const void *a, const void *b, size_t n);

#ifdef DSP_RUNTIME_AUDIO_MODE
#define CAB_RUNTIME_DUAL  1
#define CAB_NUPC          1
#define CAB_NUPC_ACTIVE() (DSP_IS_LOW_LATENCY)
#define CAB_HEAD_LEN      96u
#define CAB_SUB_COUNT     DSP_BLK_PER_MS
#define CAB_FFT_N         128u
#define CAB_FFT_HALF      64u
#define CAB_FFT_Q         32u
#define CAB_FFT_LOG2_HALF 6u
#define CAB_PART_LEN      48u
#define CAB_NUM_PARTS     (CAB_NUPC_ACTIVE() ? 20u : 22u)
#define CAB_BUILD_PARTS   (CAB_NUPC_ACTIVE() ? 2u : 6u)
#define CAB_LONG_PARTS    (CAB_NUPC_ACTIVE() ? 41u : 43u)
#define CAB_BINS          65u
#define CAB_POOL_PARTS    44u /* 22 * 2 in 48-smp mode; parts 41..43 alias NUPC head buffers in 12-smp mode */
#else
#define CAB_RUNTIME_DUAL  0
#if DSP_BLOCK_SIZE < 48
typedef char cab_nupc_blk_check[((DSP_BLOCK_SIZE > 0) && ((48 % DSP_BLOCK_SIZE) == 0) && (((DSP_BLOCK_SIZE % 6) == 0) || ((DSP_BLOCK_SIZE % 4) == 0))) ? 1 : -1];
#define CAB_NUPC          1
#define CAB_NUPC_ACTIVE() 1
#define CAB_HEAD_LEN      96u
#define CAB_SUB_COUNT     (48u / DSP_BLOCK_SIZE)
#define CAB_FFT_N         128u
#define CAB_FFT_HALF      64u
#define CAB_FFT_Q         32u
#define CAB_FFT_LOG2_HALF 6u
#define CAB_PART_LEN      48u
#define CAB_NUM_PARTS     20u /* 96 + 20 * 48 = 1056 >= 1024 samples (one unit, normal layout) */
#if DSP_BLOCK_SIZE <= 12
#define CAB_BUILD_PARTS   2u  /* tail partition spectra per cab_ir_switch_step slice */
#else
#define CAB_BUILD_PARTS   4u  /* tail partition spectra per cab_ir_switch_step slice */
#endif
#define CAB_LONG_PARTS    41u /* 96 + 41 * 48 = 2064 >= 2048: a long IR on CAB 1 uses both units' partitions */
#define CAB_BINS          65u /* N/2 + 1 = 65 complex frequency bins */
#else
#define CAB_NUPC          0
#define CAB_NUPC_ACTIVE() 0
#define CAB_FFT_N         128u
#define CAB_FFT_HALF      64u
#define CAB_FFT_Q         32u
#define CAB_FFT_LOG2_HALF 6u
#define CAB_PART_LEN      48u
#define CAB_NUM_PARTS     22u /* 22 * 48 = 1056 >= 1024 samples (one unit, normal layout) */
#define CAB_BUILD_PARTS   6u  /* partition spectra per cab_ir_switch_step slice */
#define CAB_LONG_PARTS    43u /* 43 * 48 = 2064 >= 2048: a long IR on CAB 1 uses both units' partitions */
#define CAB_BINS          65u /* N/2 + 1 = 65 complex frequency bins */
#endif
#if CAB_NUPC
#define CAB_POOL_PARTS CAB_LONG_PARTS
#else
#define CAB_POOL_PARTS (CAB_NUM_PARTS * CAB_NUM_UNITS)
#endif
#endif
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
    return x * (1.0f - x2 * (0.16666667f - x2 * (0.0083333338f - x2 * (0.00019841270f - x2 * (2.7557319e-6f - x2 * 2.5052108e-8f)))));
}

static inline float cab_cos(float x) {
    while (x > PI_F)  x -= TWO_PI;
    while (x < -PI_F) x += TWO_PI;
    float sign = 1.0f;
    if (x > 1.5707963268f)  { x = PI_F - x;  sign = -1.0f; }
    if (x < -1.5707963268f) { x = -PI_F - x; sign = -1.0f; }
    float x2 = x * x;
    return sign * (1.0f - x2 * (0.5f - x2 * (0.041666668f - x2 * (0.0013888889f
        - x2 * (2.4801587e-5f - x2 * (2.7557319e-7f - x2 * 2.0876757e-9f))))));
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

/* Precomputed tables for CAB_FFT_HALF-pt complex FFT + CAB_FFT_N-pt real-FFT unpack */
static float   g_tw64_re[CAB_FFT_Q]    __attribute__((section(".dtcm")));
static float   g_tw64_im[CAB_FFT_Q]    __attribute__((section(".dtcm")));
static float   g_tw128_re[CAB_FFT_HALF] __attribute__((section(".dtcm")));
static float   g_tw128_im[CAB_FFT_HALF] __attribute__((section(".dtcm")));
static uint8_t g_bitrev64[CAB_FFT_HALF] __attribute__((section(".dtcm")));
static uint8_t g_tables_ready = 0u;

/* IR spectra and input delay lines for both units, as one pool of partitions: normally unit 0
 * uses [0, 22) and unit 1 [22, 44); with a long (2048-sample) IR on unit 0 it uses [0, 43) and
 * unit 1 passes audio through untouched. Same memory as two separate units. */
#if CAB_RUNTIME_DUAL
/* In 48-sample mode all 44 partitions are active; in 12-sample NUPC mode only 0..40 are active,
 * so partitions 41..43 cleanly hold the NUPC time-domain head/history buffers with 0 extra DTCM. */
typedef union {
    float parts[CAB_POOL_PARTS][CAB_BINS];
    struct {
        float active[41][CAB_BINS];
        float head_ir_rev[CAB_HEAD_LEN];
        float x_ready[CAB_PART_LEN];
        float y_cur[CAB_PART_LEN];
    } nupc;
} cab_h_pool_u;
typedef union {
    float parts[CAB_POOL_PARTS][CAB_BINS];
    struct {
        float active[41][CAB_BINS];
        float x_hist[CAB_HEAD_LEN + CAB_PART_LEN];
    } nupc;
} cab_fdl_pool_u;
_Static_assert(sizeof(((cab_h_pool_u *)0)->nupc) <= sizeof(((cab_h_pool_u *)0)->parts), "NUPC h-pool alias overflow");
_Static_assert(sizeof(((cab_fdl_pool_u *)0)->nupc) <= sizeof(((cab_fdl_pool_u *)0)->parts), "NUPC fdl-pool alias overflow");
static cab_h_pool_u   g_h_re_u   __attribute__((section(".dtcm")));
static cab_h_pool_u   g_h_im_u   __attribute__((section(".dtcm")));
static cab_fdl_pool_u g_fdl_re_u __attribute__((section(".dtcm")));
static cab_fdl_pool_u g_fdl_im_u __attribute__((section(".dtcm")));
#define g_h_re   (g_h_re_u.parts)
#define g_h_im   (g_h_im_u.parts)
#define g_fdl_re (g_fdl_re_u.parts)
#define g_fdl_im (g_fdl_im_u.parts)
static inline float *cab_head_ir_rev(int u) { return (u == 0) ? g_h_re_u.nupc.head_ir_rev : g_h_im_u.nupc.head_ir_rev; }
static inline float *cab_x_ready(int u)     { return (u == 0) ? g_h_re_u.nupc.x_ready     : g_h_im_u.nupc.x_ready; }
static inline float *cab_y_cur(int u)       { return (u == 0) ? g_h_re_u.nupc.y_cur       : g_h_im_u.nupc.y_cur; }
static inline float *cab_x_hist(int u)      { return (u == 0) ? g_fdl_re_u.nupc.x_hist    : g_fdl_im_u.nupc.x_hist; }
#else
static float g_h_re[CAB_POOL_PARTS][CAB_BINS]   __attribute__((section(".dtcm")));
static float g_h_im[CAB_POOL_PARTS][CAB_BINS]   __attribute__((section(".dtcm")));
static float g_fdl_re[CAB_POOL_PARTS][CAB_BINS] __attribute__((section(".dtcm")));
static float g_fdl_im[CAB_POOL_PARTS][CAB_BINS] __attribute__((section(".dtcm")));
#endif
static uint8_t g_long_mode = 0u; /* 1: unit 0 runs a long IR over the whole pool */

typedef struct {
    float   b0, b1, b2, a1, a2;
    uint8_t active;
} cab_bq_t;

typedef struct {
    uint32_t      part0;  /* first pool partition */
    uint32_t      nparts; /* partitions in use (0: unit passes audio through) */
    float         overlap[CAB_PART_LEN];
    float         align_buf[CAB_ALIGN_MAX];
    uint32_t      align_wr;
    uint32_t      fdl_pos;
#if CAB_NUPC
#if !CAB_RUNTIME_DUAL
    float         head_ir_rev[CAB_HEAD_LEN];
    float         x_hist[CAB_HEAD_LEN + CAB_PART_LEN];
    float         x_ready[CAB_PART_LEN];
    float         y_cur[CAB_PART_LEN];
#endif
    float         acc_re[CAB_BINS];
    float         acc_im[CAB_BINS];
    uint8_t       sb;
#endif
    cab_bq_t      hp_bq[2];
    cab_bq_t      lp_bq[2];
    float         hp_z[2][2];
    float         lp_z[2][2];
    float         hp_mix, lp_mix; /* each cut's share, 0 = off: a filter that stops or starts at once clicks */
    float         cut_lo, cut_hi; /* where the knobs stood when the cuts were made */
    uint8_t       cut_slopes, cut_valid;
    float         gain;        /* the level last played, moved smoothly to a new one; < 0: take it at once */
    float         lvl_k;
    float         lvl_gain;
    uint8_t       lvl_valid;
    float         align_d;     /* the align delay last played, in samples */
    cab_mic_cfg_t mic_cfg;
    uint8_t       loaded_model;
    uint8_t       has_custom;
    uint8_t       custom_active;
    uint8_t       ir_valid;
    uint8_t       build_model;  /* built-in cab being built in slices (cab_ir_switch_step), 0 = none */
    uint8_t       build_custom; /* custom IR being loaded in slices: 0=none, 1=i16, 2=dual, 3=long, 4=ac200 */
    uint8_t       build_pos;    /* its next slice: synthesis/blend phases, then partition groups */
    const int16_t *build_pcm1;
    const int16_t *build_pcm2;
    float         build_scale1;
    float         build_scale2;
    cab_mic_cfg_t build_dual_cfg;
} cab_engine_t;

static cab_engine_t g_cab[CAB_NUM_UNITS] __attribute__((section(".dtcm")));

/* Shared DTCM scratch buffers (single-threaded DSP loop) */
static float g_fft_re[CAB_FFT_HALF]   __attribute__((section(".dtcm")));
static float g_fft_im[CAB_FFT_HALF]   __attribute__((section(".dtcm")));
#if !CAB_NUPC
static float g_acc_re[CAB_BINS]       __attribute__((section(".dtcm")));
static float g_acc_im[CAB_BINS]       __attribute__((section(".dtcm")));
#endif
static float g_time_out[CAB_FFT_N]    __attribute__((section(".dtcm")));
typedef struct {
    float synth_ir[CAB_IR_SAMPLES];
    float mic_ir1[CAB_IR_SAMPLES];
    float mic_ir2[CAB_IR_SAMPLES];
} cab_synth_scratch_t;
#ifdef __arm__
static cab_synth_scratch_t *g_cab_scratch;
static inline cab_synth_scratch_t *cab_scratch_ensure(void) {
    if (!g_cab_scratch && sdram_ok()) {
        g_cab_scratch = (cab_synth_scratch_t *)sdram_alloc(sizeof(cab_synth_scratch_t));
    }
    return g_cab_scratch;
}
#else
static cab_synth_scratch_t  g_cab_scratch_host;
static cab_synth_scratch_t * const g_cab_scratch = &g_cab_scratch_host;
static inline cab_synth_scratch_t *cab_scratch_ensure(void) { return g_cab_scratch; }
#endif
#define g_synth_ir (g_cab_scratch->synth_ir)
#define g_mic_ir1  (g_cab_scratch->mic_ir1)
#define g_mic_ir2  (g_cab_scratch->mic_ir2)

__attribute__((section(".itcm")))
static void fft64_complex(float re[CAB_FFT_HALF], float im[CAB_FFT_HALF], int inv) {
    for (uint32_t i = 0u; i < CAB_FFT_HALF; i++) {
        uint32_t j = g_bitrev64[i];
        if (i < j) {
            float tr = re[i]; re[i] = re[j]; re[j] = tr;
            float ti = im[i]; im[i] = im[j]; im[j] = ti;
        }
    }
    const float sign = inv ? 1.0f : -1.0f;
    for (uint32_t len = 2u; len <= CAB_FFT_HALF; len <<= 1u) {
        uint32_t half = len >> 1u;
        uint32_t step = CAB_FFT_HALF / len;
        for (uint32_t i = 0u; i < CAB_FFT_HALF; i += len) {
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
static void rfft128_fwd(const float x[CAB_FFT_N], float out_re[CAB_BINS], float out_im[CAB_BINS]) {
    for (uint32_t k = 0u; k < CAB_FFT_HALF; k++) {
        g_fft_re[k] = x[2u * k];
        g_fft_im[k] = x[2u * k + 1u];
    }
    fft64_complex(g_fft_re, g_fft_im, 0);

    out_re[0]            = g_fft_re[0] + g_fft_im[0];
    out_im[0]            = 0.0f;
    out_re[CAB_FFT_HALF] = g_fft_re[0] - g_fft_im[0];
    out_im[CAB_FFT_HALF] = 0.0f;

    for (uint32_t k = 1u; k < CAB_FFT_Q; k++) {
        uint32_t nk = CAB_FFT_HALF - k;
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
    out_re[CAB_FFT_Q] = g_fft_re[CAB_FFT_Q];
    out_im[CAB_FFT_Q] = -g_fft_im[CAB_FFT_Q];
}

__attribute__((section(".itcm")))
static void rfft128_inv(const float in_re[CAB_BINS], const float in_im[CAB_BINS], float y[CAB_FFT_N]) {
    g_fft_re[0] = 0.5f * (in_re[0] + in_re[CAB_FFT_HALF]);
    g_fft_im[0] = 0.5f * (in_re[0] - in_re[CAB_FFT_HALF]);

    for (uint32_t k = 1u; k < CAB_FFT_Q; k++) {
        uint32_t nk = CAB_FFT_HALF - k;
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
    g_fft_re[CAB_FFT_Q] = in_re[CAB_FFT_Q];
    g_fft_im[CAB_FFT_Q] = -in_im[CAB_FFT_Q];

    fft64_complex(g_fft_re, g_fft_im, 1);

    const float inv_n = 1.0f / (float)CAB_FFT_HALF;
    for (uint32_t k = 0u; k < CAB_FFT_HALF; k++) {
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
#ifdef __arm__
#define CAB_COLD_OS COLD_TEXT __attribute__((optimize("Os", "fast-math")))
#else
#define CAB_COLD_OS
#endif

CAB_COLD_OS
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

CAB_COLD_OS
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

CAB_COLD_OS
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

CAB_COLD_OS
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

CAB_COLD_OS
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

COLD_RODATA static const cab_voice_t CAB_VOICES[16] = {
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

COLD_RODATA static const mic_profile_t MIC_PROFILES[MIC_COUNT] = {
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

#ifndef CAB_TRIM_COMMON_DELAY
#define CAB_TRIM_COMMON_DELAY 1
#endif

static inline uint32_t mic_delay_samp(uint8_t pos_cc, uint8_t dist_cc) {
    const float pos  = (float)(pos_cc  & 0x7Fu) * (1.0f / 127.0f);
    const float dist = (float)(dist_cc & 0x7Fu) * (1.0f / 127.0f);
    uint32_t d = (uint32_t)(dist * 36.0f + pos * 6.0f);
    return (d > 64u) ? 64u : d;
}

static inline uint32_t cab_common_delay(const cab_mic_cfg_t *mic, int dual) {
#if CAB_TRIM_COMMON_DELAY
    int mute1 = (mic->reserved & 1u) != 0u;
    int mute2 = (mic->reserved & 2u) != 0u;
    uint32_t d1 = mic_delay_samp(mic->mic1_pos, mic->mic1_dist);
    if (!dual || mute2) return mute1 ? 0u : d1;
    uint32_t d2 = mic_delay_samp(mic->mic2_pos, mic->mic2_dist);
    if (mute1) return d2;
    return (d1 < d2) ? d1 : d2;
#else
    (void)mic; (void)dual;
    return 0u;
#endif
}

/* Apply one microphone's biquad capsule EQ + Cap/Edge beaming + 0/45/90 deg angle + Close/Far distance + room
 * split across 3 bounded steps (~25-35k cycles each) so preset switching never stalls blk<=12 audio. */
CAB_COLD_OS
static void apply_mic_step(uint32_t step, const float base_ir[CAB_IR_SAMPLES], float out_ir[CAB_IR_SAMPLES],
                           uint8_t mic_type, uint8_t pos_cc, uint8_t angle, uint8_t dist_cc,
                           float room_amt, uint32_t trim_d) {
    const mic_profile_t *mp = &MIC_PROFILES[mic_type & 7u];
    const float pos  = (float)(pos_cc & 0x7Fu) * (1.0f / 127.0f);  /* 0=Cap, 0.5=Edge, 1.0=Cone */
    const float dist = (float)(dist_cc & 0x7Fu) * (1.0f / 127.0f); /* 0=Close 0", 1.0=Far 24" */

    if (step == 0u) {
        /* Physical distance time-of-arrival delay (relative to closest active mic when CAB_TRIM_COMMON_DELAY=1) */
        uint32_t d_samp = mic_delay_samp(pos_cc, dist_cc);
        d_samp = (d_samp > trim_d) ? (d_samp - trim_d) : 0u;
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
        return;
    }
    if (step == 1u) {
        /* 2. Mic capsule Presence Peak & Low-Mid Body EQ (presence softens smoothly as you move off-axis!) */
        float pres_scale = (1.0f - 0.55f * pos) * ((angle == 0u) ? 1.0f : ((angle == 1u) ? 0.55f : 0.15f));
        bq_peak_ir(out_ir, mp->pres_hz, 1.4f, mp->pres_db * pres_scale);
        bq_peak_ir(out_ir, mp->body_hz, 1.2f, mp->body_db);
        return;
    }
    /* step == 2u: 3. Speaker cone beaming + Mic Angle + 4. Natural studio room early reflections */
    float angle_mul = (angle == 0u) ? 1.0f : ((angle == 1u) ? 0.66f : 0.42f);
    float pos_mul   = 1.0f - 0.60f * pos;
    float eff_lp    = mp->lp_hz * pos_mul * angle_mul;
    if (eff_lp < 1600.0f) eff_lp = 1600.0f;
    if (eff_lp > 17500.0f) eff_lp = 17500.0f;
    bq_lpf_ir(out_ir, eff_lp, 0.707f);
    if (angle == 2u) {
        bq_lpf_ir(out_ir, eff_lp * 1.15f, 0.707f);
    }
    float er_g = (0.02f + 0.14f * dist + 0.18f * room_amt);
    if (er_g > 0.015f) {
        static const uint16_t ER_TAPS[6] = { 137u, 229u, 331u, 449u, 593u, 761u };
        static const float    ER_G[6]    = { 0.28f, -0.22f, 0.18f, -0.14f, 0.11f, -0.08f };
        for (int t = 0; t < 6; t++) {
            uint32_t off = (uint32_t)ER_TAPS[t];
            if (off > trim_d) off -= trim_d;
            float g = er_g * ER_G[t];
            for (uint32_t n = CAB_IR_SAMPLES - 1u; n >= off; n--) {
                out_ir[n] += g * base_ir[n - off];
            }
        }
    }
}

/* Built-in cab synthesis in CAB_SYNTH_PHASES bounded slices (~20-35k cycles each), so a preset switch
 * spreads it smoothly over blk<=12 audio blocks with zero underruns. */
#define CAB_SYNTH_PHASES 11u
CAB_COLD_OS
static void synth_phase(uint32_t phase, uint8_t model, const cab_mic_cfg_t *mic, float ir[CAB_IR_SAMPLES]) {
    float room_amt = (float)(mic->room_mix & 0x7Fu) * (1.0f / 127.0f);
    int dual = (mic->mic2_type >= 1u && mic->mic2_type <= MIC_COUNT);
    uint8_t idx = (model >= 1u && model < CAB_NUM_MODELS) ? (model - 1u) : 0u;
    const cab_voice_t *v = &CAB_VOICES[idx];
    if (phase == 0u) {
        memset(ir, 0, CAB_IR_SAMPLES * sizeof(float));
        ir[0] = 1.0f;
        bq_hpf_ir(ir, v->hpf_hz, 0.707f);
        bq_peak_ir(ir, v->res_hz, 1.8f, v->res_db);
        return;
    }
    if (phase == 1u) {
        bq_peak_ir(ir, v->dip_hz, 1.4f, v->dip_db);
        bq_peak_ir(ir, v->mid_hz, v->mid_q, v->mid_db);
        return;
    }
    if (phase == 2u) {
        bq_peak_ir(ir, v->hi_hz,  1.8f, v->hi_db);
        bq_lpf_ir(ir, v->lpf_hz, 0.707f);
        return;
    }
    if (phase == 3u) {
        bq_lpf_ir(ir, v->lpf_hz * 1.12f, 0.707f);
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
        return;
    }
    if (phase >= 4u && phase <= 6u) {
        apply_mic_step(phase - 4u, ir, g_mic_ir1, mic->mic1_type, mic->mic1_pos, mic->mic1_angle, mic->mic1_dist,
                       room_amt, cab_common_delay(mic, dual));
        return;
    }
    if (phase >= 7u && phase <= 9u) {
        if (dual) {
            apply_mic_step(phase - 7u, ir, g_mic_ir2, (uint8_t)(mic->mic2_type - 1u),
                           mic->mic2_pos, mic->mic2_angle, mic->mic2_dist,
                           room_amt, cab_common_delay(mic, dual));
        }
        return;
    }
    /* phase == 10u: blend + window + trim */
    int mute1 = (mic->reserved & 1u) != 0u;
    int mute2 = (mic->reserved & 2u) != 0u;
    if (dual) {
        float b = (float)(mic->mic_blend & 0x7Fu) * (1.0f / 127.0f);
        float g1 = mute1 ? 0.0f : (mute2 ? 1.0f : (1.0f - b));
        float g2 = mute2 ? 0.0f : (mute1 ? ((mic->mic2_phase & 1u) ? -1.0f : 1.0f) : ((mic->mic2_phase & 1u) ? -b : b));
        for (uint32_t n = 0u; n < CAB_IR_SAMPLES; n++) {
            ir[n] = g1 * g_mic_ir1[n] + g2 * g_mic_ir2[n];
        }
    } else if (mute1) {
        memset(ir, 0, CAB_IR_SAMPLES * sizeof(float));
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

CAB_COLD_OS
static void synthesize_cab_with_mics(uint8_t model, const cab_mic_cfg_t *mic, float ir[CAB_IR_SAMPLES]) {
    for (uint32_t p = 0u; p < CAB_SYNTH_PHASES; p++) synth_phase(p, model, mic, ir);
}

__attribute__((optimize("Os", "fast-math")))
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

__attribute__((optimize("Os", "fast-math")))
void cab_ir_init(void) {
    if (!g_tables_ready) {
        for (uint32_t k = 0u; k < CAB_FFT_Q; k++) {
            float ang = TWO_PI * (float)k * (1.0f / (float)CAB_FFT_HALF);
            g_tw64_re[k] = cab_cos(ang);
            g_tw64_im[k] = cab_sin(ang);
        }
        for (uint32_t k = 0u; k < CAB_FFT_HALF; k++) {
            float ang = TWO_PI * (float)k * (1.0f / (float)CAB_FFT_N);
            g_tw128_re[k] = cab_cos(ang);
            g_tw128_im[k] = cab_sin(ang);
        }
        for (uint32_t i = 0u; i < CAB_FFT_HALF; i++) {
            uint32_t r = 0u;
            for (uint32_t b = 0u; b < CAB_FFT_LOG2_HALF; b++) r = (r << 1u) | ((i >> b) & 1u);
            g_bitrev64[i] = (uint8_t)r;
        }
        g_tables_ready = 1u;
    }
    memset(g_cab, 0, sizeof(g_cab));
    (void)cab_scratch_ensure();
    g_long_mode = 0u;
    g_cab[0].part0 = 0u;             g_cab[0].nparts = CAB_NUM_PARTS;
    g_cab[1].part0 = CAB_NUM_PARTS;  g_cab[1].nparts = CAB_NUM_PARTS;
    g_cab[0].gain = g_cab[1].gain = -1.0f;
    cab_ir_default_mic(&g_cab[0].mic_cfg, 0);
    cab_ir_default_mic(&g_cab[1].mic_cfg, 1);
    cab_ir_load_builtin(0, CAB_MODEL_MESA_412_V30);
    cab_ir_load_builtin(1, CAB_MODEL_MARSH_412_GB);
}

__attribute__((noinline, optimize("Os", "fast-math")))
void cab_ir_reset(int unit) {
    if (unit < 0 || unit >= (int)CAB_NUM_UNITS) return;
    cab_engine_t *e = &g_cab[unit];
    if (e->nparts) {
        memset(g_fdl_re[e->part0], 0, e->nparts * sizeof(g_fdl_re[0]));
        memset(g_fdl_im[e->part0], 0, e->nparts * sizeof(g_fdl_im[0]));
    }
    memset(e->overlap, 0, sizeof(e->overlap));
    memset(e->align_buf, 0, sizeof(e->align_buf));
    e->align_wr  = 0u;
    e->fdl_pos   = 0u;
#if CAB_NUPC
    if (CAB_NUPC_ACTIVE()) {
#if CAB_RUNTIME_DUAL
        memset(cab_x_hist(unit), 0, (CAB_HEAD_LEN + CAB_PART_LEN) * sizeof(float));
        memset(cab_x_ready(unit), 0, CAB_PART_LEN * sizeof(float));
        memset(cab_y_cur(unit), 0, CAB_PART_LEN * sizeof(float));
#else
        memset(e->x_hist, 0, sizeof(e->x_hist));
        memset(e->x_ready, 0, sizeof(e->x_ready));
        memset(e->y_cur, 0, sizeof(e->y_cur));
#endif
        memset(e->acc_re, 0, sizeof(e->acc_re));
        memset(e->acc_im, 0, sizeof(e->acc_im));
        e->sb = (unit & 1) ? (uint8_t)(CAB_SUB_COUNT / 2u) : 0u;
    } else {
        memset(e->acc_re, 0, sizeof(e->acc_re));
        memset(e->acc_im, 0, sizeof(e->acc_im));
        e->sb = 0u;
    }
#endif
    memset(e->hp_z, 0, sizeof(e->hp_z));
    memset(e->lp_z, 0, sizeof(e->lp_z));
    e->cut_valid = 0u;
    e->lvl_valid = 0u;
    e->gain      = -1.0f;
    if (unit == 0 && cab_ir_ac200_active()) {
#ifdef __arm__
        if (cold_code_ready()) cab_ir_ac200_reset();
#else
        cab_ir_ac200_reset();
#endif
    }
}

void cab_ir_reset_all(void) {
    cab_ir_reset(0);
    cab_ir_reset(1);
}

COLD_TEXT void cab_ir_on_audio_mode_change(void) {
    g_long_mode = 0u;
    g_cab_ac200_active = 0u;
    g_cab[0].part0 = 0u;             g_cab[0].nparts = CAB_NUM_PARTS;
    g_cab[1].part0 = CAB_NUM_PARTS;  g_cab[1].nparts = CAB_NUM_PARTS;
    for (int u = 0; u < (int)CAB_NUM_UNITS; u++) {
        g_cab[u].loaded_model  = 0xFFu;
        g_cab[u].has_custom    = 0u;
        g_cab[u].custom_active = 0u;
        g_cab[u].ir_valid      = 0u;
        g_cab[u].build_model   = 0u;
        g_cab[u].build_custom  = 0u;
        g_cab[u].build_pos     = 0u;
    }
    memset(g_h_re, 0, sizeof(g_h_re));
    memset(g_h_im, 0, sizeof(g_h_im));
    memset(g_fdl_re, 0, sizeof(g_fdl_re));
    memset(g_fdl_im, 0, sizeof(g_fdl_im));
    cab_ir_reset_all();
}

/* Normal (two 1024-sample units) or long (unit 0 over the whole pool) layout. Switching resets
 * both units' delay lines; the unit that loses or regains its partitions must load again (it
 * reports "nothing loaded", so cab_ir_process reloads a built-in cab and dsp.c a custom IR). */
static void set_layout(uint8_t long_mode) {
    if (g_long_mode == long_mode) return;
    g_long_mode = long_mode;
    g_cab[0].part0  = 0u;
    g_cab[0].nparts = long_mode ? CAB_LONG_PARTS : CAB_NUM_PARTS;
    g_cab[1].part0  = CAB_NUM_PARTS;
    g_cab[1].nparts = long_mode ? 0u : CAB_NUM_PARTS;
    g_cab[1].loaded_model  = 0xFFu;
    g_cab[1].has_custom    = 0u;
    g_cab[1].custom_active = 0u;
    g_cab[1].ir_valid      = 0u;
    g_cab[1].build_model   = 0u;
    g_cab[1].build_custom  = 0u;
    g_cab[1].build_pos     = 0u;
    if (!long_mode) {
        g_cab_ac200_active = 0u;
        g_cab[0].loaded_model  = 0xFFu;
        g_cab[0].has_custom    = 0u;
        g_cab[0].custom_active = 0u;
        g_cab[0].ir_valid      = 0u;
        g_cab[0].build_model   = 0u;
        g_cab[0].build_custom  = 0u;
        g_cab[0].build_pos     = 0u;
    }
    cab_ir_reset(0);
    cab_ir_reset(1);
}

int cab_ir_long_active(void) {
    return g_long_mode;
}

/* Spectra of `n` samples (float `ir`, or int16 `pcm` x `scale`, or two int16 halves) into the
 * unit's partitions; samples past `n` are zero. */
static inline float cab_ir_sample(const float *ir, const int16_t *pcm, const int16_t *pcm_tail,
                                  float scale, uint32_t n, uint32_t idx) {
    if (idx >= n) return 0.0f;
    if (ir) return ir[idx];
    if (idx < CAB_IR_SAMPLES) return (float)pcm[idx] * scale;
    return (float)pcm_tail[idx - CAB_IR_SAMPLES] * scale;
}

__attribute__((optimize("Os", "fast-math")))
static void load_ir_partitions_range(cab_engine_t *e, const float *ir, const int16_t *pcm, const int16_t *pcm_tail,
                                     float scale, uint32_t n, uint32_t p_first, uint32_t p_end) {
#if CAB_NUPC
    uint32_t head_off = 0u;
    if (CAB_NUPC_ACTIVE()) {
        if (p_first == 0u) {
#if CAB_RUNTIME_DUAL
            float *hrev = cab_head_ir_rev((int)(e - g_cab));
#else
            float *hrev = e->head_ir_rev;
#endif
            for (uint32_t k = 0u; k < CAB_HEAD_LEN; k++) {
                hrev[k] = cab_ir_sample(ir, pcm, pcm_tail, scale, n, (CAB_HEAD_LEN - 1u) - k);
            }
        }
        head_off = CAB_HEAD_LEN;
    }
#else
    const uint32_t head_off = 0u;
#endif
    float tmp[CAB_FFT_N];
    for (uint32_t p = p_first; p < p_end; p++) {
        memset(tmp, 0, sizeof(tmp));
        uint32_t base = head_off + p * CAB_PART_LEN;
        for (uint32_t i = 0u; i < CAB_PART_LEN; i++) {
            tmp[i] = cab_ir_sample(ir, pcm, pcm_tail, scale, n, base + i);
        }
        rfft128_fwd(tmp, g_h_re[e->part0 + p], g_h_im[e->part0 + p]);
    }
}

static void load_ir_partitions(cab_engine_t *e, const float *ir, const int16_t *pcm, const int16_t *pcm_tail,
                               float scale, uint32_t n) {
    load_ir_partitions_range(e, ir, pcm, pcm_tail, scale, n, 0u, e->nparts);
}

static void mark_custom(cab_engine_t *e) {
    e->has_custom    = 1u;
    e->custom_active = 1u;
    e->ir_valid      = 1u;
    e->loaded_model  = CAB_MODEL_CUSTOM;
}

static void cab_blend_dual_i16(const int16_t *pcm1, float scale1,
                               const int16_t *pcm2, float scale2,
                               const cab_mic_cfg_t *cfg) {
    uint8_t b_cc = cfg->mic_blend & 0x7Fu;
    float b  = (b_cc == 64u) ? 0.5f : ((float)b_cc * (1.0f / 127.0f));
    float w1 = (cfg->reserved & CAB_FLAG_MIC1_MUTE) ? 0.0f : (1.0f - b);
    float w2 = (cfg->reserved & CAB_FLAG_MIC2_MUTE) ? 0.0f : b;
    if (cfg->mic2_phase & 1u) w2 = -w2;
    w1 *= scale1;
    w2 *= scale2;
    for (uint32_t i = 0u; i < CAB_IR_SAMPLES; i++) {
        g_synth_ir[i] = (float)pcm1[i] * w1 + (float)pcm2[i] * w2;
    }
}

void cab_ir_load_i16(int unit, const int16_t pcm[CAB_IR_SAMPLES], float scale) {
    if (unit < 0 || unit >= (int)CAB_NUM_UNITS) return;
    if (unit == 0) { set_layout(0u); g_cab_ac200_active = 0u; }
    else if (g_long_mode) return;
    cab_engine_t *e = &g_cab[unit];
    e->build_model  = 0u;
    e->build_custom = 0u;
    e->build_pos    = 0u;
    load_ir_partitions(e, 0, pcm, 0, scale, CAB_IR_SAMPLES);
    mark_custom(e);
}

__attribute__((optimize("Os")))
void cab_ir_load_dual_i16(const int16_t pcm1[CAB_IR_SAMPLES], float scale1,
                          const int16_t pcm2[CAB_IR_SAMPLES], float scale2,
                          const cab_mic_cfg_t *cfg) {
    if (!pcm1 || !pcm2 || !cfg || !cab_scratch_ensure()) return;
    set_layout(0u);
    g_cab_ac200_active = 0u;
    cab_engine_t *e = &g_cab[0];
    e->build_model  = 0u;
    e->build_custom = 0u;
    e->build_pos    = 0u;
    for (uint32_t u = 0u; u < CAB_NUM_UNITS; u++) g_cab[u].build_pos = 0u;
    cab_blend_dual_i16(pcm1, scale1, pcm2, scale2, cfg);
    load_ir_partitions(e, g_synth_ir, 0, 0, 1.0f, CAB_IR_SAMPLES);
    mark_custom(e);
}

void cab_ir_load_long(const int16_t head[CAB_IR_SAMPLES], const int16_t tail[CAB_IR_SAMPLES], float scale) {
    set_layout(1u);
    g_cab_ac200_active = 0u;
    cab_engine_t *e = &g_cab[0];
    e->build_model  = 0u;
    e->build_custom = 0u;
    e->build_pos    = 0u;
    load_ir_partitions(e, 0, head, tail, scale, CAB_LONG_SAMPLES);
    mark_custom(e);
}

void cab_ir_load_ac200(const int16_t pcm[CAB_AC200_SAMPLES], float scale) {
    if (!pcm) return;
    set_layout(1u);
    g_cab_ac200_active = 0u;
    cab_engine_t *e = &g_cab[0];
    e->build_model  = 0u;
    e->build_custom = 0u;
    e->build_pos    = 0u;
    load_ir_partitions(e, 0, pcm, pcm + CAB_IR_SAMPLES, scale, CAB_AC200_HEAD_SAMPLES);
#ifdef __arm__
    if (cold_code_ready()) (void)cab_ir_ac200_load_all(pcm, scale);
#else
    (void)cab_ir_ac200_load_all(pcm, scale);
#endif
    mark_custom(e);
}

__attribute__((optimize("Os", "fast-math")))
void cab_ir_load_builtin(int unit, uint8_t model) {
    if (unit < 0 || unit >= (int)CAB_NUM_UNITS || !cab_scratch_ensure()) return;
#ifdef __arm__
    if (!cold_code_ready()) return;
#endif
    uint8_t m = (model >= 1u && model < CAB_NUM_MODELS) ? model : CAB_MODEL_MESA_412_V30;
    if (unit == 0) { set_layout(0u); g_cab_ac200_active = 0u; }
    else if (g_long_mode) return;
    cab_engine_t *e = &g_cab[unit];
    e->build_model  = 0u;
    e->build_custom = 0u;
    e->build_pos    = 0u;
    /* The scratch IR is shared: a build in slices under way starts its synthesis again */
    for (uint32_t u = 0u; u < CAB_NUM_UNITS; u++) g_cab[u].build_pos = 0u;
    synthesize_cab_with_mics(m, &e->mic_cfg, g_synth_ir);
    load_ir_partitions(e, g_synth_ir, 0, 0, 1.0f, CAB_IR_SAMPLES);
    e->loaded_model  = m;
    e->custom_active = 0u;
    e->ir_valid      = 1u;
}

/* Stores a unit's mic setup; returns 1 when the setup the synthesis uses has changed. */
static int store_mic_cfg(cab_engine_t *e, const cab_mic_cfg_t *cfg) {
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
    c.reserved   &= 0x7Fu;

    cab_mic_cfg_t prev_s = e->mic_cfg;
    cab_mic_cfg_t next_s = c;
    prev_s.reserved &= (CAB_FLAG_MIC1_MUTE | CAB_FLAG_MIC2_MUTE);
    next_s.reserved &= (CAB_FLAG_MIC1_MUTE | CAB_FLAG_MIC2_MUTE);
    e->mic_cfg = c;
    return memcmp(&prev_s, &next_s, sizeof(prev_s)) != 0;
}

void cab_ir_set_mic_cfg(int unit, const cab_mic_cfg_t *cfg) {
    if (unit < 0 || unit >= (int)CAB_NUM_UNITS || !cfg) return;
    cab_engine_t *e = &g_cab[unit];
    if (store_mic_cfg(e, cfg) && !e->custom_active) {
        cab_ir_load_builtin(unit, e->loaded_model);
    }
}

/* The built-in model cab_ir_process would load for block model `fx_model`, or 0 if it keeps
 * what is loaded; `resynth`: the mic setup changed, so a built-in cab is synthesized again. */
static uint8_t builtin_needed(const cab_engine_t *e, uint8_t fx_model, int resynth) {
    uint8_t want = (fx_model < CAB_NUM_MODELS) ? fx_model : CAB_MODEL_MESA_412_V30;
    if (want == CAB_MODEL_CUSTOM) {
        if (e->custom_active) return 0u;
        uint8_t m = e->has_custom ? e->loaded_model : CAB_MODEL_MESA_412_V30;
        if (m < 1u || m >= CAB_NUM_MODELS) m = CAB_MODEL_MESA_412_V30;
        return (m != e->loaded_model || resynth) ? m : 0u;
    }
    return (want != e->loaded_model || e->custom_active || resynth) ? want : 0u;
}

COLD_TEXT void cab_ir_switch_begin_custom_i16(int unit, const int16_t *pcm, float scale) {
    if (unit < 0 || unit >= (int)CAB_NUM_UNITS || !pcm) return;
    if (unit == 0) { set_layout(0u); g_cab_ac200_active = 0u; }
    else if (g_long_mode) return;
    cab_engine_t *e = &g_cab[unit];
    e->build_model  = 0u;
    e->build_custom = 1u;
    e->build_pos    = 0u;
    e->build_pcm1   = pcm;
    e->build_pcm2   = 0;
    e->build_scale1 = scale;
    e->build_scale2 = 0.0f;
}

COLD_TEXT void cab_ir_switch_begin_custom_dual_i16(const int16_t *pcm1, float scale1,
                                                   const int16_t *pcm2, float scale2,
                                                   const cab_mic_cfg_t *cfg) {
    if (!pcm1 || !pcm2 || !cfg) return;
    set_layout(0u);
    g_cab_ac200_active = 0u;
    cab_engine_t *e = &g_cab[0];
    e->build_model    = 0u;
    e->build_custom   = 2u;
    e->build_pos      = 0u;
    e->build_pcm1     = pcm1;
    e->build_pcm2     = pcm2;
    e->build_scale1   = scale1;
    e->build_scale2   = scale2;
    e->build_dual_cfg = *cfg;
    g_cab[1].build_pos = 0u;
}

COLD_TEXT void cab_ir_switch_begin_custom_long(const int16_t *head, const int16_t *tail, float scale) {
    if (!head || !tail) return;
    set_layout(1u);
    g_cab_ac200_active = 0u;
    cab_engine_t *e = &g_cab[0];
    e->build_model  = 0u;
    e->build_custom = 3u;
    e->build_pos    = 0u;
    e->build_pcm1   = head;
    e->build_pcm2   = tail;
    e->build_scale1 = scale;
    e->build_scale2 = scale;
    g_cab[1].build_model  = 0u;
    g_cab[1].build_custom = 0u;
    g_cab[1].build_pos    = 0u;
}

COLD_TEXT void cab_ir_switch_begin_custom_ac200(const int16_t *pcm, float scale) {
    if (!pcm) return;
    set_layout(1u);
    (void)cab_ir_ac200_begin_build();
    cab_engine_t *e = &g_cab[0];
    e->build_model  = 0u;
    e->build_custom = 4u;
    e->build_pos    = 0u;
    e->build_pcm1   = pcm;
    e->build_pcm2   = pcm + CAB_IR_SAMPLES;
    e->build_scale1 = scale;
    e->build_scale2 = scale;
    g_cab[1].build_model  = 0u;
    g_cab[1].build_custom = 0u;
    g_cab[1].build_pos    = 0u;
}

COLD_TEXT void cab_ir_switch_cancel(int unit) {
    if (unit < 0 || unit >= (int)CAB_NUM_UNITS) return;
    cab_engine_t *e = &g_cab[unit];
    if (!e->build_model && !e->build_custom) return;
    if (unit == 0) g_cab_ac200_active = 0u;
    e->loaded_model  = 0xFFu;
    e->has_custom    = 0u;
    e->custom_active = 0u;
    e->ir_valid      = 0u;
    e->build_model   = 0u;
    e->build_custom  = 0u;
    e->build_pos     = 0u;
}

COLD_TEXT void cab_ir_switch_leave_long(void) {
    set_layout(0u);
}

COLD_TEXT void cab_ir_switch_begin(int unit, const cab_mic_cfg_t *cfg, uint8_t fx_model) {
    if (unit < 0 || unit >= (int)CAB_NUM_UNITS || !cfg) return;
    cab_engine_t *e = &g_cab[unit];
    int resynth = store_mic_cfg(e, cfg);
    if (fx_model == CAB_MODEL_CUSTOM && e->build_custom != 0u) return;
    int interrupted = (e->build_model != 0u || e->build_custom != 0u);
    e->build_model  = 0u;
    e->build_custom = 0u;
    if (unit == 0) {
        uint8_t m = builtin_needed(e, fx_model, resynth || interrupted);
        if (m) set_layout(0u); /* may leave unit 1 needing its cab again: begin unit 1 after this */
        e->build_model = m;
    } else if (e->nparts) {
        e->build_model = builtin_needed(e, fx_model, resynth || interrupted);
    }
    e->build_pos = 0u;
}

int cab_ir_switch_busy(void) {
    for (uint32_t u = 0u; u < CAB_NUM_UNITS; u++) {
        if (g_cab[u].build_model != 0u || g_cab[u].build_custom != 0u) return 1;
    }
    return 0;
}

int cab_ir_switch_step(void) {
#ifdef __arm__
    if (!cold_code_ready() || !cab_scratch_ensure()) {
#else
    if (!cab_scratch_ensure()) {
#endif
        for (uint32_t u = 0u; u < CAB_NUM_UNITS; u++) {
            g_cab[u].build_model  = 0u;
            g_cab[u].build_custom = 0u;
        }
        return 1;
    }
    for (uint32_t u = 0u; u < CAB_NUM_UNITS; u++) {
        cab_engine_t *e = &g_cab[u];
        if ((e->build_model || e->build_custom) && e->nparts == 0u) {
            e->build_model  = 0u;
            e->build_custom = 0u;
            e->build_pos    = 0u;
            continue;
        }
        if (e->build_custom) {
            uint32_t pos = e->build_pos++;
            if (e->build_custom == 4u) {
                uint32_t head_slices = (e->nparts + CAB_BUILD_PARTS - 1u) / CAB_BUILD_PARTS;
                if (pos < head_slices) {
                    uint32_t p0 = pos * CAB_BUILD_PARTS;
                    uint32_t p1 = p0 + CAB_BUILD_PARTS;
                    if (p1 > e->nparts) p1 = e->nparts;
                    load_ir_partitions_range(e, 0, e->build_pcm1, e->build_pcm2, e->build_scale1,
                                             CAB_AC200_HEAD_SAMPLES, p0, p1);
                } else {
                    uint32_t tp = pos - head_slices;
                    if (tp < CAB_AC200_TAIL_PARTS) {
                        (void)cab_ir_ac200_build_part(tp, e->build_pcm1, e->build_scale1);
                    }
                    if (tp + 1u >= CAB_AC200_TAIL_PARTS) {
                        cab_ir_ac200_finish_build();
                        mark_custom(e);
                        e->build_custom = 0u;
                        e->build_pos    = 0u;
                    }
                }
                return 0;
            }
            if (e->build_custom == 2u && pos == 0u) {
                cab_blend_dual_i16(e->build_pcm1, e->build_scale1,
                                   e->build_pcm2, e->build_scale2,
                                   &e->build_dual_cfg);
                return 0;
            }
            uint32_t part_slice = (e->build_custom == 2u) ? (pos - 1u) : pos;
            uint32_t p0 = part_slice * CAB_BUILD_PARTS;
            uint32_t p1 = p0 + CAB_BUILD_PARTS;
            if (p1 > e->nparts) p1 = e->nparts;
            if (e->build_custom == 2u) {
                load_ir_partitions_range(e, g_synth_ir, 0, 0, 1.0f, CAB_IR_SAMPLES, p0, p1);
            } else if (e->build_custom == 3u) {
                load_ir_partitions_range(e, 0, e->build_pcm1, e->build_pcm2, e->build_scale1, CAB_LONG_SAMPLES, p0, p1);
            } else {
                load_ir_partitions_range(e, 0, e->build_pcm1, 0, e->build_scale1, CAB_IR_SAMPLES, p0, p1);
            }
            if (p1 >= e->nparts) {
                mark_custom(e);
                e->build_custom = 0u;
                e->build_pos    = 0u;
            }
            return 0;
        }
        if (!e->build_model) continue;
        uint32_t pos = e->build_pos++;
        if (pos < CAB_SYNTH_PHASES) {
            synth_phase(pos, e->build_model, &e->mic_cfg, g_synth_ir);
            return 0;
        }
        uint32_t p0 = (pos - CAB_SYNTH_PHASES) * CAB_BUILD_PARTS;
        uint32_t p1 = p0 + CAB_BUILD_PARTS;
        if (p1 > e->nparts) p1 = e->nparts;
        load_ir_partitions_range(e, g_synth_ir, 0, 0, 1.0f, CAB_IR_SAMPLES, p0, p1);
        if (p1 >= e->nparts) {
            e->loaded_model  = e->build_model;
            e->custom_active = 0u;
            e->ir_valid      = 1u;
            e->build_model   = 0u;
        }
        return 0;
    }
    return 1;
}

__attribute__((optimize("Os")))
static void cab_design_1st(cab_bq_t *bq, float fc, int hp) {
    float w = TWO_PI * fc * (1.0f / 48000.0f);
    float k = cab_sin(w) / (1.0f + cab_cos(w));
    float inv = 1.0f / (1.0f + k);
    bq->b0 = hp ? inv : (k * inv);
    bq->b1 = hp ? -inv : (k * inv);
    bq->b2 = 0.0f;
    bq->a1 = (k - 1.0f) * inv;
    bq->a2 = 0.0f;
    bq->active = 1u;
}

__attribute__((optimize("Os")))
static void cab_design_2nd(cab_bq_t *bq, float fc, int hp, float q) {
    float w = TWO_PI * fc * (1.0f / 48000.0f);
    float s = cab_sin(w);
    float c = cab_cos(w);
    float alpha = s / (2.0f * q);
    float inv = 1.0f / (1.0f + alpha);
    float k = hp ? (1.0f + c) : (1.0f - c);
    bq->b0 = 0.5f * k * inv;
    bq->b1 = (hp ? -k : k) * inv;
    bq->b2 = bq->b0;
    bq->a1 = -2.0f * c * inv;
    bq->a2 = (1.0f - alpha) * inv;
    bq->active = 1u;
}

__attribute__((optimize("Os")))
static void cab_design_cut(cab_bq_t sec[2], float fc, int hp, uint8_t slope, int enable) {
    sec[0].active = 0u;
    sec[1].active = 0u;
    if (!enable) return;
    switch (slope & 3u) {
    case 1u: /* 6 dB/oct (1st-order) */
        cab_design_1st(&sec[0], fc, hp);
        break;
    case 2u: /* 18 dB/oct (3rd-order Butterworth) */
        cab_design_2nd(&sec[0], fc, hp, 1.0f);
        cab_design_1st(&sec[1], fc, hp);
        break;
    case 3u: /* 24 dB/oct (4th-order Butterworth) */
        cab_design_2nd(&sec[0], fc, hp, 0.5411961f);
        cab_design_2nd(&sec[1], fc, hp, 1.3065630f);
        break;
    default: /* 0: 12 dB/oct (2nd-order Butterworth) */
        cab_design_2nd(&sec[0], fc, hp, 0.7071068f);
        break;
    }
}

#define CAB_HP_OFF 1u   /* Low Cut knob: off up to here */
#define CAB_LP_OFF 126u /* High Cut knob: off from here */

/* One block's step of a cut's share, ~5 ms from end to end */
static inline float cab_cut_mix(float m, int on) {
    const float step = (float)DSP_BLOCK_SIZE * (1.0f / 240.0f);
    if (on) return (m + step < 1.0f) ? m + step : 1.0f;
    return (m > step) ? m - step : 0.0f;
}

/* A cut that has faded out: cleared and off. After its last block, which still plays it. */
static inline void cab_cut_gone(cab_bq_t bq[2], float z[2][2]) {
    bq[0].active = bq[1].active = 0u;
    z[0][0] = z[0][1] = z[1][0] = z[1][1] = 0.0f;
}

__attribute__((optimize("Os")))
static void cab_update_cuts(cab_engine_t *e, const fx_run_t *b, int hp_on, int lp_on, uint8_t slopes) {
    float fc_hp = 20.0f * cab_pow2(b->k[0] * (3.9069f / 127.0f));
    float fc_lp = 2000.0f * cab_pow2(b->k[1] * (3.170f / 127.0f));
    /* A cut turned off keeps its last filter while it fades out */
    if (hp_on || e->hp_mix == 0.0f) cab_design_cut(e->hp_bq, fc_hp, 1, slopes & 3u, hp_on);
    if (lp_on || e->lp_mix == 0.0f) cab_design_cut(e->lp_bq, fc_lp, 0, (slopes >> 2) & 3u, lp_on);
    e->cut_lo     = b->k[0];
    e->cut_hi     = b->k[1];
    e->cut_slopes = slopes;
    e->cut_valid  = 1u;
}

static inline float cab_bq_step(const cab_bq_t *bq, float z[2], float x) {
    float y = bq->b0 * x + z[0];
    z[0] = bq->b1 * x - bq->a1 * y + z[1];
    z[1] = bq->b2 * x - bq->a2 * y;
    return y;
}

void cab_ir_get_mic_cfg(int unit, cab_mic_cfg_t *out) {
    if (unit < 0 || unit >= (int)CAB_NUM_UNITS || !out) return;
    *out = g_cab[unit].mic_cfg;
}

__attribute__((section(".itcm"), noinline))
static void cab_fdl_mac_range(uint32_t p0, uint32_t np, uint32_t pos,
                                     uint32_t k_lo, uint32_t k_hi,
                                     float *acc_re, float *acc_im) {
    const uint32_t seg_n[2]   = { pos + 1u, np - (pos + 1u) };
    const uint32_t seg_fdl[2] = { p0 + pos, p0 + np - 1u };
    const uint32_t seg_h[2]   = { p0,       p0 + pos + 1u };
    uint32_t k = k_lo;
    for (; k + 4u <= k_hi; k += 4u) {
        float r0 = 0.0f, r1 = 0.0f, r2 = 0.0f, r3 = 0.0f;
        float i0 = 0.0f, i1 = 0.0f, i2 = 0.0f, i3 = 0.0f;
        for (int s = 0; s < 2; s++) {
            if (seg_n[s] == 0u) continue;
            const float *xr = &g_fdl_re[seg_fdl[s]][k];
            const float *xi = &g_fdl_im[seg_fdl[s]][k];
            const float *hr = &g_h_re[seg_h[s]][k];
            const float *hi = &g_h_im[seg_h[s]][k];
            for (uint32_t p = 0u; p < seg_n[s]; p++) {
                float ar0 = xr[0], ai0 = xi[0], br0 = hr[0], bi0 = hi[0];
                float ar1 = xr[1], ai1 = xi[1], br1 = hr[1], bi1 = hi[1];
                float ar2 = xr[2], ai2 = xi[2], br2 = hr[2], bi2 = hi[2];
                float ar3 = xr[3], ai3 = xi[3], br3 = hr[3], bi3 = hi[3];
                r0 += ar0 * br0; r0 -= ai0 * bi0; i0 += ar0 * bi0; i0 += ai0 * br0;
                r1 += ar1 * br1; r1 -= ai1 * bi1; i1 += ar1 * bi1; i1 += ai1 * br1;
                r2 += ar2 * br2; r2 -= ai2 * bi2; i2 += ar2 * bi2; i2 += ai2 * br2;
                r3 += ar3 * br3; r3 -= ai3 * bi3; i3 += ar3 * bi3; i3 += ai3 * br3;
                xr -= CAB_BINS; xi -= CAB_BINS;
                hr += CAB_BINS; hi += CAB_BINS;
            }
        }
        acc_re[k + 0u] = r0; acc_im[k + 0u] = i0;
        acc_re[k + 1u] = r1; acc_im[k + 1u] = i1;
        acc_re[k + 2u] = r2; acc_im[k + 2u] = i2;
        acc_re[k + 3u] = r3; acc_im[k + 3u] = i3;
    }
    for (; k < k_hi; k++) {
        float sr = 0.0f, si = 0.0f;
        for (int s = 0; s < 2; s++) {
            if (seg_n[s] == 0u) continue;
            const float *xr = &g_fdl_re[seg_fdl[s]][k];
            const float *xi = &g_fdl_im[seg_fdl[s]][k];
            const float *hr = &g_h_re[seg_h[s]][k];
            const float *hi = &g_h_im[seg_h[s]][k];
            for (uint32_t p = 0u; p < seg_n[s]; p++) {
                float ar = *xr, ai = *xi, br = *hr, bi = *hi;
                sr += ar * br; sr -= ai * bi; si += ar * bi; si += ai * br;
                xr -= CAB_BINS; xi -= CAB_BINS;
                hr += CAB_BINS; hi += CAB_BINS;
            }
        }
        acc_re[k] = sr;
        acc_im[k] = si;
    }
}

__attribute__((section(".itcm")))
void cab_ir_process(int unit, float l[DSP_MAX_BLOCK_SIZE], float r[DSP_MAX_BLOCK_SIZE], const fx_run_t *b) {
    if (unit < 0 || unit >= (int)CAB_NUM_UNITS) return;
    cab_engine_t *e = &g_cab[unit];
    if (e->nparts == 0u) return; /* unit 1 while unit 0 runs a long IR: audio passes through */

    uint8_t want_model = (b->model < CAB_NUM_MODELS) ? b->model : CAB_MODEL_MESA_412_V30;
    if ((e->build_model != 0u && e->build_model == want_model &&
         e->loaded_model != 0xFFu && (e->loaded_model != 0u || e->custom_active) &&
         want_model != CAB_MODEL_CUSTOM) ||
        (e->build_custom != 0u && want_model == CAB_MODEL_CUSTOM)) {
        /* Background sliced cab load/synthesis in progress: keep playing the loaded IR until slices finish. */
    } else if (want_model == CAB_MODEL_CUSTOM) {
        if (!e->custom_active && !e->has_custom && e->loaded_model != CAB_MODEL_MESA_412_V30 && cab_scratch_ensure()) {
            cab_ir_load_builtin(unit, CAB_MODEL_MESA_412_V30);
        }
    } else if ((e->loaded_model != want_model || e->custom_active) && cab_scratch_ensure()) {
        cab_ir_load_builtin(unit, want_model);
    }
    if (!e->ir_valid) return;

    uint32_t np  = e->nparts;
    uint32_t p0  = e->part0;
    uint32_t pos = e->fdl_pos;
#if CAB_NUPC
    float conv[DSP_MAX_BLOCK_SIZE];
    if (CAB_NUPC_ACTIVE()) {
#if CAB_RUNTIME_DUAL
        float *x_hist  = cab_x_hist(unit);
        float *x_ready = cab_x_ready(unit);
        float *y_cur   = cab_y_cur(unit);
        const float *hrev = cab_head_ir_rev(unit);
#else
        float *x_hist  = e->x_hist;
        float *x_ready = e->x_ready;
        float *y_cur   = e->y_cur;
        const float *hrev = e->head_ir_rev;
#endif
        const uint32_t blk = (uint32_t)DSP_BLOCK_SIZE;
        uint32_t sb  = e->sb;
        uint32_t off = sb * blk;
        float *xdst = &x_hist[CAB_HEAD_LEN + off];
        for (uint32_t i = 0u; i < blk; i++) {
            xdst[i] = 0.5f * (l[i] + r[i]);
        }
#if DSP_NUPC_MOD6
        for (uint32_t i = 0u; i < blk; i += 6u) {
            const float *xp = &x_hist[1u + off + i];
            float a0 = 0.0f, a1 = 0.0f, a2 = 0.0f, a3 = 0.0f, a4 = 0.0f, a5 = 0.0f;
            float x0 = xp[0], x1 = xp[1], x2 = xp[2], x3 = xp[3], x4 = xp[4], x5;
            xp += 5u;
            for (uint32_t k = 0u; k < CAB_HEAD_LEN; k += 6u) {
                float hk;
                x5 = xp[0]; hk = hrev[k + 0u]; a0 += hk * x0; a1 += hk * x1; a2 += hk * x2; a3 += hk * x3; a4 += hk * x4; a5 += hk * x5;
                x0 = xp[1]; hk = hrev[k + 1u]; a0 += hk * x1; a1 += hk * x2; a2 += hk * x3; a3 += hk * x4; a4 += hk * x5; a5 += hk * x0;
                x1 = xp[2]; hk = hrev[k + 2u]; a0 += hk * x2; a1 += hk * x3; a2 += hk * x4; a3 += hk * x5; a4 += hk * x0; a5 += hk * x1;
                x2 = xp[3]; hk = hrev[k + 3u]; a0 += hk * x3; a1 += hk * x4; a2 += hk * x5; a3 += hk * x0; a4 += hk * x1; a5 += hk * x2;
                x3 = xp[4]; hk = hrev[k + 4u]; a0 += hk * x4; a1 += hk * x5; a2 += hk * x0; a3 += hk * x1; a4 += hk * x2; a5 += hk * x3;
                x4 = xp[5]; hk = hrev[k + 5u]; a0 += hk * x5; a1 += hk * x0; a2 += hk * x1; a3 += hk * x2; a4 += hk * x3; a5 += hk * x4;
                xp += 6u;
            }
            conv[i + 0u] = a0 + y_cur[off + i + 0u];
            conv[i + 1u] = a1 + y_cur[off + i + 1u];
            conv[i + 2u] = a2 + y_cur[off + i + 2u];
            conv[i + 3u] = a3 + y_cur[off + i + 3u];
            conv[i + 4u] = a4 + y_cur[off + i + 4u];
            conv[i + 5u] = a5 + y_cur[off + i + 5u];
        }
#else
        for (uint32_t i = 0u; i < blk; i += 4u) {
            const float *xp = &x_hist[1u + off + i];
            float a0 = 0.0f, a1 = 0.0f, a2 = 0.0f, a3 = 0.0f;
            float x0 = xp[0], x1 = xp[1], x2 = xp[2], x3;
            xp += 3u;
            for (uint32_t k = 0u; k < CAB_HEAD_LEN; k += 4u) {
                float hk;
                x3 = xp[0]; hk = hrev[k + 0u]; a0 += hk * x0; a1 += hk * x1; a2 += hk * x2; a3 += hk * x3;
                x0 = xp[1]; hk = hrev[k + 1u]; a0 += hk * x1; a1 += hk * x2; a2 += hk * x3; a3 += hk * x0;
                x1 = xp[2]; hk = hrev[k + 2u]; a0 += hk * x2; a1 += hk * x3; a2 += hk * x0; a3 += hk * x1;
                x2 = xp[3]; hk = hrev[k + 3u]; a0 += hk * x3; a1 += hk * x0; a2 += hk * x1; a3 += hk * x2;
                xp += 4u;
            }
            conv[i + 0u] = a0 + y_cur[off + i + 0u];
            conv[i + 1u] = a1 + y_cur[off + i + 1u];
            conv[i + 2u] = a2 + y_cur[off + i + 2u];
            conv[i + 3u] = a3 + y_cur[off + i + 3u];
        }
#endif

        if (sb == 0u) {
            for (uint32_t i = 0u; i < CAB_PART_LEN; i++) g_time_out[i] = x_ready[i];
            for (uint32_t i = CAB_PART_LEN; i < CAB_FFT_N; i++) g_time_out[i] = 0.0f;
            rfft128_fwd(g_time_out, g_fdl_re[p0 + pos], g_fdl_im[p0 + pos]);
        }
        uint32_t k_lo = 0u, k_hi = 0u;
#if CAB_RUNTIME_DUAL
        static const uint8_t k_splits[5] = { 0u, 0u, 32u, (uint8_t)CAB_BINS, (uint8_t)CAB_BINS };
        k_lo = k_splits[sb];
        k_hi = k_splits[sb + 1u];
#elif CAB_SUB_COUNT == 2
        if (sb == 0u) { k_lo = 0u; k_hi = 36u; }
        else          { k_lo = 36u; k_hi = CAB_BINS; }
#elif CAB_SUB_COUNT == 4
        static const uint8_t k_splits[5] = { 0u, 0u, 32u, (uint8_t)CAB_BINS, (uint8_t)CAB_BINS };
        k_lo = k_splits[sb];
        k_hi = k_splits[sb + 1u];
#elif CAB_SUB_COUNT == 6
        static const uint8_t k_splits[7] = { 0u, 0u, 16u, 32u, 48u, (uint8_t)CAB_BINS, (uint8_t)CAB_BINS };
        k_lo = k_splits[sb];
        k_hi = k_splits[sb + 1u];
#else
        k_lo = (sb * CAB_BINS) / CAB_SUB_COUNT;
        k_hi = ((sb + 1u) * CAB_BINS) / CAB_SUB_COUNT;
#endif
        if (k_lo < k_hi) {
            cab_fdl_mac_range(p0, np, pos, k_lo, k_hi, e->acc_re, e->acc_im);
        }
        if (sb + 1u >= CAB_SUB_COUNT) {
            e->fdl_pos = (pos + 1u >= np) ? 0u : (pos + 1u);
            rfft128_inv(e->acc_re, e->acc_im, g_time_out);
            for (uint32_t i = 0u; i < CAB_PART_LEN; i++) {
                y_cur[i]      = g_time_out[i] + e->overlap[i];
                e->overlap[i] = g_time_out[CAB_PART_LEN + i];
                x_ready[i]    = x_hist[CAB_HEAD_LEN + i];
            }
            for (uint32_t i = 0u; i < CAB_HEAD_LEN; i++) {
                x_hist[i] = x_hist[CAB_PART_LEN + i];
            }
            e->sb = 0u;
        } else {
            e->sb = (uint8_t)(sb + 1u);
        }
    }
#if CAB_RUNTIME_DUAL
    else {
        for (uint32_t i = 0u; i < CAB_PART_LEN; i++) {
            g_time_out[i] = 0.5f * (l[i] + r[i]);
        }
        for (uint32_t i = CAB_PART_LEN; i < CAB_FFT_N; i++) {
            g_time_out[i] = 0.0f;
        }
        rfft128_fwd(g_time_out, g_fdl_re[p0 + pos], g_fdl_im[p0 + pos]);
        cab_fdl_mac_range(p0, np, pos, 0u, CAB_BINS, e->acc_re, e->acc_im);
        e->fdl_pos = (pos + 1u >= np) ? 0u : (pos + 1u);
        rfft128_inv(e->acc_re, e->acc_im, g_time_out);
    }
#endif
#else
    for (uint32_t i = 0u; i < CAB_PART_LEN; i++) {
        g_time_out[i] = 0.5f * (l[i] + r[i]);
    }
    for (uint32_t i = CAB_PART_LEN; i < CAB_FFT_N; i++) {
        g_time_out[i] = 0.0f;
    }
    rfft128_fwd(g_time_out, g_fdl_re[p0 + pos], g_fdl_im[p0 + pos]);
    cab_fdl_mac_range(p0, np, pos, 0u, CAB_BINS, g_acc_re, g_acc_im);
    e->fdl_pos = (pos + 1u >= np) ? 0u : (pos + 1u);
    rfft128_inv(g_acc_re, g_acc_im, g_time_out);
#endif

    if (!e->lvl_valid || e->lvl_k != b->k[2]) {
        float p_lvl = b->k[2] * (1.0f / 127.0f);
        e->lvl_gain  = cab_pow2((p_lvl - 0.5f) * 4.0f);
        e->lvl_k     = b->k[2];
        e->lvl_valid = 1u;
    }
    const float gain_tgt = e->lvl_gain;
    const int hp_on = b->p[0] > CAB_HP_OFF, lp_on = b->p[1] < CAB_LP_OFF;
    if (e->gain < 0.0f) {
        e->gain   = gain_tgt;
        e->hp_mix = hp_on ? 1.0f : 0.0f;
        e->lp_mix = lp_on ? 1.0f : 0.0f;
        e->align_d = b->k[3] * (240.0f / 127.0f);
    }
    float gain = e->gain;
    e->gain = dsp_gain_step(gain, gain_tgt);
    const float dgain = (e->gain - gain) * DSP_BLK_INV;

    uint8_t slopes = (e->mic_cfg.reserved >> CAB_FLAG_LO_SLOPE_SH) & 0x0Fu;
    if (!e->cut_valid || e->cut_lo != b->k[0] || e->cut_hi != b->k[1] || e->cut_slopes != slopes) {
        cab_update_cuts(e, b, hp_on, lp_on, slopes);
    }
    const float per_smp = DSP_BLK_INV;
    float hp_m = e->hp_mix, lp_m = e->lp_mix;
    int do_hp0 = e->hp_bq[0].active, do_hp1 = e->hp_bq[1].active;
    int do_lp0 = e->lp_bq[0].active, do_lp1 = e->lp_bq[1].active;

    e->hp_mix = cab_cut_mix(hp_m, hp_on);
    e->lp_mix = cab_cut_mix(lp_m, lp_on);
    const float dhp = (e->hp_mix - hp_m) * per_smp, dlp = (e->lp_mix - lp_m) * per_smp;

    uint32_t wr = e->align_wr;
    float    dly_s = e->align_d;
    e->align_d = b->k[3] * (240.0f / 127.0f);
    const float ddly = (e->align_d - dly_s) * per_smp;
    const int   do_dly = dly_s > 0.0f || e->align_d > 0.0f;

    float ac200_tail[DSP_MAX_BLOCK_SIZE];
    const int use_ac200 = (unit == 0 && cab_ir_ac200_active());
    if (use_ac200) {
#ifdef __arm__
        if (cold_code_ready()) cab_ir_ac200_step(l, r, ac200_tail, (uint32_t)DSP_BLOCK_SIZE);
        else for (uint32_t i = 0u; i < (uint32_t)DSP_BLOCK_SIZE; i++) ac200_tail[i] = 0.0f;
#else
        cab_ir_ac200_step(l, r, ac200_tail, (uint32_t)DSP_BLOCK_SIZE);
#endif
    }

    for (uint32_t i = 0u; i < (uint32_t)DSP_BLOCK_SIZE; i++) {
#if CAB_NUPC
        float y;
        if (CAB_NUPC_ACTIVE()) {
            y = conv[i];
        } else {
            y = g_time_out[i] + e->overlap[i];
            e->overlap[i] = g_time_out[CAB_PART_LEN + i];
        }
#else
        float y = g_time_out[i] + e->overlap[i];
        e->overlap[i] = g_time_out[CAB_PART_LEN + i];
#endif
        if (use_ac200) y += ac200_tail[i];

        if (do_hp0) {
            float c = cab_bq_step(&e->hp_bq[0], e->hp_z[0], y);
            if (do_hp1) c = cab_bq_step(&e->hp_bq[1], e->hp_z[1], c);
            hp_m += dhp;
            y += hp_m * (c - y);
        }
        if (do_lp0) {
            float c = cab_bq_step(&e->lp_bq[0], e->lp_z[0], y);
            if (do_lp1) c = cab_bq_step(&e->lp_bq[1], e->lp_z[1], c);
            lp_m += dlp;
            y += lp_m * (c - y);
        }
        gain += dgain;
        y *= gain;

        e->align_buf[wr & CAB_ALIGN_MASK] = y;
        if (do_dly) {
            dly_s += ddly;
            const uint32_t d_int = (dly_s > 0.0f) ? (uint32_t)dly_s : 0u;
            const float    d_frc = dly_s - (float)d_int;
            uint32_t r0 = (wr - d_int) & CAB_ALIGN_MASK;
            uint32_t r1 = (wr - d_int - 1u) & CAB_ALIGN_MASK;
            y = e->align_buf[r0] * (1.0f - d_frc) + e->align_buf[r1] * d_frc;
        }
        wr++;

        l[i] = y;
        r[i] = y;
    }
    e->align_wr = wr;
    if (do_hp0 && e->hp_mix == 0.0f) cab_cut_gone(e->hp_bq, e->hp_z);
    if (do_lp0 && e->lp_mix == 0.0f) cab_cut_gone(e->lp_bq, e->lp_z);
}
