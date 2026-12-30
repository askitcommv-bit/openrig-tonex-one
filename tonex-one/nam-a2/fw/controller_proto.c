/* Public SysEx Controller Protocol v1: gate, sessions and message bytes (see controller_proto.h).
 * Everything runs from SDRAM (COLD_TEXT / COLD_RODATA): nothing here may land in OCRAM, so no
 * plain static helpers, string literals or const tables without COLD_RODATA. */
#include "controller_proto.h"
#include "ext_cfg.h"

/* The minimum payload of every command handle_sysex knows, + 1 (0 = unknown command), with
 * GATE_PUBLIC for the public profile. These are the lengths handle_sysex has always checked. */
#define GATE_PUBLIC 0x80u
#define PRIV(n) ((uint8_t)((n) + 1u))
#define PUB(n)  ((uint8_t)(GATE_PUBLIC | ((n) + 1u)))
#define GATE_KNOB_MAP_WIRE 12u /* KNOB_MAP_WIRE (dsp.h), checked in main.c */
COLD_RODATA static const uint8_t k_gate[128] = {
    [0x01] = PUB(0),   /* PING: makes the session an editor */
    [0x02] = PRIV(0),  [0x03] = PRIV(1),  [0x04] = PRIV(3),  [0x05] = PRIV(3),  [0x06] = PRIV(1),
    [0x07] = PRIV(0),  [0x08] = PRIV(0),  [0x09] = PRIV(0),  [0x0A] = PRIV(0),
    [0x0B] = PUB(0),   /* LOOPER (no op = state request) */
    [0x0E] = PRIV(1),  /* HW (v1.3.74-pedal.8): <0 report | 1 set LED colour order | 2 get>; reply 0x0E */
    [0x0F] = PRIV(1),  /* IR_REVERB: <0 begin | 1 data | 2 commit | 3 status | 4 clear | 7 profile>; reply 0x3E (conv_rev.h) */
#ifdef TONEX_PEDAL_IK129
    [0x0C] = PRIV(1),  /* IK125_DIAG: <sub 0=status|1=led|2=disp|3=clear>; reply 0x0D */
#endif
    [0x10] = PRIV(1),  [0x11] = PRIV(4),  [0x12] = PRIV(1),  [0x13] = PRIV(2),  [0x14] = PRIV(1),
    [0x15] = PRIV(2),  [0x16] = PRIV(2),  [0x17] = PRIV(2),
    [0x18] = PRIV(2),  /* SET_BLOCK_TYPE (v1.3.55): <block> <model> [flags] */
    [0x19] = PRIV(1),  /* TYPE_MEM_GET (v1.3.55): <slot|0x7F> */
    [0x1A] = PRIV(3),  /* TYPE_MEM_PUT (v1.3.55): <slot|0x7F> <part> <more> <records> */
    [0x20] = PRIV(1),  [0x21] = PRIV(2),  [0x22] = PRIV(0),  [0x23] = PRIV(1),  [0x24] = PRIV(3),
    [0x25] = PRIV(1),
    [0x26] = PUB(2),   /* SET_PARAM */
    [0x27] = PUB(1),   /* SELECT_PRESET */
    [0x28] = PUB(5),   /* HELLO */
    [0x29] = PUB(1),   /* SUBSCRIBE */
    [0x2A] = PUB(0),   /* PRESETS_GET */
    [0x2B] = PRIV(2),  /* PRESET_SET_NAME (editor) */
    [0x2C] = PUB(0),   /* BLOCKS_GET */
    [0x2D] = PUB(0),   /* PARAMS_GET */
    [0x2E] = PRIV(0),  /* FLASH_RO_PREPARE (v1.3.70, #31): read mode + check pass; reply 0x2E */
    [0x2F] = PRIV(6),  /* FLASH_RO_READ_VERIFIED (v1.3.70, #31): <off_5B> <count 1..16>; replies 0x2F */
    [0x30] = PUB(3),   /* BLOCK_SET_PARAM */
    [0x31] = PUB(2),   /* BLOCK_SET_ENABLE */
    [0x32] = PRIV(FX_NUM_BLOCKS),
    [0x33] = PRIV(0),
    [0x34] = PRIV(EXT_CFG_PAYLOAD_LEN),
    [0x35] = PRIV(8u + FX_NUM_BLOCKS + FX_NUM_BLOCKS * 6u),
    [0x36] = PRIV(1),  [0x37] = PRIV(2),  [0x38] = PRIV(9),  [0x39] = PRIV(13), [0x3A] = PRIV(0),
    [0x3B] = PRIV(33), [0x3C] = PRIV(1u + GATE_KNOB_MAP_WIRE), [0x3D] = PRIV(2), [0x3E] = PRIV(2),
    [0x3F] = PRIV(6),
    [0x40] = PRIV(0),  [0x41] = PRIV(0),  [0x42] = PRIV(7),  [0x43] = PRIV(6),  [0x44] = PRIV(1),
    [0x45] = PRIV(0),  /* FLASH_WRITE_BEGIN answers a short payload itself (status 1) */
    [0x46] = PRIV(3),
    [0x47] = PRIV(0),  /* FLASH_WRITE_COMMIT_SECTOR answers a short payload itself (status 4) */
    [0x48] = PRIV(1),  [0x49] = PRIV(0),  [0x4A] = PRIV(0),
    [0x4B] = PRIV(4u + MTAP_TAPS * 5u),
    [0x4C] = PRIV(1),
    [0x4D] = PRIV(1),  /* CLEAR_SLOT (v1.3.49) */
    [0x4F] = PRIV(1),  /* TEMPO (v1.3.52): BPM, tap, tempo sync */
    [0x50] = PUB(0),   /* CHAIN_GET */
    [0x51] = PRIV(0),  /* USB_AUDIO (v1.3.53): mode get / set, stream stats */
    [0x52] = PUB(3),   /* PRESETS_PAGE_GET (v1.4.0): <start_lo7> <start_hi7> <count> */
    [0x53] = PRIV(1),  /* SPECTRUM (v1.3.54): live spectrum of one block for the EQ graph */
    [0x54] = PRIV(0),  /* FLUSH_PERSIST (v1.3.60): write RAM preset bank to QSPI flash once */
    [0x55] = PRIV(1),  /* SLOT_ASSET_INFO (v1.3.60): names, lengths & scales of slot NAM1/2 & CAB1/2 */
    [0x56] = PRIV(6),  /* SLOT_ASSET_READ (v1.3.60): stream compiled NAM weights / IR PCM off pedal */
    [0x57] = PRIV(33), /* DYNEQ_SET (v1.3.61, #33): <slot|0x7F> <4 x 8B dyneq_band_t> [<block>, v1.3.73]; reply 0x4C */
    [0x58] = PRIV(1),  /* DYNEQ_GET (v1.3.61, #33): <slot|0x7F> [<block>, v1.3.73]; reply 0x4C */
    [0x59] = PRIV(10), /* NAM_CAL_SET (v1.3.62): <slot|0x7F> <flags> <in1,out1,in2,out2 as 2x7b>; reply 0x4D */
    [0x5A] = PRIV(1),  /* NAM_CAL_GET (v1.3.62): <slot|0x7F>; reply 0x4D */
    [0x5B] = PRIV(5),  /* EQ_CUT_BLK_SET (v1.3.62): <slot|0x7F> <blk> <lo_cc> <hi_cc> <slopes>; reply 0x4E */
    [0x5C] = PRIV(1),  /* EQ_CUT_BLK_GET (v1.3.62): <slot|0x7F>; reply 0x4E */
    [0x6A] = PRIV(3),  /* SLOT_EXT (v1.4.0): <slot_lo7> <slot_hi7> <inner_cmd> <inner_payload...> */
    [0x6B] = PUB(2),   /* SYSEX_V16_CMD (v1.6): multiplexed v1.6 GET (public) / SET (editor-checked in main.c) */
    [0x7F] = PRIV(3),  /* "SDP" / "RUN" */
};

