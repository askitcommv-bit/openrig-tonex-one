#ifndef TONEX_FX_PLATE_H
#define TONEX_FX_PLATE_H

/* Figure-of-eight reverb tank (Reverb models 5 Studio Plate and 6 Cloud), built from Jon
 * Dattorro's "Effect Design, Part 1" (J. Audio Eng. Soc., 1997). Runs at 24 kHz with 32-bit float
 * delay lines and 2nd-order 8.5 kHz Butterworth anti-aliasing / reconstruction filters (fw v1.3.57):
 * eliminates fp16 quantization hiss, 24 kHz aliasing/mirror images, tank clipping, and excessive
 * 1.5-4 kHz FM wash. Hot short lines (in_ap, ap1..4, d4) reuse rev_tank_t in zero-wait DTCM/OCRAM
 * (fast_mem, 27.6 KB); the three long delays (d1..d3) sit in SDRAM (slow_mem, 32.8 KB), keeping
 * Cortex-M7 CPU around ~7-8% even with D-cache off. */

#include <stdint.h>

/* 32-bit float counts for the split 24 kHz tank:
 *   fast_mem: 6,892 floats (27,568 bytes <= 30,208 B rev_tank_t in DTCM / OCRAM)
 *   slow_mem: 8,194 floats (32,776 bytes in SDRAM per reverb instance) */
#define PLATE_FAST_SAMPLES 6900u
#define PLATE_SLOW_SAMPLES 8200u

typedef struct {
    uint16_t off, len, idx; /* place in fast_mem or slow_mem, ring length, write position */
} plate_line_t;

typedef struct {
    plate_line_t in_ap[4];               /* input diffusers (fast_mem) */
    plate_line_t ap1, d1, ap2, d2;       /* left half: ap1/ap2 in fast_mem, d1/d2 in slow_mem */
    plate_line_t ap3, d3, ap4, d4;       /* right half: ap3/ap4/d4 in fast_mem, d3 in slow_mem */
    uint16_t     tap_l[7], tap_r[7];     /* output taps, in 24 kHz samples */
    float        mod_base1, mod_base3, mod_exc;
    uint32_t     lfo1, lfo3, lfo1_inc, lfo3_inc;
    float        in_g1, in_g2, bw;       /* input diffusion coefficients, input bandwidth */
    float        dec_lo, dec_span, damp_lo, damp_span;
    float        out_g;                  /* output gain */
    float        bw_lp, damp_l, damp_r, tail_l, tail_r, prev_l, prev_r;
    /* 2nd-order 8.5 kHz Butterworth anti-aliasing (in) and reconstruction (out L/R) states */
    float        aa_in_z1, aa_in_z2;
    float        aa_ol_z1, aa_ol_z2;
    float        aa_or_z1, aa_or_z2;
    uint8_t      mode;                   /* 0 = not laid out, 1 = Studio Plate, 2 = Cloud */
} plate_t;

/* Lays the tank out for Studio Plate (cloud 0) or Cloud (1) and resets its state. The caller
 * clears fast_mem and slow_mem (old contents mean nothing in the new layout). */
void plate_setup(plate_t *P, int cloud);

/* One 48-sample block: mono in at 48 kHz, stereo wet out at 48 kHz (before mix and width).
 * decay and damping are the knob positions, 0..1. */
void plate_block(plate_t *P, float *fast_mem, float *slow_mem,
                 const float in[48], float out_l[48], float out_r[48],
                 float decay, float damping);

#endif /* TONEX_FX_PLATE_H */
