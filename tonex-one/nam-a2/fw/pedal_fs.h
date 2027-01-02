/* Full-size TONEX Pedal (ik129) per-preset Stomp Mode footswitch assignments (FW v1.4.39).
 *
 * When stomp_mode == 1 ("Stomp Mode") on the full-size TONEX Pedal, the 3 physical footswitches
 * (FS A, FS B, FS C) act as freely assignable stompboxes per preset, while presets are recalled
 * via MIDI PC/CC or the PRESET encoder.
 *
 * Each switch has (act, arg):
 *   act = PEDAL_FS_* (0..PEDAL_FS_ACT_MAX)
 *   arg = block index (0..FX_NUM_BLOCKS-1) when act == PEDAL_FS_TOGGLE_BLOCK,
 *         scene index (0..3) when act == PEDAL_FS_SCENE, else 0.
 *
 * Unset / older presets (pedal_fs_magic != PEDAL_FS_MAGIC) default to:
 *   FS A = Toggle Drive (FX_DRIVE)
 *   FS B = Toggle Delay (FX_DELAY)
 *   FS C = Toggle Reverb (FX_REVERB)
 */
#ifndef TONEX_PEDAL_FS_H
#define TONEX_PEDAL_FS_H

#include <stdint.h>
#include "fx.h"

#define PEDAL_FS_COUNT    3u
#define PEDAL_FS_MAGIC    0x5Fu
#define PEDAL_FS_WIRE_LEN (PEDAL_FS_COUNT * 2u) /* 6 bytes: actA argA actB argB actC argC */
#define EXT_FS_COUNT      2u                    /* Ext FS 1 (Tip), Ext FS 2 (Ring) on EXT CONTROL */
#define EXT_FS_MAGIC      0x5Eu
#define EXT_FS_WIRE_LEN   (EXT_FS_COUNT * 2u)   /* 4 bytes: actE1 argE1 actE2 argE2 */
#define PEDAL_FS_WIRE_V2  (PEDAL_FS_WIRE_LEN + EXT_FS_WIRE_LEN) /* 10 bytes total */

enum {
    PEDAL_FS_NONE         = 0u,
    PEDAL_FS_TOGGLE_BLOCK = 1u, /* arg = 0..FX_NUM_BLOCKS-1 */
    PEDAL_FS_BYPASS       = 2u,
    PEDAL_FS_TUNER        = 3u,
    PEDAL_FS_TRAILS       = 4u,
    PEDAL_FS_TAP_TEMPO    = 5u,
    PEDAL_FS_FREEZE       = 6u, /* press -> freeze_set_trigger(1), release -> 0 */
    PEDAL_FS_SPLIT        = 7u,
    PEDAL_FS_KILL_DRY     = 8u,
    PEDAL_FS_OUT_PHASE    = 9u,
    PEDAL_FS_PREV_PRESET  = 10u,
    PEDAL_FS_NEXT_PRESET  = 11u,
    PEDAL_FS_SAVE         = 12u,
    PEDAL_FS_SCENE        = 13u, /* arg = 0..3 (Scene 1..4) */
    PEDAL_FS_NEXT_SCENE        = 14u,
    PEDAL_FS_PREV_SCENE        = 15u,
    PEDAL_FS_TOGGLE_STOMP_MODE = 16u,
    PEDAL_FS_ACT_MAX           = 16u
};

typedef struct {
    uint8_t act[PEDAL_FS_COUNT];
    uint8_t arg[PEDAL_FS_COUNT];
} pedal_fs_cfg_t;

typedef struct {
    uint8_t act[EXT_FS_COUNT];
    uint8_t arg[EXT_FS_COUNT];
} ext_fs_cfg_t;

static inline void ext_fs_default(ext_fs_cfg_t *c) {
    if (!c) return;
    for (uint8_t i = 0u; i < EXT_FS_COUNT; i++) {
        c->act[i] = PEDAL_FS_NONE;
        c->arg[i] = 0u;
    }
}

static inline void pedal_fs_default(pedal_fs_cfg_t *c) {
    if (!c) return;
    c->act[0] = PEDAL_FS_TOGGLE_BLOCK; c->arg[0] = FX_DRIVE;
    c->act[1] = PEDAL_FS_TOGGLE_BLOCK; c->arg[1] = FX_DELAY;
    c->act[2] = PEDAL_FS_TOGGLE_BLOCK; c->arg[2] = FX_REVERB;
}

