#include "tuner.h"
#include <stddef.h>

/* ============================================================================
 * Lightweight Zero-Dropout Cortex-M7 YIN Chromatic Guitar/Bass Tuner
 *   - 4x decimated (48 kHz -> 12 kHz) with 2-pole ~1.1 kHz LPF on raw guitar DI
 *   - 1024-sample window (~85 ms) covers Bass E1 (41 Hz) .. Guitar 24th fret (1318 Hz)
 *   - Spreads YIN lag search (12 lags per 1 ms audio block -> < 6% CPU, ZERO audio glitch!)
 *   - Sub-cent parabolic interpolation + jitter smoothing for rock-solid LED feedback
 * ============================================================================ */

#define TUNER_N              1024u
#define TUNER_W              512u   /* correlation window length */
#define TUNER_TAU_MIN        9u     /* 12000 / 9   = 1333 Hz */
#define TUNER_TAU_MAX        310u   /* 12000 / 310 = 38.7 Hz (below low Bass E1!) */
#define TUNER_LAGS_PER_BLOCK 14u    /* visual tuner UI active */
#define TUNER_LAGS_TRACK     4u     /* background Feedbacker tracking: ~3.5x lower peak CPU */
#define TUNER_PERIOD_ACTIVE  35u    /* ms between YIN starts when visual tuner is open */
#define TUNER_PERIOD_TRACK   60u    /* ms between YIN starts when only Feedbacker tracks */

/* The sample buffers (9.4 KB) live in zero-wait ITCM, uninitialised (tuner_init clears the ring;
 * the snapshot and the difference row are written before they're read). They used to sit in OCRAM
 * next to the USB buffers, where every load goes over the bus uncached (the D-cache is off): the
 * YIN search reads two of them per step, 7,168 steps per 1 ms block, so the tuner and the
 * Feedbacker (which tracks the note with it) cost several times the ~5 % this was designed for. */
static float    g_ring[TUNER_N]    __attribute__((section(".noinit_itcm")));
static float    g_snap[TUNER_N]    __attribute__((section(".noinit_itcm")));
static float    g_diff[TUNER_TAU_MAX + 2u] __attribute__((section(".noinit_itcm")));

static tuner_state_t g_ts          __attribute__((section(".dtcm")));
static uint32_t g_wr               __attribute__((section(".dtcm")));
static uint32_t g_decim_cnt        __attribute__((section(".dtcm")));
static uint32_t g_since_start      __attribute__((section(".dtcm")));
static float    g_lp1              __attribute__((section(".dtcm")));
static float    g_lp2              __attribute__((section(".dtcm")));

/* Incremental YIN search state */
static uint8_t  g_yin_busy         __attribute__((section(".dtcm")));
static uint8_t  g_yin_valley       __attribute__((section(".dtcm"))); /* entered first valley < 0.18 */
static uint16_t g_yin_tau          __attribute__((section(".dtcm")));
static uint16_t g_yin_end_tau      __attribute__((section(".dtcm"))); /* last lag populated (early exit) */
static float    g_yin_run_sum      __attribute__((section(".dtcm")));
static uint16_t g_hold_blocks      __attribute__((section(".dtcm")));
static float    g_cents_smooth     __attribute__((section(".dtcm")));
static uint8_t  g_track            __attribute__((section(".dtcm"))); /* blocks of tracking left */

/* log2 for the note / cents reading (v1.3.53). The mantissa is folded into [0.707, 1.414), then
 * log2(m) = 2/ln2 * atanh(s), s = (m - 1) / (m + 1), |s| <= 0.172, summed to s^9: error < 1e-7
 * (well under 0.001 cent). The degree-4 polynomial before it was off by up to 0.0062 (7.4 cents):
 * G strings read 7 cents sharp, low and high E 3. openrig-fx dsp/tuner.rs `tuner_log2` matches
 * it operation for operation (parity). */
static inline float tuner_log2f(float x) {
    union { float f; uint32_t u; } v = { x };
    int e = (int)((v.u >> 23) & 0xFFu) - 127;
    v.u = (v.u & 0x007FFFFFu) | 0x3F800000u; /* mantissa m in [1, 2) */
    float m = v.f;
    if (m > 1.41421356f) {
        m *= 0.5f;
        e += 1;
    }
    float s = (m - 1.0f) / (m + 1.0f);
    float s2 = s * s;
    float p = s * (2.88539008f + s2 * (0.961796694f + s2 * (0.577078016f + s2 * (0.412198583f + s2 * 0.320598954f))));
    return (float)e + p;
}

