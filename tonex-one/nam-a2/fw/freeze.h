/* SDRAM Audio Freeze (EHX Freeze / Gamechanger Plus Pedal style endless chord sustain).
 *
 * Uses 64 KB in external SDRAM (live capture ring + frozen snapshot, zero DTCM audio buffers).
 * Assignable to any of the 10 FX slots via FXCAT_FREEZE (12).
 *   sub_model 0 = Latch (rising edge toggles freeze ON/OFF; second press fades out)
 *   sub_model 1 = Momentary (holds while trigger is held >= 64; fades out on release)
 *   p[0] = Pad Level (0..150%, dry guitar stays at unity)
 *   p[1] = Rise / Fade-In (5..1500 ms)
 *   p[2] = Fall / Fade-Out (20..3000 ms)
 *   p[3] = Tone / Damping (warm dark pad .. full bright)
 */
#ifndef TONEX_FREEZE_H
#define TONEX_FREEZE_H

#include <stdint.h>
#include "fx.h"

void freeze_init(void);
void freeze_reset(void);

/* Trigger from MIDI CC 33, onboard MIDI Map (MM_ACT_FREEZE_TRIGGER), or editor UI button.
 * mode_hint: -1 = use active Freeze block's mode (default Latch), 0 = Latch, 1 = Momentary. */
void freeze_set_trigger(int pressed);

/* 1 while currently sustaining/holding a frozen chord (for MIDI controller LED feedback). */
int  freeze_is_active(void);

/* 1 while the trigger is held (the Feedbacker's Hold uses the same trigger). */
int  freeze_trigger_held(void);

void freeze_process(float l[48], float r[48], const fx_block_t *b);

#endif /* TONEX_FREEZE_H */
