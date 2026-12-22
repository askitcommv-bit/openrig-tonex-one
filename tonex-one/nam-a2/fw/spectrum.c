/* spectrum.c - live spectrum of one block's input and output (spectrum.h, v1.3.54).
 * Incremental state machine (v1.4.5, #138): each spectrum_step() slice runs < 0.1 ms on Cortex-M7
 * so the main loop yields to audio blocks cleanly between every slice. */
#include "spectrum.h"
#include "cold.h"
#include "fx_store.h"
#ifdef __arm__
#include "sdram.h"
#endif

#define SPEC_M         (SPEC_N / 2u) /* the real FFT runs as one complex FFT of half the size */
#define SPEC_Q         (SPEC_N / 4u) /* quarter wave of the cosine table */
#define SPEC_WIN_STEP  512u          /* Hann window samples per step */
#define SPEC_BFLY_STEP 256u          /* FFT butterflies per step */
#define SPEC_PWR_STEP  256u          /* bin power pairs per step */
#define SPEC_BAND_STEP 32u           /* log bands per step */

enum {
    SPEC_ST_IDLE   = 0,
    SPEC_ST_WIN    = 1,
    SPEC_ST_BITREV = 2,
    SPEC_ST_FFT    = 3,
    SPEC_ST_PWR    = 4,
    SPEC_ST_BANDS  = 5
};

volatile uint8_t g_spec_block = SPEC_OFF;

/* Mono input and output of the analysed block (half floats: ~66 dB below the signal per sample,
 * far under what one band shows), the FFT workspace and the quarter-wave cosine of 2*pi*k/SPEC_N. */
typedef struct {
    fxs_t ring[2][SPEC_N];
    float work[SPEC_N];
    float cos_q[SPEC_Q + 1u];
} spec_bufs_t;

#ifdef __arm__
static spec_bufs_t *g_spec_mem __attribute__((section(".dtcm")));
#else
static spec_bufs_t  g_spec_mem_host;
static spec_bufs_t * const g_spec_mem = &g_spec_mem_host;
#endif
#define g_spec_ring (g_spec_mem->ring)
#define g_spec_work (g_spec_mem->work)
#define g_spec_cos  (g_spec_mem->cos_q)
static uint8_t  g_spec_cached[2][SPEC_BANDS];
static uint32_t g_spec_wr, g_spec_filled;
static uint32_t g_spec_oldest;
static uint32_t g_spec_pos;
static uint32_t g_spec_fft_len;
static uint32_t g_spec_fft_j;
static uint32_t g_spec_fft_i;
static uint32_t g_spec_b;
static float    g_spec_lo;
static uint8_t  g_spec_state;
static uint8_t  g_spec_ring_idx;
static uint8_t  g_spec_tables_ok;
static volatile uint8_t g_spec_hold;
static uint8_t  g_spec_hold_blk;

COLD_TEXT void spectrum_init(void) {
#ifdef __arm__
    if (!g_spec_mem && sdram_ok()) {
        g_spec_mem = (spec_bufs_t *)sdram_alloc(sizeof(spec_bufs_t));
    }
#endif
    spectrum_reset();
}

COLD_TEXT void spectrum_reset(void) {
    g_spec_filled   = 0u;
    g_spec_state    = SPEC_ST_IDLE;
    g_spec_ring_idx = 0u;
    g_spec_pos      = 0u;
    g_spec_fft_len  = 0u;
    g_spec_fft_j    = 0u;
    g_spec_fft_i    = 0u;
    g_spec_b        = 1u;
    g_spec_lo       = 0.0f;
    g_spec_hold     = 0u;
    g_spec_hold_blk = 0u;
}

