#ifndef TONEX_FS_OPTS_H
#define TONEX_FS_OPTS_H

#include <stdint.h>

#define FS_TRIG_RELEASE        0u
#define FS_TRIG_PRESS_CHORD    1u
#define FS_TRIG_PRESS_INSTANT  2u
#define FS_TRIG_MAX            2u

#define FS_ACTIVE_BYPASS       0u
#define FS_ACTIVE_NO_BYPASS    1u
#define FS_ACTIVE_RELOAD       2u
#define FS_ACTIVE_MAX          2u

#define FS_CYCLE_CUSTOM        0u
#define FS_CYCLE_CURRENT_BANK  1u
#define FS_CYCLE_BANK_MIN      2u
#define FS_CYCLE_BANK_MAX      15u
#define FS_CYCLE_MAX           FS_CYCLE_BANK_MAX

/* Full-size TONEX Pedal (ik129) EXT CONTROL jack hardware mode (persisted in persist_v16c_t). */
#define EXT_JACK_EXP_PEDAL     0u /* Continuous TRS Expression Pedal (default, #183) */
#define EXT_JACK_SW1_NO        1u /* Single Momentary Footswitch (Normally Open, Tip -> Sleeve) */
#define EXT_JACK_SW1_NC        2u /* Single Momentary Footswitch (Normally Closed, Tip opens) */
#define EXT_JACK_SW1_LATCH     3u /* Single Latching Footswitch (Tip toggle triggers on each edge) */
#define EXT_JACK_SW2_NO        4u /* Dual TRS Momentary Footswitch (Tip = Ext 1, Ring = Ext 2; NO) */
#define EXT_JACK_SW2_NC        5u /* Dual TRS Momentary Footswitch (Tip = Ext 1, Ring = Ext 2; NC) */
#define EXT_JACK_SW2_LATCH     6u /* Dual TRS Latching Footswitch (Tip = Ext 1, Ring = Ext 2; Latch) */
#define EXT_JACK_MODE_MAX      6u

/* 100 Hz ticks (4 ticks = 40 ms) to allow A+B / B+C chords before firing on press. */
#define FS_PRESS_CHORD_TICKS   4u

/* 150 slots / 15 = 10 banks on ToneX One (matches OpenRig app BANK_SIZE). */
#define FS_TONEX_ONE_BANK_SIZE 15u

enum {
    FS_ACTIVE_DEC_NONE = 0,
    FS_ACTIVE_DEC_TOGGLE_BYPASS = 1,
    FS_ACTIVE_DEC_UNBYPASS = 2,
    FS_ACTIVE_DEC_RELOAD = 3
};

typedef struct {
    uint8_t btn;   /* 0..2 = pending FS A/B/C, 0xFF = none */
    uint8_t ticks; /* ticks held in FS_TRIG_PRESS_CHORD window */
} fs_ik129_pend_t;

static inline uint8_t fs_trigger_mode_sanitize(uint8_t v) {
    return (v <= FS_TRIG_MAX) ? v : FS_TRIG_RELEASE;
}

static inline uint8_t fs_active_action_sanitize(uint8_t v) {
    return (v <= FS_ACTIVE_MAX) ? v : FS_ACTIVE_BYPASS;
}

static inline uint8_t fs_cycle_bank_sanitize(uint8_t v) {
    if (v == FS_CYCLE_CURRENT_BANK || v == FS_CYCLE_BANK_MAX) return FS_CYCLE_CURRENT_BANK;
    if (v >= FS_CYCLE_BANK_MIN && v < FS_CYCLE_BANK_MAX) return v;
    return FS_CYCLE_CUSTOM;
}

static inline uint8_t fs_ext_jack_mode_sanitize(uint8_t v) {
    return (v <= EXT_JACK_MODE_MAX) ? v : EXT_JACK_EXP_PEDAL;
}

static inline uint8_t fs_cycle_bank_limit(uint8_t ext_cycle_bank) {
    uint8_t s = fs_cycle_bank_sanitize(ext_cycle_bank);
    if (s == FS_CYCLE_CUSTOM) return 0u;
    if (s == FS_CYCLE_CURRENT_BANK) return FS_TONEX_ONE_BANK_SIZE;
    return s;
}

