/* Public SysEx Controller Protocol v1, firmware side (docs/sysex-protocol.md; since v1.3.46).
 *
 * What lives here: the session a USB host has with the pedal (its role and stream subscriptions),
 * the gate that decides which commands a role may run, and the exact bytes of every message the
 * protocol adds. Nothing here touches hardware or the DSP state: main.c reads the pedal and hands
 * the values in, so fw/tests/test_controller_proto.c checks bytes, gate and timeouts on the host.
 *
 * Sessions and roles. A session starts when the USB host configures the device and ends at a USB
 * reset, unplug or suspend (proto_session_watch). In it the host is:
 *   none        (start)            public commands only;
 *   controller  HELLO role 0       public commands, may subscribe to streams; its edits count as
 *                                  edits made on the pedal (autosave keeps them);
 *   editor      HELLO role 1, or   everything. Legacy PING 0x01 makes the OpenRig app an editor, so
 *               PING (0x01)        older apps keep working unchanged.
 * Outside an editor session a private command answers ERROR <cmd> 2 instead of running.
 *
 * Every function in controller_proto.c runs from SDRAM on the pedal (COLD_TEXT): call them only
 * once cold_code_ready(). The inline checks below are the only parts the 100 Hz loop uses. */
#ifndef CONTROLLER_PROTO_H
#define CONTROLLER_PROTO_H

#include <stdint.h>
#include "cold.h"
#include "fx.h"

#define PROTO_MAJOR 1u
#define PROTO_MINOR 0u

/* Host -> pedal commands of the public profile (and the two that decide a role). */
enum {
    PROTO_CMD_PING             = 0x01, /* legacy editor ping (OpenRig app): makes the session an editor */
    PROTO_CMD_LOOPER           = 0x0B,
    PROTO_CMD_SET_PARAM        = 0x26,
    PROTO_CMD_SELECT_PRESET    = 0x27,
    PROTO_CMD_HELLO            = 0x28,
    PROTO_CMD_SUBSCRIBE        = 0x29,
    PROTO_CMD_PRESETS_GET      = 0x2A,
    PROTO_CMD_PRESET_SET_NAME  = 0x2B, /* editor only */
    PROTO_CMD_BLOCKS_GET       = 0x2C,
    PROTO_CMD_PARAMS_GET       = 0x2D,
    PROTO_CMD_BLOCK_SET_PARAM  = 0x30,
    PROTO_CMD_BLOCK_SET_ENABLE = 0x31,
    PROTO_CMD_CHAIN_GET        = 0x50,
    PROTO_CMD_PRESETS_PAGE_GET = 0x52, /* public + editor: <start_lo7> <start_hi7> <count 1..16> */
    PROTO_CMD_SLOT_EXT         = 0x6A, /* editor only: <slot_lo7> <slot_hi7> <inner_cmd> <inner_payload...> */
    SYSEX_V16_CMD              = 0x6B  /* v1.6 multiplexed channel (GET public, SET editor only) */
};

/* Pedal -> host messages the protocol adds. */
enum {
    PROTO_MSG_PRESETS_PAGE = 0x0F,
    PROTO_MSG_CHAIN        = 0x4F,
    SYSEX_V16_REP          = 0x53,
    PROTO_MSG_ERROR    = 0x5F,
    PROTO_MSG_HELLO    = 0x65,
    PROTO_MSG_PRESETS  = 0x66,
    PROTO_MSG_NAME_ACK = 0x67,
    PROTO_MSG_BLOCKS   = 0x70,
    PROTO_MSG_BLOCK    = 0x71,
    PROTO_MSG_PARAMS   = 0x77
};

/* Session roles (internal values; on the wire HELLO uses PROTO_WIRE_*). */
enum { PROTO_ROLE_NONE = 0, PROTO_ROLE_CONTROLLER = 1, PROTO_ROLE_EDITOR = 2 };
enum { PROTO_WIRE_CONTROLLER = 0, PROTO_WIRE_EDITOR = 1 };

/* Stream bits (HELLO <streams>, SUBSCRIBE). */
#define PROTO_STREAM_TUNER  0x01u
#define PROTO_STREAM_METERS 0x02u
#define PROTO_STREAM_LOOPER 0x04u
#define PROTO_STREAMS_ALL   0x07u

