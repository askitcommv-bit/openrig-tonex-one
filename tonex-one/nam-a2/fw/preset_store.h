#ifndef TONEX_PRESET_STORE_H
#define TONEX_PRESET_STORE_H

#include <stddef.h>
#include <stdint.h>

#include "cab_ir.h"
#include "cold.h"
#include "dsp.h"
#include "dyneq.h"
#include "env_trig.h"
#include "fx.h"
#include "pedal_fs.h"
#include "scenes.h"

/* Disjoint QSPI v2 flash layout (never touches or erases legacy 0x00100000..0x0014FFFF).
 *   0x00200000..0x00200FFF: 4 KB header A (preset_store_v2_hdr_t, magic "OPS2", ping-pong)
 *   0x00201000..0x00201FFF: 4 KB header B (preset_store_v2_hdr_t, magic "OPS2", ping-pong)
 *   0x00202000..0x0024CFFF: 75 x 4 KB = 300 KB (150 x 2048 B preset_v2_t, 2 per sector)
 *   0x0024D000..0x0024EFFF: 2 x 4 KB = 8 KB undo journal (preset_v2_journal_t, magic "OPJ2")
 *   0x00250000..0x0038FFFF: 160 x 8 KB = 1280 KB (160 NAM captures + crc32, 2 sectors each)
 *   0x00390000..0x0042FFFF: 160 x 4 KB = 640 KB (160 Cab IRs + crc32, 1 sector each)
 *   0x00430000..0x00430FFF: 4 KB global settings sector (openrig_persist_sector_t)
 *   0x00431000..0x00434FFF: 16 KB (4 sectors) per-type memory (ptype)
 *   0x00440000..0x0045DFFF: 6 x 20 KB = 120 KB (6 x 200 ms Acoustic IR slots, 5 sectors each)
 *   0x0045E000..0x0045EFFF: 4 KB scoped 256-entry MIDI map v2 sector (openrig_persist_mm2_t, "OMM2") */
#define PRESET_V2_FLASH_BASE    0x00200000u
#define PRESET_V2_HDR_A_OFF     0x00200000u
#define PRESET_V2_HDR_B_OFF     0x00201000u
#define PRESET_V2_HDR_OFF       PRESET_V2_HDR_A_OFF
#define PRESET_V2_SLOTS_OFF     0x00202000u
#define PRESET_V2_JOURNAL_OFF   0x0024D000u
#define PRESET_V2_JOURNAL_BYTES 8192u
#define PRESET_V2_CAPS_OFF      0x00250000u
#define PRESET_V2_IRS_OFF       0x00390000u
#define PRESET_V2_SETTINGS_OFF  0x00430000u
#define PRESET_V2_PTYPE_OFF     0x00431000u
#define PRESET_V2_PTYPE_SECS    4u
#define PRESET_V2_PTYPE_BYTES   (PRESET_V2_PTYPE_SECS * PRESET_V2_SECTOR_BYTES)
#define PRESET_V2_AC200_OFF     0x00440000u
#define PRESET_V2_AC200_SECS    5u
#define PRESET_V2_AC200_STRIDE  (PRESET_V2_AC200_SECS * PRESET_V2_SECTOR_BYTES)
#define PRESET_V2_MIDIMAP_OFF   0x0045E000u /* v1.4.44 (#178): 4 KB 256-entry scoped MIDI map ("OMM2") */

#define PRESET_V2_SLOT_BYTES    2048u
#define PRESET_V2_SECTOR_BYTES  4096u
#define PRESET_V2_SLOTS_PER_SEC 2u
#define PRESET_V2_NUM_SECS      ((DSP_NUM_SLOTS + PRESET_V2_SLOTS_PER_SEC - 1u) / PRESET_V2_SLOTS_PER_SEC)
#define PRESET_V2_CAP_STRIDE    8192u
#define PRESET_V2_IR_STRIDE     4096u

#define PRESET_V2_HDR_MAGIC     0x3253504Fu /* "OPS2" */
#define PRESET_V2_REC_MAGIC     0x3252504Fu /* "OPR2" */
#define PRESET_V2_JOURNAL_MAGIC 0x324A504Fu /* "OPJ2" */
#define PRESET_V2_VERSION       2u
#define PRESET_V2_REC_VER       1u

/* Preset v2 behavior flags (0 on migrated legacy presets for exact bit-level compatibility). */
#define PRESET_V2_FLAG_LOG_MIX     0x01u
#define PRESET_V2_FLAG_UNITY_DRIVE 0x02u
#define PRESET_V2_FLAG_MTAP_LOUD   0x04u
#define PRESET_V2_FLAG_PHASE_INV   0x08u /* v1.4.37: OUTPUT block 180 deg phase invert */

