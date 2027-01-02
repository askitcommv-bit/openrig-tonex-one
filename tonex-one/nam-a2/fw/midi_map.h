/* The pedal's MIDI map: what a controller (plugged into the pedal, or MIDI from the computer) does.
 *
 * Since v1.3.46 the map is the only way MIDI reaches the pedal's functions. Nothing is built in:
 * no CC chart (CC 14..36 used to set the knobs and settings) and no Program Change 0..15 preset
 * select. A control does only what OpenRig mapped to it, and every matching mapping runs (a
 * control on "any channel" and one on its exact channel both fire, as do two functions mapped to
 * the same control). The app talks to the pedal through SysEx only (param_sysex.h).
 *
 * Kept apart from main.c so the host tests check the matching and decoding
 * (fw/tests/test_midi_map.c). */
#ifndef MIDI_MAP_H
#define MIDI_MAP_H

#include <stdint.h>
#include "cold.h"

/* Scoped v1.4.44 helpers live in SDRAM (.coldtext) on ARM when MIDI_MAP_V2_IMPL is defined
 * (main.c and host tests), so other translation units like ptype.c emit zero duplicate code. */
#if defined(__arm__)
#define MM_COLD COLD_TEXT static __attribute__((unused))
#else
#define MM_COLD static inline
#endif

/* Legacy on-device 64-entry table (header sector / SysEx 0x36) + v1.4.44 256-entry scoped table
 * (SDRAM + dedicated 4 KB QSPI sector PRESET_V2_MIDIMAP_OFF / SysEx 0x6B 0x0F). */
#define MIDI_MAP_MAX    64u
#define MIDI_MAP_V2_MAX 256u
#define MM_SCOPE_GLOBAL 0xFFu /* entry applies globally unless shadowed by active_slot */
#define MM_BANK_SLOTS   15u   /* 150 slots = 10 banks of 15 presets */
#define MM_NUM_BANKS    10u
#define MM_CHANNEL_ANY  127u  /* entry channel: any channel ("omni") */

