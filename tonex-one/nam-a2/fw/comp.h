#ifndef TONEX_COMP_H
#define TONEX_COMP_H

/* Compressor block (FW v1.3.8): eight models voiced after classic compressors.
 *
 *   model  name (style of)                    engine          p0           p1        p2        p3
 *   0      Opto (Demeter Compulator)          optical         Compression  Speed     Clean Bl. Level
 *   1      VCA Studio (127 Ratio = limiter)   studio VCA      Threshold    Ratio     Attack    Level
 *   2      Dyna (MXR Dyna Comp)               OTA feedback    Sensitivity  Attack    Tone      Output
 *   3      Ross (Ross Compressor)             OTA feedback    Sustain      Attack    Tone      Level
 *   4      Blend (Keeley C+ / Ego / Xotic SP) OTA feedback    Sustain      Clean Bl. Tone      Level
 *   5      CS-3 (Boss CS-3)                   VCA pedal       Sustain      Attack    Tone      Level
 *   6      FET (Origin Cali76)                FET             Input        Ratio     Release   Output
 *   7      Squeezer (Dan Armstrong Orange Sq) JFET            Squeeze      Tone      Clean Bl. Level
 *
 * Models 0..2 keep the slots of the pre-1.3.8 Optical / VCA Punch / Dyna-Squish, and p0 (how
 * hard) and p3 (output) keep their meaning, so saved presets stay recognisable.
 *
 * The pedal models work like the pedals: p0 drives the circuit (more squash, more sustain and a
 * louder quiet signal), p3 sets the output, calibrated so noon matches the bypassed level at
 * noon drive for a typical pick. VCA Studio gives back automatic makeup gain instead. The OTA
 * models (2..4) run the feedback loop of the originals: the detector follows the circuit's own
 * output, so the pick clicks through before it clamps and the note swells back.
 *
 * A hiss guard withdraws the added gain between notes, never below unity (it is not a gate).
 * Levels are those at the block's input: tuned for a guitar before the amp (a picked note peaks
 * around -12..-20 dBFS). */

#include <stdint.h>
#include "dsp_block.h"

#define COMP_BLOCK      ((uint32_t)DSP_BLOCK_SIZE)
#define COMP_NUM_MODELS 8u

enum {
    COMP_OPTO     = 0,
    COMP_VCA      = 1,
    COMP_DYNA     = 2,
    COMP_ROSS     = 3,
    COMP_BLEND    = 4,
    COMP_CS3      = 5,
    COMP_FET      = 6,
    COMP_SQUEEZER = 7
};

typedef struct {
    float env;       /* input level detector: peak (or mean square for the optical) */
    float fb_env;    /* OTA models: envelope of the circuit's own output */
    float gf, gs;    /* gain reduction in dB: fast and slow (program-dependent release) */
    float gx;        /* hiss-guard attenuation in dB */
    float g;         /* linear gain at the last control point */
    float z1_l, z1_r; /* colour: low-pass / tilt state */
    float z2_l, z2_r; /* colour: high-pass state */
    float gr_max;    /* largest gain reduction in the last block, dB (drives the colour stage) */
    /* metering of the last block (left channel): what came in and went out */
    float m_in_pk, m_out_pk;   /* peaks */
    float m_in_e, m_out_e;     /* sums of squares */
} comp_state_t;

void  comp_reset(comp_state_t *st);
void  comp_process(comp_state_t *st, uint8_t model, const float k[4], uint8_t hiss_guard,
                   float l[COMP_BLOCK], float r[COMP_BLOCK]);

#endif /* TONEX_COMP_H */
