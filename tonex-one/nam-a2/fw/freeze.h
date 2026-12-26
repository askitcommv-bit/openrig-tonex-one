/* SDRAM Audio Freeze (Gamechanger Plus / EHX Freeze style endless chord sustain): a grain cloud
 * replays the ringing part of the last strum (attack skipped, decay flattened), see freeze.c.
 *
 * Uses ~800 KB of external SDRAM (3 mono capture rings + level history, zero DTCM audio buffers).
 * Assignable to any of the 10 FX slots via FXCAT_FREEZE (12).
 *   sub_model 0 = Latch (rising edge toggles freeze ON/OFF; second press fades out)
 *   sub_model 1 = Momentary (holds while trigger is held >= 64; fades out on release)
 *   p[0] = Pad Level (0..150%, dry guitar stays at unity)
 *   p[1] = Rise / Fade-In (5..1500 ms)
 *   p[2] = Fall / Fade-Out (20..3000 ms)
 *   p[3] = Tone / Damping (warm dark pad .. full bright)
 *   motion_cc (the preset's fx_tone.frz_motion_cc): 0 = default (25 %), 1..127 = 0..100 %,
 *     from still (like a held chord) to a lush, chorus-like swirl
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

void freeze_process(float l[DSP_MAX_BLOCK_SIZE], float r[DSP_MAX_BLOCK_SIZE], const fx_run_t *b, uint8_t motion_cc);

#endif /* TONEX_FREEZE_H */
