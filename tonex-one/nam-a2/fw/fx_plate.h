#ifndef TONEX_FX_PLATE_H
#define TONEX_FX_PLATE_H

/* Figure-of-eight reverb tank (Reverb models 5 Studio Plate, 6 Cloud and 7 Shimmer Plate), built from Jon
 * Dattorro's "Effect Design, Part 1" (J. Audio Eng. Soc., 1997). Runs at 24 kHz with 32-bit float
 * delay lines and 2nd-order 8.5 kHz Butterworth anti-aliasing / reconstruction filters (fw v1.3.57):
 * eliminates fp16 quantization hiss, 24 kHz aliasing/mirror images, tank clipping, and excessive
 * 1.5-4 kHz FM wash. Hot short lines (in_ap, ap1..4, d4) reuse rev_tank_t in zero-wait DTCM/OCRAM
 * (fast_mem, 27.6 KB); the three long delays (d1..d3) sit in SDRAM (slow_mem, 32.8 KB), keeping
 * Cortex-M7 CPU around ~7-8% even with D-cache off. */

#include <stdint.h>
#include "dsp_block.h"

#include "cold.h"

/* 32-bit float counts for the split 24 kHz tank:
 *   fast_mem: 6,892 floats (27,568 bytes <= 30,208 B rev_tank_t in DTCM / OCRAM)
 *   slow_mem: 8,674 floats (d1..d3 + 20 ms pre-delay in SDRAM per reverb instance), then from
 *             PLATE_SHIM_OFF the Shimmer Plate's two pitch-shifter rings (2 x PLATE_SHIM_N) */
#define PLATE_FAST_SAMPLES 6900u
#define PLATE_SHIM_N       4096u
#define PLATE_SHIM_OFF     8704u
#define PLATE_SLOW_SAMPLES (PLATE_SHIM_OFF + 2u * PLATE_SHIM_N)

/* plate_setup kinds (plate_t.mode is kind + 1) */
enum { PLATE_STUDIO = 0, PLATE_CLOUD = 1, PLATE_SHIMMER = 2 };

typedef struct {
    uint16_t off, len, idx; /* place in fast_mem or slow_mem, ring length, write position */
} plate_line_t;

typedef struct {
    plate_line_t in_ap[4];               /* input diffusers (fast_mem) */
    plate_line_t pre_dly;                /* natural pre-delay (slow_mem: 15 ms Studio Plate, 20 ms Cloud) */
    plate_line_t ap1, d1, ap2, d2;       /* left half: ap1/ap2 in fast_mem, d1/d2 in slow_mem */
    plate_line_t ap3, d3, ap4, d4;       /* right half: ap3/ap4/d4 in fast_mem, d3 in slow_mem */
    uint16_t     tap_l[7], tap_r[7];     /* output taps, in 24 kHz samples */
    float        mod_base1, mod_base3, mod_exc;
    float        mod_slew;               /* the excursion it plays with (< 0: not playing yet) */
    uint32_t     lfo1, lfo3, lfo1_inc, lfo3_inc;
    float        in_g1, in_g2, bw;       /* input diffusion coefficients, input bandwidth */
    float        dec_lo, dec_span, damp_lo, damp_span;
    float        out_g;                  /* output gain */
    float        bw_lp, damp_l, damp_r, tail_l, tail_r, prev_l, prev_r;
    /* 2nd-order 8.5 kHz Butterworth anti-aliasing (in) and reconstruction (out L/R) states */
    float        aa_in_z1, aa_in_z2;
    float        aa_ol_z1, aa_ol_z2;
    float        aa_or_z1, aa_or_z2;
    /* Shimmer Plate: a pitch shifter in each half's feedback, so every trip round the tank climbs
     * (or falls) by the interval */
    uint32_t     shim_ph[2];             /* grain phase per half */
    int32_t      shim_inc[2];            /* phase step per 24 kHz sample: sets the interval */
    float        shim_lp[2][2];          /* ~5 kHz low-pass in front of each shifter (no fold-back) */
    float        shim_hx[2], shim_hy[2]; /* 150 Hz high-pass on the shifted feedback (2 stages) */
    float        shim_hx2[2], shim_hy2[2];
    uint16_t     shim_wr;                /* write position in both rings */
    uint8_t      shim_iv;                /* the interval shim_inc is set for (0xFF: not yet) */
    uint8_t      mode;                   /* 0 = not laid out, 1 = Studio Plate, 2 = Cloud, 3 = Shimmer Plate */
} plate_t;

/* Lays the tank out for `kind` (PLATE_*) and resets its state. The caller clears fast_mem and
 * slow_mem (old contents mean nothing in the new layout). */
COLD_TEXT void plate_setup(plate_t *P, int kind);

/* One DSP_BLOCK_SIZE block: mono in at 48 kHz, stereo wet out at 48 kHz (before mix and width).
 * decay, damping and shimmer are the knob positions, 0..1; shimmer (how much of the feedback is
 * pitch-shifted) and interval (REV_SHIM_*) only count for the Shimmer Plate. mod_cc is 0 (factory
 * P->mod_exc) or 1..127 (0.0..16.0 smp excursion, strictly < 0.5 * MODX = 20.0). */
void plate_block(plate_t *P, float *fast_mem, float *slow_mem,
                 const float in[DSP_MAX_BLOCK_SIZE], float out_l[DSP_MAX_BLOCK_SIZE], float out_r[DSP_MAX_BLOCK_SIZE],
                 float decay, float damping, float shimmer, uint8_t interval, uint8_t mod_cc);

#endif /* TONEX_FX_PLATE_H */