static inline void pedal_fs_sanitize_one(uint8_t *act, uint8_t *arg) {
    uint8_t a = *act & 0x7Fu;
    uint8_t g = *arg & 0x7Fu;
    if (a > PEDAL_FS_ACT_MAX) {
        *act = PEDAL_FS_NONE;
        *arg = 0u;
        return;
    }
    if (a == PEDAL_FS_TOGGLE_BLOCK) {
        if (g >= FX_NUM_BLOCKS) {
            *act = PEDAL_FS_NONE;
            *arg = 0u;
            return;
        }
        *act = a;
        *arg = g;
    } else if (a == PEDAL_FS_SCENE) {
        if (g >= 4u) {
            *act = PEDAL_FS_NONE;
            *arg = 0u;
            return;
        }
        *act = a;
        *arg = g;
    } else {
        *act = a;
        *arg = 0u;
    }
}

static inline void pedal_fs_sanitize(pedal_fs_cfg_t *dst, const pedal_fs_cfg_t *src) {
    if (!dst) return;
    if (!src) { pedal_fs_default(dst); return; }
    for (uint8_t i = 0u; i < PEDAL_FS_COUNT; i++) {
        uint8_t a = src->act[i];
        uint8_t g = src->arg[i];
        pedal_fs_sanitize_one(&a, &g);
        dst->act[i] = a;
        dst->arg[i] = g;
    }
}

static inline int pedal_fs_equal(const pedal_fs_cfg_t *a, const pedal_fs_cfg_t *b) {
    for (uint8_t i = 0u; i < PEDAL_FS_COUNT; i++) {
        if (a->act[i] != b->act[i] || a->arg[i] != b->arg[i]) return 0;
    }
    return 1;
}

static inline void pedal_fs_to_wire(const pedal_fs_cfg_t *c, uint8_t out[PEDAL_FS_WIRE_LEN]) {
    pedal_fs_cfg_t s;
    pedal_fs_sanitize(&s, c);
    for (uint8_t i = 0u; i < PEDAL_FS_COUNT; i++) {
        out[i * 2u]      = s.act[i] & 0x7Fu;
        out[i * 2u + 1u] = s.arg[i] & 0x7Fu;
    }
}

static inline void pedal_fs_from_wire(pedal_fs_cfg_t *c, const uint8_t in[PEDAL_FS_WIRE_LEN]) {
    pedal_fs_cfg_t raw;
    for (uint8_t i = 0u; i < PEDAL_FS_COUNT; i++) {
        raw.act[i] = in[i * 2u];
        raw.arg[i] = in[i * 2u + 1u];
    }
    pedal_fs_sanitize(c, &raw);
}

static inline void ext_fs_sanitize(ext_fs_cfg_t *dst, const ext_fs_cfg_t *src) {
    if (!dst) return;
    if (!src) { ext_fs_default(dst); return; }
    for (uint8_t i = 0u; i < EXT_FS_COUNT; i++) {
        uint8_t a = src->act[i];
        uint8_t g = src->arg[i];
        pedal_fs_sanitize_one(&a, &g);
        dst->act[i] = a;
        dst->arg[i] = g;
    }
}

static inline int ext_fs_equal(const ext_fs_cfg_t *a, const ext_fs_cfg_t *b) {
    for (uint8_t i = 0u; i < EXT_FS_COUNT; i++) {
        if (a->act[i] != b->act[i] || a->arg[i] != b->arg[i]) return 0;
    }
    return 1;
}

static inline void ext_fs_to_wire(const ext_fs_cfg_t *c, uint8_t out[EXT_FS_WIRE_LEN]) {
    ext_fs_cfg_t s;
    ext_fs_sanitize(&s, c);
    for (uint8_t i = 0u; i < EXT_FS_COUNT; i++) {
        out[i * 2u]      = s.act[i] & 0x7Fu;
        out[i * 2u + 1u] = s.arg[i] & 0x7Fu;
    }
}

static inline void ext_fs_from_wire(ext_fs_cfg_t *c, const uint8_t in[EXT_FS_WIRE_LEN]) {
    ext_fs_cfg_t raw;
    for (uint8_t i = 0u; i < EXT_FS_COUNT; i++) {
        raw.act[i] = in[i * 2u];
        raw.arg[i] = in[i * 2u + 1u];
    }
    ext_fs_sanitize(c, &raw);
}

/* Cycle TONEX Pedal footswitch mode via MODEL encoder hold:
 *   0 (Preset) -> 1 (Stomp) -> 3 (Looper) -> 0 (Preset).
 * Any ToneX One-only mode (2 or 4) returns to 0 (Preset). */
static inline uint8_t pedal_fs_ik129_next_mode(uint8_t cur_mode) {
    if (cur_mode == 0u) return 1u;
    if (cur_mode == 1u) return 3u;
    return 0u;
}

/* Toggle Preset (0) <-> Stomp (1), exiting Looper (3 -> 0) cleanly. */
static inline uint8_t pedal_fs_ik129_toggle_stomp(uint8_t cur_mode) {
    return (cur_mode == 0u) ? 1u : 0u;
}

#endif /* TONEX_PEDAL_FS_H */