/* HELLO_REPLY feature bits. */
#define PROTO_FEAT_LOOPER 0x01u
#define PROTO_FEAT_TUNER  0x02u
#define PROTO_FEAT_METERS 0x04u
#define PROTO_FEAT_NAMES  0x08u
#define PROTO_FEAT_BLOCKS    0x10u
#define PROTO_FEAT_CHAIN     0x20u
#define PROTO_FEAT_SLOTS_150 0x40u
#define PROTO_FEAT_BEAT          0x80u  /* v1.4.7 (#141): exact beat clock & Beat One (0x4F 04) */
#define PROTO_FEAT_OUT_PHASE_INV 0x100u /* v1.4.38 (#191): per-preset 180-deg output phase invert */
#define PROTO_FEAT_PEDAL_FS      0x200u /* v1.4.39: TONEX Pedal per-preset Stomp Mode FS A/B/C (0x6B 0x0D) */
#define PROTO_FEAT_SCENES        0x400u /* v1.4.40: per-preset gapless Scenes 1..4 (0x6B 0x0E) */
#define PROTO_FEAT_OUT_BAL_MONO  0x800u /* v1.4.43 (#202): global TRS balanced mono output (PARAM 48) */
#define PROTO_FEAT_MIDI_MAP_V2   0x1000u /* v1.4.44 (#178): 256-entry scoped standalone MIDI map (0x6B 0x0F) + Bank actions */
#define PROTO_FEAT_USB_DI        0x2000u /* v1.4.45 (#198): TONEX Pedal dry guitar DI on UAC2 capture ch 3 */

/* ERROR codes. */
#define PROTO_ERR_UNKNOWN 1u /* unknown command */
#define PROTO_ERR_ROLE    2u /* not allowed in this role */
#define PROTO_ERR_SHORT   3u /* payload too short */
#define PROTO_ERR_BUSY    4u /* a firmware install, flash backup or install check is running */
#define PROTO_GATE_IGNORE 0x80u /* proto_gate: drop silently (an ERROR echoed back by a MIDI thru) */

/* PRESET_NAME_ACK status. */
#define PROTO_NAME_STORED        0u
#define PROTO_NAME_SLOT_EMPTY    1u
#define PROTO_NAME_FLASH_FAILED  2u
#define PROTO_NAME_NOT_INSTALLED 3u /* RAM test boot: kept until power off */

#define PROTO_SLOTS           16u
#define PROTO_PAGE_MAX        16u           /* max presets per PRESETS_PAGE (0x0F) response */
#define PROTO_BLOCKS          FX_NUM_BLOCKS /* block id = the firmware's FX_* index */
#define PROTO_PARAM_FIRST     14u           /* PARAM_GAIN (param_sysex.h) */
#define PROTO_PARAM_COUNT     38u           /* 14..51 (v1.4.45: +Out L/R Split/L/R; v1.4.43: +Out Bal Mono) */
#define PROTO_NAME_MAX        19u           /* preset_slot_t.name[20] */
#define PROTO_STREAM_TIMEOUT  500u          /* 100 Hz ticks: subscriptions end after 5 s of silence */

/* Block record: <id> <flags> <category> <model> <p0> <p1> <p2> <p3> */
#define PROTO_BLOCK_REC_LEN 8u
#define PROTO_BLK_ON        0x01u
#define PROTO_BLK_LOADED    0x02u /* amp / cab: capture or IR present, or a built-in model */
#define PROTO_BLK_LONG_IR   0x04u /* cab 1 on its custom IR plays a long (2048-sample) one */
#define PROTO_CAT_AMP       32u
#define PROTO_CAT_CAB       33u

/* Preset flags in PRESETS. */
#define PROTO_PRESET_FILLED 0x01u
#define PROTO_PRESET_EDITED 0x02u /* live preset differs from the stored one (active slot only) */

/* Message lengths (F0 .. F7). */
#define PROTO_ERROR_LEN       8u
#define PROTO_HELLO_REPLY_LEN 18u
#define PROTO_PARAMS_LEN      (8u + PROTO_PARAM_COUNT)
#define PROTO_BLOCK_LEN       (6u + PROTO_BLOCK_REC_LEN)
#define PROTO_BLOCKS_LEN      (8u + PROTO_BLOCKS * PROTO_BLOCK_REC_LEN)
#define PROTO_SPLIT_LEN       9u
#define PROTO_CHAIN_LEN       (8u + PROTO_BLOCKS * 2u + PROTO_SPLIT_LEN)
#define PROTO_PRESETS_MAX      (8u + PROTO_SLOTS * (2u + PROTO_NAME_MAX))
#define PROTO_PRESETS_PAGE_MAX (13u + PROTO_PAGE_MAX * (2u + PROTO_NAME_MAX))
#define PROTO_NAME_ACK_LEN     8u
#define PROTO_NAME_ACK_MAX_LEN 9u