enum {
    MM_TYPE_NOTE = 1,
    MM_TYPE_CC   = 2,
    MM_TYPE_PC   = 3,
    MM_TYPE_MMC  = 4  /* MIDI Machine Control command (v1.3.47): number = command, channel = MM_CHANNEL_ANY */
};
enum {
    MM_ACT_SELECT_SLOT   = 1, /* arg0 = slot lo7, arg1 bit0 = slot hi1 (0..149) */
    MM_ACT_TOGGLE_BYPASS = 2,
    MM_ACT_TOGGLE_TUNER  = 3,
    MM_ACT_TOGGLE_TRAILS = 4,
    MM_ACT_TOGGLE_FX     = 5, /* arg0 = block 0..11 */
    MM_ACT_SET_FX_PARAM  = 6, /* arg0 = block 0..11, arg1 = pidx 0..3 (continuous CC!) */
    MM_ACT_SET_KNOB_CC   = 7, /* arg0 = pedal parameter 14..44 (param_sysex.h, continuous CC!) */
    MM_ACT_SET_STOMP     = 8, /* arg0 = mode 0..2 */
    MM_ACT_NEXT_SLOT       = 9,
    MM_ACT_PREV_SLOT       = 10,
    MM_ACT_SAVE_SLOT       = 11,
    MM_ACT_SET_SPLIT_BLEND = 12, /* continuous CC: A/B parallel split blend 0..127 */
    MM_ACT_TOGGLE_SPLIT    = 13, /* toggle 2-path parallel split ON/OFF */
    MM_ACT_FREEZE_TRIGGER  = 14, /* hold/latch SDRAM Audio Freeze trigger (tracks press + release) */
    MM_ACT_TOGGLE_KILL_DRY = 15, /* toggle Delay Kill Dry (100% Wet) ON/OFF */
    MM_ACT_LOOPER_TAP      = 16, /* arg0 = loop 0..2: select it + a stomp tap (v1.3.40) */
    MM_ACT_LOOPER_STOP     = 17, /* arg0 = loop 0..2 */
    MM_ACT_LOOPER_CLEAR    = 18, /* arg0 = loop 0..2 */
    MM_ACT_LOOPER_LEVEL    = 19, /* arg0 = loop 0..2 (continuous CC!) */
    MM_ACT_TOGGLE_AUTOSAVE = 20, /* auto-save edits made on the pedal ON/OFF */
    MM_ACT_LOOPER_TONE     = 21, /* arg0 = loop 0..2, arg1 = band 0..2 bass/mid/treble (continuous CC!, v1.3.41) */
    MM_ACT_LOOPER_REVERSE  = 22, /* arg0 = loop 0..2, 3 = all: reverse on / off (v1.3.46) */
    MM_ACT_LOOPER_HALF     = 23, /* arg0 = loop 0..2, 3 = all: half speed on / off (v1.3.46) */
    MM_ACT_TAP_TEMPO       = 24, /* a tap: the pedal's BPM, which synced Delay / Mod blocks follow (tempo.h, v1.3.52) */
    MM_ACT_SET_BLOCK_TYPE  = 25, /* arg0 = model, arg1 bits 3..6 = block: switches the block to that type, its on / off
                                  * stays (ptype.h, v1.3.55); the low arg1 bits are BY_VALUE / press as for every action */
    MM_ACT_TOGGLE_KNOB_LOCK = 26, /* the knob lock (Pedal Lock, PARAM_PEDAL_LOCK) on / off (v1.3.74) */
    MM_ACT_BEAT_ONE         = 27, /* v1.4.7 (#141): reset exact beat clock to Beat One */
    MM_ACT_SET_FX_EXTRA     = 28, /* arg0 = block, arg1 = a setting besides its type's four knobs (MM_EX_*;
                                   * continuous CC!, v1.4.15, #158) */
    MM_ACT_TOGGLE_OUT_PHASE = 29, /* v1.4.37: flip OUTPUT block 180 deg phase invert on/off */
    MM_ACT_SELECT_SCENE     = 30, /* v1.4.40: arg0 = scene 0..3 (selects gapless scene in active preset) */
    MM_ACT_NEXT_SCENE       = 31, /* v1.4.40: cycle to next scene in active preset */
    MM_ACT_PREV_SCENE       = 32, /* v1.4.40: cycle to previous scene in active preset */
    MM_ACT_SELECT_SLOT_SCENE = 33, /* v1.4.41: arg0 = slot lo7, arg1 bit0 = slot hi1, bits 3..4 = scene 0..3 */
    MM_ACT_NEXT_BANK        = 34, /* v1.4.44: step to next populated 15-slot bank */
    MM_ACT_PREV_BANK        = 35, /* v1.4.44: step to previous populated 15-slot bank */
    MM_ACT_SELECT_BANK      = 36  /* v1.4.44: arg0 = bank 0..9 (15-slot bank) */
};
/* MM_ACT_SET_FX_EXTRA's settings. type_table.h says which types have which, and what 0..127 makes of them. */
enum {
    /* 0..3: the type's own (fx_ext_p), such as the Tape's Hiss */
    MM_EX_OUTPUT_LEVEL = 4, /* every block (fx_out_vol; a multi-band EQ: its own, eq_ext level_cc) */
    MM_EX_LOW_CUT      = 5, /* Delay / Reverb wet cuts (fx_tone) */
    MM_EX_HIGH_CUT     = 6,
    MM_EX_DUCKING      = 7, /* Delay (fx_tone) */
    MM_EX_MOTION       = 8, /* Audio Freeze (fx_tone) */
    MM_EX_INTERVAL     = 9  /* Shimmer Plate (rev_ext) */
};
typedef struct {
    uint8_t msg_type; /* 1=Note, 2=CC, 3=PC, 4=MMC */
    uint8_t channel;  /* 0..15, or MM_CHANNEL_ANY */
    uint8_t number;   /* note / CC / PC 0..127 */
    uint8_t action;
    uint8_t arg0;
    uint8_t arg1;
} midi_map_entry_t;

/* Decodes the 0..149 target slot from an MM_ACT_SELECT_SLOT entry (arg1 == 0 for legacy 0..127). */
static inline uint16_t midi_map_slot_arg(const midi_map_entry_t *e) {
    return (uint16_t)((((uint16_t)(e->arg1 & 0x01u)) << 7) | (e->arg0 & 0x7Fu));
}

/* Tracks per-channel MIDI Bank Select (CC 0 MSB, CC 32 LSB) for Program Change slot addressing. */
typedef struct {
    uint8_t msb[16];
    uint8_t lsb[16];
} midi_bank_state_t;

static inline void midi_bank_reset(midi_bank_state_t *b) {
    for (int i = 0; i < 16; i++) { b->msb[i] = 0u; b->lsb[i] = 0u; }
}

static inline void midi_bank_on_cc(midi_bank_state_t *b, uint8_t ch, uint8_t cc, uint8_t val) {
    ch &= 0x0Fu;
    if (cc == 0u) b->msb[ch] = val & 0x7Fu;
    else if (cc == 32u) b->lsb[ch] = val & 0x7Fu;
}

static inline uint16_t midi_bank_pc_slot(const midi_bank_state_t *b, uint8_t ch, uint8_t pc) {
    ch &= 0x0Fu;
    return (uint16_t)(((uint16_t)b->lsb[ch] << 7) | (pc & 0x7Fu));
}

/* One incoming channel message, as the map sees it. */
typedef struct {
    uint8_t type;    /* MM_TYPE_* */
    uint8_t channel; /* 0..15 */
    uint8_t number;  /* note / CC / program */
    uint8_t value;   /* velocity / CC value; 127 for a Program Change */
    uint8_t pressed; /* a button going down: Note On, CC >= 64, any Program Change */
} midi_map_msg_t;

