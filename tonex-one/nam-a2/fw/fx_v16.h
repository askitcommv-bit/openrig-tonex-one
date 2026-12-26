/* fx_v16.h - Milestone 3 Extended FX DSP Engines (v1.6.0 / FW v1.4.0)
 *
 * All executable code lives in SDRAM (.coldtext, L1 I-cacheable), all constant
 * tables live in .coldrodata, and all mutable state & delay buffers live in
 * external SDRAM via sdram_alloc(). Zero OCRAM, zero ITCM, and only 4 bytes
 * of DTCM (.bss pointer) growth.
 */
#ifndef TONEX_FX_V16_H
#define TONEX_FX_V16_H

#include <stddef.h>
#include <stdint.h>
#include "cold.h"
#include "fx.h"

#define FX_V16_INSTANCES 2

/* Non-zero in DTCM whenever any v16 pooled instance is live or clearing in SDRAM; lets
 * fx_begin_block() skip calling SDRAM code on presets without pooled v16 effects. */
extern uint8_t g_fx_v16_needs_tick;

COLD_TEXT int    fx_v16_init(void);
COLD_TEXT size_t fx_v16_sdram_bytes(void);
COLD_TEXT void   fx_v16_begin_block(void);
COLD_TEXT void   fx_v16_reset_all(void);
COLD_TEXT int    fx_v16_clear_dirty_step(uint32_t *region, uint32_t *off, uint32_t max_bytes);
COLD_TEXT void   fx_v16_reset_slot(int sidx);
COLD_TEXT void   fx_v16_reset_stereo_slot(int sidx, uint8_t sub);
COLD_TEXT void   fx_v16_reset_doubler_slot(int sidx);
COLD_TEXT void   fx_v16_set_ext_p(int sidx, const uint8_t p[4]);
COLD_TEXT void   fx_v16_set_preset_flags(uint16_t flags);

/* Lightweight per-slot FX (all 10 assignable slots supported) */
COLD_TEXT void fx_v16_process_slicer(int sidx, float l[DSP_MAX_BLOCK_SIZE], float r[DSP_MAX_BLOCK_SIZE], const fx_run_t *b);
COLD_TEXT void fx_v16_process_bitcrusher(int sidx, float l[DSP_MAX_BLOCK_SIZE], float r[DSP_MAX_BLOCK_SIZE], const fx_run_t *b);
COLD_TEXT void fx_v16_process_tape(int sidx, float l[DSP_MAX_BLOCK_SIZE], float r[DSP_MAX_BLOCK_SIZE], const fx_run_t *b);
COLD_TEXT void fx_v16_process_sag(int sidx, float l[DSP_MAX_BLOCK_SIZE], float r[DSP_MAX_BLOCK_SIZE], const fx_run_t *b);
COLD_TEXT void fx_v16_process_auto_swell(int sidx, float l[DSP_MAX_BLOCK_SIZE], float r[DSP_MAX_BLOCK_SIZE], const fx_run_t *b);
COLD_TEXT void fx_v16_process_modern_stereo(int sidx, float l[DSP_MAX_BLOCK_SIZE], float r[DSP_MAX_BLOCK_SIZE], const fx_run_t *b);
COLD_TEXT void fx_v16_process_classic_stereo(int sidx, float l[DSP_MAX_BLOCK_SIZE], float r[DSP_MAX_BLOCK_SIZE], const fx_run_t *b);
COLD_TEXT void fx_v16_process_stereo_expander(int sidx, float l[DSP_MAX_BLOCK_SIZE], float r[DSP_MAX_BLOCK_SIZE], const fx_run_t *b);
COLD_TEXT void fx_v16_process_doubler(int sidx, float l[DSP_MAX_BLOCK_SIZE], float r[DSP_MAX_BLOCK_SIZE], const float *sc, const fx_run_t *b);

/* Buffer-backed FX (up to FX_V16_INSTANCES = 2 concurrent stereo instances each) */
COLD_TEXT void fx_v16_process_grabber(int sidx, float l[DSP_MAX_BLOCK_SIZE], float r[DSP_MAX_BLOCK_SIZE], const fx_run_t *b, int trig_held);
COLD_TEXT void fx_v16_process_aw_galactic(int sidx, float l[DSP_MAX_BLOCK_SIZE], float r[DSP_MAX_BLOCK_SIZE], const fx_run_t *b);
COLD_TEXT void fx_v16_process_aw_cybercity(int sidx, float l[DSP_MAX_BLOCK_SIZE], float r[DSP_MAX_BLOCK_SIZE], const fx_run_t *b);
COLD_TEXT void fx_v16_process_lofi_delay(int sidx, float l[DSP_MAX_BLOCK_SIZE], float r[DSP_MAX_BLOCK_SIZE], const fx_run_t *b);
COLD_TEXT void fx_v16_process_lofi_reverb(int sidx, float l[DSP_MAX_BLOCK_SIZE], float r[DSP_MAX_BLOCK_SIZE], const fx_run_t *b);
COLD_TEXT void fx_v16_process_resonator(int sidx, float l[DSP_MAX_BLOCK_SIZE], float r[DSP_MAX_BLOCK_SIZE], const fx_run_t *b);
COLD_TEXT void fx_v16_process_fb_looper(int sidx, float l[DSP_MAX_BLOCK_SIZE], float r[DSP_MAX_BLOCK_SIZE], const fx_run_t *b);

#endif /* TONEX_FX_V16_H */
