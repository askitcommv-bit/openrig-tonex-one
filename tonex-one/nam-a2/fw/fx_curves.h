/* fx_curves.h - what a block's Time / Rate parameter (p0, 0..127) means in ms or Hz.
 *
 * The one place these curves live: the DSP (fx.c) plays them and tempo sync (tempo.h, dsp.c)
 * inverts them to find the p0 for a beat division, so the two can never disagree.
 * Header-only and pure, so the host tests check them. The expressions are the ones fx.c always
 * used, operand for operand, so the audio is bit-identical (v1.3.52 moved them here).
 *
 * `k` is a knob as it is right now, between two whole values while it is on its way (fx_run.h); `p0` is
 * the setting itself, for a time that is gone to in one go.
 */
#ifndef FX_CURVES_H
#define FX_CURVES_H

#include <stdint.h>
#include "dsp_math.h"

/* Delay sub-model 5 (Slapback): 35..150 ms, linear. */
#define FX_DLY_SLAPBACK 5u

/* Delay Time. sdram = the 2-second SDRAM lines are running (else the 435 ms OCRAM fallback). */
static inline float fx_curve_delay_ms(uint8_t sub, uint8_t p0, int sdram) {
    if (sub == FX_DLY_SLAPBACK) {
        return 35.0f + ((float)p0 * (115.0f / 127.0f)); /* Slapback: 35..150 ms */
    }
    if (sdram) {
        /* Smooth musical curve: 20..2000 ms (p=32 -> 218 ms, p=64 -> 622 ms, p=127 -> 2000 ms).
         * Reverse (sub 7, v1.3.53) needs twice its Time in the line, so its knob spans 20..1000 ms. */
        float t = (float)p0 * (1.0f / 127.0f);
        return 20.0f + ((sub == 7u) ? 980.0f : 1980.0f) * (0.20f * t + 0.80f * t * t);
    }
    return 40.0f + ((float)p0 * (395.0f / 127.0f)); /* OCRAM fallback: 40..435 ms */
}

/* Mod (Chorus, Tri-Chorus, Flanger, Jet, Pitch Vibrato = mode 4) Rate. */
static inline float fx_curve_mod_hz(uint8_t mode, float k0) {
    return 0.12f + (k0 * ((mode == 4u ? 8.5f : 5.5f) / 127.0f));
}

/* Lo-Fi / Glitch Delay Time: 20..1500 ms quadratic curve (exact inverse: t = sqrt((ms - 20) / 1480)). */
static inline float fx_curve_lofi_delay_ms(float k0) {
    float t = k0 * (1.0f / 127.0f);
    return 20.0f + 1480.0f * t * t;
}

/* Mod 2 sub-model 5 (Rotary): its Rate sets the horn; the drum turns at 0.72 x the horn. */
#define FX_MOD2_ROTARY 5u
/* Mod 2 sub-model 6 (Pattern Slicer): 0.5..12.0 Hz quarter-note rate (16 steps per 4 beats). */
#define FX_MOD2_SLICER 6u

/* Mod 2 LFO rate (every Mod 2 model but the Rotary). */
static inline float fx_curve_mod2_lfo_hz(uint8_t mode, float k0) {
    if (mode == FX_MOD2_SLICER) {
        return 0.5f + (k0 * (11.5f / 127.0f));
    }
    return 0.15f + (k0 * ((mode == 3u || mode == 4u ? 10.5f : 6.5f) / 127.0f));
}

/* Rotary horn speed. */
static inline float fx_curve_rotary_horn_hz(float k0) {
    return 0.8f + (k0 * (7.2f / 127.0f));
}

/* Mod 2 Rate as the player hears it: the LFO, or the Rotary's horn. */
static inline float fx_curve_mod2_hz(uint8_t mode, float k0) {
    return (mode == FX_MOD2_ROTARY) ? fx_curve_rotary_horn_hz(k0) : fx_curve_mod2_lfo_hz(mode, k0);
}

/* Filter sub-model 4 (LFO Auto-Filter) Rate: 0.25..7.75 Hz, linear. */
#define FX_FLT_LFO 4u

