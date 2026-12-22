#ifndef TONEX_SPILLOVER_H
#define TONEX_SPILLOVER_H

/* Delay / Reverb instance assignment and orphaned-tail spillover (fw v1.3.77, #100).
 *
 * Delay and Reverb each own up to FX_TIME_INSTANCES (2) hardware effect instances (buffers + last
 * active parameters) in slot_blocks order. When switching presets with Trails ON:
 *   - Any instance still assigned in the new preset (whether in the same slot or another slot,
 *     enabled or bypassed-with-trails) runs in its block during the active chain and sets its bit
 *     in dly_ran_mask / rev_ran_mask.
 *   - Any instance NOT present in the new preset (e.g. Delay+Reverb -> dry preset, or 2 Delays ->
 *     1 Delay) keeps its delay-line memory sizing in spillover_assign_time_fx() and finishes
 *     ringing out at the end of the active chain via spillover_finish_tails() using the outgoing
 *     preset's last_dly / last_rev parameters with input_en = 0. */

#include <stddef.h>
#include <stdint.h>

#include "fx.h"

#define TIME_INST_NONE 0xFFu

static inline __attribute__((optimize("Os"))) int spillover_block_is_linear(uint8_t blk, uint8_t cat) {
    return blk == FX_CAB1 || blk == FX_CAB2 || cat == FXCAT_EQ || cat == FXCAT_MOD || cat == FXCAT_MOD2
        || cat == FXCAT_DELAY || cat == FXCAT_REVERB;
}

static inline __attribute__((optimize("Os"))) void spillover_scan_lane_rev(const fx_block_t *fx, const uint8_t *ord, const uint8_t *lanes,
                                           int want_lane, int *seen_nl, uint16_t *mask) {
    for (int step = FX_NUM_BLOCKS - 1; step >= 0; step--) {
        uint8_t blk = ord[step];
        if (blk >= FX_NUM_BLOCKS) continue;
        if (want_lane >= 0 && lanes[blk] != (uint8_t)want_lane) continue;
        uint8_t cat = fx_effective_cat(blk, fx[blk].model);
        if (cat == FXCAT_DELAY || cat == FXCAT_REVERB) {
            if (!(*seen_nl)) *mask |= (uint16_t)(1u << blk);
        } else if (fx[blk].enabled && !spillover_block_is_linear(blk, cat)) {
            *seen_nl = 1;
        }
    }
}

/* Delay/Reverb blocks with no enabled non-linear block downstream on their path. */
static inline __attribute__((optimize("Os"))) uint16_t spillover_trails_mask(const fx_block_t *fx, const uint8_t *ord,
                                             const uint8_t *lanes, int split_en) {
    uint16_t mask = 0u;
    int nl_post = 0;
    if (!split_en) {
        spillover_scan_lane_rev(fx, ord, lanes, -1, &nl_post, &mask);
        return mask;
    }
    spillover_scan_lane_rev(fx, ord, lanes, LANE_POST, &nl_post, &mask);
    int nl_a = nl_post, nl_b = nl_post;
    spillover_scan_lane_rev(fx, ord, lanes, LANE_A, &nl_a, &mask);
    spillover_scan_lane_rev(fx, ord, lanes, LANE_B, &nl_b, &mask);
    int nl_pre = nl_post || nl_a || nl_b;
    spillover_scan_lane_rev(fx, ord, lanes, LANE_PRE, &nl_pre, &mask);
    return mask;
}

typedef struct {
    uint8_t clear_dly_mask;
    uint8_t clear_rev_mask;
    uint8_t orphan_dly_mask;
    uint8_t orphan_rev_mask;
} spillover_commit_t;

/* Plan commit-time instance preferences, buffer clears, and orphan snaps for trails-on switches.
 * Retires outgoing pre-nonlinear instances and prevents pre/post or mismatched-model contamination. */