static inline void fs_ik129_pend_reset(fs_ik129_pend_t *p) {
    p->btn = 0xFFu;
    p->ticks = 0u;
}

/* Looper mode always keeps B+C (STOP ALL) and 1s clear-loop holds regardless of trigger mode.
 * Stomp mode (stomp_mode == 1) disables bank chords and holds so stomping A+B toggles both
 * assigned blocks immediately with 0 ms latency and holding Freeze never trips Tuner/Bypass. */
static inline int fs_ik129_chords_enabled(uint8_t trigger_mode, uint8_t stomp_mode) {
    if (stomp_mode == 1u) return 0;
    return (stomp_mode == 3u) || (trigger_mode != FS_TRIG_PRESS_INSTANT);
}

static inline int fs_ik129_holds_enabled(uint8_t trigger_mode, uint8_t stomp_mode) {
    if (stomp_mode == 1u) return 0;
    return (stomp_mode == 3u) || (trigger_mode == FS_TRIG_RELEASE);
}

static inline uint8_t fs_ik129_popcount3(uint8_t m) {
    return (uint8_t)(((m >> 0) & 1u) + ((m >> 1) & 1u) + ((m >> 2) & 1u));
}

static inline uint8_t fs_ik129_first_bit3(uint8_t m) {
    if (m & 1u) return 0u;
    if (m & 2u) return 1u;
    if (m & 4u) return 2u;
    return 0xFFu;
}

/* Advances the TONEX Pedal press-trigger state machine by one 10 ms tick (non-Looper mode).
 * cur_mask / prev_mask / consumed_mask: bit 0 = FS_A, bit 1 = FS_B, bit 2 = FS_C.
 * Returns 0..2 to fire that footswitch right now, or -1 if nothing fires on this tick.
 * *consume_mask receives bits whose g_btn_consumed flag must be set to prevent double-firing. */
static inline int fs_ik129_press_step(fs_ik129_pend_t *pend,
                                      uint8_t cur_mask,
                                      uint8_t prev_mask,
                                      uint8_t consumed_mask,
                                      uint8_t trigger_mode,
                                      uint8_t stomp_mode,
                                      int tuner_active,
                                      int chord_active,
                                      int chord_fired_this_tick,
                                      uint8_t *consume_mask) {
    *consume_mask = 0u;
    cur_mask &= 0x07u;
    prev_mask &= 0x07u;
    consumed_mask &= 0x07u;

    if (stomp_mode == 1u || stomp_mode == 3u || trigger_mode == FS_TRIG_RELEASE) {
        fs_ik129_pend_reset(pend);
        return -1;
    }

    uint8_t uncons_cur = (uint8_t)(cur_mask & (uint8_t)(~consumed_mask) & 0x07u);
    uint8_t edge = (uint8_t)(uncons_cur & (uint8_t)(~prev_mask) & 0x07u);

    if (tuner_active) {
        fs_ik129_pend_reset(pend);
        if (!chord_fired_this_tick && !chord_active && edge != 0u) {
            *consume_mask = cur_mask;
            return (int)fs_ik129_first_bit3(edge);
        }
        return -1;
    }

    if (trigger_mode == FS_TRIG_PRESS_INSTANT) {
        if (pend->btn < 3u) {
            uint8_t pbit = (uint8_t)(1u << pend->btn);
            uint8_t fired = pend->btn;
            fs_ik129_pend_reset(pend);
            if ((uncons_cur & pbit) != 0u) {
                *consume_mask = (uint8_t)(pbit | edge);
                return (int)fired;
            }
        }
        fs_ik129_pend_reset(pend);
        if (edge != 0u) {
            *consume_mask = edge;
            return (int)fs_ik129_first_bit3(edge);
        }
        return -1;
    }

    /* FS_TRIG_PRESS_CHORD: hold a single unconsumed switch for FS_PRESS_CHORD_TICKS (40 ms) so
     * A+B / B+C bank chords cancel cleanly; already-consumed held switches do not block a foot-roll
     * onto the next switch, and quick taps (< 40 ms) fire early on release. */
    uint8_t n_active = fs_ik129_popcount3(uncons_cur);
    if (chord_fired_this_tick || chord_active || n_active >= 2u) {
        fs_ik129_pend_reset(pend);
        *consume_mask = uncons_cur;
        return -1;
    }

    if (pend->btn < 3u) {
        uint8_t pbit = (uint8_t)(1u << pend->btn);
        if ((uncons_cur & pbit) == 0u) {
            uint8_t fired = pend->btn;
            fs_ik129_pend_reset(pend);
            *consume_mask = pbit;
            if (n_active == 1u && edge == uncons_cur) {
                pend->btn = fs_ik129_first_bit3(edge);
                pend->ticks = 0u;
            }
            return (int)fired;
        }
        pend->ticks++;
        if (pend->ticks >= FS_PRESS_CHORD_TICKS) {
            uint8_t fired = pend->btn;
            fs_ik129_pend_reset(pend);
            *consume_mask = pbit;
            return (int)fired;
        }
        return -1;
    }

    if (n_active == 1u && edge == uncons_cur) {
        pend->btn = fs_ik129_first_bit3(edge);
        pend->ticks = 0u;
    }
    return -1;
}

