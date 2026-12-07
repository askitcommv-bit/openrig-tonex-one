#ifndef TONEX_ACOUSTIC_H
#define TONEX_ACOUSTIC_H

#include "fx.h"

/* Body-resonance model. One runtime state per assignable slot. Not saved. */
void acoustic_reset_slot(int slot_idx);
void acoustic_process(int slot_idx, float l[48], float r[48], const fx_block_t *b);

#endif /* TONEX_ACOUSTIC_H */