COLD_TEXT static __attribute__((unused)) spillover_commit_t spillover_commit_plan(const fx_block_t *fx, uint8_t trails_en,
                                                       uint16_t new_trails_mask,
                                                       const fx_block_t last_dly[FX_TIME_INSTANCES],
                                                       const fx_block_t last_rev[FX_TIME_INSTANCES],
                                                       const uint8_t dly_is_post[FX_TIME_INSTANCES],
                                                       const uint8_t rev_is_post[FX_TIME_INSTANCES],
                                                       uint8_t *dly_pref, uint8_t *rev_pref) {
    spillover_commit_t out = { 0u, 0u, 0u, 0u };
    if (!trails_en) return out;
    static const uint8_t slot_blocks[FX_ASSIGNABLE_SLOTS] = {
        FX_GATE, FX_COMP, FX_DRIVE, FX_EQ, FX_MOD, FX_DELAY, FX_REVERB, FX_PITCH, FX_FILTER, FX_MOD2
    };
    uint8_t alive_dly[FX_TIME_INSTANCES], alive_rev[FX_TIME_INSTANCES];
    for (int k = 0; k < FX_TIME_INSTANCES; k++) {
        int ht_d = fx_delay_has_tail(k);
        int ht_r = fx_reverb_has_tail(k);
        alive_dly[k] = (uint8_t)(ht_d && dly_is_post[k]);
        alive_rev[k] = (uint8_t)(ht_r && rev_is_post[k]);
        if (!dly_is_post[k]) out.clear_dly_mask |= (uint8_t)(1u << k);
        if (!rev_is_post[k]) out.clear_rev_mask |= (uint8_t)(1u << k);
    }

    uint8_t dly_blks[2] = { 0u, 0u }, rev_blks[2] = { 0u, 0u };
    uint8_t n_dly = 0u, n_rev = 0u;
    for (int s = 0; s < FX_ASSIGNABLE_SLOTS; s++) {
        uint8_t blk = slot_blocks[s];
        uint8_t cat = fx_effective_cat(blk, fx[blk].model);
        if (cat == FXCAT_DELAY) {
            if (n_dly < 2u) dly_blks[n_dly] = blk;
            n_dly++;
        } else if (cat == FXCAT_REVERB) {
            if (n_rev < 2u) rev_blks[n_rev] = blk;
            n_rev++;
        }
    }

    uint8_t active_dly_mask = 0u;
    if (n_dly == 1u) {
        uint8_t blk = dly_blks[0];
        uint8_t p = *dly_pref & 1u, o = p ^ 1u;
        int inc_en = fx[blk].enabled != 0u;
        int inc_post = ((new_trails_mask >> blk) & 1u) != 0u;
        if (alive_dly[p] && (!inc_post || fx_sub_model(fx[blk].model) != fx_sub_model(last_dly[p].model))) {
            if (inc_en || !alive_dly[o] ||
                (inc_post && fx_sub_model(fx[blk].model) == fx_sub_model(last_dly[o].model))) {
                *dly_pref = o;
                p = o;
            }
        }
        if (inc_en) {
            if (!inc_post || !alive_dly[p] ||
                fx_sub_model(fx[blk].model) != fx_sub_model(last_dly[p].model)) {
                out.clear_dly_mask |= (uint8_t)(1u << p);
                alive_dly[p] = 0u;
            }
            active_dly_mask |= (uint8_t)(1u << p);
        }
    } else if (n_dly >= 2u) {
        for (uint8_t k = 0u; k < 2u; k++) {
            uint8_t blk = dly_blks[k];
            if (!fx[blk].enabled) continue;
            int inc_post = ((new_trails_mask >> blk) & 1u) != 0u;
            if (!inc_post || !alive_dly[k] ||
                fx_sub_model(fx[blk].model) != fx_sub_model(last_dly[k].model)) {
                out.clear_dly_mask |= (uint8_t)(1u << k);
                alive_dly[k] = 0u;
            }
            active_dly_mask |= (uint8_t)(1u << k);
        }
    }

    uint8_t active_rev_mask = 0u;
    if (n_rev == 1u) {
        uint8_t blk = rev_blks[0];
        uint8_t p = *rev_pref & 1u, o = p ^ 1u;
        int inc_en = fx[blk].enabled != 0u;
        int inc_post = ((new_trails_mask >> blk) & 1u) != 0u;
        if (alive_rev[p] && (!inc_post || fx_sub_model(fx[blk].model) != fx_sub_model(last_rev[p].model))) {
            if (inc_en || !alive_rev[o] ||
                (inc_post && fx_sub_model(fx[blk].model) == fx_sub_model(last_rev[o].model))) {
                *rev_pref = o;
                p = o;
            }
        }
        if (inc_en) {
            if (!inc_post || !alive_rev[p] ||
                fx_sub_model(fx[blk].model) != fx_sub_model(last_rev[p].model)) {
                out.clear_rev_mask |= (uint8_t)(1u << p);
                alive_rev[p] = 0u;
            }
            active_rev_mask |= (uint8_t)(1u << p);
        }
    } else if (n_rev >= 2u) {
        for (uint8_t k = 0u; k < 2u; k++) {
            uint8_t blk = rev_blks[k];
            if (!fx[blk].enabled) continue;
            int inc_post = ((new_trails_mask >> blk) & 1u) != 0u;
            if (!inc_post || !alive_rev[k] ||
                fx_sub_model(fx[blk].model) != fx_sub_model(last_rev[k].model)) {
                out.clear_rev_mask |= (uint8_t)(1u << k);
                alive_rev[k] = 0u;
            }
            active_rev_mask |= (uint8_t)(1u << k);
        }
    }

    for (uint8_t k = 0u; k < FX_TIME_INSTANCES; k++) {
        uint8_t bit = (uint8_t)(1u << k);
        if (alive_dly[k] && !(out.clear_dly_mask & bit) && !(active_dly_mask & bit)) {
            out.orphan_dly_mask |= bit;
        }
        if (alive_rev[k] && !(out.clear_rev_mask & bit) && !(active_rev_mask & bit)) {
            out.orphan_rev_mask |= bit;
        }
    }
    return out;
}

