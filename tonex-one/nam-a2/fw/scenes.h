/* Per-preset Scenes / Snapshots (up to 4 gapless scenes per preset, FW v1.4.40).
 *
 * Design:
 * - NAM 1 / NAM 2 captures and Cab 1 / Cab 2 custom IRs are shared across all scenes of a preset
 *   so switching scenes takes < 0.1 ms with zero audio dropout and preserved Delay/Reverb trails.
 * - Scene 0 (UI "Scene 1") is stored in preset_v2_t's existing base fields (100% backwards
 *   compatible with older presets where scene_magic != SCENE_MAGIC, which load as 1 scene).
 * - Scenes 1..3 (UI "Scene 2..4") live in preset_v2_t.scenes[0..2] (3 x 272 B = 816 B inside
 *   preset_v2_t's existing 904 B reserved area, leaving 72 B free and keeping preset_v2_t = 2048 B).
 * - Non-trivial helpers live in fw/scenes.c (compiled once into .text.cold); trivial 2-line
 *   clamp/flag/knob helpers are plain static inline (only called from COLD_TEXT functions).
 */
#ifndef TONEX_SCENES_H
#define TONEX_SCENES_H

#include <stddef.h>
#include <stdint.h>

#include "cab_ir.h"
#include "cold.h"
#include "fx.h"
#include "tempo.h"

#define SCENE_MAX_COUNT    4u
#define SCENE_EXTRA_COUNT  (SCENE_MAX_COUNT - 1u)
#define SCENE_MAGIC        0x5Cu
#define SCENE_NAME_LEN     11u
#define SCENE_ORDER_PACKED 7u
#define SCENE_LANE_PACKED  4u
#define SCENE_TEMPO_PACKED 7u
#define SCENE_SNAP_BYTES   272u
#define SCENE_PART_RAW     136u /* 272 / 2 */
#define SCENE_PART_WIRE    156u /* 19*8 + 4 = 156 7-bit bytes for 136 raw bytes */

/* Fixed 272-byte deterministic scene snapshot (all byte-aligned fields, zero padding). */
typedef struct {
    char          name[SCENE_NAME_LEN + 1u];        /* 12 B: NUL-terminated printable ASCII */
    fx_block_t    fx[FX_NUM_BLOCKS];                /* 84 B: enabled, model, p[0..3] */
    uint8_t       fx_out_vol[FX_NUM_BLOCKS];        /* 14 B */
    uint8_t       fx_ext_p[FX_NUM_BLOCKS][4];       /* 56 B */
    uint8_t       order_packed[SCENE_ORDER_PACKED]; /*  7 B: 14 x 4-bit chain_order */
    uint8_t       lane_packed[SCENE_LANE_PACKED];   /*  4 B: 14 x 2-bit block_lane */
    uint8_t       tempo_packed[SCENE_TEMPO_PACKED]; /*  7 B: 14 x 4-bit tempo.div */
    cab_mic_cfg_t cab_mic[2];                       /* 24 B */
    split_cfg_t   split;                            /*  9 B */
    fx_tone_cfg_t fx_tone;                          /*  8 B */
    eq_cut_cfg_t  eq_cut;                           /*  4 B */
    uint8_t       gain_cc;                          /*  1 B */
    uint8_t       bass_cc;                          /*  1 B */
    uint8_t       mid_cc;                           /*  1 B */
    uint8_t       treble_cc;                        /*  1 B */
    uint8_t       volume_cc;                        /*  1 B */
    uint8_t       rev_ext;                          /*  1 B */
    uint8_t       flags_lo;                         /*  1 B */
    uint8_t       flags_hi;                         /*  1 B */
    eq_ext_cfg_t  eq_ext;                           /* 32 B */
    uint8_t       rsv[3];                           /*  3 B -> 272 B exact */
} scene_snap_t;

_Static_assert(sizeof(scene_snap_t) == SCENE_SNAP_BYTES, "scene_snap_t must be 272 bytes");

