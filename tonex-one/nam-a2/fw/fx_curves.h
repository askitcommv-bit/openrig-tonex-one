/* fx_curves.h - what a block's Time / Rate parameter (p0, 0..127) means in ms or Hz.
 *
 * The one place these curves live: the DSP (fx.c) plays them and tempo sync (tempo.h, dsp.c)
 * inverts them to find the p0 for a beat division, so the two can never disagree.
 * Header-only and pure, so the host tests check them. The expressions are the ones fx.c always
 * used, operand for operand, so the audio is bit-identical (v1.3.52 moved them here).
 */
#ifndef FX_CURVES_H
#define FX_CURVES_H

#include <stdint.h>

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
static inline float fx_curve_mod_hz(uint8_t mode, uint8_t p0) {
    return 0.12f + ((float)p0 * ((mode == 4u ? 8.5f : 5.5f) / 127.0f));
}

/* Mod 2 sub-model 5 (Rotary): its Rate sets the horn; the drum turns at 0.72 x the horn. */
#define FX_MOD2_ROTARY 5u

/* Mod 2 LFO rate (every Mod 2 model but the Rotary). */
static inline float fx_curve_mod2_lfo_hz(uint8_t mode, uint8_t p0) {
    return 0.15f + ((float)p0 * ((mode == 3u || mode == 4u ? 10.5f : 6.5f) / 127.0f));
}

/* Rotary horn speed. */
static inline float fx_curve_rotary_horn_hz(uint8_t p0) {
    return 0.8f + ((float)p0 * (7.2f / 127.0f));
}

/* Mod 2 Rate as the player hears it: the LFO, or the Rotary's horn. */
static inline float fx_curve_mod2_hz(uint8_t mode, uint8_t p0) {
    return (mode == FX_MOD2_ROTARY) ? fx_curve_rotary_horn_hz(p0) : fx_curve_mod2_lfo_hz(mode, p0);
}

#endif /* FX_CURVES_H */
