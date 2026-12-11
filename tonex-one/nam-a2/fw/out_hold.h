/* Linear 8 ms output-hold envelope shared by 1/4" DAC and USB Audio IN (fw v1.3.56, #35).
 *
 * Before a flash write (Save, Clear Slot, Auto-Save, header settings), the DSP fades BOTH the
 * 1/4" headphone/line output AND the USB Audio IN ring to digital silence over 8 ms (384 samples
 * @ 48 kHz), holds at 0.0 while flash is written (with UAC2 streaming constant-rate 48 kHz silence
 * and frozen clock servos), and fades smoothly back to 1.0 once audio resumes.
 *
 * Pure inline C header (verified by fw/tests/test_out_hold.c). */
#ifndef TONEX_OUT_HOLD_H
#define TONEX_OUT_HOLD_H

#include <stdint.h>

#define OUT_HOLD_STEP (1.0f / 384.0f) /* 8 ms @ 48 kHz */

/* Advances `*gain` by `n` samples toward `req ? 0.0f : 1.0f` and fills `env[0..n-1]`.
 * Returns 1 if the entire block stayed at 1.0f (fast path: caller can skip multiply). */
static inline int out_hold_block(float *gain, uint8_t req, float *env, int n) {
    float g = *gain;
    float tgt = req ? 0.0f : 1.0f;
    if (g == tgt) {
        for (int i = 0; i < n; i++) env[i] = g;
        return (g == 1.0f);
    }
    for (int i = 0; i < n; i++) {
        if (g < tgt) {
            g += OUT_HOLD_STEP;
            if (g > tgt) g = tgt;
        } else {
            g -= OUT_HOLD_STEP;
            if (g < tgt) g = tgt;
        }
        env[i] = g;
    }
    *gain = g;
    return 0;
}

#endif /* TONEX_OUT_HOLD_H */
