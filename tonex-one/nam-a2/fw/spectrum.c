/* spectrum.c - live spectrum of one block's input and output (spectrum.h, v1.3.54). */
#include "spectrum.h"
#include "cold.h"
#include "fx_store.h"

#define SPEC_M  (SPEC_N / 2u) /* the real FFT runs as one complex FFT of half the size */
#define SPEC_Q  (SPEC_N / 4u) /* quarter wave of the cosine table */

volatile uint8_t g_spec_block = SPEC_OFF;

/* Mono input and output of the analysed block (half floats: ~66 dB below the signal per sample,
 * far under what one band shows), the FFT workspace and the quarter-wave cosine of 2*pi*k/SPEC_N. */
static fxs_t g_spec_ring[2][SPEC_N] __attribute__((section(".noinit_itcm")));
static float g_spec_work[SPEC_N]    __attribute__((section(".noinit_itcm")));
static float g_spec_cos[SPEC_Q + 1u] __attribute__((section(".noinit_itcm")));
static uint32_t g_spec_wr, g_spec_filled;
static uint8_t g_spec_tables_ok;

COLD_TEXT void spectrum_reset(void) {
    g_spec_filled = 0u;
}

EXT_ITCM void spectrum_capture(int out, const float *l, const float *r, int n) {
    fxs_t *ring = g_spec_ring[out ? 1 : 0];
    uint32_t w = g_spec_wr;
    for (int i = 0; i < n; i++) ring[(w + (uint32_t)i) & (SPEC_N - 1u)] = (fxs_t)((l[i] + r[i]) * 0.5f);
    if (out) {
        g_spec_wr = w + (uint32_t)n;
        if (g_spec_filled < SPEC_N) g_spec_filled += (uint32_t)n;
    }
}

/* cos(x), x in [0, pi/2]: Taylor to x^14, under 1e-10 off (no libm on the pedal). */
#define SPEC_INLINE static inline __attribute__((always_inline))

SPEC_INLINE float spec_cos_q(float x) {
    float x2 = x * x;
    return 1.0f + x2 * (-1.0f / 2.0f + x2 * (1.0f / 24.0f + x2 * (-1.0f / 720.0f + x2 * (1.0f / 40320.0f +
           x2 * (-1.0f / 3628800.0f + x2 * (1.0f / 479001600.0f + x2 * (-1.0f / 87178291200.0f)))))));
}

EXT_ITCM static void spec_build_tables(void) {
    for (uint32_t k = 0; k <= SPEC_Q; k++) g_spec_cos[k] = spec_cos_q((float)k * (6.28318531f / (float)SPEC_N));
    g_spec_cos[SPEC_Q] = 0.0f;
    g_spec_tables_ok = 1u;
}

/* cos and sin of 2*pi*k/SPEC_N for any k. */
SPEC_INLINE float spec_cos(uint32_t k) {
    k &= SPEC_N - 1u;
    if (k <= SPEC_Q)          return  g_spec_cos[k];
    if (k <= 2u * SPEC_Q)     return -g_spec_cos[2u * SPEC_Q - k];
    if (k <= 3u * SPEC_Q)     return -g_spec_cos[k - 2u * SPEC_Q];
    return g_spec_cos[SPEC_N - k];
}
SPEC_INLINE float spec_sin(uint32_t k) { return spec_cos(k + 3u * SPEC_Q); }

/* log2(x), x > 0: the tuner's folded-mantissa atanh series (tuner.c), well under 0.01 dB. */
SPEC_INLINE float spec_log2(float x) {
    union { float f; uint32_t u; } v = { x };
    int e = (int)((v.u >> 23) & 0xFFu) - 127;
    v.u = (v.u & 0x007FFFFFu) | 0x3F800000u;
    float m = v.f;
    if (m > 1.41421356f) { m *= 0.5f; e += 1; }
    float s = (m - 1.0f) / (m + 1.0f);
    float s2 = s * s;
    return (float)e + s * (2.88539008f + s2 * (0.961796694f + s2 * (0.577078016f + s2 * 0.412198583f)));
}