EXT_ITCM void spectrum_capture(int out, const float *l, const float *r, int n) {
    if (!g_spec_mem) return;
    if (!out) {
        g_spec_hold_blk = g_spec_hold;
        if (g_spec_hold_blk) return;
    } else if (g_spec_hold_blk) {
        return;
    }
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

COLD_TEXT static void spec_build_tables(void) {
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

/* |X[k]|^2 of the real signal packed in Z (= FFT of x[2n] + i x[2n+1]), from Z[k] and Z[M-k]. */
SPEC_INLINE float spec_bin_power(float ar, float ai, float br, float bi, uint32_t k) {
    float er = 0.5f * (ar + br), ei = 0.5f * (ai - bi);  /* (Z[k] + conj Z[M-k]) / 2 */
    float or_ = 0.5f * (ai + bi), oi = -0.5f * (ar - br); /* (Z[k] - conj Z[M-k]) / 2i */
    float c = spec_cos(k), s = -spec_sin(k);              /* e^{-2 pi i k / N} */
    float xr = er + or_ * c - oi * s, xi = ei + or_ * s + oi * c;
    return xr * xr + xi * xi;
}

COLD_TEXT int spectrum_step(uint8_t in_bands[SPEC_BANDS], uint8_t out_bands[SPEC_BANDS]) {
    if (!g_spec_mem) return 0;
    float *z = g_spec_work;

    switch (g_spec_state) {
    case SPEC_ST_IDLE:
        if (g_spec_filled < SPEC_N) return 0;
        if (!g_spec_tables_ok) {
            spec_build_tables();
            return 0;
        }
        g_spec_hold = 1u;
        __asm__ volatile("" ::: "memory");
        g_spec_oldest   = g_spec_wr;
        g_spec_ring_idx = 0u;
        g_spec_pos      = 0u;
        g_spec_state    = SPEC_ST_WIN;
        return 0;

    case SPEC_ST_WIN: {
        const fxs_t *ring = g_spec_ring[g_spec_ring_idx];
        uint32_t m0 = g_spec_pos;
        uint32_t m1 = m0 + SPEC_WIN_STEP;
        if (m1 > SPEC_N) m1 = SPEC_N;
        for (uint32_t m = m0; m < m1; m++) {
            float w = 0.5f - 0.5f * spec_cos(m); /* Hann */
            z[m] = (float)ring[(g_spec_oldest + m) & (SPEC_N - 1u)] * w;
        }
        g_spec_pos = m1;
        if (m1 >= SPEC_N) {
            g_spec_pos   = 0u;
            g_spec_state = SPEC_ST_BITREV;
        }
        return 0;
    }

    case SPEC_ST_BITREV:
        for (uint32_t i = 1, j = 0; i < SPEC_M; i++) {
            uint32_t bit = SPEC_M >> 1;
            for (; j & bit; bit >>= 1) j ^= bit;
            j ^= bit;
            if (i < j) {
                float tr = z[2 * i], ti = z[2 * i + 1];
                z[2 * i] = z[2 * j]; z[2 * i + 1] = z[2 * j + 1];
                z[2 * j] = tr;       z[2 * j + 1] = ti;
            }
        }
        g_spec_fft_len = 2u;
        g_spec_fft_j   = 0u;
        g_spec_fft_i   = 0u;
        g_spec_state   = SPEC_ST_FFT;
        return 0;

    case SPEC_ST_FFT: {
        uint32_t len  = g_spec_fft_len;
        uint32_t half = len >> 1;
        uint32_t step = SPEC_N / len;
        uint32_t j    = g_spec_fft_j;
        uint32_t i    = g_spec_fft_i;
        uint32_t done = 0u;
        while (j < half && done < SPEC_BFLY_STEP) {
            float wr = spec_cos(j * step), wi = -spec_sin(j * step);
            while (i < SPEC_M && done < SPEC_BFLY_STEP) {
                float *a = &z[2 * i], *b = &z[2 * (i + half)];
                float tr = b[0] * wr - b[1] * wi, ti = b[0] * wi + b[1] * wr;
                b[0] = a[0] - tr; b[1] = a[1] - ti;
                a[0] += tr;       a[1] += ti;
                i += len;
                done++;
            }
            if (i >= SPEC_M) {
                j++;
                i = j;
            }
        }
        if (j >= half) {
            len <<= 1;
            if (len > SPEC_M) {
                g_spec_pos   = 0u;
                g_spec_state = SPEC_ST_PWR;
            } else {
                g_spec_fft_len = len;
                g_spec_fft_j   = 0u;
                g_spec_fft_i   = 0u;
            }
        } else {
            g_spec_fft_j = j;
            g_spec_fft_i = i;
        }
        return 0;
    }

    case SPEC_ST_PWR: {
        uint32_t k0 = g_spec_pos;
        uint32_t k1 = k0 + SPEC_PWR_STEP;
        uint32_t limit = (SPEC_M / 2u) + 1u;
        if (k1 > limit) k1 = limit;
        for (uint32_t k = k0; k < k1; k++) {
            uint32_t p = (SPEC_M - k) & (SPEC_M - 1u);
            float ar = z[2 * k], ai = z[2 * k + 1], br = z[2 * p], bi = z[2 * p + 1];
            float pk = spec_bin_power(ar, ai, br, bi, k);
            float pp = spec_bin_power(br, bi, ar, ai, p);
            z[2 * k] = pk;
            z[2 * p] = pp;
        }
        g_spec_pos = k1;
        if (k1 >= limit) {
            const float df_inv = (float)SPEC_N / 48000.0f;
            g_spec_pos   = 0u;
            g_spec_lo    = 20.0f * df_inv;
            g_spec_b     = 1u; /* DC is not music */
            g_spec_state = SPEC_ST_BANDS;
        }
        return 0;
    }

    case SPEC_ST_BANDS: {
        const float ratio = 1.11397386f; /* 1000^(1/64) */
        const float norm  = 32.0f / (3.0f * (float)SPEC_N * (float)SPEC_N);
        uint32_t k0 = g_spec_pos;
        uint32_t k1 = k0 + SPEC_BAND_STEP;
        if (k1 > SPEC_BANDS) k1 = SPEC_BANDS;
        uint8_t *dst = g_spec_cached[g_spec_ring_idx];
        float lo = g_spec_lo;
        uint32_t b = g_spec_b;
        for (uint32_t k = k0; k < k1; k++) {
            float hi = lo * ratio;
            while (b < SPEC_M && (float)b + 0.5f <= lo) b++;
            float sum = 0.0f;
            for (uint32_t i = b; i < SPEC_M && (float)i - 0.5f < hi; i++) {
                float a0 = (float)i - 0.5f, a1 = (float)i + 0.5f;
                float o0 = (a0 > lo) ? a0 : lo, o1 = (a1 < hi) ? a1 : hi;
                if (o1 > o0) sum += z[2 * i] * (o1 - o0);
            }
            float p = sum * norm;
            dst[k] = (p > 1e-12f) ? spectrum_db_to_byte(3.01029996f * spec_log2(p)) : 0u;
            lo = hi;
        }
        g_spec_lo  = lo;
        g_spec_b   = b;
        g_spec_pos = k1;
        if (k1 >= SPEC_BANDS) {
            if (g_spec_ring_idx == 0u) {
                g_spec_ring_idx = 1u;
                g_spec_pos      = 0u;
                g_spec_state    = SPEC_ST_WIN;
                return 0;
            }
            for (uint32_t k = 0; k < SPEC_BANDS; k++) {
                in_bands[k]  = g_spec_cached[0][k];
                out_bands[k] = g_spec_cached[1][k];
            }
            g_spec_state = SPEC_ST_IDLE;
            g_spec_hold  = 0u;
            return 1;
        }
        return 0;
    }

    default:
        g_spec_state = SPEC_ST_IDLE;
        return 0;
    }
}

COLD_TEXT int spectrum_analyse(uint8_t in_bands[SPEC_BANDS], uint8_t out_bands[SPEC_BANDS]) {
    if (!g_spec_mem || g_spec_filled < SPEC_N) return 0;
    g_spec_state = SPEC_ST_IDLE;
    while (!spectrum_step(in_bands, out_bands)) {
        if (g_spec_filled < SPEC_N) return 0;
    }
    return 1;
}
