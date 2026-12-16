/* Clean-room MIT Spring Reverb tank DSP (v1.6, #76).
 *
 * Uses the existing 32-bit float rev_tank_t.plate_fast buffer (6,892 floats) for zero DTCM bloat:
 *   - 6 cascaded short input dispersion allpass filters (~0.65..1.40 ms, g = 0.62..0.72) for
 *     characteristic spring "drip".
 *   - Subtle asymmetric soft-clip transducer drive for pick splash.
 *   - 3 modulated inharmonic spring delay lines (~29, 37, 47 ms) with slow LFO and metallic tank
 *     bandpass voicing (~180 Hz - 4.2 kHz + ~2.1 kHz resonance scaled by Tone/Dwell).
 *
 * Runs from ITCM via the cold blob (EXT_ITCM) with zero OCRAM cost. */
#ifndef FX_SPRING_H
#define FX_SPRING_H

#include <stdint.h>
#include "cold.h"
#include "dsp_block.h"

#define SPRING_N_DISP   6u
#define SPRING_N_LINES  3u
#define SPRING_MEM_NEED 5807u /* 292 (6 disp APs) + 1423 + 1809 + 2283 <= 6892 (PLATE_FAST_SAMPLES) */

typedef struct {
    uint16_t disp_idx[SPRING_N_DISP];
    uint16_t line_idx[SPRING_N_LINES];
    uint32_t lfo_ph[SPRING_N_LINES];
    float    hp_x[SPRING_N_LINES];
    float    hp_y[SPRING_N_LINES];
    float    lp[SPRING_N_LINES];
    float    res_z1[SPRING_N_LINES];
    float    res_z2[SPRING_N_LINES];
    uint8_t  active;
    uint8_t  pad[3];
} spring_state_t;

/* Clear state and the slice of `mem` (SPRING_MEM_NEED floats). */
COLD_TEXT void spring_reset(spring_state_t *s, float *mem);

/* Process 48 mono input samples into stereo wet output buffers (before mix/width).
 * decay_n, tone_n, dwell_n are normalized 0..1. */
EXT_ITCM void spring_block(spring_state_t *s, float *mem, const float in[DSP_BLOCK_SIZE],
                           float out_l[DSP_BLOCK_SIZE], float out_r[DSP_BLOCK_SIZE],
                           float decay_n, float tone_n, float dwell_n);

#endif /* FX_SPRING_H */