COLD_TEXT static int busy_refuses(uint8_t cmd, uint8_t role) {
    if (cmd == PROTO_CMD_PRESET_SET_NAME) return 1;
    if (role == PROTO_ROLE_EDITOR) return 0;
    return cmd == PROTO_CMD_SET_PARAM || cmd == PROTO_CMD_SELECT_PRESET || cmd == PROTO_CMD_LOOPER ||
           cmd == PROTO_CMD_BLOCK_SET_PARAM || cmd == PROTO_CMD_BLOCK_SET_ENABLE;
}

COLD_TEXT uint8_t proto_gate(uint8_t cmd, int plen, uint8_t role, int busy) {
    if (cmd == PROTO_MSG_ERROR) return PROTO_GATE_IGNORE; /* never answer an error with an error */
    uint8_t e = (cmd < 128u) ? k_gate[cmd] : 0u;
    if (e == 0u) return PROTO_ERR_UNKNOWN;
    if (!(e & GATE_PUBLIC) && role != PROTO_ROLE_EDITOR) return PROTO_ERR_ROLE;
    if (plen < (int)(e & 0x7Fu) - 1) return PROTO_ERR_SHORT;
    if (busy && busy_refuses(cmd, role)) return PROTO_ERR_BUSY;
    return 0u;
}