/* In-place complex FFT of SPEC_M points, interleaved re/im in z. */
EXT_ITCM static void spec_fft(float *z) {
    for (uint32_t i = 1, j = 0; i < SPEC_M; i++) { /* bit reversal */
        uint32_t bit = SPEC_M >> 1;
        for (; j & bit; bit >>= 1) j ^= bit;
        j ^= bit;
        if (i < j) {
            float tr = z[2 * i], ti = z[2 * i + 1];
            z[2 * i] = z[2 * j]; z[2 * i + 1] = z[2 * j + 1];
            z[2 * j] = tr;       z[2 * j + 1] = ti;
        }
    }
    for (uint32_t len = 2; len <= SPEC_M; len <<= 1) {
        uint32_t half = len >> 1, step = (SPEC_N / len); /* twiddle j of this stage = 2*pi*j*step/N */
        for (uint32_t j = 0; j < half; j++) {
            float wr = spec_cos(j * step), wi = -spec_sin(j * step);
            for (uint32_t i = j; i < SPEC_M; i += len) {
                float *a = &z[2 * i], *b = &z[2 * (i + half)];
                float tr = b[0] * wr - b[1] * wi, ti = b[0] * wi + b[1] * wr;
                b[0] = a[0] - tr; b[1] = a[1] - ti;
                a[0] += tr;       a[1] += ti;
            }
        }
    }
}

/* |X[k]|^2 of the real signal packed in Z (= FFT of x[2n] + i x[2n+1]), from Z[k] and Z[M-k]. */
SPEC_INLINE float spec_bin_power(float ar, float ai, float br, float bi, uint32_t k) {
    float er = 0.5f * (ar + br), ei = 0.5f * (ai - bi);  /* (Z[k] + conj Z[M-k]) / 2 */
    float or_ = 0.5f * (ai + bi), oi = -0.5f * (ar - br); /* (Z[k] - conj Z[M-k]) / 2i */
    float c = spec_cos(k), s = -spec_sin(k);              /* e^{-2 pi i k / N} */
    float xr = er + or_ * c - oi * s, xi = ei + or_ * s + oi * c;
    return xr * xr + xi * xi;
}

/* One ring -> SPEC_BANDS bytes. The oldest sample is at the write index. */
EXT_ITCM static void spec_one(const fxs_t *ring, uint32_t oldest, uint8_t bands[SPEC_BANDS]) {
    float *z = g_spec_work;
    for (uint32_t m = 0; m < SPEC_N; m++) {
        float w = 0.5f - 0.5f * spec_cos(m); /* Hann */
        z[m] = (float)ring[(oldest + m) & (SPEC_N - 1u)] * w;
    }
    spec_fft(z);
    /* Bin powers, written over the pair they came from: P[k] in z[2k] (bins 0..M-1). */
    for (uint32_t k = 0; k <= SPEC_M / 2u; k++) {
        uint32_t p = (SPEC_M - k) & (SPEC_M - 1u);
        float ar = z[2 * k], ai = z[2 * k + 1], br = z[2 * p], bi = z[2 * p + 1];
        float pk = spec_bin_power(ar, ai, br, bi, k);
        float pp = spec_bin_power(br, bi, ar, ai, p);
        z[2 * k] = pk;
        z[2 * p] = pp;
    }
    /* Energy per band: each bin's power spread evenly over [b - 0.5, b + 0.5) bins. A full-scale
     * sine sums to 3 N^2 / 32 over its bins (Parseval, Hann), which is 0 dBFS. */
    const float df_inv = (float)SPEC_N / 48000.0f;
    const float ratio = 1.11397386f; /* 1000^(1/64) */
    const float norm = 32.0f / (3.0f * (float)SPEC_N * (float)SPEC_N);
    float lo = 20.0f * df_inv;
    uint32_t b = 1u; /* DC is not music */
    for (uint32_t k = 0; k < SPEC_BANDS; k++) {
        float hi = lo * ratio;
        while (b < SPEC_M && (float)b + 0.5f <= lo) b++;
        float sum = 0.0f;
        for (uint32_t i = b; i < SPEC_M && (float)i - 0.5f < hi; i++) {
            float a0 = (float)i - 0.5f, a1 = (float)i + 0.5f;
            float o0 = (a0 > lo) ? a0 : lo, o1 = (a1 < hi) ? a1 : hi;
            if (o1 > o0) sum += z[2 * i] * (o1 - o0);
        }
        float p = sum * norm;
        bands[k] = (p > 1e-12f) ? spectrum_db_to_byte(3.01029996f * spec_log2(p)) : 0u;
        lo = hi;
    }
}

EXT_ITCM int spectrum_analyse(uint8_t in_bands[SPEC_BANDS], uint8_t out_bands[SPEC_BANDS]) {
    if (g_spec_filled < SPEC_N) return 0;
    if (!g_spec_tables_ok) spec_build_tables();
    uint32_t oldest = g_spec_wr;
    spec_one(g_spec_ring[0], oldest, in_bands);
    spec_one(g_spec_ring[1], oldest, out_bands);
    return 1;
}
