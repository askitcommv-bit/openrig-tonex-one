/* Clean-room MIT Spring Reverb tank DSP (v1.4.8, #76).
 *
 * Uses the existing 32-bit float rev_tank_t.plate_fast buffer (<= PLATE_FAST_SAMPLES = 6900 floats)
 * with zero DTCM bloat and zero OCRAM cost:
 *   - Chain A (input chirp): 20 cascaded stretched dispersive allpass stages at M = 8 (f_c = 3.00 kHz),
 *     stride-1 column layout (160 floats), surf-drip sign H(z) = (a + z^-M) / (1 + a z^-M).
 *   - Chain B (in-loop tank dispersion): 16 cascaded stretched dispersive allpass stages at M = 7
 *     (f_c = 3.43 kHz), stride-1 column layout (112 floats), escalating drip on every bounce.
 *   - 3 longer inharmonic Accutronics-style prime spring delay lines (1699, 2111, 2593 + 32 mod pad).
 *   - Direct early surf-splash tap from Chain A plus subtle 2.1 kHz coil resonance on output only.
 *
 * Runs from ITCM via the cold blob (EXT_ITCM) with zero OCRAM cost. */
#ifndef FX_SPRING_H
#define FX_SPRING_H

#include <stdint.h>
#include "cold.h"
#include "dsp_block.h"

#define SPRING_N_LINES  3u
#define SPRING_DISP_A_N 28u
#define SPRING_DISP_A_M 8u
#define SPRING_DISP_B_N 20u
#define SPRING_DISP_B_M 7u
#define SPRING_MEM_NEED 6863u /* 224 (A) + 140 (B) + (1699+32) + (2111+32) + (2593+32) <= 6900 */

typedef struct {
    uint16_t line_idx[SPRING_N_LINES];
    uint32_t lfo_ph[SPRING_N_LINES];
    float    hp_x[SPRING_N_LINES];
    float    hp_y[SPRING_N_LINES];
    float    lp[SPRING_N_LINES];
    float    res_z1[SPRING_N_LINES];
    float    res_z2[SPRING_N_LINES];
    float    splash_hp_x;
    float    splash_hp_y;
    float    env_fast;
    float    env_slow;
    float    sp_bp_z1;
    float    sp_bp_z2;
    float    drip_slew;
    float    mod_slew;
    uint8_t  disp_a_idx;
    uint8_t  disp_b_idx;
    uint8_t  active;
    uint8_t  drip_init;
} spring_state_t;

/* Clear state and the slice of `mem` (SPRING_MEM_NEED floats). */
COLD_TEXT void spring_reset(spring_state_t *s, float *mem);

/* Process DSP_BLOCK_SIZE mono input samples into stereo wet output buffers (before mix/width).
 * decay_n, tone_n, dwell_n are normalized 0..1.
 * mod_cc:  0 = default 8.5 smp excursion, 1..127 = 0.0..18.7 smp excursion (< SP_MOD_PAD = 32).
 * drip_cc: 0 = default 75% surf drip, 1..127 = 0.0..100% drip. */
EXT_ITCM void spring_block(spring_state_t *s, float *mem, const float in[DSP_MAX_BLOCK_SIZE],
                           float out_l[DSP_MAX_BLOCK_SIZE], float out_r[DSP_MAX_BLOCK_SIZE],
                           float decay_n, float tone_n, float dwell_n,
                           uint8_t mod_cc, uint8_t drip_cc);

#endif /* FX_SPRING_H */
