/* midi_clock.h - 24-PPQN external MIDI Clock follower (v1.4.45, GitHub #193).
 *
 * Pure C header (no hardware dependencies, no libm, 0 B OCRAM when called from COLD_TEXT):
 *   - 0xFA (Start):    starts transport, resets beat tick counter, signals Beat One immediately.
 *   - 0xFB (Continue): resumes transport without resetting beat tick counter or Beat One.
 *   - 0xFC (Stop):     stops transport and clears interval window, leaving last BPM intact.
 *   - 0xF8 (Clock):    measures wrap-safe microsecond intervals in a 24-tick sliding window
 *                      (telescoping sum cancels USB packet jitter), fast-locks after 6 ticks
 *                      (1/4 beat), and outputs clamped BPM x10 (400..2400) via pure 32-bit math.
 */
#ifndef MIDI_CLOCK_H
#define MIDI_CLOCK_H

#include <stdint.h>
#include "tempo.h"

#define MIDI_RT_CLOCK      0xF8u
#define MIDI_RT_START      0xFAu
#define MIDI_RT_CONTINUE   0xFBu
#define MIDI_RT_STOP       0xFCu

#define MIDI_CLK_PPQN      24u
#define MIDI_CLK_WIN       24u     /* 1 quarter note sliding window */
#define MIDI_CLK_FAST_LOCK 6u      /* 1/4 beat fast initial lock */
#define MIDI_CLK_HYST_X10  3u      /* 0.3 BPM hysteresis deadband once locked */
#define MIDI_CLK_MIN_DT_US 8000u   /* > 312.5 BPM: reject glitch */
#define MIDI_CLK_MAX_DT_US 100000u /* < 25.0 BPM: timeout / pause */

typedef struct {
    uint32_t last_us;
    uint32_t win_dt[MIDI_CLK_WIN];
    uint32_t win_sum;
    uint16_t bpm_x10;
    uint8_t  win_pos;
    uint8_t  win_cnt;
    uint8_t  tick_in_beat;
    uint8_t  have_last;
    uint8_t  running;
    uint8_t  locked;
    int8_t   pend_cnt; /* signed directional pending count: +1 above, -1 below */
} midi_clock_t;

static inline void midi_clock_clear_window(midi_clock_t *mc) {
    mc->win_sum  = 0u;
    mc->win_pos  = 0u;
    mc->win_cnt  = 0u;
    mc->locked   = 0u;
    mc->pend_cnt = 0;
}

static inline void midi_clock_reset(midi_clock_t *mc) {
    mc->last_us      = 0u;
    mc->bpm_x10      = 0u;
    mc->tick_in_beat = 0u;
    mc->have_last    = 0u;
    mc->running      = 0u;
    midi_clock_clear_window(mc);
}

/* Feed one MIDI System Real-Time byte with a monotonic microsecond timestamp `now_us` (wrap-safe).
 * Sets `*out_beat_one` to 1 on 0xFA Start (0 otherwise), if non-NULL.
 * Writes clamped BPM x10 to `*out_bpm_x10` (if non-NULL) and returns 1 when the tracked BPM changes. */
static inline int midi_clock_feed(midi_clock_t *mc, uint8_t status, uint32_t now_us,
                                  uint16_t *out_bpm_x10, uint8_t *out_beat_one) {
    if (out_beat_one) *out_beat_one = 0u;

    if (status == MIDI_RT_START) {
        mc->running      = 1u;
        mc->tick_in_beat = 0u;
        mc->have_last    = 0u;
        midi_clock_clear_window(mc);
        if (out_beat_one) *out_beat_one = 1u;
        return 0;
    }
    if (status == MIDI_RT_CONTINUE) {
        mc->running   = 1u;
        mc->have_last = 0u;
        mc->locked    = 0u;
        mc->pend_cnt  = 0;
        return 0;
    }
    if (status == MIDI_RT_STOP) {
        mc->running   = 0u;
        mc->have_last = 0u;
        midi_clock_clear_window(mc);
        return 0;
    }
    if (status != MIDI_RT_CLOCK) {
        return 0;
    }

    if (mc->running) {
        uint8_t t = (uint8_t)(mc->tick_in_beat + 1u);
        mc->tick_in_beat = (t >= MIDI_CLK_PPQN) ? 0u : t;
    }

    if (!mc->have_last) {
        mc->last_us   = now_us;
        mc->have_last = 1u;
        return 0;
    }

    uint32_t dt_us = (uint32_t)(now_us - mc->last_us);
    mc->last_us = now_us;

    if (dt_us < MIDI_CLK_MIN_DT_US || dt_us > MIDI_CLK_MAX_DT_US) {
        midi_clock_clear_window(mc);
        return 0;
    }

    if (mc->win_cnt < MIDI_CLK_WIN) {
        mc->win_dt[mc->win_pos] = dt_us;
        mc->win_sum += dt_us;
        mc->win_cnt++;
    } else {
        mc->win_sum -= mc->win_dt[mc->win_pos];
        mc->win_dt[mc->win_pos] = dt_us;
        mc->win_sum += dt_us;
    }
    uint8_t next_pos = (uint8_t)(mc->win_pos + 1u);
    mc->win_pos = (next_pos >= MIDI_CLK_WIN) ? 0u : next_pos;

    if (mc->win_cnt < MIDI_CLK_FAST_LOCK) {
        return 0;
    }

    /* 24 PPQN: bpm_x10 = round(25,000,000 * win_cnt / win_sum).
     * Max numerator = 25,000,000 * 24 + 1,200,000 = 601,200,000 (fits in uint32_t). */
    uint32_t num = 25000000u * (uint32_t)mc->win_cnt + (mc->win_sum >> 1);
    uint16_t bpm = tempo_clamp_x10(num / mc->win_sum);
    if (!mc->locked) {
        mc->locked   = 1u;
        mc->pend_cnt = 0;
        mc->bpm_x10  = bpm;
        if (out_bpm_x10) *out_bpm_x10 = bpm;
        return 1;
    }
    uint16_t diff = (bpm > mc->bpm_x10) ? (uint16_t)(bpm - mc->bpm_x10) : (uint16_t)(mc->bpm_x10 - bpm);
    if (diff >= MIDI_CLK_HYST_X10) {
        int8_t dir = (bpm > mc->bpm_x10) ? 1 : -1;
        if (mc->pend_cnt == dir) {
            mc->pend_cnt = 0;
            mc->bpm_x10  = bpm;
            if (out_bpm_x10) *out_bpm_x10 = bpm;
            return 1;
        }
        mc->pend_cnt = dir;
    } else {
        mc->pend_cnt = 0;
    }
    return 0;
}

#endif /* MIDI_CLOCK_H */
