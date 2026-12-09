/* Which effect state a preset switch keeps (v1.3.50).
 *
 * With trails on, the switch fade sits at the first Delay / Reverb of each path (dsp.c,
 * run_single_block): the effects ahead of it go to 0.0 and start again from 0.0, while the
 * effects after it carry the Delay / Reverb tails through the switch. So at the commit the
 * effects ahead of the fade are reset, memory included, and the ones after it are left alone.
 *
 * The ring memory of the chorus-type effects (Mod 1), the rotary and the pitch shifter isn't
 * owned by a block: Mod 1 and rotary take ring A or B in the order the chain runs them (fx.c,
 * fx_begin_block), pitch takes the time instance the chain assigns. A ring an enabled effect
 * after the fade will read is kept; every other ring is cleared, because the effect that reads it
 * next would otherwise start on old audio and jump to the new signal one ring delay later
 * (the chorus click on Clean -> Dirty).
 *
 * Pure: the caller describes the new chain block by block; host tests in tests/test_sw_keep.c. */
#ifndef SW_KEEP_H
#define SW_KEEP_H

#include <stdint.h>

#define SW_KEEP_BLOCKS 14u

enum {
    SW_KIND_PLAIN = 0, /* no ring memory */
    SW_KIND_TIME  = 1, /* Delay / Reverb: where the fade sits */
    SW_KIND_MOD1  = 2, /* chorus-type: ring A / B by run order */
    SW_KIND_ROT   = 3, /* rotary: ring A / B by run order */
    SW_KIND_PITCH = 4  /* pitch: ring of its time instance */
};

/* Ring bits */
#define SW_RING_MOD1(k)  ((uint8_t)(0x01u << (k)))
#define SW_RING_ROT(k)   ((uint8_t)(0x04u << (k)))
#define SW_RING_PITCH(k) ((uint8_t)(0x10u << (k)))
#define SW_RING_ALL      0x3Fu

#define SW_NO_SLOT 0xFFu
#define SW_NO_INST 0xFFu

typedef struct {
    uint8_t order[SW_KEEP_BLOCKS]; /* run order (block ids; >= SW_KEEP_BLOCKS: skipped) */
    uint8_t lane[SW_KEEP_BLOCKS];  /* per block: 0 pre, 1 path A, 2 path B, 3 post (split only) */
    uint8_t split;                 /* 0: serial, the lanes are ignored */
    uint8_t kind[SW_KEEP_BLOCKS];  /* SW_KIND_* per block */
    uint8_t enabled[SW_KEEP_BLOCKS];
    uint8_t slot[SW_KEEP_BLOCKS];  /* state slot per block, SW_NO_SLOT for NAM / cab */
    uint8_t inst[SW_KEEP_BLOCKS];  /* pitch: its time instance (0/1), else SW_NO_INST */
} sw_keep_in_t;

typedef struct {
    uint16_t slots; /* state slots to keep (an enabled effect after the fade) */
    uint8_t  rings; /* SW_RING_* to keep */
} sw_keep_t;

typedef struct {
    uint8_t mod1, rot; /* next ring of each kind, in run order */
} sw_keep_run_t;

static inline void sw_keep_block(const sw_keep_in_t *in, uint8_t blk, uint8_t *faded,
                                 sw_keep_run_t *run, sw_keep_t *out) {
    if (blk >= SW_KEEP_BLOCKS) return;
    uint8_t kind = in->kind[blk];
    if (kind == SW_KIND_TIME) { *faded = 1u; return; }
    if (!in->enabled[blk]) return;
    uint8_t ring = 0u;
    if (kind == SW_KIND_MOD1) {
        ring = SW_RING_MOD1(run->mod1);
        if (run->mod1 < 1u) run->mod1++;
    } else if (kind == SW_KIND_ROT) {
        ring = SW_RING_ROT(run->rot);
        if (run->rot < 1u) run->rot++;
    } else if (kind == SW_KIND_PITCH && in->inst[blk] < 2u) {
        ring = SW_RING_PITCH(in->inst[blk]);
    }
    if (!*faded) return;
    if (in->slot[blk] < 16u) out->slots |= (uint16_t)(1u << in->slot[blk]);
    out->rings |= ring;
}

static inline void sw_keep_lane(const sw_keep_in_t *in, uint8_t lane, uint8_t *faded,
                                sw_keep_run_t *run, sw_keep_t *out) {
    for (uint32_t s = 0; s < SW_KEEP_BLOCKS; s++) {
        uint8_t blk = in->order[s];
        if (blk < SW_KEEP_BLOCKS && in->lane[blk] == lane) sw_keep_block(in, blk, faded, run, out);
    }
}

static inline sw_keep_t sw_keep(const sw_keep_in_t *in) {
    sw_keep_t out = { 0u, 0u };
    sw_keep_run_t run = { 0u, 0u };
    uint8_t faded = 0u;
    if (!in->split) {
        for (uint32_t s = 0; s < SW_KEEP_BLOCKS; s++) sw_keep_block(in, in->order[s], &faded, &run, &out);
        return out;
    }
    /* As dsp.c runs a split: pre, path A, path B (each from where pre left the fade), post */
    sw_keep_lane(in, 0u, &faded, &run, &out);
    uint8_t faded_b = faded;
    sw_keep_lane(in, 1u, &faded, &run, &out);
    sw_keep_lane(in, 2u, &faded_b, &run, &out);
    faded = (uint8_t)(faded || faded_b);
    sw_keep_lane(in, 3u, &faded, &run, &out);
    return out;
}

#endif
