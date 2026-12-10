#ifndef TONEX_FX_PLATE_H
#define TONEX_FX_PLATE_H

/* Figure-of-eight reverb tank (Reverb models 5 Studio Plate and 6 Cloud), built from Jon
 * Dattorro's "Effect Design, Part 1" (J. Audio Eng. Soc., 1997). The tank runs at half rate
 * (24 kHz, like the classic studio reverbs that ran at 20-34 kHz), which halves its memory and
 * its CPU: it fits in the memory of one Freeverb tank and needs no SDRAM. fx.c owns the
 * parameters, mix, width, cuts and tail tracking; this module only makes the wet signal. */

#include <stdint.h>
#include "fx_store.h"

/* Half-float samples the tank needs (fx.c checks it against its reverb memory). */
#define PLATE_MEM_SAMPLES 15100u

typedef struct {
    uint16_t off, len, idx; /* place in the memory, ring length, write position */
} plate_line_t;

typedef struct {
    plate_line_t in_ap[4];               /* input diffusers */
    plate_line_t ap1, d1, ap2, d2;       /* left half of the tank */
    plate_line_t ap3, d3, ap4, d4;       /* right half */
    uint16_t     tap_l[7], tap_r[7];     /* output taps, in samples */
    float        mod_base1, mod_base3, mod_exc;
    uint32_t     lfo1, lfo3, lfo1_inc, lfo3_inc;
    float        in_g1, in_g2, bw;       /* input diffusion coefficients, input bandwidth */
    float        dec_lo, dec_span, damp_lo;
    float        out_g;                  /* output gain: the tank runs at unity, the combs at ~+20 dB */
    float        bw_lp, damp_l, damp_r, tail_l, tail_r, prev_l, prev_r;
    uint8_t      mode;                   /* 0 = not laid out, 1 = Studio Plate, 2 = Cloud */
} plate_t;

/* Lays the tank out for Studio Plate (cloud 0) or Cloud (1) and resets its state. The caller
 * clears the memory (its old contents mean nothing in the new layout). */
void plate_setup(plate_t *P, int cloud);

/* One 48-sample block: mono in at 48 kHz, stereo wet out (before mix and width). decay and
 * damping are the knob positions, 0..1. */
void plate_block(plate_t *P, fxs_t *mem, const float in[48], float out_l[48], float out_r[48],
                 float decay, float damping);

#endif /* TONEX_FX_PLATE_H */
