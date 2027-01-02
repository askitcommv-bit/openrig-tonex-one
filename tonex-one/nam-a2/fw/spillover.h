#ifndef TONEX_SPILLOVER_H
#define TONEX_SPILLOVER_H

/* Delay / Reverb instance assignment and orphaned-tail spillover (fw v1.3.77, #100).
 *
 * Delay and Reverb each own up to FX_TIME_INSTANCES (2) hardware effect instances (buffers + last
 * active parameters) in slot_blocks order. When switching presets with Trails ON:
 *   - An instance the new preset plays runs in its block during the active chain (spill_play).
 *   - Any instance NOT present in the new preset (e.g. Delay+Reverb -> dry preset, or 2 Delays ->
 *     1 Delay) keeps its delay-line memory sizing in spillover_assign_time_fx() and finishes
 *     ringing out at the end of the active chain via spillover_finish_tails() using the outgoing
 *     preset's last_dly / last_rev parameters with input_en = 0.
 *   - A tail that can't ring out is sent out (spill_send_out): it fades over a few blocks and gives its
 *     instance back. That goes for one whose instance the new preset needs with other settings
 *     (spillover_in_the_way: read at another time, its echoes would jump), and for one the processor has
 *     no time for next to the new preset (spill_too_much). */

#include <stddef.h>
#include <stdint.h>

#include "dsp_math.h"
#include "fx.h"
#include "fx_run.h"
#include "sw_fade.h"

#define TIME_INST_NONE 0xFFu

/* The tails, as bits and indices: delay instances, then reverb instances */
#define SPILL_TAILS     (2 * FX_TIME_INSTANCES)
#define SPILL_DELAY(k)  (k)
#define SPILL_REVERB(k) (FX_TIME_INSTANCES + (k))

static inline int spill_has_tail(int t) {
    return t < FX_TIME_INSTANCES ? fx_delay_has_tail(t) : fx_reverb_has_tail(t - FX_TIME_INSTANCES);
}

/* Would instance `k`, ringing with the settings `last`, jump when it plays `b`? ext_p: b's settings besides
 * its knobs. */
static inline int spill_delay_jumps(const fx_block_t *b, const uint8_t ext_p[4], const fx_run_t *last, int k) {
    if (!fx_delay_has_tail(k)) return 0;
    const uint8_t sub = fx_sub_model(b->model);
    return sub != fx_sub_model(last->model) || b->p[0] != last->p[0] ||
           (sub == FXDLY_TWIN && ext_p[3] != fx_delay_spacing(k));
}
static inline int spill_reverb_jumps(const fx_block_t *b, const fx_run_t *last, int k) {
    return fx_reverb_has_tail(k) && fx_sub_model(b->model) != fx_sub_model(last->model);
}

/* Which instance each Delay, Reverb and Pitch block of a chain gets: by slot, the first Delay dly_pref and
 * the first Reverb rev_pref */
static inline void spillover_map(const fx_block_t *fx, uint8_t dly_pref, uint8_t rev_pref,
                                 uint8_t time_inst[FX_NUM_BLOCKS]) {
    static const uint8_t slot_blocks[FX_ASSIGNABLE_SLOTS] = {
        FX_GATE, FX_COMP, FX_DRIVE, FX_EQ, FX_MOD, FX_DELAY, FX_REVERB, FX_PITCH, FX_FILTER, FX_MOD2
    };
    uint8_t n_dly = 0u, n_rev = 0u, n_pitch = 0u;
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
            const uint8_t first = (cat == FXCAT_DELAY) ? dly_pref : (cat == FXCAT_REVERB) ? rev_pref : 0u;
            time_inst[blk] = (uint8_t)((*n ^ first) & 1u);
        }
        (*n)++;
    }
}

