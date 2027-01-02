/* How OpenRig sets the pedal's knobs, settings and preset, and how the pedal reports them back
 * (v1.3.46): SysEx only, both ways, so no Control Change or Program Change on the USB cable means
 * anything to the pedal unless the user mapped it (midi_map.h).
 *
 *   app -> pedal  0x26 SET_PARAM    F0 7D 4E 32 26 <param> <value 0..127> F7
 *                 0x27 SELECT_SLOT  F0 7D 4E 32 27 <slot 0..15> F7
 *   pedal -> app  0x5D PARAM        F0 7D 4E 32 5D <param> <value> F7  (a change made on the pedal)
 *                 0x5E SLOT         F0 7D 4E 32 5E <slot> F7           (preset selected on the pedal)
 *
 * The parameter ids are the CC numbers older firmware took on channel 1, so a mapping (action 7,
 * MM_ACT_SET_KNOB_CC) and older apps keep the same numbers. Before v1.3.46 these were plain
 * CC 14..36 and Program Change 0..15, live for any controller on any channel.
 * Kept apart from main.c so the host tests check the messages (fw/tests/test_midi_map.c). */
#ifndef PARAM_SYSEX_H
#define PARAM_SYSEX_H

#include <stdint.h>

/* OpenRig's own SysEx starts F0 7D 4E 32 (7D = the non-commercial manufacturer id, then "N2"). */
static inline int sysex_is_openrig(const uint8_t *s, int len) {
    return len >= 5 && s[0] == 0xF0u && s[1] == 0x7Du && s[2] == 0x4Eu && s[3] == 0x32u;
}

/* REBOOT TO SDP, exactly as OpenRig and the flash tools send it: F0 7D 4E 32 7F 'S' 'D' 'P' F7.
 * Checked while the editor commands aren't loaded yet (early boot, or a failed SDRAM start), so a
 * stuck pedal can still be re-flashed; the header check keeps foreign SysEx out (v1.3.47). */
static inline int sysex_is_sdp_reboot(const uint8_t *s, int len) {
    return len == 9 && sysex_is_openrig(s, len) && s[4] == 0x7Fu && s[5] == 0x53u && s[6] == 0x44u && s[7] == 0x50u
        && s[8] == 0xF7u;
}

#define SYSEX_SET_PARAM    0x26u
#define SYSEX_SELECT_SLOT  0x27u
#define SYSEX_REPORT_PARAM 0x5Du
#define SYSEX_REPORT_SLOT  0x5Eu

enum {
    PARAM_GAIN = 14, PARAM_BASS = 15, PARAM_MID = 16, PARAM_TREBLE = 17, PARAM_VOLUME = 18,
    PARAM_BYPASS = 19,          /* >= 64 bypassed */
    PARAM_ROUTE = 20,           /* < 32 / < 96 / else */
    PARAM_COLOR = 21,           /* 0..7 */
    PARAM_USB_REAMP = 22,
    PARAM_VOL_FOLLOWS_KNOB = 23,
    PARAM_HP_BOOST = 24,
    PARAM_INPUT_TRIM = 25,
    PARAM_STOMP_MODE = 26,      /* < 30 / < 60 / < 88 / < 114 / else: modes 0..4 */
    PARAM_AB_SLOT_A = 27, PARAM_AB_SLOT_B = 28,
    PARAM_TRAILS = 29,
    PARAM_TUNER = 30, PARAM_TUNER_HOLD = 31, PARAM_TUNER_MUTE = 32,
    PARAM_FREEZE = 33,          /* >= 64 held */
    PARAM_STOMP_HOLD = 34,
    PARAM_PB_FOCUS = 35,        /* block 0..FX_NUM_BLOCKS-1 */
    PARAM_KILL_DRY = 36,
    /* v1.3.51 output modes (out_route.h). A mode set while the preset follows Global changes the
     * Global value (every Global preset); while it is Per preset, only that preset. */
    PARAM_OUT_USB = 37,         /* 0 Stereo amp, 1 L amp · R dry, 2 Stereo dry, 3 Off */
    PARAM_OUT_HP = 38,          /* 0..2 as USB, 3 Off */
    PARAM_OUT_USB_OWN = 39,     /* >= 64: this preset keeps its own USB mode (else Global) */
    PARAM_OUT_HP_OWN = 40,      /* >= 64: this preset keeps its own Headphones mode */
    PARAM_HP_MIX = 41,          /* >= 64: computer playback plays on the headphones (pedal setting) */
    /* v1.3.60 global Output Limiter (GitHub #46): stereo-linked peak limiter before output clip */
    PARAM_OUT_LIM_EN = 42,      /* >= 64: enabled (global, persisted in header sector) */
    PARAM_OUT_LIM_CEIL = 43,    /* 0..127 -> -12.7..0.0 dBFS in 0.1 dB steps (default 117 = -1.0 dB) */
    /* v1.3.70 Pedal Lock (chadt927), v1.3.74 a knob lock: the 4 knobs do nothing (ALT and the
     * footswitch work), for a pedal run from MIDI; hold ALT 3 s on the pedal toggles it */
    PARAM_PEDAL_LOCK = 44,      /* < 43 off, else knobs locked (persisted); reported 0 / 64 */
    /* v1.4.6 (#202, #209): opt-in soft parameter takeover and hardware analog input pad */
    PARAM_KNOB_PICKUP = 45,     /* >= 64: Soft Takeover / Pickup mode ON, < 64: Jump mode OFF (default 0) */
    PARAM_INPUT_PAD = 46,       /* >= 64: Hardware Analog Input Pad ON, < 64: OFF (default 0) */
    /* v1.4.37: per-preset OUTPUT block 180 deg phase invert (anti-feedback for acoustic rigs) */
    PARAM_OUT_PHASE = 47,       /* >= 64: Invert 180 deg, < 64: Normal (0 deg) */
    /* v1.4.43 (#202): global differential balanced mono on the physical 1/4" TRS output */
    PARAM_OUT_BAL_MONO = 48,    /* >= 64: Balanced Mono ON (Tip = +S, Ring = -S), < 64: Stereo OFF */
    /* v1.4.45 (#197): optional separate global Left & Right analog output levels */
    PARAM_OUT_LR_SPLIT = 49,    /* >= 64: separate L/R analog trim ON (global, persisted), < 64: Linked OFF */
    PARAM_OUT_LEVEL_L = 50,     /* 0=Mute, 1..95=-36..0 dB, 96=0.0 dB unity (default), 97..127=0..+6 dB */
    PARAM_OUT_LEVEL_R = 51,     /* 0=Mute, 1..95=-36..0 dB, 96=0.0 dB unity (default), 97..127=0..+6 dB */
    PARAM_FIRST = PARAM_GAIN, PARAM_LAST = PARAM_OUT_LEVEL_R
};

