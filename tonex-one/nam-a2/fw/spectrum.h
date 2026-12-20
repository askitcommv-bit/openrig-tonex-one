/* spectrum.h - live spectrum of one block's input and output, for OpenRig's EQ graph (v1.3.54).
 *
 * While OpenRig shows an EQ, it asks for its block (SysEx 0x53, kept alive every second). The
 * audio thread copies that block's input and output, mono, into two rings; the main loop takes the
 * last SPEC_N samples of each about 25 times a second, windows them (Hann), runs one real FFT each
 * and sums the bins into SPEC_BANDS log bands from 20 Hz to 20 kHz (energy per band, so pink noise
 * reads flat). Each band goes out as one byte: 0 = -96 dBFS or less, 127 = 0 dBFS, where 0 dBFS is
 * a full-scale sine. Nothing runs, and nothing is sent, while no one asks.
 *
 * The capture and the analysis run from ITCM (EXT_ITCM: callers check ext_itcm_ready()); the rings
 * and the FFT workspace live in .noinit_itcm. The analysis itself is pure, so the host tests run it.
 */
#ifndef SPECTRUM_H
#define SPECTRUM_H

#include <stdint.h>

#define SPEC_N        2048u   /* FFT size: 42.7 ms at 48 kHz, 23.4 Hz per bin */
#define SPEC_BANDS    64u     /* band k: 20 * 1000^(k/64) .. 20 * 1000^((k+1)/64) Hz */
#define SPEC_OFF      0xFFu   /* g_spec_block when nothing is analysed */
#define SPEC_DB_RANGE 96.0f   /* byte 0 = -96 dBFS, byte 127 = 0 dBFS */

/* The block whose input / output is captured; SPEC_OFF = none. Read by the audio thread. */
extern volatile uint8_t g_spec_block;

/* Audio thread, around block g_spec_block: its input (out = 0), then its output (out = 1), n
 * samples of each channel. The output call advances the rings. */
void spectrum_capture(int out, const float *l, const float *r, int n);

/* Main loop: analyses the last SPEC_N samples of both rings into SPEC_BANDS bytes each.
 * Returns 0 (and writes nothing) until the rings hold SPEC_N samples since the last reset. */
int spectrum_analyse(uint8_t in_bands[SPEC_BANDS], uint8_t out_bands[SPEC_BANDS]);

/* Incremental main-loop analysis: keeps each background slice short (~30 us) so tight audio TX
 * cushions never underrun. Call spectrum_begin() on the frame cadence, then spectrum_step() on
 * idle main-loop passes until it returns 1 (both band buffers populated). */
int spectrum_begin(void);
int spectrum_busy(void);
int spectrum_step(uint8_t in_bands[SPEC_BANDS], uint8_t out_bands[SPEC_BANDS]);

/* Forget the captured samples and cancel any in-flight incremental pass. */
void spectrum_reset(void);

/* dBFS -> the band byte, and back (the host tests and the app use the same rule). */
static inline __attribute__((always_inline)) uint8_t spectrum_db_to_byte(float db) {
    float v = (db + SPEC_DB_RANGE) * (127.0f / SPEC_DB_RANGE) + 0.5f;
    if (!(v > 0.0f)) return 0u; /* also NaN */
    if (v >= 127.0f) return 127u;
    return (uint8_t)v;
}
static inline __attribute__((always_inline)) float spectrum_byte_to_db(uint8_t b) {
    return (float)(b & 0x7Fu) * (SPEC_DB_RANGE / 127.0f) - SPEC_DB_RANGE;
}

#endif /* SPECTRUM_H */