static inline void spillover_assign_time_fx(const fx_block_t *fx, const mtap_cfg_t *mt,
                                            uint8_t trails_en,
                                            const fx_run_t last_dly[FX_TIME_INSTANCES],
                                            uint8_t dly_pref, uint8_t rev_pref,
                                            uint8_t time_inst[FX_NUM_BLOCKS]) {
    uint8_t dly_used_mask = 0u;
    uint32_t dly_need[FX_TIME_INSTANCES] = { 0u, 0u };
    spillover_map(fx, dly_pref, rev_pref, time_inst);
    for (uint8_t blk = 0u; blk < FX_NUM_BLOCKS; blk++) {
        const uint8_t inst = time_inst[blk];
        if (inst == TIME_INST_NONE || fx_effective_cat(blk, fx[blk].model) != FXCAT_DELAY) continue;
        dly_used_mask |= (uint8_t)(1u << inst);
        int tail = trails_en && fx_delay_has_tail(inst);
        if (fx[blk].enabled || !tail) fx_set_mtap(inst, mtap_find(mt, blk));
        if (fx[blk].enabled) dly_need[inst] = fx_delay_need(&fx[blk], inst);
        else if (tail)       dly_need[inst] = fx_delay_need(&last_dly[inst].set, inst);
    }
    for (uint8_t k = 0u; k < FX_TIME_INSTANCES; k++) {
        if (!(dly_used_mask & (1u << k)) && trails_en && fx_delay_has_tail(k)) {
            dly_need[k] = fx_delay_need(&last_dly[k].set, k);
        }
    }
    fx_set_delay_needs(dly_need[0], dly_need[1]);
}

/* The tails that ring in an instance the chain `fx` needs with other settings */
static inline uint8_t spillover_in_the_way(const fx_block_t *fx, const uint8_t (*ext_p)[4], uint8_t dly_pref, uint8_t rev_pref,
                                           const fx_run_t last_dly[FX_TIME_INSTANCES],
                                           const fx_run_t last_rev[FX_TIME_INSTANCES]) {
    uint8_t inst[FX_NUM_BLOCKS], m = 0u;
    spillover_map(fx, dly_pref, rev_pref, inst);
    for (uint8_t b = 0u; b < FX_NUM_BLOCKS; b++) {
        const uint8_t cat = fx_effective_cat(b, fx[b].model), k = inst[b];
        if (k == TIME_INST_NONE || !fx[b].enabled) continue;
        if (cat == FXCAT_DELAY && spill_delay_jumps(&fx[b], ext_p[b], &last_dly[k], k)) m |= (uint8_t)(1u << SPILL_DELAY(k));
        if (cat == FXCAT_REVERB && spill_reverb_jumps(&fx[b], &last_rev[k], k)) m |= (uint8_t)(1u << SPILL_REVERB(k));
    }
    return m;
}

/* On a preset switch with Trails ON: gives the Delays and Reverbs of the new preset the instances where
 * the fewest tails are in the way. A single one that would be in the way on both goes to the other one,
 * where the older tail rings. On the switch path only (never mid-note during normal editing). */
static inline void spillover_update_prefs(const fx_block_t *fx, const uint8_t (*ext_p)[4], uint8_t trails_en,
                                          const fx_run_t last_dly[FX_TIME_INSTANCES],
                                          const fx_run_t last_rev[FX_TIME_INSTANCES],
                                          uint8_t *dly_pref, uint8_t *rev_pref) {
    if (!trails_en) return;
    const uint8_t d = *dly_pref & 1u, r = *rev_pref & 1u;
    const uint8_t stay = spillover_in_the_way(fx, ext_p, d, r, last_dly, last_rev);
    const uint8_t swap = spillover_in_the_way(fx, ext_p, d ^ 1u, r ^ 1u, last_dly, last_rev);
    for (int rev = 0; rev < 2; rev++) {
        const int at = rev * FX_TIME_INSTANCES;
        int n = 0;
        for (uint8_t b = 0u; b < FX_NUM_BLOCKS; b++) n += fx_effective_cat(b, fx[b].model) == (rev ? FXCAT_REVERB : FXCAT_DELAY);
        const int a = ((stay >> at) & 1) + ((stay >> (at + 1)) & 1), b = ((swap >> at) & 1) + ((swap >> (at + 1)) & 1);
        if (b < a || (n == 1 && a)) *(rev ? rev_pref : dly_pref) ^= 1u;
    }
}