COLD_TEXT void proto_on_rx(proto_session_t *s, uint32_t now) { s->last_rx = now; }

COLD_TEXT void proto_on_ping(proto_session_t *s) { s->role = PROTO_ROLE_EDITOR; }

COLD_TEXT int proto_on_hello(proto_session_t *s, const uint8_t *p, int plen, uint32_t now, int busy) {
    (void)plen; /* the gate checked the 5 fixed bytes; the name is only for show */
    uint8_t role = ((p[2] & 0x7Fu) == PROTO_WIRE_EDITOR) ? PROTO_ROLE_EDITOR : PROTO_ROLE_CONTROLLER;
    if (busy && role != s->role) return -1;
    if (role != s->role) s->shadow_valid = 0u; /* a new listener: block reports start from now */
    s->role = role;
    s->streams = p[3] & PROTO_STREAMS_ALL;
    s->last_rx = now;
    return (role == PROTO_ROLE_EDITOR) ? PROTO_WIRE_EDITOR : PROTO_WIRE_CONTROLLER;
}

COLD_TEXT void proto_on_subscribe(proto_session_t *s, uint8_t streams, uint32_t now) {
    s->streams = streams & PROTO_STREAMS_ALL;
    s->last_rx = now;
}

COLD_TEXT uint8_t proto_streams_live(proto_session_t *s, uint32_t now) {
    if (s->streams != 0u && (uint32_t)(now - s->last_rx) >= PROTO_STREAM_TIMEOUT) s->streams = 0u;
    return s->streams;
}

COLD_TEXT uint16_t proto_shadow_update(proto_session_t *s, const uint8_t recs[PROTO_BLOCKS][PROTO_BLOCK_REC_LEN]) {
    uint16_t changed = 0u;
    for (uint32_t id = 0; id < PROTO_BLOCKS; id++) {
        int same = 1;
        for (uint32_t k = 0; k < PROTO_BLOCK_REC_LEN; k++) {
            if (s->shadow[id][k] != recs[id][k]) { same = 0; s->shadow[id][k] = recs[id][k]; }
        }
        if (!same && s->shadow_valid) changed |= (uint16_t)(1u << id);
    }
    s->shadow_valid = 1u;
    s->blocks_dirty = 0u;
    return changed;
}

COLD_TEXT static int msg_head(uint8_t *out, uint8_t msg) {
    out[0] = 0xF0u; out[1] = 0x7Du; out[2] = 0x4Eu; out[3] = 0x32u; out[4] = msg;
    return 5;
}

COLD_TEXT int proto_error_msg(uint8_t out[PROTO_ERROR_LEN], uint8_t cmd, uint8_t code) {
    int n = msg_head(out, PROTO_MSG_ERROR);
    out[n++] = cmd & 0x7Fu;
    out[n++] = code & 0x7Fu;
    out[n++] = 0xF7u;
    return n;
}

COLD_TEXT int proto_hello_reply_msg(uint8_t out[PROTO_HELLO_REPLY_LEN], const proto_hello_info_t *h) {
    int n = msg_head(out, PROTO_MSG_HELLO);
    out[n++] = PROTO_MAJOR;
    out[n++] = PROTO_MINOR;
    out[n++] = h->role & 0x7Fu;
    out[n++] = h->fw_major & 0x7Fu;
    out[n++] = h->fw_minor & 0x7Fu;
    out[n++] = h->fw_patch & 0x7Fu;
    out[n++] = PROTO_SLOTS;
    out[n++] = h->active_slot & 0x7Fu;
    out[n++] = PROTO_BLOCKS;
    out[n++] = (uint8_t)(h->features & 0x7Fu);
    out[n++] = (uint8_t)((h->features >> 7) & 0x7Fu);
    out[n++] = h->installed & 1u;
    out[n++] = 0xF7u;
    return n;
}

