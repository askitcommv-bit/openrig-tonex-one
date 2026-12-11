/* Tuner parity runner. The firmware's tuner.c is compiled into this file with its public names
 * renamed (no clash if another runner links tuner.c or dsp.c), so its internal state can be probed.
 *
 * The tuner reads the stimulus' left channel (the dry input), or a sine:
 *   sine_mhz=F   sine at F milli-Hz instead of the stimulus (integer phase + odd polynomial, so the
 *                Rust side generates the same samples bit for bit)
 *   sine_amp=A   its amplitude in thousandths (default 300)
 *   on=B         tuner on at block B (default 0)     off=B / on2=B   off / on again at block B
 *
 * Output per block (48 floats per channel), compared as audio:
 *   L[0] active  L[1] locked  L[2] midi_note  L[3] cents  L[4] freq_hz  L[5] cents_smooth
 *   L[6] hold_blocks  L[7] yin_busy  L[8] yin_tau  L[9] since_start  L[10] yin_run_sum
 *   L[11..47] g_snap[(37 k + j) % 1024]          R[j] g_diff[(48 k + j) % 312] */
#include "harness.h"
#include <stdint.h>

#define tuner_init       pt_tuner_init
#define tuner_set_active pt_tuner_set_active
#define tuner_process_48 pt_tuner_process_48
#define tuner_state      pt_tuner_state

#include "tuner.c" /* from -I$fw: follows PARITY_FW */

static float pt_sine(uint32_t ph) {
    float x = (float)(int32_t)ph * (1.0f / 2147483648.0f); /* -1..1 = -pi..pi */
    if (x > 0.5f) x = 1.0f - x;
    else if (x < -0.5f) x = -1.0f - x;
    float t = x * 3.14159265f;
    float t2 = t * t;
    return t * (1.0f + t2 * (-0.166666667f + t2 * (0.00833333333f + t2 * (-0.000198412698f + t2 * 2.75573192e-6f))));
}

int run_tuner(const case_t *c, const float *il, const float *ir, float *ol, float *orr, int nb) {
    (void)ir;
    /* tuner_init leaves the snapshot, the YIN curve and the search counters as they were (zero
     * at boot on the pedal); zero them so every case starts like a fresh boot. */
    for (uint32_t i = 0; i < TUNER_N; i++) g_snap[i] = 0.0f;
    for (uint32_t i = 0; i < TUNER_TAU_MAX + 2u; i++) g_diff[i] = 0.0f;
    g_yin_tau = 0u;
    g_yin_run_sum = 0.0f;
    tuner_init();
    int on = extra_int(c, "on", 0), off = extra_int(c, "off", -1), on2 = extra_int(c, "on2", -1);
    int mhz = extra_int(c, "sine_mhz", 0);
    float amp = (float)extra_int(c, "sine_amp", 300) / 1000.0f;
    uint32_t ph = 0u, inc = (uint32_t)(((uint64_t)(uint32_t)mhz << 32) / 48000000ull);
    for (int k = 0; k < nb; k++) {
        if (k == on || k == on2) tuner_set_active(1);
        if (k == off) tuner_set_active(0);
        float dry[48];
        for (int i = 0; i < 48; i++) {
            if (mhz > 0) {
                dry[i] = amp * pt_sine(ph);
                ph += inc;
            } else {
                dry[i] = il[k * 48 + i];
            }
        }
        tuner_process_48(dry);
        const tuner_state_t *ts = tuner_state();
        float *L = ol + k * 48, *R = orr + k * 48;
        L[0] = (float)ts->active;
        L[1] = (float)ts->locked;
        L[2] = (float)ts->midi_note;
        L[3] = (float)ts->cents;
        L[4] = ts->freq_hz;
        L[5] = g_cents_smooth;
        L[6] = (float)g_hold_blocks;
        L[7] = (float)g_yin_busy;
        L[8] = (float)g_yin_tau;
        L[9] = (float)g_since_start;
        L[10] = g_yin_run_sum;
        for (int j = 11; j < 48; j++) L[j] = g_snap[((uint32_t)k * 37u + (uint32_t)j) % TUNER_N];
        for (int j = 0; j < 48; j++) R[j] = g_diff[((uint32_t)k * 48u + (uint32_t)j) % (TUNER_TAU_MAX + 2u)];
    }
    return 0;
}