/* Decodes a USB-MIDI event (code index + 3 bytes) for the map. Returns 0 for anything the map
 * doesn't take (SysEx, pitch bend, clock...). Note Off and Note On velocity 0 are releases. */
static inline int midi_map_decode(uint8_t cin, uint8_t b0, uint8_t b1, uint8_t b2, midi_map_msg_t *m) {
    m->channel = b0 & 0x0Fu;
    m->number  = b1 & 0x7Fu;
    switch (cin) {
    case 0x08u: /* Note Off */
        m->type = MM_TYPE_NOTE; m->value = 0u; m->pressed = 0u;
        return 1;
    case 0x09u: /* Note On */
        m->type = MM_TYPE_NOTE; m->value = b2 & 0x7Fu; m->pressed = m->value > 0u;
        return 1;
    case 0x0Bu: /* Control Change */
        m->type = MM_TYPE_CC; m->value = b2 & 0x7Fu; m->pressed = m->value >= 64u;
        return 1;
    case 0x0Cu: /* Program Change */
        m->type = MM_TYPE_PC; m->value = 127u; m->pressed = 1u;
        return 1;
    default:
        return 0;
    }
}

/* ---- MIDI Machine Control (v1.3.47) ----
 * Some foot controllers send transport commands instead of a CC or a note: a factory-fresh Line 6
 * FBV Shortboard MkII sends MMC Play / Stop / Rewind / Fast Forward from its B, C, D and Tap
 * buttons. A command is the universal real-time SysEx F0 7F <device id> 06 <command> F7, the
 * commands without data being 0x01..0x3F (01 Stop, 02 Play, 03 Deferred Play, 04 Fast Forward,
 * 05 Rewind, 06 Record, 07 Record Exit, 09 Pause...). Every device id is the same control (as a
 * mapping on any channel), and like a Program Change it is a press with no release. Same rule as
 * the app's openrig_midi::mmc::parse. */

/* The command of a complete MMC message, or 0 for anything else (other SysEx included). */
static inline uint8_t midi_mmc_cmd(const uint8_t *s, int len) {
    return (len == 6 && s[0] == 0xF0u && s[1] == 0x7Fu && s[2] < 0x80u && s[3] == 0x06u
            && s[4] >= 0x01u && s[4] <= 0x3Fu && s[5] == 0xF7u) ? s[4] : 0u;
}

/* Gathers MMC commands from a stream of SysEx bytes, keeping only the first 6 of each message:
 * all an MMC command needs, so a long foreign SysEx costs nothing. */
typedef struct {
    uint8_t buf[6];
    uint8_t len; /* bytes kept; 0 = not inside a SysEx */
    uint8_t too_long;
} midi_mmc_rx_t;

/* Feeds one byte; returns the command when it ends an MMC message, else 0. */
static inline uint8_t midi_mmc_byte(midi_mmc_rx_t *r, uint8_t b) {
    if (b == 0xF0u) {
        r->buf[0] = b; r->len = 1u; r->too_long = 0u;
        return 0u;
    }
    if (r->len == 0u) return 0u;
    if (b == 0xF7u) {
        uint8_t cmd = 0u;
        if (!r->too_long && r->len == 5u) {
            r->buf[5] = b;
            cmd = midi_mmc_cmd(r->buf, 6);
        }
        r->len = 0u;
        return cmd;
    }
    if (b & 0x80u) { r->len = 0u; return 0u; } /* a status byte ends a broken SysEx */
    if (r->len < 5u) r->buf[r->len++] = b;
    else r->too_long = 1u;
    return 0u;
}

/* Feeds a USB-MIDI SysEx event (code index 0x4 start / continue, 0x5..0x7 end with 1..3 bytes);
 * returns the command when it ends an MMC message, else 0. Other events are ignored. */
static inline uint8_t midi_mmc_feed(midi_mmc_rx_t *r, uint8_t cin, uint8_t b0, uint8_t b1, uint8_t b2) {
    uint8_t n = (cin == 0x04u || cin == 0x07u) ? 3u : (cin == 0x06u) ? 2u : (cin == 0x05u) ? 1u : 0u;
    const uint8_t b[3] = { b0, b1, b2 };
    uint8_t cmd = 0u;
    for (uint8_t i = 0; i < n; i++) {
        uint8_t c = midi_mmc_byte(r, b[i]);
        if (c) cmd = c;
    }
    return cmd;
}

/* MMC command `cmd` as the map sees it: a press, value 127, no channel of its own. */
static inline void midi_map_mmc_msg(uint8_t cmd, midi_map_msg_t *m) {
    m->type = MM_TYPE_MMC; m->channel = 0u; m->number = cmd & 0x7Fu; m->value = 127u; m->pressed = 1u;
}