typedef struct {
    uint32_t gen;          /* USB bus resets + suspends seen when this session started */
    uint32_t last_rx;      /* 100 Hz tick of the last message from the host (stream keep-alive) */
    uint8_t  role;         /* PROTO_ROLE_* */
    uint8_t  streams;      /* PROTO_STREAM_* subscribed */
    uint8_t  blocks_dirty; /* a block may have changed on the pedal since the last report */
    uint8_t  shadow_valid; /* shadow holds what the host last heard */
    uint8_t  shadow[PROTO_BLOCKS][PROTO_BLOCK_REC_LEN]; /* block records, by id (non-editor hosts) */
} proto_session_t;

/* 100 Hz: ends the session (role none, no streams) while the device isn't configured or once the
 * bus was reset or suspended (`gen` = bus resets + suspends). Cheap: a compare when nothing changed. */
static inline void proto_session_watch(proto_session_t *s, uint32_t configured, uint32_t gen) {
    if (configured && gen == s->gen) return;
    s->gen = gen;
    s->role = PROTO_ROLE_NONE;
    s->streams = 0u;
    s->shadow_valid = 0u;
    s->blocks_dirty = 0u;
}

/* May the pedal send `stream` messages (tuner, meters, looper state) on its own? The editor always
 * (its own ping window governs the meters), anyone else only what it subscribed to. */
static inline int proto_stream_on(const proto_session_t *s, uint8_t stream) {
    return s->role == PROTO_ROLE_EDITOR || (s->streams & stream) != 0u;
}

/* Host commands that change block records (so a non-editor's own change is not echoed as BLOCK). */
static inline int proto_cmd_edits_blocks(uint8_t cmd) {
    return cmd == PROTO_CMD_SET_PARAM || cmd == PROTO_CMD_BLOCK_SET_PARAM || cmd == PROTO_CMD_BLOCK_SET_ENABLE;
}

/* ---- Gate ---------------------------------------------------------------------------------------
 * 0 = run it; PROTO_ERR_* = answer ERROR <cmd> <code> instead; PROTO_GATE_IGNORE = drop.
 * Checked in this order: unknown (1), role (2), too short (3), busy (4). `plen` = payload bytes
 * between <cmd> and F7. The minimum lengths are those handle_sysex has always required, so an
 * editor's commands run exactly as before; only commands that did nothing now get an answer.
 * Busy refuses PRESET_SET_NAME in every role and, from a non-editor, every public command that
 * changes the pedal; the editor's own commands keep running (it drives the install). */
COLD_TEXT uint8_t proto_gate(uint8_t cmd, int plen, uint8_t role, int busy);

/* ---- Session ------------------------------------------------------------------------------------- */
COLD_TEXT void    proto_on_rx(proto_session_t *s, uint32_t now);   /* any message from the host */
COLD_TEXT void    proto_on_ping(proto_session_t *s);               /* legacy PING: editor */
/* HELLO payload (>= 5 bytes: major minor role streams name_len [name]). Grants the role asked for
 * (role 1 editor, anything else controller) and sets the streams. Returns the role granted on the
 * wire, or -1 when `busy` and the role would change (answer ERROR 4; nothing changed). */
COLD_TEXT int     proto_on_hello(proto_session_t *s, const uint8_t *p, int plen, uint32_t now, int busy);
COLD_TEXT void    proto_on_subscribe(proto_session_t *s, uint8_t streams, uint32_t now);
/* The streams still subscribed at `now`: drops them all after PROTO_STREAM_TIMEOUT of silence. */
COLD_TEXT uint8_t proto_streams_live(proto_session_t *s, uint32_t now);
/* Takes the current block records (by id) as what the host has heard. Returns the ids that changed
 * since the last call (bit = id); 0 the first time (the shadow is only filled). */
COLD_TEXT uint16_t proto_shadow_update(proto_session_t *s, const uint8_t recs[PROTO_BLOCKS][PROTO_BLOCK_REC_LEN]);

/* ---- Messages: each writes the whole SysEx into `out` and returns its length ---------------------- */
typedef struct {
    uint8_t  role;        /* PROTO_WIRE_* granted */
    uint8_t  fw_major, fw_minor, fw_patch;
    uint8_t  active_slot;
    uint16_t features;    /* PROTO_FEAT_* */
    uint8_t  installed;   /* 1 started from flash, 0 RAM test boot */
} proto_hello_info_t;

COLD_TEXT int proto_error_msg(uint8_t out[PROTO_ERROR_LEN], uint8_t cmd, uint8_t code);
COLD_TEXT int proto_hello_reply_msg(uint8_t out[PROTO_HELLO_REPLY_LEN], const proto_hello_info_t *h);
/* values[k] = parameter PROTO_PARAM_FIRST + k, 0..127 */
COLD_TEXT int proto_params_msg(uint8_t out[PROTO_PARAMS_LEN], const uint8_t values[PROTO_PARAM_COUNT]);