/* Knob lock 0 / 1 <-> PARAM_PEDAL_LOCK value. v1.3.70-73 had a third level at 86-127 (the footswitch
 * too); it reads as locked now. On is reported as 64, which those firmwares and their apps read as
 * the knob level, and which an app sends to lock knobs on either. */
static inline uint8_t param_pedal_lock_from_value(uint8_t v) {
    return (v < 43u) ? 0u : 1u;
}
static inline uint8_t param_pedal_lock_value(uint8_t lock) {
    return lock ? 64u : 0u;
}

/* Footswitch mode 0..4 (A/B, Stomp, Extended Cycle, Looper, Pedalboard) <-> PARAM_STOMP_MODE value.
 * The value reported is one that reads back as the same mode. */
static inline uint8_t param_stomp_mode_from_value(uint8_t v) {
    return (v < 30u) ? 0u : ((v < 60u) ? 1u : ((v < 88u) ? 2u : ((v < 114u) ? 3u : 4u)));
}
static inline uint8_t param_stomp_mode_value(uint8_t mode) {
    switch (mode) {
    case 0u: return 0u;
    case 1u: return 45u;
    case 2u: return 75u;
    case 3u: return 100u;
    default: return 127u; /* Mode 4: Pedalboard */
    }
}

/* Output routing 0 stereo wet, 1 wet left / dry right, 2 test riff <-> PARAM_ROUTE value. */
static inline uint8_t param_route_from_value(uint8_t v) { return (v < 32u) ? 0u : ((v < 96u) ? 1u : 2u); }
static inline uint8_t param_route_value(uint8_t route) { return (route == 0u) ? 0u : ((route == 1u) ? 64u : 127u); }

#define PARAM_REPORT_LEN    8u
#define SLOT_REPORT_LEN     7u
#define SLOT_REPORT_MAX_LEN 8u

/* The pedal's report of one parameter (8 bytes into `out`). */
static inline void param_report_sysex(uint8_t out[PARAM_REPORT_LEN], uint8_t param, uint8_t value) {
    out[0] = 0xF0u; out[1] = 0x7Du; out[2] = 0x4Eu; out[3] = 0x32u;
    out[4] = SYSEX_REPORT_PARAM; out[5] = param & 0x7Fu; out[6] = value & 0x7Fu; out[7] = 0xF7u;
}

/* The pedal's report of the selected preset (7 bytes for slot 0..127, 8 bytes for slot >= 128). */
static inline int slot_report_sysex_ext(uint8_t out[SLOT_REPORT_MAX_LEN], uint16_t slot) {
    out[0] = 0xF0u; out[1] = 0x7Du; out[2] = 0x4Eu; out[3] = 0x32u;
    out[4] = SYSEX_REPORT_SLOT;
    out[5] = (uint8_t)(slot & 0x7Fu);
    if (slot >= 128u) {
        out[6] = (uint8_t)((slot >> 7) & 0x7Fu);
        out[7] = 0xF7u;
        return 8;
    }
    out[6] = 0xF7u;
    return 7;
}

/* Legacy 7-byte helper for callers passing slot 0..127. */
static inline void slot_report_sysex(uint8_t out[SLOT_REPORT_LEN], uint8_t slot) {
    out[0] = 0xF0u; out[1] = 0x7Du; out[2] = 0x4Eu; out[3] = 0x32u;
    out[4] = SYSEX_REPORT_SLOT; out[5] = slot & 0x7Fu; out[6] = 0xF7u;
}

#endif