static inline float fx_curve_filter_lfo_hz(float k0) {
    return 0.25f + (k0 * (7.5f / 127.0f));
}

/* #95 Audio Log MIX taper for Delay / Reverb / Plate (v1.6, PRESET_V2_FLAG_LOG_MIX).
 *   cc == 0        -> 0.0f
 *   u <= 0.20      -> -90 dB .. -50 dB (smooth ramp from 0 below u=0.05)
 *   0.20 < u <= .5 -> -50 dB .. -20 dB
 *   0.50 < u <= 1  -> -20 dB ..   0 dB */
static inline float fx_curve_time_mix_log(float k) {
    if (k <= 0.0f) return 0.0f;
    float u = k * (1.0f / 127.0f);
    float db;
    if (u <= 0.20f) {
        db = -90.0f + (u * (1.0f / 0.20f)) * 40.0f;
        float g = db_to_lin_approx(db);
        if (u < 0.05f) g *= u * (1.0f / 0.05f);
        return g;
    }
    if (u <= 0.50f) {
        db = -50.0f + ((u - 0.20f) * (1.0f / 0.30f)) * 30.0f;
    } else {
        db = -20.0f + ((u - 0.50f) * (1.0f / 0.50f)) * 20.0f;
    }
    return db_to_lin_approx(db);
}

/* #93 Per-block Output Volume / Makeup Gain (0 or 64 = 0 dB, 1..63 = -18..0 dB, 65..127 = 0..+12 dB). */
static inline float fx_curve_out_vol(uint8_t vol_cc) {
    vol_cc &= 0x7Fu;
    if (vol_cc == 0u || vol_cc == 64u) return 1.0f;
    if (vol_cc < 64u) {
        float db = ((float)((int)vol_cc - 64) * (18.0f / 63.0f));
        return db_to_lin_approx(db);
    }
    float db = ((float)((int)vol_cc - 64) * (12.0f / 63.0f));
    return db_to_lin_approx(db);
}

/* #84 Drive unity calibration gain per model (cat: 0=FXCAT_DRIVE, 1=FXCAT_DRIVE2).
 * Chosen for real guitar DI level (-20 dBFS / 0.10 RMS) so p[2] = 64 (50%) matches bypass level. */
static inline float fx_curve_drive_unity_cal(int is_drive2, uint8_t sub) {
    if (is_drive2) {
        switch (sub) {
        case 0u: return 0.32f; /* RC Booster */
        case 1u: return 0.22f; /* Fuzz Face Ge */
        case 2u: return 0.20f; /* Fuzz Face Si */
        default: return 0.25f;
        }
    }
    switch (sub) {
    case 0u: return 0.32f; /* TS808 */
    case 1u: return 0.30f; /* Klon */
    case 2u: return 0.12f; /* RAT */
    case 3u: return 0.11f; /* Big Muff */
    case 4u: return 0.36f; /* Bluesbreaker */
    case 5u: return 0.78f; /* Treble Boost */
    case 6u: return 0.33f; /* SD-1 */
    default: return 0.32f;
    }
}

/* #84 Audio-taper unity output scaling: 0 = silent, 64 = unity_gain (0 dB), 127 = +15 dB boost. */
static inline float fx_curve_drive_unity_lvl(float k, float unity_gain) {
    if (k <= 64.0f) {
        float t = k * (1.0f / 64.0f);
        return unity_gain * t * t;
    }
    float db = (k - 64.0f) * (15.0f / 63.0f);
    return unity_gain * db_to_lin_approx(db);
}

/* Noise Gate / Expander threshold curve: p0=0..31 -> -96..-65 dB, p0=32..127 -> -65..-20 dB. */
static inline float fx_curve_gate_thresh_db(float k0) {
    if (k0 < 32.0f) return -96.0f + k0 * (31.0f / 32.0f);
    return -65.0f + (k0 - 32.0f) * (45.0f / 95.0f);
}

#endif /* FX_CURVES_H */