/* On a preset switch with Trails ON, pick the free instance for a single-instance Delay/Reverb
 * when the preferred instance still has a ringing tail and the incoming sub-model differs.
 * Called on the switch path only (never mid-note during normal editing). */
static inline void spillover_update_prefs(const fx_block_t *fx, uint8_t trails_en,
                                          const fx_block_t last_dly[FX_TIME_INSTANCES],
                                          const fx_block_t last_rev[FX_TIME_INSTANCES],
                                          uint8_t *dly_pref, uint8_t *rev_pref) {
    if (!trails_en) return;
    static const uint8_t slot_blocks[FX_ASSIGNABLE_SLOTS] = {
        FX_GATE, FX_COMP, FX_DRIVE, FX_EQ, FX_MOD, FX_DELAY, FX_REVERB, FX_PITCH, FX_FILTER, FX_MOD2
    };
    uint8_t n_dly = 0u, n_rev = 0u;
    uint8_t dly_blk = 0u, rev_blk = 0u;
    for (int s = 0; s < FX_ASSIGNABLE_SLOTS; s++) {
        uint8_t blk = slot_blocks[s];
        uint8_t cat = fx_effective_cat(blk, fx[blk].model);
        if (cat == FXCAT_DELAY) { dly_blk = blk; n_dly++; }
        else if (cat == FXCAT_REVERB) { rev_blk = blk; n_rev++; }
    }
    if (n_dly == 1u) {
        uint8_t p = *dly_pref & 1u, o = p ^ 1u;
        if (fx_delay_has_tail(p) &&
            fx_sub_model(fx[dly_blk].model) != fx_sub_model(last_dly[p].model)) {
            *dly_pref = o;
        }
    }
    if (n_rev == 1u) {
        uint8_t p = *rev_pref & 1u, o = p ^ 1u;
        if (fx_reverb_has_tail(p) &&
            fx_sub_model(fx[rev_blk].model) != fx_sub_model(last_rev[p].model)) {
            *rev_pref = o;
        }
    }
}