void tuner_init(void) {
    for (uint32_t i = 0; i < TUNER_N; i++) g_ring[i] = 0.0f;
    g_ts.active    = 0u;
    g_ts.locked    = 0u;
    g_ts.midi_note = 0u;
    g_ts.cents     = 0;
    g_ts.freq_hz   = 0.0f;
    g_wr = 0u;
    g_decim_cnt = 0u;
    g_since_start = 0u;
    g_lp1 = g_lp2 = 0.0f;
    g_yin_busy = 0u;
    g_yin_valley = 0u;
    g_yin_end_tau = TUNER_TAU_MAX;
    g_hold_blocks = 0u;
    g_cents_smooth = 0.0f;
}

void tuner_set_active(int on) {
    uint8_t en = on ? 1u : 0u;
    if (en == g_ts.active) return;
    g_ts.active = en;
    g_ts.locked = 0u;
    g_ts.cents  = 0;
    g_ts.freq_hz = 0.0f;
    g_yin_busy = 0u;
    g_yin_valley = 0u;
    g_yin_end_tau = TUNER_TAU_MAX;
    g_since_start = 0u;
    g_hold_blocks = 0u;
    g_cents_smooth = 0.0f;
}

const tuner_state_t *tuner_state(void) {
    return &g_ts;
}

static void finish_yin_result(void) {
    /* Look for first local minimum below threshold 0.18 (prevents octave errors!) */
    uint16_t max_tau = g_yin_end_tau;
    if (max_tau > TUNER_TAU_MAX) max_tau = TUNER_TAU_MAX;
    uint16_t best_tau = 0u;
    float best_val = 1.0f;
    for (uint16_t tau = TUNER_TAU_MIN; tau <= max_tau; tau++) {
        float v = g_diff[tau];
        if (v < 0.18f) {
            /* Walk down to the exact local valley */
            while (tau + 1u <= max_tau && g_diff[tau + 1u] < g_diff[tau]) {
                tau++;
            }
            best_tau = tau;
            best_val = g_diff[tau];
            break;
        }
        if (v < best_val) {
            best_val = v;
            best_tau = tau;
        }
    }

    if (best_tau >= TUNER_TAU_MIN && best_tau < max_tau && best_val < 0.22f) {
        /* Parabolic interpolation around best_tau for sub-cent accuracy */
        float y0 = g_diff[best_tau - 1u];
        float y1 = g_diff[best_tau];
        float y2 = g_diff[best_tau + 1u];
        float denom = (y0 - 2.0f * y1 + y2);
        float shift = (denom > 1e-9f || denom < -1e-9f) ? (0.5f * (y0 - y2) / denom) : 0.0f;
        if (shift > 0.5f) shift = 0.5f;
        if (shift < -0.5f) shift = -0.5f;
        float tau_f = (float)best_tau + shift;
        float freq = 12000.0f / tau_f;

        if (freq >= 38.0f && freq <= 1350.0f) {
            float midi_f = 69.0f + 12.0f * tuner_log2f(freq * (1.0f / 440.0f));
            int note = (int)(midi_f + 0.5f);
            if (note < 24) note = 24;
            if (note > 108) note = 108;
            float cents = (midi_f - (float)note) * 100.0f;
            if (cents > 50.0f) cents = 50.0f;
            if (cents < -50.0f) cents = -50.0f;

            if (g_ts.locked && g_ts.midi_note == (uint8_t)note) {
                g_cents_smooth += 0.35f * (cents - g_cents_smooth);
            } else {
                g_cents_smooth = cents;
            }
            g_ts.locked    = 1u;
            g_ts.midi_note = (uint8_t)note;
            g_ts.cents     = (int8_t)(g_cents_smooth + (g_cents_smooth >= 0.0f ? 0.5f : -0.5f));
            g_ts.freq_hz   = freq;
            g_ts.seq++;
            g_hold_blocks  = (uint16_t)(350u * DSP_BLK_PER_MS); /* hold visual reading 350 ms as note decays */
            return;
        }
    }
}

void tuner_track(void) {
    g_track = (uint8_t)(3u * DSP_BLK_PER_MS);
}

