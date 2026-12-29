/* Pure, host-testable expression pedal state machine for the full-size TONEX Pedal (ik129)
 * EXT CONTROL TRS jack.
 *
 * Confirmed hardware mapping from #183 (RT1061, both boards):
 *   Physical Tip  : GPIO_AD_B1_01 (ADC1 IN6), ~3.3-3.5 kOhm PCB series resistor
 *   Physical Ring : GPIO_AD_B1_00 (ADC1 IN5), ~3.3-3.5 kOhm PCB series resistor
 *   Plug detect   : GPIO_B1_11 (GPIO2 bit 27), high = plugged in, low = empty
 *
 * Under the RT1061 22 kOhm pull-up (pad 0xF000), a 0-Ohm short to Sleeve (TS mono plug or
 * momentary footswitch) reads ~551-577 due to the PCB series resistor. EXP_RING_MIN (800) and
 * EXP_RING_LOST_MIN (700) sit cleanly above that shorted floor while still accepting 10-100 kOhm
 * expression pedals (5 kOhm connects cleanly too, capping near ~0.82 with default 0.72 ratio).
 *
 * Both polarities are supported symmetrically by swapping which pin gets the 22 kOhm pull-up:
 *   EXP_POL_RING_SUP (0): Ring (AD_B1_00) = supply, Tip (AD_B1_01) = wiper (Roland/Boss/IK)
 *   EXP_POL_TIP_SUP  (1): Tip  (AD_B1_01) = supply, Ring (AD_B1_00) = wiper (Yamaha/M-Audio)
 *
 * Normalization is ratiometric (wiper / supply) so pot resistance and pull-up tolerance cancel.
 * The initial toe ratio matches ~1122/1533 (0.72) and auto-widens smoothly up to 0.985.
 */
#ifndef TONEX_EXP_PEDAL_H
#define TONEX_EXP_PEDAL_H

#include <stdint.h>
#ifdef __arm__
#include "cold.h"
#define EXP_FN COLD_TEXT static
#else
#define EXP_FN static inline
#endif

#define EXP_POL_RING_SUP        0u
#define EXP_POL_TIP_SUP         1u

#define EXP_RING_MIN            800u
#define EXP_RING_MAX            3600u
#define EXP_RING_LOST_MIN       700u
#define EXP_RING_LOST_MAX       3700u
#define EXP_TIP_OVER_RING       160u
#define EXP_TIE_MARGIN          48u
#define EXP_WRONG_POL_DROP      250u

#define EXP_CONNECT_TICKS       30u   /* ~300 ms continuous valid plug + supply at 100 Hz */
#define EXP_RING_BAD_TICKS      5u    /* 50 ms invalid supply before disconnect */

#define EXP_MIN_RATIO_DEFAULT   0.015f
#define EXP_MAX_RATIO_DEFAULT   0.72f
#define EXP_MAX_RATIO_CEIL      0.985f

#define EXP_RING_ALPHA          0.08f
#define EXP_TIP_ALPHA           0.35f

#define EXP_DEADBAND_REST       0.008f
#define EXP_DEADBAND_ACTIVE     0.003f
#define EXP_ACTIVE_TICKS        60u

#define EXP_END_LO              0.004f
#define EXP_END_HI              0.996f

typedef struct {
    uint8_t  connected;
    uint8_t  stable_ticks;
    uint8_t  ring_bad_ticks;
    uint8_t  active_ticks;
    uint8_t  pol;
    uint16_t sup_ref;
    float    ring_f;
    float    tip_f;
    float    max_ratio;
    float    last_pos;
} exp_pedal_t;

static inline void exp_pedal_reset_conn(exp_pedal_t *e) {
    e->connected      = 0u;
    e->stable_ticks   = 0u;
    e->ring_bad_ticks = 0u;
    e->active_ticks   = 0u;
    e->pol            = EXP_POL_RING_SUP;
    e->sup_ref        = 0u;
    e->ring_f         = 0.0f;
    e->tip_f          = 0.0f;
    e->max_ratio      = EXP_MAX_RATIO_DEFAULT;
    e->last_pos       = 0.0f;
}

static inline void exp_pedal_init(exp_pedal_t *e) {
    if (!e) return;
    exp_pedal_reset_conn(e);
}

/* Chooses the better polarity from a pair of 22 kOhm pull-up probe readings.
 * Returns 1 if at least one orientation looks like a real TRS pot (not a TS plug or switch). */
