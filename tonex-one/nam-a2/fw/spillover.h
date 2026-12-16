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
