/* Ring modulator (FXCAT_EXT / FXEXT_RINGMOD): sine carrier, fixed frequency.
 * p0 = carrier 20 Hz .. 5 kHz (log), p1 = mix, p2 = level -12..+12 dB (64 = 0 dB), p3 = reserved. */
#ifndef TONEX_FX_RINGMOD_H
#define TONEX_FX_RINGMOD_H

#include "cold.h"
#include "fx.h"

COLD_TEXT void ringmod_reset_slot(int sidx);
COLD_TEXT void ringmod_process(int sidx, float l[DSP_BLOCK_SIZE], float r[DSP_BLOCK_SIZE], const fx_block_t* b, const uint8_t ext[4]);

#endif