/* Load result codes returned by preset_store_load_or_migrate(). */
#define PRESET_LOAD_NONE        0
#define PRESET_LOAD_V2          1
#define PRESET_LOAD_MIGRATED_V1 2

/* Legacy v1 QSPI offsets (read-only during migration; never erased). */
#define PRESET_V1_HDR_OFF       0x00100000u
#define PRESET_V1_DQS_OFF       0x00102000u
#define PRESET_V1_EQS_OFF       0x00104000u
#define PRESET_V1_POOL_OFF      0x00110000u
#define PRESET_V1_POOL_LEN      0x00034000u
#define PRESET_V1_NUM_SLOTS     16u
#define PRESET_V1_CAP_POOL_SIZE 22u
#define PRESET_V1_IR_POOL_SIZE  20u

#define PS_MASK_WORDS DSP_SLOT_MASK_WORDS

/* Bitmask helpers for 150-slot / 160-asset bitsets. always_inline keeps pure-cold objects free of .text.* leaks. */
static inline __attribute__((always_inline)) int ps_bit_get(const uint32_t bits[PS_MASK_WORDS], int idx) {
    if (idx < 0 || idx >= (int)(PS_MASK_WORDS * 32u)) return 0;
    return (int)((bits[(unsigned)idx >> 5] >> ((unsigned)idx & 31u)) & 1u);
}

static inline __attribute__((always_inline)) void ps_bit_set(uint32_t bits[PS_MASK_WORDS], int idx) {
    if (idx < 0 || idx >= (int)(PS_MASK_WORDS * 32u)) return;
    bits[(unsigned)idx >> 5] |= (1u << ((unsigned)idx & 31u));
}

static inline __attribute__((always_inline)) void ps_bit_clr(uint32_t bits[PS_MASK_WORDS], int idx) {
    if (idx < 0 || idx >= (int)(PS_MASK_WORDS * 32u)) return;
    bits[(unsigned)idx >> 5] &= ~(1u << ((unsigned)idx & 31u));
}

static inline __attribute__((always_inline)) int ps_bit_any(const uint32_t bits[PS_MASK_WORDS]) {
    uint32_t v = 0u;
    for (unsigned i = 0u; i < PS_MASK_WORDS; i++) v |= bits[i];
    return v != 0u;
}

static inline __attribute__((always_inline)) void ps_bit_zero(uint32_t bits[PS_MASK_WORDS]) {
    for (unsigned i = 0u; i < PS_MASK_WORDS; i++) bits[i] = 0u;
}

/* Ping-pong header stored at PRESET_V2_HDR_A_OFF (0x00200000) and PRESET_V2_HDR_B_OFF (0x00201000). */
typedef struct {
    uint32_t magic;                            /* PRESET_V2_HDR_MAGIC "OPS2" */
    uint16_t version;                          /* PRESET_V2_VERSION (2) */
    uint16_t num_slots;                        /* DSP_NUM_SLOTS (150) */
    uint16_t cap_pool_size;                    /* DSP_CAP_POOL_SIZE (160) */
    uint16_t ir_pool_size;                     /* CAB_IR_POOL_SIZE (160) */
    uint32_t slot_valid_bits[PS_MASK_WORDS];   /* 1 bit per preset slot 0..149 */
    uint32_t cap_valid_bits[PS_MASK_WORDS];    /* 1 bit per capture slot 0..159 */
    uint32_t ir_valid_bits[PS_MASK_WORDS];     /* 1 bit per IR slot 0..159 */
    uint32_t seq;                              /* monotonic commit sequence (odd -> HDR_B, even -> HDR_A) */
    uint32_t crc32;                            /* CRC32 of all bytes before crc32 */
} preset_store_v2_hdr_t;