static inline int fs_ik129_active_decision(uint8_t active_action, uint8_t is_bypassed) {
    switch (fs_active_action_sanitize(active_action)) {
        case FS_ACTIVE_NO_BYPASS:
            return is_bypassed ? FS_ACTIVE_DEC_UNBYPASS : FS_ACTIVE_DEC_NONE;
        case FS_ACTIVE_RELOAD:
            return FS_ACTIVE_DEC_RELOAD;
        default:
            return FS_ACTIVE_DEC_TOGGLE_BYPASS;
    }
}

/* Returns next valid slot in active_slot's 15-slot bank (capped to the first N slots when
 * ext_cycle_bank is 2..14), or -1 if no other valid slot exists in that range. */
static inline int fs_tonex_one_bank_next(uint8_t active_slot, uint8_t total_slots,
                                         uint8_t ext_cycle_bank,
                                         int (*is_valid)(int slot)) {
    uint8_t limit = fs_cycle_bank_limit(ext_cycle_bank);
    if (limit == 0u || total_slots == 0u || active_slot >= total_slots || !is_valid) return -1;
    uint8_t bank_start = (uint8_t)((active_slot / FS_TONEX_ONE_BANK_SIZE) * FS_TONEX_ONE_BANK_SIZE);
    uint8_t rem = (uint8_t)(total_slots - bank_start);
    uint8_t bank_len = (rem < FS_TONEX_ONE_BANK_SIZE) ? rem : FS_TONEX_ONE_BANK_SIZE;
    uint8_t eff_len = (limit < bank_len) ? limit : bank_len;
    uint8_t pos = (uint8_t)(active_slot - bank_start);
    if (pos >= eff_len) {
        for (uint8_t i = 0u; i < eff_len; i++) {
            uint8_t cand = (uint8_t)(bank_start + i);
            if (is_valid((int)cand)) return (int)cand;
        }
        return -1;
    }
    for (uint8_t step = 1u; step < eff_len; step++) {
        uint8_t cand = (uint8_t)(bank_start + ((pos + step) % eff_len));
        if (is_valid((int)cand)) return (int)cand;
    }
    return -1;
}

/* Returns step index 0..15 for the 4-LED indicator, or -1 if active_slot is outside the Current Bank range. */
static inline int fs_tonex_one_ext_led_step(uint8_t ext_cycle_bank, uint8_t ext_step, uint8_t active_slot) {
    uint8_t limit = fs_cycle_bank_limit(ext_cycle_bank);
    if (limit != 0u) {
        uint8_t pos = (uint8_t)(active_slot % FS_TONEX_ONE_BANK_SIZE);
        return (pos < limit) ? (int)pos : -1;
    }
    return (int)ext_step;
}

#endif /* TONEX_FS_OPTS_H */