COLD_TEXT int proto_params_msg(uint8_t out[PROTO_PARAMS_LEN], const uint8_t values[PROTO_PARAM_COUNT]) {
    int n = msg_head(out, PROTO_MSG_PARAMS);
    out[n++] = PROTO_PARAM_FIRST;
    out[n++] = PROTO_PARAM_COUNT;
    for (uint32_t k = 0; k < PROTO_PARAM_COUNT; k++) out[n++] = values[k] & 0x7Fu;
    out[n++] = 0xF7u;
    return n;
}

COLD_TEXT void proto_block_record(uint8_t rec[PROTO_BLOCK_REC_LEN], uint8_t id, const fx_block_t *b,
                                  int engine_ready, int long_ir) {
    uint8_t flags = b->enabled ? PROTO_BLK_ON : 0u;
    uint8_t cat, model;
    if (id == FX_NAM1 || id == FX_NAM2 || id == FX_CAB1 || id == FX_CAB2) {
        int amp = (id == FX_NAM1 || id == FX_NAM2);
        cat = amp ? PROTO_CAT_AMP : PROTO_CAT_CAB;
        model = b->model & 0x7Fu;
        if (model != 0u || engine_ready) flags |= PROTO_BLK_LOADED;
        if (id == FX_CAB1 && model == 0u && long_ir) flags |= PROTO_BLK_LONG_IR;
    } else {
        cat = fx_effective_cat(id, b->model);
        model = fx_sub_model(b->model);
        flags |= PROTO_BLK_LOADED;
    }
    rec[0] = id & 0x7Fu;
    rec[1] = flags;
    rec[2] = cat & 0x7Fu;
    rec[3] = model;
    for (uint32_t k = 0; k < 4u; k++) rec[4u + k] = b->p[k] & 0x7Fu;
}

COLD_TEXT int proto_block_msg(uint8_t out[PROTO_BLOCK_LEN], const uint8_t rec[PROTO_BLOCK_REC_LEN]) {
    int n = msg_head(out, PROTO_MSG_BLOCK);
    for (uint32_t k = 0; k < PROTO_BLOCK_REC_LEN; k++) out[n++] = rec[k];
    out[n++] = 0xF7u;
    return n;
}

COLD_TEXT int proto_blocks_msg(uint8_t out[PROTO_BLOCKS_LEN], uint8_t active_slot,
                               const uint8_t recs[PROTO_BLOCKS][PROTO_BLOCK_REC_LEN],
                               const uint8_t order[PROTO_BLOCKS]) {
    int n = msg_head(out, PROTO_MSG_BLOCKS);
    out[n++] = active_slot & 0x7Fu;
    out[n++] = PROTO_BLOCKS;
    for (uint32_t i = 0; i < PROTO_BLOCKS; i++) {
        uint8_t id = order[i];
        if (id >= PROTO_BLOCKS) id = (uint8_t)i; /* never send a record from outside the table */
        for (uint32_t k = 0; k < PROTO_BLOCK_REC_LEN; k++) out[n++] = recs[id][k];
    }
    out[n++] = 0xF7u;
    return n;
}

COLD_TEXT int proto_chain_msg(uint8_t out[PROTO_CHAIN_LEN], uint8_t active_slot,
                              const uint8_t order[PROTO_BLOCKS],
                              const uint8_t lanes[PROTO_BLOCKS],
                              const proto_split_t *split) {
    int n = msg_head(out, PROTO_MSG_CHAIN);
    out[n++] = active_slot & 0x7Fu;
    out[n++] = PROTO_BLOCKS;
    for (uint32_t i = 0; i < PROTO_BLOCKS; i++) {
        uint8_t id = order ? order[i] : (uint8_t)i;
        if (id >= PROTO_BLOCKS) id = (uint8_t)i;
        out[n++] = id;
    }
    for (uint32_t i = 0; i < PROTO_BLOCKS; i++) {
        out[n++] = lanes ? (lanes[i] & 3u) : 0u;
    }
    if (split) {
        out[n++] = split->enabled    & 1u;
        out[n++] = split->split_type & 1u;
        out[n++] = split->xover_cc   & 0x7Fu;
        out[n++] = split->level_a    & 0x7Fu;
        out[n++] = split->level_b    & 0x7Fu;
        out[n++] = split->pan_a      & 0x7Fu;
        out[n++] = split->pan_b      & 0x7Fu;
        out[n++] = split->flags      & 0x7Fu;
        out[n++] = split->blend_cc   & 0x7Fu;
    } else {
        for (uint32_t i = 0; i < PROTO_SPLIT_LEN; i++) out[n++] = 0u;
    }
    out[n++] = 0xF7u;
    return n;
}