#define PRESET_V2_FIELDS                                  \
    uint32_t      magic;       /* "OPR2" */               \
    uint16_t      format_ver;  /* PRESET_V2_REC_VER (1) */ \
    uint16_t      flags;       /* PRESET_V2_FLAG_* */     \
    preset_slot_t base;                                   \
    fx_tone_cfg_t fx_tone;                                \
    eq_cut_cfg_t  eq_cut;                                 \
    knob_map_t    knobs;                                  \
    eq_ext_cfg_t  eq_ext;                                 \
    mtap_cfg_t    mtap;                                   \
    tempo_cfg_t   tempo;                                  \
    dyneq_cfg_t   dyneq;                                  \
    nam_cal_cfg_t nam_cal;                                \
    eq_cut_ext_t  eq_cut_ext;                             \
    uint8_t       rev_ext;                                \
    uint8_t       pad_blk;                                \
    uint16_t      blk_eq_mask;                            \
    eq_ext_cfg_t  blk_eq[FX_ASSIGNABLE_SLOTS];            \
    uint16_t      blk_dyneq_mask;                         \
    dyneq_cfg_t   blk_dyneq[FX_ASSIGNABLE_SLOTS];         \
    uint8_t       looper_pos;                             \
    uint8_t        fx_out_vol[FX_NUM_BLOCKS];              \
    uint8_t        fx_ext_p[FX_NUM_BLOCKS][4];             \
    env_trig_cfg_t env_trig;                                \
    uint8_t        ext_ctrl_magic;                          \
    uint8_t        ext_ctrl_packed;                         \
    uint8_t        pedal_fs_magic;                          \
    pedal_fs_cfg_t pedal_fs;                                \
    uint8_t        scene_magic;                             \
    uint8_t        scene_count;                             \
    uint8_t        active_scene;                            \
    uint8_t        scene_pad;                               \
    char           scene_name0[SCENE_NAME_LEN + 1u];        \
    scene_snap_t   scenes[SCENE_EXTRA_COUNT];               \
    uint8_t        ext_fs_magic;                            \
    ext_fs_cfg_t   ext_fs

typedef struct {
    PRESET_V2_FIELDS;
} preset_v2_body_t;

/* Exact 2048-byte preset record stored in SDRAM and in QSPI v2 (2 per 4 KB sector). */
typedef struct {
    PRESET_V2_FIELDS;
    uint8_t  reserved[PRESET_V2_SLOT_BYTES - 4u - sizeof(preset_v2_body_t)];
    uint32_t crc32; /* CRC32 over all bytes before crc32 */
} preset_v2_t;

typedef struct {
    uint32_t magic;                        /* PRESET_V2_JOURNAL_MAGIC "OPJ2" */
    uint32_t target_off;                   /* exact QSPI offset of the 4 KB sector being updated */
    uint32_t seq;                          /* header seq when undo snapshot was recorded */
    uint32_t crc32;                        /* CRC32 of data[PRESET_V2_SECTOR_BYTES] */
    uint8_t  data[PRESET_V2_SECTOR_BYTES]; /* intact prior committed 4 KB sector contents */
} preset_v2_journal_t;

_Static_assert(sizeof(preset_v2_journal_t) <= PRESET_V2_JOURNAL_BYTES, "preset_v2_journal_t fits 8 KB");
_Static_assert(sizeof(preset_v2_t) == PRESET_V2_SLOT_BYTES, "preset_v2_t must be 2048 bytes");
_Static_assert(offsetof(preset_v2_t, crc32) == PRESET_V2_SLOT_BYTES - 4u, "preset_v2_t crc32 offset");
_Static_assert(sizeof(capture_pool_slot_t) + 4u <= PRESET_V2_CAP_STRIDE, "capture slot fits 8 KB");
_Static_assert(sizeof(cab_ir_pool_slot_t) + 4u <= PRESET_V2_IR_STRIDE, "IR slot fits 4 KB");
_Static_assert(PRESET_V2_SLOTS_OFF + PRESET_V2_NUM_SECS * PRESET_V2_SECTOR_BYTES <= PRESET_V2_JOURNAL_OFF,
               "v2 slots overlap journal");
_Static_assert(PRESET_V2_JOURNAL_OFF + PRESET_V2_JOURNAL_BYTES <= PRESET_V2_CAPS_OFF,
               "v2 journal overlaps captures");
_Static_assert(PRESET_V2_CAPS_OFF + DSP_CAP_POOL_SIZE * PRESET_V2_CAP_STRIDE <= PRESET_V2_IRS_OFF,
               "v2 captures overlap IRs");
_Static_assert(PRESET_V2_IRS_OFF + CAB_IR_POOL_SIZE * PRESET_V2_IR_STRIDE <= PRESET_V2_SETTINGS_OFF,
               "v2 IRs overlap settings");
_Static_assert(PRESET_V2_SETTINGS_OFF + PRESET_V2_SECTOR_BYTES <= PRESET_V2_PTYPE_OFF,
               "v2 settings overlap ptype");
_Static_assert(PRESET_V2_PTYPE_OFF + PRESET_V2_PTYPE_BYTES <= PRESET_V2_AC200_OFF,
               "v2 ptype overlaps ac200");
_Static_assert(sizeof(cab_ac200_slot_t) <= PRESET_V2_AC200_STRIDE,
               "ac200 IR slot fits 20 KB");
_Static_assert(PRESET_V2_AC200_OFF + 6u * PRESET_V2_AC200_STRIDE <= PRESET_V2_MIDIMAP_OFF,
               "v2 ac200 overlaps midimap");