/* 1 when entry `e` answers message `m`: same kind and number, on its channel or on any channel
 * (an MMC command has no channel: any device id). */
static inline int midi_map_matches(const midi_map_entry_t *e, const midi_map_msg_t *m) {
    return e->msg_type == m->type && e->number == m->number
        && (e->channel == MM_CHANNEL_ANY || e->channel == m->channel || m->type == MM_TYPE_MMC);
}

/* Index of the next entry from `from` that answers `m`, or -1. Every match runs:
 *   for (int i = midi_map_next_match(map, n, &m, 0); i >= 0; i = midi_map_next_match(map, n, &m, i + 1)) */
static inline int midi_map_next_match(const midi_map_entry_t *map, uint8_t count, const midi_map_msg_t *m, int from) {
    for (int i = from < 0 ? 0 : from; i < (int)count; i++) {
        if (midi_map_matches(&map[i], m)) return i;
    }
    return -1;
}

/* ---- Tap or hold (v1.3.46) ----
 * A button mapping can run on the press (the default, as before), on a tap (released within
 * 0.6 s, so it fires on the release) or on a hold (fires once the button has been down 0.6 s,
 * while it is still held). One button can then do two things: e.g. tap = tap tempo, hold = tuner.
 * 0.6 s is the footswitch's own hold (pedal_ui.c). Kept in arg1 bits 1..2 of button functions;
 * continuous functions use arg1 for a parameter index, so they always run on every message.
 * "On/Off by value" (bit 0) follows the value and ignores tap / hold. Program Change and MMC have
 * no release: they always run on the press. */
#define MM_ARG1_BY_VALUE    0x01u
#define MM_ARG1_PRESS_SHIFT 1u
#define MM_ARG1_PRESS_MASK  0x06u
enum { MM_PRESS_ANY = 0, MM_PRESS_TAP = 1, MM_PRESS_HOLD = 2 };
/* MM_ACT_SET_BLOCK_TYPE: the block, above the BY_VALUE and press bits. */
#define MM_ARG1_BLOCK_SHIFT 3u
#define MM_ARG1_BLOCK(a1)   ((uint8_t)(((a1) >> MM_ARG1_BLOCK_SHIFT) & 0x0Fu))
/* MM_ACT_SELECT_SLOT_SCENE: scene 0..3 in bits 3..4 (above slot hi1 bit 0 and press bits 1..2). */
#define MM_ARG1_SCENE_SHIFT 3u
#define MM_ARG1_SCENE(a1)   ((uint8_t)(((a1) >> MM_ARG1_SCENE_SHIFT) & 0x03u))
#define MIDI_HOLD_TICKS 60u /* 10 ms UI ticks: 0.6 s */
#define MIDI_PRESS_MAX  4u  /* buttons timed at once */

/* Program Change and MMC fire presses with no release event. */
static inline int midi_map_has_release(uint8_t msg_type) {
    return msg_type != MM_TYPE_PC && msg_type != MM_TYPE_MMC;
}

/* Applies MM_ACT_FREEZE_TRIGGER to a set_trigger(0/1) callback: press-and-release types
 * (CC, Note) hold across press..release, while trigger-only types (PC, MMC) pulse 1 then 0
 * so Latch mode toggles on every message without leaving the trigger held forever.
 * Returns 1 when triggered (for LED cue). */
static inline int midi_map_apply_freeze_trigger(uint8_t msg_type, int pressed, void (*set_trigger)(int)) {
    if (!midi_map_has_release(msg_type)) {
        if (!pressed) return 0;
        set_trigger(1);
        set_trigger(0);
        return 1;
    }
    set_trigger(pressed ? 1 : 0);
    return pressed ? 1 : 0;
}

/* Functions that take a value (a fader or knob) rather than a press. */
static inline int midi_map_is_continuous(uint8_t action) {
    switch (action) {
    case MM_ACT_SET_FX_PARAM: case MM_ACT_SET_KNOB_CC: case MM_ACT_SET_SPLIT_BLEND:
    case MM_ACT_LOOPER_LEVEL: case MM_ACT_LOOPER_TONE: case MM_ACT_SET_FX_EXTRA:
        return 1;
    default:
        return 0;
    }
}

/* When entry `e` runs: MM_PRESS_ANY (on every message, as before), _TAP or _HOLD. */
static inline uint8_t midi_map_press_mode(const midi_map_entry_t *e) {
    if (e->msg_type == MM_TYPE_PC || e->msg_type == MM_TYPE_MMC || midi_map_is_continuous(e->action)
        || e->action == MM_ACT_FREEZE_TRIGGER) {
        return MM_PRESS_ANY;
    }
    if (e->action != MM_ACT_SELECT_SLOT && e->action != MM_ACT_SELECT_SLOT_SCENE && (e->arg1 & MM_ARG1_BY_VALUE)) return MM_PRESS_ANY;
    uint8_t p = (uint8_t)((e->arg1 & MM_ARG1_PRESS_MASK) >> MM_ARG1_PRESS_SHIFT);
    return p <= MM_PRESS_HOLD ? p : MM_PRESS_ANY;
}