typedef struct {
    uint8_t      count;                   /* 1..SCENE_MAX_COUNT */
    uint8_t      active;                  /* 0..count-1 */
    scene_snap_t snap[SCENE_MAX_COUNT];   /* live working copy in SDRAM */
} scene_bank_t;

static inline uint8_t scene_count_sanitize(uint8_t c) {
    return (c < 1u) ? 1u : (c > SCENE_MAX_COUNT ? SCENE_MAX_COUNT : c);
}

static inline uint8_t scene_idx_sanitize(uint8_t idx, uint8_t count) {
    uint8_t c = scene_count_sanitize(count);
    return (idx < c) ? idx : 0u;
}

static inline uint16_t scene_snap_flags(const scene_snap_t *s) {
    return (uint16_t)((uint16_t)s->flags_lo | ((uint16_t)s->flags_hi << 8));
}

static inline void scene_snap_set_flags(scene_snap_t *s, uint16_t flags) {
    s->flags_lo = (uint8_t)(flags & 0xFFu);
    s->flags_hi = (uint8_t)((flags >> 8) & 0xFFu);
}

static inline uint8_t scene_from_knob_cc(uint8_t cc, uint8_t count) {
    uint8_t c = scene_count_sanitize(count);
    if (c <= 1u) return 0u;
    uint32_t idx = ((uint32_t)(cc & 0x7Fu) * (uint32_t)c) >> 7;
    return (idx < c) ? (uint8_t)idx : (uint8_t)(c - 1u);
}

static inline uint8_t scene_from_knob_cc_hyst(uint8_t cc, uint8_t count, uint8_t cur) {
    uint8_t c = scene_count_sanitize(count);
    if (c <= 1u) return 0u;
    uint8_t v = cc & 0x7Fu;
    uint8_t raw = scene_from_knob_cc(v, c);
    if (raw == cur || cur >= c) return raw;
    if (raw > cur) {
        uint32_t thr = (((uint32_t)(cur + 1u) << 7) / (uint32_t)c) + 2u;
        if (thr > 127u) thr = 127u;
        return ((uint32_t)v >= thr) ? raw : cur;
    }
    uint32_t thr = ((uint32_t)cur << 7) / (uint32_t)c;
    return ((uint32_t)v + 2u < thr) ? raw : cur;
}

static inline float scene_to_knob_pos(uint8_t active, uint8_t count) {
    uint8_t c = scene_count_sanitize(count);
    if (c <= 1u) return 0.0f;
    uint8_t a = scene_idx_sanitize(active, c);
    return (float)a / (float)(c - 1u);
}

COLD_TEXT void     scene_name_sanitize(char dst[SCENE_NAME_LEN + 1u], const char *src, size_t max_in);
COLD_TEXT void     scene_pack_order(uint8_t out[SCENE_ORDER_PACKED], const uint8_t order[FX_NUM_BLOCKS]);
COLD_TEXT void     scene_unpack_order(uint8_t order[FX_NUM_BLOCKS], const uint8_t in[SCENE_ORDER_PACKED]);
COLD_TEXT void     scene_pack_lanes(uint8_t out[SCENE_LANE_PACKED], const uint8_t lanes[FX_NUM_BLOCKS]);
COLD_TEXT void     scene_unpack_lanes(uint8_t lanes[FX_NUM_BLOCKS], const uint8_t in[SCENE_LANE_PACKED]);
COLD_TEXT void     scene_pack_tempo(uint8_t out[SCENE_TEMPO_PACKED], const tempo_cfg_t *t);
COLD_TEXT void     scene_unpack_tempo(tempo_cfg_t *t, const uint8_t in[SCENE_TEMPO_PACKED]);
COLD_TEXT void     scene_snap_sanitize(scene_snap_t *s);
COLD_TEXT uint32_t scene_pack_7bit(const uint8_t *raw, uint32_t raw_len, uint8_t *wire);
COLD_TEXT int      scene_unpack_7bit(const uint8_t *wire, uint32_t wire_len, uint8_t *raw, uint32_t raw_len);

#endif /* TONEX_SCENES_H */
