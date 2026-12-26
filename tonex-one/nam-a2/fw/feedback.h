/* Feedbacker (FXCAT_FEEDBACK, v1.3.46): controlled amp feedback that blooms out of a held note,
 * the way a guitar held up to a loud amp starts to howl, at any volume.
 *
 * The pitch comes from the tuner's YIN (tuner_track keeps it running while a Feedbacker plays,
 * on the clean guitar input, without muting anything). A phase-continuous oscillator sings at the
 * chosen harmonic of the note and swells in after Onset; it keeps the note going while the string
 * still rings and lets go when you mute or change notes.
 *
 *   sub_model bits 0..1 = harmonic: 0 fundamental, 1 octave, 2 octave + fifth, 3 two octaves
 *   sub_model bit 2     = Hold: feedback only while the Freeze trigger is held (CC 33, MIDI Map
 *                         Freeze trigger, app button); it follows the notes you play while held.
 *                         In Auto (bit 2 clear) holding the trigger also forces the feedback in.
 *   p[0] = Level        0 .. 1.6 x the note's level
 *   p[1] = Onset        100 ms .. 3.2 s from a steady note to the bloom (Hold: from the press)
 *   p[2] = Sensitivity  how far the string may fade before the feedback lets go: -12 .. -60 dB
 *   p[3] = Drift        0 = steady; up to slow vibrato, wander and a breathing, grittier tone
 */
#ifndef TONEX_FEEDBACK_H
#define TONEX_FEEDBACK_H

#include "fx.h"
#include "cold.h"

#define FEEDBACK_SUB_HOLD 0x04u

void feedback_reset_slot(int slot_idx);
/* on = 0: the block is bypassed; call it while feedback_ringing() so it fades out, no click. */
COLD_TEXT void feedback_process(int slot_idx, float l[DSP_MAX_BLOCK_SIZE], float r[DSP_MAX_BLOCK_SIZE], const fx_run_t *b, int on);
int  feedback_ringing(int slot_idx);

#endif /* TONEX_FEEDBACK_H */
