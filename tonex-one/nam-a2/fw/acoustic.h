#ifndef TONEX_ACOUSTIC_H
#define TONEX_ACOUSTIC_H

#include "fx.h"

/* Body-resonance model. One runtime state per assignable slot. Not saved. */
void acoustic_reset_slot(int slot_idx);
void acoustic_set_ext_p(int slot_idx, uint8_t depth_cc, uint8_t attack_cc);
void acoustic_process(int slot_idx, float l[DSP_MAX_BLOCK_SIZE], float r[DSP_MAX_BLOCK_SIZE], const fx_run_t *b);

#endif /* TONEX_ACOUSTIC_H */