EXP_FN int exp_pedal_probe_pick(
    uint16_t ring_sup_a,
    uint16_t tip_wip_a,
    uint16_t tip_sup_b,
    uint16_t ring_wip_b,
    uint8_t *pol_out,
    uint16_t *wip_out,
    uint16_t *sup_out
) {
    int a_ok = (ring_sup_a >= EXP_RING_MIN && ring_sup_a <= EXP_RING_MAX &&
                (uint32_t)tip_wip_a <= (uint32_t)ring_sup_a + EXP_TIP_OVER_RING);
    int b_ok = (tip_sup_b >= EXP_RING_MIN && tip_sup_b <= EXP_RING_MAX &&
                (uint32_t)ring_wip_b <= (uint32_t)tip_sup_b + EXP_TIP_OVER_RING);

    if (!a_ok && !b_ok) return 0;

    uint8_t pol;
    if (a_ok && !b_ok) {
        pol = EXP_POL_RING_SUP;
    } else if (b_ok && !a_ok) {
        pol = EXP_POL_TIP_SUP;
    } else if (tip_sup_b > (uint32_t)ring_sup_a + EXP_TIE_MARGIN) {
        pol = EXP_POL_TIP_SUP;
    } else {
        pol = EXP_POL_RING_SUP;
    }

    if (pol_out) *pol_out = pol;
    if (pol == EXP_POL_TIP_SUP) {
        if (wip_out) *wip_out = ring_wip_b;
        if (sup_out) *sup_out = tip_sup_b;
    } else {
        if (wip_out) *wip_out = tip_wip_a;
        if (sup_out) *sup_out = ring_sup_a;
    }
    return 1;
}

EXP_FN float exp_pedal_norm(exp_pedal_t *e) {
    if (!(e->ring_f > 1.0f)) return 0.0f;
    float ratio = e->tip_f / e->ring_f;
    if (ratio < 0.0f) ratio = 0.0f;
    if (ratio > e->max_ratio) {
        e->max_ratio = (ratio < EXP_MAX_RATIO_CEIL) ? ratio : EXP_MAX_RATIO_CEIL;
    }
    float span = e->max_ratio - EXP_MIN_RATIO_DEFAULT;
    if (span < 0.1f) span = 0.1f;
    float pos = (ratio - EXP_MIN_RATIO_DEFAULT) / span;
    if (!(pos > EXP_END_LO)) return 0.0f;
    if (pos >= EXP_END_HI) return 1.0f;
    return pos;
}

/* Advances the expression pedal state machine by dt_ticks (at 100 Hz / 10 ms per tick)
 * with explicit polarity tracking and wrong-polarity toe-tie recovery.
 * Returns 1 and writes *pos_out (0.0 .. 1.0) only when a connected pedal moves beyond deadband.
 * Never emits on plug-in, boot, or unplug. */