/* A button being timed for tap / hold. */
typedef struct {
    uint8_t  used;
    uint8_t  type, channel, number;
    uint8_t  held;        /* its hold has fired: the release then does nothing */
    uint8_t  origin;      /* where it came from (the caller's tag, e.g. controller on the pedal vs computer) */
    uint8_t  active_slot; /* active preset slot when button went down (scoped tap/hold guard, v1.4.44) */
    uint32_t since;       /* tick it went down */
} midi_press_t;

/* Runs one mapping; `origin` is the tag the message came in with (also for a hold fired later). */
typedef void (*midi_map_run_fn)(const midi_map_entry_t *e, uint8_t val, int pressed, uint8_t origin, void *ctx);

static inline void midi_map_run_mode(const midi_map_entry_t *map, uint8_t count, const midi_map_msg_t *m, uint8_t mode,
                                     uint8_t val, int pressed, uint8_t origin, midi_map_run_fn run, void *ctx) {
    for (int i = midi_map_next_match(map, count, m, 0); i >= 0; i = midi_map_next_match(map, count, m, i + 1)) {
        if (midi_map_press_mode(&map[i]) == mode) run(&map[i], val, pressed, origin, ctx);
    }
}

/* Runs what message `m` does at tick `now`: every on-press mapping at once (press and release,
 * as before); a button with tap or hold mappings starts being timed on its press, and its release
 * runs the tap mappings when it came within 0.6 s (a hold already fired = nothing more). */
static inline void midi_map_dispatch(const midi_map_entry_t *map, uint8_t count, midi_press_t *presses,
                                     const midi_map_msg_t *m, uint32_t now, uint8_t origin, midi_map_run_fn run, void *ctx) {
    int timed = 0;
    for (int i = midi_map_next_match(map, count, m, 0); i >= 0; i = midi_map_next_match(map, count, m, i + 1)) {
        if (midi_map_press_mode(&map[i]) == MM_PRESS_ANY) run(&map[i], m->value, m->pressed, origin, ctx);
        else timed = 1;
    }
    midi_press_t *slot = 0;
    for (uint8_t k = 0; k < MIDI_PRESS_MAX; k++) {
        midi_press_t *p = &presses[k];
        if (p->used && p->type == m->type && p->channel == m->channel && p->number == m->number) { slot = p; break; }
    }
    if (!timed) {
        /* Clear any tracked press on release even when the new preset overrides this control with a non-timed action. */
        if (!m->pressed && slot) slot->used = 0u;
        return;
    }
    if (m->pressed) {
        if (!slot) {
            midi_press_t *oldest = &presses[0];
            for (uint8_t k = 0; k < MIDI_PRESS_MAX; k++) {
                if (!presses[k].used) { oldest = &presses[k]; break; }
                if ((uint32_t)(now - presses[k].since) > (uint32_t)(now - oldest->since)) oldest = &presses[k];
            }
            slot = oldest;
        } else if (slot->held) {
            return; /* a repeated "down" while held (some controllers resend it): still the same hold */
        }
        slot->used = 1u; slot->type = m->type; slot->channel = m->channel; slot->number = m->number;
        slot->held = 0u; slot->since = now; slot->origin = origin;
        return;
    }
    if (!slot) return;
    slot->used = 0u;
    if (!slot->held && (uint32_t)(now - slot->since) < MIDI_HOLD_TICKS) {
        midi_map_run_mode(map, count, m, MM_PRESS_TAP, 127u, 1, origin, run, ctx);
    }
}

/* Every UI tick: a timed button down for 0.6 s runs its hold mappings, once. */
static inline void midi_map_tick(const midi_map_entry_t *map, uint8_t count, midi_press_t *presses, uint32_t now,
                                 midi_map_run_fn run, void *ctx) {
    for (uint8_t k = 0; k < MIDI_PRESS_MAX; k++) {
        midi_press_t *p = &presses[k];
        if (!p->used || p->held || (uint32_t)(now - p->since) < MIDI_HOLD_TICKS) continue;
        p->held = 1u;
        midi_map_msg_t m = { p->type, p->channel, p->number, 127u, 1u };
        midi_map_run_mode(map, count, &m, MM_PRESS_HOLD, 127u, 1, p->origin, run, ctx);
    }
}

/* 1 when `a` and `b` do the same thing. arg1 tells two mappings apart where it names what is set: a value's
 * setting or band (v1.4.15; before, one pedal could move only one knob of a block) and a type button's block.
 * Elsewhere it says how the button works. */
