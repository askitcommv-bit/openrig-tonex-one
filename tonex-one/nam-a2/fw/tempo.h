/* tempo.h - tap tempo and tempo sync on the pedal (v1.3.52).
 *
 * One BPM for the whole pedal (kept in flash), set by a tap button (a MIDI mapping, or OpenRig's
 * Tap button) or typed in OpenRig. Each preset says, per block, which beat division its Delay
 * Time or Mod Rate follows (Free = its own knob). The pedal turns BPM + division into the block's
 * p0 itself, so a controller plugged straight into the pedal gets the same tempo the app shows.
 *
 * Header-only and pure (no hardware), so the host tests run every rule here. The tap rule is the
 * one OpenRig used while tap tempo lived in the app: the last 5 taps, a gap over 2 s starts again,
 * gaps between 0.15 and 2 s count, their average gives a whole BPM between 40 and 240.
 */
#ifndef TEMPO_H
#define TEMPO_H

#include <stdint.h>
#include "fx_curves.h"

/* Beat divisions, numbered as OpenRig's app numbers them (TempoSubdiv). */
enum {
    TEMPO_FREE     = 0, /* the block keeps its own Time / Rate */
    TEMPO_QUARTER  = 1,
    TEMPO_DOTTED8  = 2,
    TEMPO_EIGHTH   = 3,
    TEMPO_TRIPLET8 = 4,
    TEMPO_HALF     = 5,
    TEMPO_DIV_COUNT
};

/* BPM is kept x10 (one decimal, as OpenRig's BPM field allows). */
#define TEMPO_X10_MIN     400u
#define TEMPO_X10_MAX     2400u
#define TEMPO_X10_DEFAULT 1200u

static inline uint16_t tempo_clamp_x10(uint32_t x10) {
    if (x10 < TEMPO_X10_MIN) return (uint16_t)TEMPO_X10_MIN;
    if (x10 > TEMPO_X10_MAX) return (uint16_t)TEMPO_X10_MAX;
    return (uint16_t)x10;
}

static inline uint8_t tempo_div_valid(uint8_t div) { return (div < TEMPO_DIV_COUNT) ? div : (uint8_t)TEMPO_FREE; }

/* ---- Tap counter ---- */
#define TEMPO_TAPS          5u
#define TEMPO_TAP_RESET_MS  2000u /* a longer gap starts a new count */
#define TEMPO_TAP_MIN_MS    150u  /* gaps must be longer than this ... */
#define TEMPO_TAP_MAX_MS    2000u /* ... and shorter than this to count */

typedef struct {
    uint32_t t[TEMPO_TAPS]; /* tap times, ms (any free-running ms clock; wraps are fine) */
    uint8_t  n;
} tempo_tap_t;

/* Counts a tap at now_ms. Returns the new BPM x10 (a whole BPM), or 0 while there is no tempo yet
 * (the first tap, or only gaps out of range). */
static inline uint16_t tempo_tap(tempo_tap_t *tp, uint32_t now_ms) {
    if (tp->n > TEMPO_TAPS) tp->n = 0;
    if (tp->n > 0u && (uint32_t)(now_ms - tp->t[tp->n - 1u]) > TEMPO_TAP_RESET_MS) tp->n = 0;
    if (tp->n == TEMPO_TAPS) {
        for (uint32_t i = 1; i < TEMPO_TAPS; i++) tp->t[i - 1u] = tp->t[i];
        tp->n--;
    }
    tp->t[tp->n++] = now_ms;
    uint32_t sum = 0, cnt = 0;
    for (uint32_t i = 1; i < tp->n; i++) {
        uint32_t dt = tp->t[i] - tp->t[i - 1u];
        if (dt > TEMPO_TAP_MIN_MS && dt < TEMPO_TAP_MAX_MS) { sum += dt; cnt++; }
    }
    if (cnt == 0u) return 0u;
    uint32_t bpm = (60000u * cnt + sum / 2u) / sum; /* round(60 / average gap in s) */
    if (bpm < TEMPO_X10_MIN / 10u) bpm = TEMPO_X10_MIN / 10u;
    if (bpm > TEMPO_X10_MAX / 10u) bpm = TEMPO_X10_MAX / 10u;
    return (uint16_t)(bpm * 10u);
}

/* ---- Divisions in ms and Hz ---- */

/* One beat of `div` in ms (Free counts as a quarter note). */
static inline float tempo_div_ms(uint8_t div, uint16_t bpm_x10) {
    float q = 600000.0f / (float)tempo_clamp_x10(bpm_x10); /* a quarter note */
    switch (div) {
    case TEMPO_DOTTED8:  return q * 0.75f;
    case TEMPO_EIGHTH:   return q * 0.5f;
    case TEMPO_TRIPLET8: return q * (1.0f / 3.0f);
    case TEMPO_HALF:     return q * 2.0f;
    default:             return q;
    }
}

/* An LFO cycling once per `div`, in Hz. */
static inline float tempo_div_hz(uint8_t div, uint16_t bpm_x10) {
    return 1000.0f / tempo_div_ms(div, bpm_x10);
}

/* ---- Which p0 gives that time or rate ---- */

/* What follows the tempo: a Delay's Time (ms), a Mod's or a Mod 2's Rate (Hz). */
enum { TEMPO_KIND_NONE = 0, TEMPO_KIND_DELAY, TEMPO_KIND_MOD, TEMPO_KIND_MOD2 };

/* The block's Time / Rate at p0 (fx_curves.h). sdram matters for the Delay only. */
static inline float tempo_curve(uint8_t kind, uint8_t sub, int sdram, uint8_t p0) {
    switch (kind) {
    case TEMPO_KIND_DELAY: return fx_curve_delay_ms(sub, p0, sdram);
    case TEMPO_KIND_MOD:   return fx_curve_mod_hz(sub, p0);
    default:               return fx_curve_mod2_hz(sub, p0);
    }
}

/* The p0 (0..127) whose value is closest to target. Every curve rises with p0, so a binary search
 * finds it (7 steps); targets past either end land on 0 or 127. */
static inline uint8_t tempo_p0_for(uint8_t kind, uint8_t sub, int sdram, float target) {
    uint8_t lo = 0, hi = 127;
    while (lo < hi) {
        uint8_t mid = (uint8_t)((lo + hi) / 2u);
        if (tempo_curve(kind, sub, sdram, mid) < target) lo = (uint8_t)(mid + 1u);
        else hi = mid;
    }
    if (lo > 0u && target - tempo_curve(kind, sub, sdram, (uint8_t)(lo - 1u)) <
                   tempo_curve(kind, sub, sdram, lo) - target) {
        lo--;
    }
    return lo;
}

/* The p0 that puts a block of `kind` / sub-model `sub` on `div` at bpm_x10. */
static inline uint8_t tempo_block_p0(uint8_t kind, uint8_t sub, int sdram, uint8_t div, uint16_t bpm_x10) {
    float target = (kind == TEMPO_KIND_DELAY) ? tempo_div_ms(div, bpm_x10) : tempo_div_hz(div, bpm_x10);
    return tempo_p0_for(kind, sub, sdram, target);
}

#endif /* TEMPO_H */