EXP_FN int exp_pedal_step_pol(
    exp_pedal_t *e,
    int plug_high,
    uint8_t pol,
    uint16_t wip_adc,
    uint16_t sup_adc,
    uint8_t dt_ticks,
    float *pos_out
) {
    if (!e || dt_ticks == 0u) return 0;

    if (!plug_high) {
        exp_pedal_reset_conn(e);
        return 0;
    }

    int tip_valid = ((uint32_t)wip_adc <= (uint32_t)sup_adc + EXP_TIP_OVER_RING);

    if (!e->connected) {
        int ring_ok = (sup_adc >= EXP_RING_MIN && sup_adc <= EXP_RING_MAX);
        if (!ring_ok || !tip_valid) {
            e->stable_ticks = 0u;
            e->ring_f       = 0.0f;
            e->tip_f        = 0.0f;
            return 0;
        }
        if (e->pol != pol) {
            e->pol          = pol;
            e->stable_ticks = 0u;
            e->ring_f       = 0.0f;
            e->tip_f        = 0.0f;
        }
        if (e->stable_ticks == 0u) {
            e->ring_f = (float)sup_adc;
            e->tip_f  = (float)wip_adc;
        } else {
            e->ring_f += EXP_RING_ALPHA * ((float)sup_adc - e->ring_f);
            e->tip_f  += EXP_TIP_ALPHA  * ((float)wip_adc - e->tip_f);
        }
        uint32_t next_stable = (uint32_t)e->stable_ticks + (uint32_t)dt_ticks;
        e->stable_ticks = (next_stable >= 255u) ? 255u : (uint8_t)next_stable;
        if (e->stable_ticks >= EXP_CONNECT_TICKS) {
            e->connected      = 1u;
            e->ring_bad_ticks = 0u;
            e->active_ticks   = 0u;
            e->sup_ref        = (uint16_t)e->ring_f;
            e->max_ratio      = EXP_MAX_RATIO_DEFAULT;
            e->last_pos       = exp_pedal_norm(e);
        }
        return 0;
    }

    int ring_lost = (sup_adc < EXP_RING_LOST_MIN || sup_adc > EXP_RING_LOST_MAX);
    int wrong_pol = (e->sup_ref > EXP_WRONG_POL_DROP &&
                     (uint32_t)sup_adc + EXP_WRONG_POL_DROP < (uint32_t)e->sup_ref);
    if (ring_lost || !tip_valid || wrong_pol) {
        uint32_t next_bad = (uint32_t)e->ring_bad_ticks + (uint32_t)dt_ticks;
        e->ring_bad_ticks = (next_bad >= 255u) ? 255u : (uint8_t)next_bad;
        if (e->ring_bad_ticks >= EXP_RING_BAD_TICKS) {
            exp_pedal_reset_conn(e);
        }
        return 0;
    }

    e->ring_bad_ticks = 0u;
    e->ring_f += EXP_RING_ALPHA * ((float)sup_adc - e->ring_f);
    e->tip_f  += EXP_TIP_ALPHA  * ((float)wip_adc - e->tip_f);
    if ((uint16_t)e->ring_f > e->sup_ref) e->sup_ref = (uint16_t)e->ring_f;

    float pos = exp_pedal_norm(e);
    if (e->active_ticks > dt_ticks) e->active_ticks = (uint8_t)(e->active_ticks - dt_ticks);
    else e->active_ticks = 0u;

    float th = (e->active_ticks > 0u) ? EXP_DEADBAND_ACTIVE : EXP_DEADBAND_REST;
    float d  = pos - e->last_pos;
    if (d < 0.0f) d = -d;

    int hit_end = ((pos == 0.0f && e->last_pos > 0.0f) || (pos == 1.0f && e->last_pos < 1.0f));
    if (d > th || hit_end) {
        e->last_pos     = pos;
        e->active_ticks = EXP_ACTIVE_TICKS;
        if (pos_out) *pos_out = pos;
        return 1;
    }
    return 0;
}

static inline int exp_pedal_step(
    exp_pedal_t *e,
    int plug_high,
    uint16_t tip_adc,
    uint16_t ring_adc,
    uint8_t dt_ticks,
    float *pos_out
) {
    return exp_pedal_step_pol(e, plug_high, EXP_POL_RING_SUP, tip_adc, ring_adc, dt_ticks, pos_out);
}

/* ---- External Single / Dual Footswitch state machine on EXT CONTROL jack (FW v1.4.41) ----
 * Both Tip and Ring use the RT1061 22 kOhm pull-up (0xF000):
 *   Open contact   -> ~4091 (> EXT_SW_HI_TH = 2600)
 *   Closed contact -> ~551-577 (< EXT_SW_LO_TH = 1400) due to ~3.4 kOhm PCB series resistor.
 * On plug-in or mode change, waits EXT_SW_SETTLE_TICKS (150 ms at 100 Hz) to learn the resting
 * contact state so plugging in, booting, or switching modes never false-triggers. */
#include "fs_opts.h"

#define EXT_SW_LO_TH          1400u
#define EXT_SW_HI_TH          2600u
#define EXT_SW_SETTLE_TICKS   15u  /* 150 ms at 100 Hz before edges arm */
#define EXT_SW_DEBOUNCE_TICKS 2u   /* 20 ms debounced contact change */

typedef struct {
    uint8_t mode;
    uint8_t armed;
    uint8_t settle_ticks;
    uint8_t closed;     /* bit 0 = Tip (Ext FS 1), bit 1 = Ring (Ext FS 2) */
    uint8_t pressed;    /* logical momentary pressed mask (for Freeze release on unplug/mode change) */
    uint8_t cand_state; /* pending debounced closed mask */
    uint8_t cand_ticks[2];
} ext_sw_t;

static inline void ext_sw_init(ext_sw_t *s) {
    if (!s) return;
    s->mode          = EXT_JACK_EXP_PEDAL;
    s->armed         = 0u;
    s->settle_ticks  = 0u;
    s->closed        = 0u;
    s->pressed       = 0u;
    s->cand_state    = 0u;
    s->cand_ticks[0] = 0u;
    s->cand_ticks[1] = 0u;
}