/* The tails that ring now. A tail is heard at its block's place in the chain, where it goes on into the
 * blocks after it, or behind the whole chain, once its block is off or gone with its preset. It sounds
 * different there when an amp or a split lane comes after its block, so it goes over on a ramp. */
typedef struct {
    float    at[SPILL_TAILS];       /* 0: at its place in the chain, 1: behind the chain */
    float    gl[SPILL_TAILS];       /* stereo output gain (split lane + block vol) behind the chain */
    float    gr[SPILL_TAILS];
    uint8_t  gain_set;              /* bit t: gl[t] and gr[t] captured from active chain */
    uint8_t  left[SPILL_TAILS];     /* on its way out: blocks to go, else 0 */
    uint8_t  of[SPILL_TAILS];       /* ... of how many */
    uint8_t  ends;                  /* the ones that end with their block, as bits */
    uint32_t cost[SPILL_TAILS];     /* what each one behind the chain took in the last block, else 0 */
    float    t0, t1;                /* the chain's own fade over this block (phase, sw_fade.h) */
    uint8_t  fading;                /* it fades, or is silent */
    uint8_t  ran;                   /* the ones the chain played in this block, as bits */
    uint8_t  going;                 /* l and r hold their share behind the chain */
    float    l[DSP_MAX_BLOCK_SIZE], r[DSP_MAX_BLOCK_SIZE];
} spill_t;

static inline void spill_set_gain(spill_t *s, int t, float gl, float gr) {
    s->gl[t] = gl;
    s->gr[t] = gr;
    s->gain_set |= (uint8_t)(1u << t);
}

/* t0, t1: a preset switch fades the whole chain, tails excepted, from t0 to t1; 1, 1 when it doesn't */
static inline void spill_begin(spill_t *s, float t0, float t1) {
    s->t0     = t0;
    s->t1     = t1;
    s->fading = (t0 < 1.0f || t1 < 1.0f);
    s->ran    = 0u;
    s->going  = 0u;
}

/* A chain that fades hands its tails over in step: they sound on at one level, as what is heard of them
 * in the chain and behind it adds up. Where that takes a tail at `from`: */
static inline float spill_along(const spill_t *s, float from) {
    if (s->t1 < s->t0) return 1.0f - (1.0f - from) * s->t1 / s->t0;
    return (s->t0 < 1.0f) ? from * (1.0f - s->t1) / (1.0f - s->t0) : 0.0f;
}

static inline void spill_run(int t, float l[DSP_MAX_BLOCK_SIZE], float r[DSP_MAX_BLOCK_SIZE], const fx_run_t *b, int input_en) {
    if (t < FX_TIME_INSTANCES) fx_process_delay_trails(t, l, r, b, input_en);
    else                       fx_process_reverb_trails(t - FX_TIME_INSTANCES, l, r, b, input_en);
}

/* Is the block of tail `t` settled in the chain? Then it just plays: spill_run() and its bit in `ran`. */
static inline int spill_settled(const spill_t *s, int t, int on) { return on && s->at[t] == 0.0f && !s->fading; }

/* A Delay / Reverb block that isn't, at its place in the chain. `b`: the settings it plays with.
 * `gl`, `gr`: downstream stereo gain of this block's lane (e.g. Split A/B merge level/pan/phase and
 * block output volume), so moving a tail behind the chain never jumps in level or bleeds across outputs (#195). */