void tuner_process_48(const float in_di[DSP_MAX_BLOCK_SIZE]) {
    if (!g_ts.active) {
        if (!g_track) { g_ts.level = 0.0f; return; }
        g_track--;
    }

    /* 1. Low-pass (~1.1 kHz @ 48 kHz) and decimate 4x */
    float lp1 = g_lp1, lp2 = g_lp2;
    uint32_t wr = g_wr;
    uint32_t dc = g_decim_cnt;
    float pk = 0.0f;
    for (int i = 0; i < DSP_BLOCK_SIZE; i++) {
        float a = in_di[i] < 0.0f ? -in_di[i] : in_di[i];
        if (a > pk) pk = a;
        lp1 += 0.14f * (in_di[i] - lp1);
        lp2 += 0.14f * (lp1 - lp2);
        if (++dc >= 4u) {
            dc = 0u;
            g_ring[wr & (TUNER_N - 1u)] = lp2;
            wr++;
        }
    }
    g_lp1 = lp1; g_lp2 = lp2;
    g_ts.level = pk;
    g_wr = wr; g_decim_cnt = dc;

    if (g_hold_blocks > 0u) {
        g_hold_blocks--;
        if (g_hold_blocks == 0u) {
            g_ts.locked = 0u;
        }
    }

    /* 2. Kick off a new YIN analysis periodically (when idle) if signal energy is above noise floor */
    uint32_t period = (g_ts.active ? TUNER_PERIOD_ACTIVE : TUNER_PERIOD_TRACK) * DSP_BLK_PER_MS;
    g_since_start++;
    if (!g_yin_busy && g_since_start >= period) {
        g_since_start = 0u;
        /* Unroll ring into linear snapshot & compute RMS energy */
        float energy = 0.0f;
        uint32_t start = wr - TUNER_N;
        for (uint32_t i = 0; i < TUNER_N; i++) {
            float s = g_ring[(start + i) & (TUNER_N - 1u)];
            g_snap[i] = s;
            if (i < TUNER_W) energy += s * s;
        }
        /* Noise gate threshold (~-52 dBFS RMS) so ambient hum never triggers false notes */
        if (energy > 0.0020f) {
            g_yin_busy    = 1u;
            g_yin_valley  = 0u;
            g_yin_tau     = 1u;
            g_yin_end_tau = TUNER_TAU_MAX;
            g_yin_run_sum = 0.0f;
            g_diff[0]     = 1.0f;
        }
    }

    /* 3. Execute one incremental slice of YIN lags; early-exit as soon as first valley < 0.18 rises */
    if (g_yin_busy) {
        uint16_t tau = g_yin_tau;
        float rsum = g_yin_run_sum;
        uint16_t lags = g_ts.active ? TUNER_LAGS_PER_BLOCK : TUNER_LAGS_TRACK;
        lags = (uint16_t)((lags + DSP_BLK_PER_MS - 1u) / DSP_BLK_PER_MS);
        uint16_t end_tau = (uint16_t)(tau + lags);
        if (end_tau > (uint16_t)(TUNER_TAU_MAX + 1u)) end_tau = (uint16_t)(TUNER_TAU_MAX + 1u);

        for (; tau < end_tau; tau++) {
            /* 4x unrolled independent accumulators break the Cortex-M7 FPU serial add dependency */
            float d0 = 0.0f, d1 = 0.0f, d2 = 0.0f, d3 = 0.0f;
            const float *a = g_snap;
            const float *b = g_snap + tau;
            for (uint32_t j = 0; j < TUNER_W; j += 4u) {
                float x0 = a[j]      - b[j];
                float x1 = a[j + 1u] - b[j + 1u];
                float x2 = a[j + 2u] - b[j + 2u];
                float x3 = a[j + 3u] - b[j + 3u];
                d0 += x0 * x0;
                d1 += x1 * x1;
                d2 += x2 * x2;
                d3 += x3 * x3;
            }
            float d = (d0 + d1) + (d2 + d3);
            rsum += d;
            float cmnd = (rsum > 1e-12f) ? (d * (float)tau / rsum) : 1.0f;
            g_diff[tau] = cmnd;

            if (tau >= TUNER_TAU_MIN) {
                if (g_yin_valley) {
                    if (cmnd >= g_diff[tau - 1u]) {
                        /* tau - 1 is the exact first valley below 0.18, and g_diff[tau] is ready for parabolic fit. */
                        g_yin_end_tau = tau;
                        tau = (uint16_t)(TUNER_TAU_MAX + 1u);
                        break;
                    }
                } else if (cmnd < 0.18f) {
                    g_yin_valley = 1u;
                }
            }
        }
        g_yin_tau = tau;
        g_yin_run_sum = rsum;

        if (tau > TUNER_TAU_MAX) {
            g_yin_busy = 0u;
            finish_yin_result();
        }
    }
}