/* The record of block `id` running `b`. engine_ready: amp = its NAM engine has a capture, cab = its
 * custom IR is loaded (ignored for effects and built-in models, which are always loaded). long_ir:
 * cab 1 holds a long IR. Effects report their effective category (fx_effective_cat) and sub-model
 * (fx_sub_model: 0..7, or 8 for the Delay's Twin Echo); amps category 32, cabs 33, with the block's model byte as is
 * (0 = capture / custom IR, 1..16 = built-in models). */
COLD_TEXT void proto_block_record(uint8_t rec[PROTO_BLOCK_REC_LEN], uint8_t id, const fx_block_t *b,
                                  int engine_ready, int long_ir);
COLD_TEXT int  proto_block_msg(uint8_t out[PROTO_BLOCK_LEN], const uint8_t rec[PROTO_BLOCK_REC_LEN]);
/* recs by id; sent in signal-chain order (`order` = chain_order, ids 0..13). */
COLD_TEXT int  proto_blocks_msg(uint8_t out[PROTO_BLOCKS_LEN], uint8_t active_slot,
                                const uint8_t recs[PROTO_BLOCKS][PROTO_BLOCK_REC_LEN],
                                const uint8_t order[PROTO_BLOCKS]);

typedef struct {
    uint8_t enabled;    /* 0 = serial, 1 = parallel split (PRE -> A // B -> POST) */
    uint8_t split_type; /* 0 = Y-split, 1 = crossover */
    uint8_t xover_cc;   /* 0..127 crossover frequency */
    uint8_t level_a;    /* 0..127 Path A output level */
    uint8_t level_b;    /* 0..127 Path B output level */
    uint8_t pan_a;      /* 0..127 Path A stereo pan */
    uint8_t pan_b;      /* 0..127 Path B stereo pan */
    uint8_t flags;      /* bit 0 = invert Path B phase */
    uint8_t blend_cc;   /* 0..127 A/B blend */
} proto_split_t;
/* Chain topology: order[i] (signal-chain order, ids 0..13), lanes[id] (0=PRE, 1=A, 2=B, 3=POST),
 * and the 9-byte split/merge configuration. */
COLD_TEXT int  proto_chain_msg(uint8_t out[PROTO_CHAIN_LEN], uint8_t active_slot,
                               const uint8_t order[PROTO_BLOCKS],
                               const uint8_t lanes[PROTO_BLOCKS],
                               const proto_split_t *split);

typedef struct {
    uint8_t     flags; /* PROTO_PRESET_* */
    const char *name;  /* NUL-terminated or PROTO_NAME_MAX+ chars; NULL or "" = no name */
} proto_preset_t;
/* Names go out as 7-bit printable ASCII: they stop at NUL or PROTO_NAME_MAX characters, other
 * bytes become '?'. An empty slot sends no name. */
COLD_TEXT int proto_presets_msg(uint8_t out[PROTO_PRESETS_MAX], uint8_t active_slot,
                                const proto_preset_t presets[PROTO_SLOTS]);
/* Paged preset directory (0x0F): F0 7D 4E 32 0F <active_lo7> <active_hi7> <total_lo7> <total_hi7>
 * <start_lo7> <start_hi7> <count> { <flags> <name_len> <name...> }* F7. */
COLD_TEXT int proto_presets_page_msg(uint8_t out[PROTO_PRESETS_PAGE_MAX],
                                     uint16_t active_slot, uint16_t total_slots,
                                     uint16_t start, uint8_t count,
                                     const proto_preset_t *presets);

/* PRESET_SET_NAME payload <slot> <name_len> <name>: the slot (as sent, 0..127) and the name, NUL
 * padded to PROTO_NAME_MAX + 1, longer names cut to PROTO_NAME_MAX, bytes outside 0x20..0x7E as '?'.
 * Returns 0, or -1 when the payload holds fewer name bytes than name_len says (ERROR 3). */
COLD_TEXT int proto_parse_set_name(const uint8_t *p, int plen, uint8_t *slot, char name[PROTO_NAME_MAX + 1u]);
COLD_TEXT int proto_name_ack_msg(uint8_t out[PROTO_NAME_ACK_LEN], uint8_t slot, uint8_t status);
COLD_TEXT int proto_name_ack_msg_ext(uint8_t out[PROTO_NAME_ACK_MAX_LEN], uint16_t slot, uint8_t status);

#endif /* CONTROLLER_PROTO_H */