/* Advances the external footswitch state machine by dt_ticks (at 100 Hz: 1 for Single, 2 for Dual).
 * Writes bitmask of newly pressed switches (bit 0 = Tip / Ext FS 1, bit 1 = Ring / Ext FS 2) to
 * *press_mask and newly released momentary switches to *rel_mask. */
EXP_FN void ext_sw_step(
    ext_sw_t *s,
    uint8_t mode,
    int plug_high,
    uint16_t tip_adc,
    uint16_t ring_adc,
    uint8_t dt_ticks,
    uint8_t *press_mask,
    uint8_t *rel_mask
) {
    if (press_mask) *press_mask = 0u;
    if (rel_mask)   *rel_mask   = 0u;
    if (!s || dt_ticks == 0u) return;

    mode = fs_ext_jack_mode_sanitize(mode);
    uint8_t leave_rel = s->pressed;
    if (s->mode == EXT_JACK_SW1_LATCH) leave_rel |= 1u;
    else if (s->mode == EXT_JACK_SW2_LATCH) leave_rel |= 3u;
    if (!plug_high || mode == EXT_JACK_EXP_PEDAL) {
        if (leave_rel && rel_mask) *rel_mask = leave_rel;
        ext_sw_init(s);
        s->mode = mode;
        return;
    }

    if (s->mode != mode) {
        if (leave_rel && rel_mask) *rel_mask = leave_rel;
        ext_sw_init(s);
        s->mode = mode;
    }

    uint8_t n_ch = (mode >= EXT_JACK_SW2_NO) ? 2u : 1u;
    uint8_t is_nc = (mode == EXT_JACK_SW1_NC || mode == EXT_JACK_SW2_NC) ? 1u : 0u;
    uint8_t is_latch = (mode == EXT_JACK_SW1_LATCH || mode == EXT_JACK_SW2_LATCH) ? 1u : 0u;
    uint16_t adcs[2] = { tip_adc, ring_adc };

    uint8_t raw_closed = s->closed;
    for (uint8_t ch = 0u; ch < n_ch; ch++) {
        uint8_t bit = (uint8_t)(1u << ch);
        if (adcs[ch] < EXT_SW_LO_TH) raw_closed |= bit;
        else if (adcs[ch] > EXT_SW_HI_TH) raw_closed &= (uint8_t)~bit;
    }

    if (!s->armed) {
        s->closed = raw_closed;
        s->cand_state = raw_closed;
        s->cand_ticks[0] = 0u;
        s->cand_ticks[1] = 0u;
        uint32_t next_s = (uint32_t)s->settle_ticks + (uint32_t)dt_ticks;
        s->settle_ticks = (next_s >= 255u) ? 255u : (uint8_t)next_s;
        if (s->settle_ticks >= EXT_SW_SETTLE_TICKS) {
            s->armed = 1u;
            /* Never fire on plug-in; record resting logical state cleanly. */
            s->pressed = 0u;
        }
        return;
    }

    for (uint8_t ch = 0u; ch < n_ch; ch++) {
        uint8_t bit = (uint8_t)(1u << ch);
        uint8_t cur_c = (uint8_t)(s->closed & bit);
        uint8_t new_c = (uint8_t)(raw_closed & bit);
        if (new_c == cur_c) {
            s->cand_state = (uint8_t)((s->cand_state & (uint8_t)~bit) | cur_c);
            s->cand_ticks[ch] = 0u;
            continue;
        }
        if ((uint8_t)(s->cand_state & bit) != new_c) {
            s->cand_state = (uint8_t)((s->cand_state & (uint8_t)~bit) | new_c);
            s->cand_ticks[ch] = 1u;
        } else if (s->cand_ticks[ch] < 255u) {
            s->cand_ticks[ch]++;
        }
        if (s->cand_ticks[ch] >= EXT_SW_DEBOUNCE_TICKS) {
            s->closed = (uint8_t)((s->closed & (uint8_t)~bit) | new_c);
            s->cand_ticks[ch] = 0u;
            if (is_latch) {
                if (press_mask) *press_mask |= bit;
            } else {
                uint8_t now_pressed = is_nc ? (new_c == 0u) : (new_c != 0u);
                if (now_pressed) {
                    s->pressed |= bit;
                    if (press_mask) *press_mask |= bit;
                } else {
                    s->pressed &= (uint8_t)~bit;
                    if (rel_mask) *rel_mask |= bit;
                }
            }
        }
    }
}

#endif /* TONEX_EXP_PEDAL_H */