static inline void spillover_assign_time_fx(const fx_block_t *fx, const mtap_cfg_t *mt,
                                            uint8_t trails_en,
                                            const fx_block_t last_dly[FX_TIME_INSTANCES],
                                            uint8_t dly_pref, uint8_t rev_pref,
                                            uint8_t time_inst[FX_NUM_BLOCKS]) {
    static const uint8_t slot_blocks[FX_ASSIGNABLE_SLOTS] = {
        FX_GATE, FX_COMP, FX_DRIVE, FX_EQ, FX_MOD, FX_DELAY, FX_REVERB, FX_PITCH, FX_FILTER, FX_MOD2
    };
    uint8_t cnt_dly = 0u, cnt_rev = 0u;
    for (int s = 0; s < FX_ASSIGNABLE_SLOTS; s++) {
        uint8_t cat = fx_effective_cat(slot_blocks[s], fx[slot_blocks[s]].model);
        if (cat == FXCAT_DELAY) cnt_dly++;
        else if (cat == FXCAT_REVERB) cnt_rev++;
    }
    uint8_t n_dly = 0u, n_rev = 0u, n_pitch = 0u;
    uint8_t dly_used_mask = 0u;
    uint32_t dly_need[FX_TIME_INSTANCES] = { 0u, 0u };
    for (int b = 0; b < FX_NUM_BLOCKS; b++) time_inst[b] = TIME_INST_NONE;
    for (int s = 0; s < FX_ASSIGNABLE_SLOTS; s++) {
        uint8_t blk = slot_blocks[s];
        uint8_t cat = fx_effective_cat(blk, fx[blk].model);
        uint8_t *n = (cat == FXCAT_DELAY) ? &n_dly
                   : (cat == FXCAT_REVERB) ? &n_rev
                   : (cat == FXCAT_PITCH) ? &n_pitch
                   : NULL;
        if (!n) continue;
        if (*n < FX_TIME_INSTANCES) {
            uint8_t inst = *n;
            if (cat == FXCAT_DELAY && cnt_dly == 1u) inst = dly_pref & 1u;
            else if (cat == FXCAT_REVERB && cnt_rev == 1u) inst = rev_pref & 1u;
            time_inst[blk] = inst;
            if (cat == FXCAT_DELAY) {
                dly_used_mask |= (uint8_t)(1u << inst);
                int tail = trails_en && fx_delay_has_tail(inst);
                if (fx[blk].enabled || !tail) fx_set_mtap(inst, mtap_find(mt, blk));
                if (fx[blk].enabled) dly_need[inst] = fx_delay_need(&fx[blk], inst);
                else if (tail)       dly_need[inst] = fx_delay_need(&last_dly[inst], inst);
            }
        }
        (*n)++;
    }
    for (uint8_t k = 0u; k < FX_TIME_INSTANCES; k++) {
        if (!(dly_used_mask & (1u << k)) && trails_en && fx_delay_has_tail(k)) {
            dly_need[k] = fx_delay_need(&last_dly[k], k);
        }
    }
    fx_set_delay_needs(dly_need[0], dly_need[1]);
}

static inline void spillover_finish_tails(uint8_t trails_en, uint8_t dly_ran_mask, uint8_t rev_ran_mask,
                                          float bl[DSP_BLOCK_SIZE], float br[DSP_BLOCK_SIZE],
                                          const fx_block_t last_dly[FX_TIME_INSTANCES],
                                          const fx_block_t last_rev[FX_TIME_INSTANCES]) {
    if (!trails_en) return;
    for (int k = 0; k < FX_TIME_INSTANCES; k++) {
        if (!(dly_ran_mask & (1u << k)) && fx_delay_has_tail(k)) {
            fx_process_delay_trails(k, bl, br, &last_dly[k], 0);
        }
        if (!(rev_ran_mask & (1u << k)) && fx_reverb_has_tail(k)) {
            fx_process_reverb_trails(k, bl, br, &last_rev[k], 0);
        }
    }
}

#endif /* TONEX_SPILLOVER_H */
