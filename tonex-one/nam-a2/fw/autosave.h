#ifndef TONEX_AUTOSAVE_H
#define TONEX_AUTOSAVE_H

#include <stdint.h>

/* Auto-save of edits made on the pedal (Firmware v1.3.6).
 *
 * With auto-save on, an edit of the active preset made on the pedal (its knobs, or a MIDI controller
 * plugged into it) is written to flash once the edit has settled (3 s without another one) and the
 * guitar has been quiet for 1.5 s: a flash write stops audio for ~0.1 s, so it never happens mid-note.
 * The output fades out over 8 ms before the write and back in after it.
 *
 * Switching presets before that keeps the edit: it is copied into the outgoing preset's slot (RAM,
 * instant) and written with the next save. While the OpenRig app is connected (it pings every
 * 1.5 s), the app owns saving: pedal edits are not tracked, and edits still waiting are written at
 * once so the app sees the pedal as it is.
 *
 * Presets auto-saved since OpenRig last took them in are listed in a mask kept in flash, so the app
 * can read them back when it next connects.
 *
 * This module only decides; main.c owns the flash writes, the persisted header and the LEDs. */

/* At boot. `writable` = 1 only for firmware started from flash (a RAM test never writes). */
void     autosave_init(int writable, int enabled, uint16_t saved_mask);

int      autosave_enabled(void);
void     autosave_set_enabled(int enabled);

/* Presets auto-saved since OpenRig last took them in (bit n = slot n). */
uint16_t autosave_saved_mask(void);
void     autosave_clear_saved(uint16_t mask);

/* The active preset `slot` was edited on the pedal (knob, or a controller plugged into it). */
void     autosave_note_edit(uint8_t slot);
/* Call right before the active preset changes away from `from_slot`. */
void     autosave_before_switch(uint8_t from_slot);

/* The active preset `slot` was saved on the pedal by a controller's Save button: OpenRig takes it in
 * at its next connection, like an auto-save. */
void     autosave_note_saved_on_pedal(uint8_t slot);

/* The OpenRig app pinged the pedal. */
void     autosave_host_ping(void);
int      autosave_host_present(void);

/* 100 Hz, with the DSP's decaying input / output peaks (0..1). Returns 1 when the caller must write
 * the presets to flash now (the output has faded to silence): autosave_commit_begin(), the write,
 * then autosave_commit_end(). */
int      autosave_tick(float in_peak, float out_peak);

/* Puts the live edits into their slot and returns the slots this write saves (already counted in
 * autosave_saved_mask(), so the header written with them carries it). */
uint16_t autosave_commit_begin(void);
/* After the write: fades the output back in; on failure the edits stay pending and are retried. */
void     autosave_commit_end(int ok);

#endif /* TONEX_AUTOSAVE_H */
