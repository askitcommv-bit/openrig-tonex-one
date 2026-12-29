#ifndef TONEX_EQ_STORE_H
#define TONEX_EQ_STORE_H

/* Multiband EQ settings per block (fw v1.3.77, #92).
 *
 * Every assignable block has its own Multiband EQ settings (eq_ext_cfg_t), in the live preset and
 * in each of the 16 saved ones. They stay with the block when the chain is reordered and when the
 * block plays another type for a while. Until v1.3.76 a preset had one setting that every
 * Multiband EQ block shared (EQ_SLOTS / g_dsp.eq_ext, "the preset's setting"). That one stays, so
 * presets and firmware from before still work both ways:
 *
 *  - a block with no setting of its own plays the preset's setting (presets saved before v1.3.77);
 *  - saving a preset makes the preset's setting the one of its first Multiband EQ block in chain
 *    order (what older firmware plays for all of them), and keeps a block's own setting only when
 *    it differs from that;
 *  - an editor that sends a setting without a block (before v1.3.77) sets it for every block.
 *
 * Storage: SDRAM, for the live preset and the 16 slots. Saved slots go to two flash sectors of
 * their own (EQS_FLASH_OFF), written with the presets, as records { slot << 4 | block, 32 wire
 * bytes }. The preset pool's format is unchanged. Without SDRAM there is no store: every block
 * plays the preset's setting, as before v1.3.77. */

#include <stdint.h>

#include "cold.h"
#include "fx.h"

#define EQS_FLASH_OFF     0x104000u /* two 4 KB sectors after dyneq_store (0x102000..0x103FFF) */
#define EQS_FLASH_SECTORS 2u
#define EQS_BLOCKS        FX_ASSIGNABLE_SLOTS /* fx_slot_index order */
#define EQ_WIRE_LEN       32u /* 10 x {freq_cc, gain_cc, q_cc} + level_cc + flags, 7-bit */

COLD_TEXT void eq_to_wire(const eq_ext_cfg_t *c, uint8_t w[EQ_WIRE_LEN]);
COLD_TEXT void eq_from_wire(eq_ext_cfg_t *c, const uint8_t w[EQ_WIRE_LEN]);

COLD_TEXT void eqs_init(void);                    /* dsp_init: no block has its own setting */
COLD_TEXT int  eqs_ready(void);                   /* 1 when SDRAM holds the store */
COLD_TEXT void eqs_load_flash(int from_flash);    /* boot: the saved slots' settings */
COLD_TEXT int  eqs_save_flash(uint16_t draft_mask); /* with a preset save: 1 ok/unchanged, 0 failed */

/* The live preset. `legacy` = the preset's setting (g_dsp.eq_ext). */
COLD_TEXT void eqs_slot_load(int slot, const eq_ext_cfg_t *legacy);   /* live := the slot's */
COLD_TEXT void eqs_live_apply(void);                                  /* the engine plays live */
COLD_TEXT void eqs_live_stage(int sidx, const eq_ext_cfg_t *c);       /* one block, live buffer only */
COLD_TEXT void eqs_live_set(int sidx, const eq_ext_cfg_t *c);         /* one block, live */
COLD_TEXT void eqs_live_set_all(const eq_ext_cfg_t *c);               /* every block, live */
COLD_TEXT void eqs_live_get(int sidx, const eq_ext_cfg_t *legacy, eq_ext_cfg_t *out);

/* The saved slots. `legacy` = that slot's preset setting (EQ_SLOTS[slot]). */
COLD_TEXT void eqs_slot_save(int slot, const eq_ext_cfg_t *legacy);   /* slot := live */
COLD_TEXT void eqs_slot_clear(int slot);
COLD_TEXT void eqs_slot_copy(int src, int dst);
COLD_TEXT void eqs_slot_get(int slot, int sidx, const eq_ext_cfg_t *legacy, eq_ext_cfg_t *out);
COLD_TEXT void eqs_slot_set(int slot, int sidx, const eq_ext_cfg_t *c);
COLD_TEXT void eqs_slot_set_all(int slot);                            /* every block follows `legacy` again */
/* 1 when a block of the live preset plays something else than slot `slot` saved. */
COLD_TEXT int  eqs_live_differs(int slot, const eq_ext_cfg_t *slot_legacy);

#endif /* TONEX_EQ_STORE_H */