COLD_TEXT static uint8_t name_char(uint8_t c) { return (c >= 0x20u && c <= 0x7Eu) ? c : (uint8_t)'?'; }

COLD_TEXT int proto_presets_msg(uint8_t out[PROTO_PRESETS_MAX], uint8_t active_slot,
                                const proto_preset_t presets[PROTO_SLOTS]) {
    int n = msg_head(out, PROTO_MSG_PRESETS);
    out[n++] = active_slot & 0x0Fu;
    out[n++] = PROTO_SLOTS;
    for (uint32_t s = 0; s < PROTO_SLOTS; s++) {
        uint8_t flags = presets[s].flags & (PROTO_PRESET_FILLED | PROTO_PRESET_EDITED);
        const char *name = (flags & PROTO_PRESET_FILLED) ? presets[s].name : (const char *)0;
        out[n++] = flags;
        int len_at = n++;
        uint8_t len = 0u;
        while (name && len < PROTO_NAME_MAX && name[len] != '\0') {
            out[n++] = name_char((uint8_t)name[len]);
            len++;
        }
        out[len_at] = len;
    }
    out[n++] = 0xF7u;
    return n;
}

COLD_TEXT int proto_presets_page_msg(uint8_t out[PROTO_PRESETS_PAGE_MAX],
                                     uint16_t active_slot, uint16_t total_slots,
                                     uint16_t start, uint8_t count,
                                     const proto_preset_t *presets) {
    if (count > PROTO_PAGE_MAX) count = (uint8_t)PROTO_PAGE_MAX;
    int n = msg_head(out, PROTO_MSG_PRESETS_PAGE);
    out[n++] = (uint8_t)(active_slot & 0x7Fu);
    out[n++] = (uint8_t)((active_slot >> 7) & 0x7Fu);
    out[n++] = (uint8_t)(total_slots & 0x7Fu);
    out[n++] = (uint8_t)((total_slots >> 7) & 0x7Fu);
    out[n++] = (uint8_t)(start & 0x7Fu);
    out[n++] = (uint8_t)((start >> 7) & 0x7Fu);
    out[n++] = count & 0x7Fu;
    for (uint32_t i = 0; i < count; i++) {
        uint8_t flags = presets[i].flags & (PROTO_PRESET_FILLED | PROTO_PRESET_EDITED);
        const char *name = (flags & PROTO_PRESET_FILLED) ? presets[i].name : (const char *)0;
        out[n++] = flags;
        int len_at = n++;
        uint8_t len = 0u;
        while (name && len < PROTO_NAME_MAX && name[len] != '\0') {
            out[n++] = name_char((uint8_t)name[len]);
            len++;
        }
        out[len_at] = len;
    }
    out[n++] = 0xF7u;
    return n;
}

COLD_TEXT int proto_parse_set_name(const uint8_t *p, int plen, uint8_t *slot, char name[PROTO_NAME_MAX + 1u]) {
    uint32_t want = p[1] & 0x7Fu;
    if ((int)(2u + want) > plen) return -1;
    uint32_t len = (want > PROTO_NAME_MAX) ? PROTO_NAME_MAX : want;
    *slot = p[0] & 0x7Fu;
    for (uint32_t k = 0; k <= PROTO_NAME_MAX; k++) name[k] = (k < len) ? (char)name_char(p[2u + k]) : '\0';
    return 0;
}

COLD_TEXT int proto_name_ack_msg(uint8_t out[PROTO_NAME_ACK_LEN], uint8_t slot, uint8_t status) {
    int n = msg_head(out, PROTO_MSG_NAME_ACK);
    out[n++] = slot & 0x7Fu;
    out[n++] = status & 0x7Fu;
    out[n++] = 0xF7u;
    return n;
}

COLD_TEXT int proto_name_ack_msg_ext(uint8_t out[PROTO_NAME_ACK_MAX_LEN], uint16_t slot, uint8_t status) {
    int n = msg_head(out, PROTO_MSG_NAME_ACK);
    out[n++] = (uint8_t)(slot & 0x7Fu);
    out[n++] = status & 0x7Fu;
    if (slot >= 128u) out[n++] = (uint8_t)((slot >> 7) & 0x7Fu);
    out[n++] = 0xF7u;
    return n;
}