static inline int midi_map_same_function(const midi_map_entry_t *a, const midi_map_entry_t *b) {
    if (a->action != b->action || a->arg0 != b->arg0) return 0;
    if (midi_map_is_continuous(a->action)) return a->arg1 == b->arg1;
    if (a->action == MM_ACT_SELECT_SLOT) return (a->arg1 & 0x01u) == (b->arg1 & 0x01u);
    if (a->action == MM_ACT_SELECT_SLOT_SCENE) return (a->arg1 & 0x19u) == (b->arg1 & 0x19u);
    return a->action != MM_ACT_SET_BLOCK_TYPE || MM_ARG1_BLOCK(a->arg1) == MM_ARG1_BLOCK(b->arg1);
}

/* Puts entry `e` in the map (SysEx 0x36 sub 1): an entry for the same control and function
 * (midi_map_same_function) is updated in place (its arg1 and LED feedback stay with it), anything else is added,
 * so one control can hold several functions (v1.3.46; before, a second function on the same
 * control replaced the first). Returns its index, or -1 when the map is full. */
static inline int midi_map_put(midi_map_entry_t *map, uint8_t *count, uint8_t max, const midi_map_entry_t *e) {
    for (uint8_t i = 0; i < *count; i++) {
        midi_map_entry_t *o = &map[i];
        if (o->msg_type == e->msg_type && o->channel == e->channel && o->number == e->number
            && midi_map_same_function(o, e)) {
            *o = *e;
            return (int)i;
        }
    }
    if (*count >= max) return -1;
    map[*count] = *e;
    return (int)(*count)++;
}

/* ALT + a controller button (pedal learn): that button now selects `slot`. A preset mapping already
 * on the button (its channel, or any channel) is moved to `slot`; anything else on the button stays
 * and keeps running. Returns the entry's index, or -1 when the map is full; *added says whether it
 * is a new entry (its LED feedback is then to be reset). A preset mapping on the button keeps its tap or hold:
 * a button that does something else on hold keeps both. */
static inline int midi_map_learn_slot(midi_map_entry_t *map, uint8_t *count, uint8_t max, uint8_t type, uint8_t ch,
                                      uint8_t num, uint8_t slot, int *added) {
    *added = 0;
    for (uint8_t i = 0; i < *count; i++) {
        midi_map_entry_t *e = &map[i];
        if (e->msg_type == type && e->number == num && (e->channel == ch || e->channel == MM_CHANNEL_ANY)
            && e->action == MM_ACT_SELECT_SLOT) {
            e->arg0 = slot & 0x7Fu;
            e->arg1 = (uint8_t)((e->arg1 & MM_ARG1_PRESS_MASK) | ((slot >> 7) & 0x01u)); /* a tap or hold preset button stays tap or hold */
            return (int)i;
        }
    }
    if (*count >= max) return -1;
    midi_map_entry_t *e = &map[*count];
    e->msg_type = type; e->channel = (type == MM_TYPE_MMC) ? MM_CHANNEL_ANY : (uint8_t)(ch & 0x0Fu); e->number = num & 0x7Fu;
    e->action = MM_ACT_SELECT_SLOT; e->arg0 = slot & 0x7Fu; e->arg1 = (uint8_t)((slot >> 7) & 0x01u);
    *added = 1;
    return (int)(*count)++;
}

/* ---- v1.4.44 Scoped (Global + Per-Preset) 256-entry MIDI map helpers (#178) ----
 * Wire encoding for scope_slot (two 7-bit bytes):
 *   (0x7F, 0x7F) -> MM_SCOPE_GLOBAL (0xFF)
 *   (lo7, hi7)   -> slot = (hi7 << 7) | lo7 in 0..149 (anything >= 150 clamps to MM_SCOPE_GLOBAL) */
#if defined(MIDI_MAP_V2_IMPL) || !defined(__arm__)
static inline __attribute__((always_inline)) uint8_t midi_map_scope_decode(uint8_t lo7, uint8_t hi7) {
    if ((lo7 & 0x7Fu) == 0x7Fu && (hi7 & 0x7Fu) == 0x7Fu) return MM_SCOPE_GLOBAL;
    uint16_t slot = (uint16_t)(((uint16_t)(hi7 & 0x7Fu) << 7) | (lo7 & 0x7Fu));
    return (slot < 150u) ? (uint8_t)slot : MM_SCOPE_GLOBAL;
}

static inline __attribute__((always_inline)) void midi_map_scope_encode(uint8_t scope, uint8_t *lo7, uint8_t *hi7) {
    if (scope >= 150u) {
        *lo7 = 0x7Fu;
        *hi7 = 0x7Fu;
    } else {
        *lo7 = (uint8_t)(scope & 0x7Fu);
        *hi7 = (uint8_t)((scope >> 7) & 0x01u);
    }
}

