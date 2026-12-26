/* Dynamic EQ (FXCAT_EXT / FXEXT_DYNEQ, model FX_MODEL_DYNEQ, v1.3.61; contributed by @ikaridubwarrior-prog, MIT):
 * up to DYNEQ_BANDS bands that each follow the level of their own frequency range and cut (or lift)
 * it only while it is too loud, the way FabFilter Pro-Q's "make dynamic" does. Meant for the end of
 * the chain, after the amp, the cab and the EQ: tighten palm mutes in the low end, tame a resonance
 * in the mids, calm harsh highs.
 *
 *   p[0] = Amount     0 .. 100 % of every band's Range (0 = the block does nothing)
 *   p[1] = Level      -12 .. +12 dB output trim (64 = 0.0 dB)
 *   p[2] = Threshold  -12 .. +12 dB added to every band's Threshold (64 = 0.0 dB)
 *   p[3] = unused
 *
 * Each band is a band-pass (constant 0 dB peak gain, RBJ) at the band's frequency and Q. It feeds
 * both the level detector and the correction: y = x + (g - 1) * BP(x), g being the band's linear
 * gain. One biquad per band and channel, coefficients that never move while playing, only a gain
 * that glides across each 48-sample block (1 ms). All bands read the block input and add their
 * correction in parallel. The detector follows the louder of L and R and both channels get the same
 * gain, so the stereo image is kept.
 *
 *   gain_dB = Gain + Range x Amount x smoothstep((level - (Threshold - Knee / 2)) / Knee)
 *
 * Range < 0 cuts above the threshold, Range > 0 lifts. The settings of the bands are a dyneq_cfg_t
 * (7-bit clean bytes, so it goes over SysEx as it is). Every block has its own (v1.3.73, #79; before,
 * one per preset was shared by every Dynamic EQ block): dyneq_store.h keeps them per preset. Until a
 * block gets its own, the built-in defaults run: one "low tighten" band on, three off. */
#ifndef TONEX_DYNEQ_H
#define TONEX_DYNEQ_H

#include "fx.h"

#define DYNEQ_BANDS    4u
#define DYNEQ_MAGIC    0x44u /* 'D' */
#define DYNEQ_BAND_ON  0x01u /* flags bit 0: the band runs */
#define DYNEQ_KNEE_SH  1u    /* flags bits 1..6: Knee = 1 + 0.5 x value dB (1 .. 32.5) */

typedef struct {
    uint8_t freq_cc;  /* 0..127 -> 20 Hz .. 20 kHz logarithmic (same map as eq_ext_band_t) */
    uint8_t q_cc;     /* 0..127 -> Q 0.40 .. 10.00 logarithmic (same map as eq_ext_band_t) */
    uint8_t gain_cc;  /* 0..127 -> -12 .. +12 dB, 64 = 0.0 dB: the static gain (same map) */
    uint8_t range_cc; /* 0..127 -> -24 .. +24 dB, 64 = 0.0 dB: how far the gain moves above the threshold */
    uint8_t thr_cc;   /* 0..127 -> -60 .. 0 dB level of the band that starts the move */
    uint8_t att_cc;   /* 0..127 -> 0.5 .. 100 ms logarithmic */
    uint8_t rel_cc;   /* 0..127 -> 10 .. 1000 ms logarithmic */
    uint8_t flags;    /* DYNEQ_BAND_ON | knee << DYNEQ_KNEE_SH */
} dyneq_band_t; /* 8 B */

typedef struct {
    uint8_t      magic; /* DYNEQ_MAGIC when valid */
    uint8_t      reserved;
    dyneq_band_t band[DYNEQ_BANDS];
} dyneq_cfg_t; /* 34 B */

#include "cold.h"

void  dyneq_cfg_default(dyneq_cfg_t *c);
/* Boot / factory (dsp_init): the per-block settings in SDRAM, every block at the defaults. 0 = no
 * SDRAM: dyneq_process passes the audio through. */
COLD_TEXT int dyneq_init(void);
/* The settings of the block at assignable slot `slot_idx` (fx_slot_index). NULL or a config without
 * DYNEQ_MAGIC = the defaults. Safe to call from the control path: the coefficients are recomputed by
 * the audio path at that block's next run. */
COLD_TEXT void dyneq_set_block_cfg(int slot_idx, const dyneq_cfg_t *c);
COLD_TEXT void dyneq_get_block_cfg(int slot_idx, dyneq_cfg_t *out);
/* The same settings for every block. */
COLD_TEXT void dyneq_set_cfg(const dyneq_cfg_t *c);
void  dyneq_reset_slot(int slot_idx);
void  dyneq_process(int slot_idx, float l[DSP_MAX_BLOCK_SIZE], float r[DSP_MAX_BLOCK_SIZE], const fx_run_t *b);
/* Gain of band `band` (dB) at the start of the last block of slot `slot_idx`, for meters / tests. */
float dyneq_band_gain_db(int slot_idx, int band);

#endif /* TONEX_DYNEQ_H */
