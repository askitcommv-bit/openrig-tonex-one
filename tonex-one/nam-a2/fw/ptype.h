#ifndef TONEX_PTYPE_H
#define TONEX_PTYPE_H

/* Per-type settings (fw v1.3.55).
 *
 * The pedal owns switching a block's type: the app's pickers, its computer keys and the pedal's
 * MIDI map (action 25) all call pt_switch_type(), so they all give the same result.
 *
 * Each preset remembers, for every block, the settings of each type that block has played: its
 * four knobs, its tempo division and the settings besides its knobs that the type owns (wet cuts,
 * Kill Dry, Gate sidechain, EQ cuts and bands, the cab's mic setup; type_table.h says which).
 * Switching a block to a type it played before in this preset brings those settings back; a type
 * it never played starts from that type's own defaults (type_table.h, generated from the app's
 * effect catalogue). The type a block plays now lives in the preset itself, as before: the memory
 * only holds the types it isn't playing.
 *
 * Storage: records { slot, block, key, len, payload } in SDRAM, newest last, for the 16 slots and
 * the live preset (PT_SLOT_LIVE, the active slot's working copy). Saved slots go to their own
 * flash sector (PT_FLASH_OFF), written with the presets; the preset pool's format is unchanged.
 * A full store forgets the oldest memory first. Without SDRAM nothing is remembered and every
 * switch starts from the type's defaults. */

#include <stdint.h>

#include "cold.h"

#define PT_SLOT_LIVE    0x10u      /* record tag of the live preset */
#define PT_WIRE_LIVE    0x7Fu      /* SysEx: the live preset instead of a slot */
#define PT_FLASH_OFF    0x101000u  /* one 4 KB sector between the persist header and the pool */
#define PT_SECTOR_BYTES 4096u
#define PT_RAM_BYTES    8192u      /* the saved slots (at most one sector) plus the live copy */
#define PT_PAYLOAD_MAX  57u        /* mask + 4 knobs + division + every section */

/* Payload: <mask> <p0> <p1> <p2> <p3> <div> then the sections the mask lists, in this order. */
#define PT_SEC_WET     0x01u /* <lo> <hi>   Delay or Reverb wet cuts (fx_tone) */
#define PT_SEC_KILL    0x02u /* <0|1>       Delay Kill Dry */
#define PT_SEC_GATE_SC 0x04u /* <0|1>       Gate clean-input sidechain */
#define PT_SEC_EQ_CUTS 0x08u /* <lo> <hi> <slopes: lo | hi << 2> */
#define PT_SEC_EQ_BAND 0x10u /* <32 eq_ext wire bytes> */
#define PT_SEC_CAB_MIC 0x20u /* <12 cab_mic bytes> */

/* pt_switch_type flags */
#define PT_SW_CATEGORY 0x01u /* `model` names an effect category: this block's last type of it, else `model` */

/* pt_switch_type results (also the status byte of SysEx 0x1C TYPE_RESULT) */
enum {
    PT_OK      = 0, /* switched */
    PT_SAME    = 1, /* already that type (a mode bit such as Feedbacker Hold may have changed) */
    PT_LIMIT   = 2, /* the preset already holds 2 of that effect (Delay / Reverb / Pitch / Mod 1) */
    PT_ROTARY  = 3, /* the preset already holds 2 Rotary Speakers */
    PT_BAD     = 4  /* no such block or type */
};

COLD_TEXT void pt_init(void);                     /* dsp_init: no memory (factory) */
COLD_TEXT int  pt_ready(void);                    /* 1 when SDRAM holds the store */
COLD_TEXT void pt_load_flash(int from_flash);     /* boot: the saved slots' memory from PT_FLASH_OFF */
COLD_TEXT int  pt_save_flash(uint16_t draft_mask);/* with a preset save: 1 ok/unchanged, 0 failed */
COLD_TEXT void pt_slot_load(int slot);            /* dsp_select_slot: live := slot */
COLD_TEXT void pt_slot_save(int slot);            /* dsp_save_params_to_slot: slot := live */
COLD_TEXT void pt_slot_clear(int slot);           /* dsp_clear_slot */
COLD_TEXT void pt_slot_copy(int src, int dst);    /* dsp_clone_slot */

/* Switches `block` to type `model` (see PT_SW_*); *model_out = the model byte it plays now. */
COLD_TEXT int  pt_switch_type(uint8_t block, uint8_t model, uint8_t flags, uint8_t *model_out);

/* 1 when `block` plays type `model` now (a MIDI-map LED), 0 when not, -1 for no such block. */
COLD_TEXT int  pt_plays_type(uint8_t block, uint8_t model);

/* SysEx: records of `tag` (a slot or PT_SLOT_LIVE) as <block> <key> <len> <payload>..., starting
 * at the record numbered *cursor; writes at most `max` bytes, advances *cursor, returns the
 * bytes written. *cursor == pt_count(tag) once all are out. */
COLD_TEXT int  pt_count(uint8_t tag);
COLD_TEXT int  pt_wire_get(uint8_t tag, int *cursor, uint8_t *out, int max);
/* Replaces (first part) or extends the records of `tag` with wire records; returns 1 when every
 * record was well formed (bad ones are skipped). */
COLD_TEXT int  pt_wire_put(uint8_t tag, int first, const uint8_t *in, int len);

#endif
