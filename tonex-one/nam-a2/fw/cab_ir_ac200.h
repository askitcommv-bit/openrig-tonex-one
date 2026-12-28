#ifndef TONEX_CAB_IR_AC200_H
#define TONEX_CAB_IR_AC200_H

#include <stdint.h>
#include "cold.h"

/* 200.0 ms (9,600-sample @ 48 kHz) Acoustic Impulse Response tail engine & 6-slot bank.
 *
 * Architecture:
 *   - Samples 0..1919 (40.0 ms) run zero-latency in cab_ir.c's existing DTCM Unit 0 pool
 *     (40 x 48 in High Headroom mode, or 96 + 38 x 48 in Low Latency NUPC mode; Cab 2 off).
 *   - Samples 1920..9599 (160.0 ms) run here as 8 uniform 960-sample (20.0 ms) tail partitions
 *     using 2048-point real FFTs stored entirely in external SDRAM (~175 KB) and sliced into
 *     40 tiny half-steps (1 per 24 samples) so CPU stays smooth (~2%) in both 48-sample and
 *     12-sample modes with zero audio spikes and 0 B of ITCM/OCRAM overhead. */

#define CAB_AC200_SAMPLES      9600u /* 200.0 ms @ 48 kHz */
#define CAB_AC200_HEAD_SAMPLES 1920u /* 40.0 ms handled in DTCM cab_ir.c */
#define CAB_AC200_TAIL_B       960u  /* 20.0 ms per tail partition (20x48 = 80x12) */
#define CAB_AC200_TAIL_PARTS   8u    /* 8 x 960 = 7680; 1920 + 7680 = 9600 */
#define CAB_AC200_SLOTS        6u    /* 6 persistent hardware Acoustic IR slots */
#define CAB_AC200_MAGIC        0x41433230u /* "AC20" */

/* Sentinel range inside preset_slot_t.cab1_ir_idx (disjoint from 0..159 IR pool and 0xFF none). */
#define CAB_IR_AC200_BASE      0xE0u

static inline int cab_ir_idx_is_ac200(uint8_t idx) {
    return idx >= CAB_IR_AC200_BASE && idx < (uint8_t)(CAB_IR_AC200_BASE + CAB_AC200_SLOTS);
}

static inline uint8_t cab_ir_idx_to_ac200_slot(uint8_t idx) {
    return (uint8_t)(idx - CAB_IR_AC200_BASE);
}

static inline uint8_t cab_ir_ac200_slot_to_idx(uint8_t ac_slot) {
    return (uint8_t)(CAB_IR_AC200_BASE + ac_slot);
}

/* Persistent 200 ms Acoustic IR slot (19,236 B <= 20,480 B = 5 x 4 KB QSPI sectors). */
typedef struct {
    uint32_t valid;                    /* CAB_AC200_MAGIC when valid */
    float    scale;                    /* float_ir[n] = (float)pcm[n] * scale */
    char     name[24];                 /* NUL-terminated slot display name */
    int16_t  pcm[CAB_AC200_SAMPLES];   /* 9,600 x int16 = 19,200 bytes */
    uint32_t crc32;                    /* CRC32 over all bytes before crc32 */
} cab_ac200_slot_t;

/* Fast inline flag check (safe from .itcm without calling SDRAM). */
extern uint8_t g_cab_ac200_active;
static inline int cab_ir_ac200_active(void) { return g_cab_ac200_active != 0u; }

/* Cold SDRAM tail engine entry points (guard with cold_code_ready() on ARM). */
COLD_TEXT void cab_ir_ac200_disable(void);
COLD_TEXT void cab_ir_ac200_reset(void);
COLD_TEXT int  cab_ir_ac200_begin_build(void);
COLD_TEXT int  cab_ir_ac200_build_part(uint32_t part_idx, const int16_t pcm[CAB_AC200_SAMPLES], float scale);
COLD_TEXT void cab_ir_ac200_finish_build(void);
COLD_TEXT int  cab_ir_ac200_load_all(const int16_t pcm[CAB_AC200_SAMPLES], float scale);
COLD_TEXT void cab_ir_ac200_step(const float *in_l, const float *in_r, float *tail_out, uint32_t blk);

#endif /* TONEX_CAB_IR_AC200_H */