/* Injectable IO backend (defaults to SDRAM + QSPI flash; overridable for host unit tests). */
typedef struct {
    void    *(*alloc)(size_t bytes);
    int      (*read)(uint32_t flash_off, uint8_t *dst, uint32_t len);
    int      (*write_sector)(uint32_t flash_off, const uint8_t *src, uint32_t len);
    uint32_t (*crc32)(const uint8_t *data, uint32_t len);
    int      (*can_write)(void);
} preset_store_ops_t;

/* Override IO backend (call before preset_store_init on host tests). */
COLD_TEXT void preset_store_set_ops(const preset_store_ops_t *ops);

/* Allocate SDRAM pools (~1.85 MB) and zero state. Safe to call repeatedly (re-zeroes in place).
 * Returns 1 on success, 0 if SDRAM allocation fails. */
COLD_TEXT int  preset_store_init(void);
COLD_TEXT int  preset_store_ready(void);

/* Direct SDRAM pool accessors (NULL if not initialized or index out of range). */
COLD_TEXT preset_v2_t         *preset_store_slot(int slot);
COLD_TEXT capture_pool_slot_t *preset_store_cap(int idx);
COLD_TEXT cab_ir_pool_slot_t  *preset_store_ir(int idx);
COLD_TEXT cab_ac200_slot_t    *preset_store_ac200(int idx);
COLD_TEXT int                  preset_store_ac200_valid(int idx);
COLD_TEXT int                  preset_store_ac200_save(int idx);

/* Base array pointers (for fast iteration / dsp.c integration). */
COLD_TEXT preset_v2_t         *preset_store_slots_base(void);
COLD_TEXT capture_pool_slot_t *preset_store_caps_base(void);
COLD_TEXT cab_ir_pool_slot_t  *preset_store_irs_base(void);

/* Dirty tracking (call after mutating a slot, capture, or IR in SDRAM). */
COLD_TEXT void preset_store_mark_slot_dirty(int slot);
COLD_TEXT void preset_store_mark_cap_dirty(int idx);
COLD_TEXT void preset_store_mark_ir_dirty(int idx);
COLD_TEXT int  preset_store_has_dirty(void);

/* Load v2 header & valid records from QSPI v2; if absent/corrupt and legacy_pool_crc != 0,
 * attempt read-only one-time migration from legacy v1 (0x00110000 pool + 0x00102000 DQS1
 * + 0x00104000 EQS1). Never writes or erases flash. */
COLD_TEXT int  preset_store_load_or_migrate(int from_flash, int legacy_ok);

/* Save a single slot (and its paired sibling in the same 4 KB sector) plus any dirty caps/IRs
 * and the updated v2 header. Respects draft_bits for sibling isolation. */
COLD_TEXT int  preset_store_save_slot(int slot, const uint32_t draft_bits[PS_MASK_WORDS]);

/* Flush all dirty preset sectors (skipping draft_bits; reading committed sibling from flash when
 * one slot in a pair is a draft), dirty captures, dirty IRs, and the v2 header. */
COLD_TEXT int  preset_store_flush_dirty(const uint32_t draft_bits[PS_MASK_WORDS]);

/* Read committed preset_v2_t directly from QSPI v2 flash (or migrated v1 baseline before first
 * v2 commit). Returns 1 if valid CRC, 0 otherwise. */
COLD_TEXT int  preset_store_read_committed_slot(int slot, preset_v2_t *out);

/* Copy-on-write safety: 1 if cap/IR pool index `idx` is referenced by any committed preset on flash
 * (or migrated v1 baseline), ignoring `exclude_slot` if >= 0. */
COLD_TEXT int  preset_store_cap_in_committed(int idx, int exclude_slot);
COLD_TEXT int  preset_store_ir_in_committed(int idx, int exclude_slot);

/* Reference counting and garbage collection across all 150 slots. */
COLD_TEXT void preset_store_cap_refcounts(uint16_t out_refs[DSP_CAP_POOL_SIZE]);
COLD_TEXT void preset_store_ir_refcounts(uint16_t out_refs[CAB_IR_POOL_SIZE]);
COLD_TEXT int  preset_store_gc(void);

/* Scoped permission override ONLY for Step 3 first-time installation finalization from RAM. */
COLD_TEXT void preset_store_set_install_finalize(int on);

/* Returns 1 if either A/B ping-pong OPS2 header sector in QSPI v2 flash is valid. */
COLD_TEXT int  preset_store_flash_valid(void);

/* Valid-slot helpers. */
COLD_TEXT int  preset_store_slot_valid(int slot);
COLD_TEXT void preset_store_valid_slot_bits(uint32_t out[PS_MASK_WORDS]);
COLD_TEXT const preset_store_v2_hdr_t *preset_store_header(void);

#endif /* TONEX_PRESET_STORE_H */