/* 1 when active_slot has at least one per-preset mapping matching incoming message `m`. */
MM_COLD int midi_map_has_slot_override(const midi_map_entry_t *map, const uint8_t *scope,
                                       uint16_t count, const midi_map_msg_t *m, uint8_t active_slot) {
    for (uint16_t i = 0u; i < count; i++) {
        if (scope[i] == active_slot && midi_map_matches(&map[i], m)) return 1;
    }
    return 0;
}

#ifndef __arm__
/* Index of the next active mapping from `from` answering `m` on `active_slot`, or -1.
 * Per-preset mappings on `active_slot` shadow Global mappings on the same incoming control. */
static inline int midi_map_next_match_scoped(const midi_map_entry_t *map, const uint8_t *scope,
                                             uint16_t count, const midi_map_msg_t *m, uint8_t active_slot, int from) {
    uint8_t want = midi_map_has_slot_override(map, scope, count, m, active_slot) ? active_slot : MM_SCOPE_GLOBAL;
    for (uint16_t i = (from < 0) ? 0u : (uint16_t)from; i < count; i++) {
        if (scope[i] == want && midi_map_matches(&map[i], m)) return (int)i;
    }
    return -1;
}
#endif

/* Physical MIDI channel used when sending LED feedback back to a controller (omni -> ch 0). */
static inline __attribute__((always_inline)) uint8_t midi_map_led_phys_ch(const midi_map_entry_t *e) {
    return (e->channel == MM_CHANNEL_ANY) ? 0u : (uint8_t)(e->channel & 0x0Fu);
}

/* 1 when a per-preset mapping on `active_slot` owns the physical LED `(type, phys_ch, num)`. */
static inline __attribute__((always_inline)) int midi_map_led_overridden(const midi_map_entry_t *map, const uint8_t *scope,
                                                                         uint16_t count, uint8_t type, uint8_t phys_ch, uint8_t num,
                                                                         uint8_t active_slot) {
    for (uint16_t j = 0u; j < count; j++) {
        if (scope[j] != active_slot) continue;
        if (map[j].msg_type == type && map[j].number == num
            && (map[j].channel == MM_CHANNEL_ANY || (map[j].channel & 0x0Fu) == phys_ch)) {
            return 1;
        }
    }
    return 0;
}

/* 1 when entry `idx` is active for LED feedback on `active_slot`. */
static inline __attribute__((always_inline)) int midi_map_led_entry_active(const midi_map_entry_t *map, const uint8_t *scope,
                                                                           uint16_t count, uint16_t idx, uint8_t active_slot) {
    if (idx >= count) return 0;
    if (scope[idx] == active_slot) return 1;
    if (scope[idx] != MM_SCOPE_GLOBAL) return 0;
    const midi_map_entry_t *e = &map[idx];
    return !midi_map_led_overridden(map, scope, count, e->msg_type, midi_map_led_phys_ch(e), e->number, active_slot);
}

MM_COLD void midi_map_run_mode_scoped(const midi_map_entry_t *map, const uint8_t *scope, uint16_t count,
                                      uint8_t active_slot, const midi_map_msg_t *m, uint8_t mode,
                                      uint8_t val, int pressed, uint8_t origin, midi_map_run_fn run, void *ctx) {
    uint8_t want = midi_map_has_slot_override(map, scope, count, m, active_slot) ? active_slot : MM_SCOPE_GLOBAL;
    for (uint16_t i = 0u; i < count; i++) {
        if (scope[i] == want && midi_map_matches(&map[i], m) && midi_map_press_mode(&map[i]) == mode) {
            run(&map[i], val, pressed, origin, ctx);
        }
    }
}