static inline DSP_ALWAYS_INLINE void spill_play(spill_t *s, int t, float l[DSP_MAX_BLOCK_SIZE], float r[DSP_MAX_BLOCK_SIZE],
                              const fx_run_t *b, int on, int input_en, float gl, float gr) {
    const float step = (float)DSP_BLOCK_SIZE * FX_ONOFF_STEP;
    if (!spill_has_tail(t)) {
        s->at[t] = 0.0f;
        spill_set_gain(s, t, gl, gr);
        if (!on) return;
    }
    const float from = s->at[t];
    if (from == 0.0f) spill_set_gain(s, t, gl, gr);
    float to = on ? from - step : from + step;
    if (on && s->fading) to = spill_along(s, from);
    to = (to < 0.0f) ? 0.0f : (to > 1.0f) ? 1.0f : to;
    if (!on && from >= 1.0f) return; /* spillover_finish_tails() plays it */
    float dl[DSP_MAX_BLOCK_SIZE], dr[DSP_MAX_BLOCK_SIZE];
    __builtin_memcpy(dl, l, (size_t)DSP_BLOCK_SIZE * sizeof(float));
    __builtin_memcpy(dr, r, (size_t)DSP_BLOCK_SIZE * sizeof(float));
    spill_run(t, l, r, b, input_en);
    const float side = ((s->ends >> t) & 1u) ? 0.0f : 1.0f;
    const float tgl  = ((s->gain_set >> t) & 1u) ? s->gl[t] : gl;
    const float tgr  = ((s->gain_set >> t) & 1u) ? s->gr[t] : gr;
    if (!s->going) {
        __builtin_memset(s->l, 0, sizeof(s->l));
        __builtin_memset(s->r, 0, sizeof(s->r));
    }
    for (int i = 0; i < DSP_BLOCK_SIZE; i++) {
        const float g = sw_fade_shape(from + (to - from) * (float)(i + 1) * DSP_BLK_INV);
        const float wl = g * (l[i] - dl[i]), wr = g * (r[i] - dr[i]);
        s->l[i] += side * wl * tgl;
        s->r[i] += side * wr * tgr;
        if (!on || !s->fading) { /* else the chain's own fade sees to it here */
            l[i] -= wl;
            r[i] -= wr;
        }
    }
    s->at[t]  = to;
    if (to == 0.0f) spill_set_gain(s, t, gl, gr);
    s->ran   |= (uint8_t)(1u << t);
    s->going  = 1u;
}

/* The tails that ring behind the chain, as bits */
static inline uint8_t spill_behind(const spill_t *s) {
    uint8_t m = 0u;
    for (int t = 0; t < SPILL_TAILS; t++) m |= (uint8_t)((s->cost[t] != 0u) << t);
    return m;
}

static inline void spill_let_go(spill_t *s, int t) {
    s->left[t] = 0u;
    s->ends     &= (uint8_t)~(1u << t);
    s->gain_set &= (uint8_t)~(1u << t);
    if (t < FX_TIME_INSTANCES) fx_delay_let_go(t);
    else                       fx_reverb_request_clear(t - FX_TIME_INSTANCES);
}

/* Sends the tails in `mask` out over `blocks` blocks. One that is going already isn't held up. */
static inline void spill_send_out(spill_t *s, uint8_t mask, int blocks) {
    for (int t = 0; t < SPILL_TAILS; t++) {
        if (!((mask >> t) & 1u) || !spill_has_tail(t)) continue;
        if (s->left[t] && s->left[t] <= blocks) continue;
        /* from where its fade is now */
        s->of[t]   = s->left[t] ? (uint8_t)((s->of[t] * blocks + s->left[t] - 1) / s->left[t]) : (uint8_t)blocks;
        s->left[t] = (uint8_t)blocks;
    }
}

/* The new preset needs the instances of the tails in `mask`: those that ring behind the chain are sent
 * out over `blocks` blocks, those that sound only in the chain go with it. */
static inline void spill_make_room(spill_t *s, uint8_t mask, int blocks) {
    const uint8_t behind = spill_behind(s);
    spill_send_out(s, mask & behind, blocks);
    s->ends = 0u;
    for (int t = 0; t < SPILL_TAILS; t++) {
        if (((mask & ~behind) >> t) & 1u && s->at[t] == 0.0f) s->ends |= (uint8_t)(1u << t);
    }
}

/* Behind the chain, into its output: the tails no block of it plays, and the ones that are going over.
 * clock: measures what each one takes. */