/* Scoped dispatch with per-preset shadowing and active-slot-guarded tap/hold timing. */
MM_COLD void midi_map_dispatch_scoped(const midi_map_entry_t *map, const uint8_t *scope, uint16_t count,
                                      uint8_t active_slot, midi_press_t *presses, const midi_map_msg_t *m,
                                      uint32_t now, uint8_t origin, midi_map_run_fn run, void *ctx) {
    int timed = 0;
    uint8_t want = midi_map_has_slot_override(map, scope, count, m, active_slot) ? active_slot : MM_SCOPE_GLOBAL;
    for (uint16_t i = 0u; i < count; i++) {
        if (scope[i] != want || !midi_map_matches(&map[i], m)) continue;
        if (midi_map_press_mode(&map[i]) == MM_PRESS_ANY) run(&map[i], m->value, m->pressed, origin, ctx);
        else timed = 1;
    }
    midi_press_t *slot = 0;
    for (uint8_t k = 0; k < MIDI_PRESS_MAX; k++) {
        midi_press_t *p = &presses[k];
        if (p->used && p->type == m->type && p->channel == m->channel && p->number == m->number) { slot = p; break; }
    }
    if (!timed) {
        /* Clear any tracked press on release even when the new preset overrides this control with a non-timed action. */
        if (!m->pressed && slot) slot->used = 0u;
        return;
    }
    if (m->pressed) {
        if (!slot) {
            midi_press_t *oldest = &presses[0];
            for (uint8_t k = 0; k < MIDI_PRESS_MAX; k++) {
                if (!presses[k].used) { oldest = &presses[k]; break; }
                if ((uint32_t)(now - presses[k].since) > (uint32_t)(now - oldest->since)) oldest = &presses[k];
            }
            slot = oldest;
        } else if (slot->held && slot->active_slot == active_slot) {
            return;
        }
        slot->used = 1u; slot->type = m->type; slot->channel = m->channel; slot->number = m->number;
        slot->held = 0u; slot->since = now; slot->origin = origin; slot->active_slot = active_slot;
        return;
    }
    if (!slot) return;
    slot->used = 0u;
    if (!slot->held && slot->active_slot == active_slot && (uint32_t)(now - slot->since) < MIDI_HOLD_TICKS) {
        midi_map_run_mode_scoped(map, scope, count, active_slot, m, MM_PRESS_TAP, 127u, 1, origin, run, ctx);
    }
}

/* Scoped 100 Hz tick: fires hold mappings only if the pedal is still on the preset where the hold began. */
MM_COLD void midi_map_tick_scoped(const midi_map_entry_t *map, const uint8_t *scope, uint16_t count,
                                  uint8_t active_slot, midi_press_t *presses, uint32_t now,
                                  midi_map_run_fn run, void *ctx) {
    for (uint8_t k = 0; k < MIDI_PRESS_MAX; k++) {
        midi_press_t *p = &presses[k];
        if (!p->used) continue;
        if (p->active_slot != active_slot) {
            p->used = 0u;
            continue;
        }
        if (p->held || (uint32_t)(now - p->since) < MIDI_HOLD_TICKS) continue;
        p->held = 1u;
        midi_map_msg_t m = { p->type, p->channel, p->number, 127u, 1u };
        midi_map_run_mode_scoped(map, scope, count, active_slot, &m, MM_PRESS_HOLD, 127u, 1, p->origin, run, ctx);
    }
}

/* Inserts/updates `e` in `entry_scope` (`MM_SCOPE_GLOBAL` or `0..149`). Returns index, or -1 if full. */
MM_COLD int midi_map_put_scoped(midi_map_entry_t *map, uint8_t *scope, uint16_t *count, uint16_t max,
                                const midi_map_entry_t *e, uint8_t entry_scope) {
    for (uint16_t i = 0u; i < *count; i++) {
        midi_map_entry_t *o = &map[i];
        if (scope[i] == entry_scope && o->msg_type == e->msg_type && o->channel == e->channel
            && o->number == e->number && midi_map_same_function(o, e)) {
            *o = *e;
            return (int)i;
        }
    }
    if (*count >= max) return -1;
    uint16_t idx = *count;
    map[idx] = *e;
    scope[idx] = entry_scope;
    *count = (uint16_t)(idx + 1u);
    return (int)idx;
}

/* ALT + button pedal learn in the v2 scoped table: always Global (`MM_SCOPE_GLOBAL`). */
MM_COLD int midi_map_learn_slot_scoped(midi_map_entry_t *map, uint8_t *scope, uint16_t *count, uint16_t max,
                                       uint8_t type, uint8_t ch, uint8_t num, uint8_t slot, int *added) {
    *added = 0;
    for (uint16_t i = 0u; i < *count; i++) {
        midi_map_entry_t *e = &map[i];
        if (scope[i] == MM_SCOPE_GLOBAL && e->msg_type == type && e->number == num
            && (e->channel == ch || e->channel == MM_CHANNEL_ANY) && e->action == MM_ACT_SELECT_SLOT) {
            e->arg0 = slot & 0x7Fu;
            e->arg1 = (uint8_t)((e->arg1 & MM_ARG1_PRESS_MASK) | ((slot >> 7) & 0x01u));
            return (int)i;
        }
    }
    if (*count >= max) return -1;
    uint16_t idx = *count;
    midi_map_entry_t *e = &map[idx];
    e->msg_type = type;
    e->channel  = (type == MM_TYPE_MMC) ? MM_CHANNEL_ANY : (uint8_t)(ch & 0x0Fu);
    e->number   = num & 0x7Fu;
    e->action   = MM_ACT_SELECT_SLOT;
    e->arg0     = slot & 0x7Fu;
    e->arg1     = (uint8_t)((slot >> 7) & 0x01u);
    scope[idx]  = MM_SCOPE_GLOBAL;
    *count      = (uint16_t)(idx + 1u);
    *added      = 1;
    return (int)idx;
}
#endif /* MIDI_MAP_V2_IMPL || !__arm__ */

#endif