static inline DSP_ALWAYS_INLINE void spillover_finish_tails(spill_t *s, uint8_t trails_en, float bl[DSP_MAX_BLOCK_SIZE], float br[DSP_MAX_BLOCK_SIZE],
                                          const fx_run_t last_dly[FX_TIME_INSTANCES],
                                          const fx_run_t last_rev[FX_TIME_INSTANCES], uint32_t (*clock)(void)) {
    for (int t = 0; t < SPILL_TAILS; t++) {
        s->cost[t] = 0u;
        if (!trails_en || ((s->ran >> t) & 1u) || !spill_has_tail(t)) {
            if (!((s->ran >> t) & 1u) || !trails_en) {
                s->at[t] = 0.0f;
                s->gain_set &= (uint8_t)~(1u << t);
            }
            s->left[t] = 0u;
            continue;
        }
        if ((s->ends >> t) & 1u) {
            spill_let_go(s, t);
            continue;
        }
        const uint32_t c0 = clock();
        const int k = t % FX_TIME_INSTANCES;
        float tl[DSP_MAX_BLOCK_SIZE], tr[DSP_MAX_BLOCK_SIZE];
        __builtin_memset(tl, 0, (size_t)DSP_BLOCK_SIZE * sizeof(float));
        __builtin_memset(tr, 0, (size_t)DSP_BLOCK_SIZE * sizeof(float));
        s->at[t] = 1.0f;
        /* Render the orphaned tail on silent temp buffers so it never ducks or ingests the live chain,
         * then mix it into bl/br at its captured split-lane / block output gain (#195). */
        spill_run(t, tl, tr, t < FX_TIME_INSTANCES ? &last_dly[k] : &last_rev[k], 0);
        const float gl = ((s->gain_set >> t) & 1u) ? s->gl[t] : 1.0f;
        const float gr = ((s->gain_set >> t) & 1u) ? s->gr[t] : 1.0f;
        if (s->left[t]) {
            const float per = 1.0f / ((float)s->of[t] * (float)DSP_BLOCK_SIZE);
            float at = (float)s->left[t] * (float)DSP_BLOCK_SIZE * per;
            for (int i = 0; i < DSP_BLOCK_SIZE; i++) {
                at -= per;
                const float g = sw_fade_shape(at > 0.0f ? at : 0.0f);
                bl[i] += tl[i] * (g * gl);
                br[i] += tr[i] * (g * gr);
            }
            if (--s->left[t] == 0u) spill_let_go(s, t);
        } else {
            for (int i = 0; i < DSP_BLOCK_SIZE; i++) {
                bl[i] += tl[i] * gl;
                br[i] += tr[i] * gr;
            }
        }
        s->cost[t] = (clock() - c0) | 1u;
    }
    if (!s->going || !trails_en) return;
    for (int i = 0; i < DSP_BLOCK_SIZE; i++) {
        bl[i] += s->l[i];
        br[i] += s->r[i];
    }
}

/* Old tails play on top of the preset in use, and a heavy preset may leave no time for them: the DAC runs
 * dry then, and all of the sound stutters for as long as they ring. Which ones have to go for a block to
 * fit? The costliest first, as few as it takes. busy: a block's time now, in cycles; fits: what it may
 * take; cost: each tail's part of it, 0 for one that isn't playing. */
static inline uint8_t spill_too_much(uint32_t busy, uint32_t fits, const uint32_t cost[SPILL_TAILS]) {
    uint8_t m = 0u;
    while (busy > fits) {
        int top = -1;
        for (int t = 0; t < SPILL_TAILS; t++) {
            if (cost[t] && !((m >> t) & 1u) && (top < 0 || cost[t] > cost[top])) top = t;
        }
        if (top < 0) break;
        m |= (uint8_t)(1u << top);
        busy = busy > cost[top] ? busy - cost[top] : 0u;
    }
    return m;
}

/* ... and how many blocks they may take over it: every block runs over by busy - fits cycles, and the DAC
 * has `reserve` cycles of sound to spare. A third of that stays untouched. */
#define SPILL_OUT_MIN 3u
#define SPILL_OUT_MAX ((8u * 48u) / (uint32_t)DSP_BLOCK_SIZE) /* 8 ms */
static inline int spill_out_blocks(uint32_t busy, uint32_t fits, uint32_t reserve) {
    const uint32_t over = busy > fits ? busy - fits : 1u;
    const uint32_t n = (reserve - reserve / 3u) / over;
    const uint32_t mx = SPILL_OUT_MAX;
    return (int)(n < SPILL_OUT_MIN ? SPILL_OUT_MIN : n > mx ? mx : n);
}

#endif /* TONEX_SPILLOVER_H */
