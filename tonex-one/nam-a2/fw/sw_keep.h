/* The effect state a preset switch keeps: that of the blocks that play on (sw_carry.h).
 *
 * Every other effect starts the new preset from silence, memory included. One that kept old audio would
 * play it, and jump to the new signal one memory length later (the chorus click on Clean -> Dirty). The
 * echoes of a Delay / Reverb ring on behind the chain meanwhile (spillover.h), so nothing in the chain
 * has to carry them.
 *
 * The ring memory of the chorus-type effects (Mod 1), the rotary and the pitch shifter isn't owned by a
 * block: Mod 1 and rotary take ring A or B in the order the chain runs them (fx.c, fx_begin_block), pitch
 * takes the time instance the chain assigns.
 *
 * Pure: the caller describes the new chain block by block; host tests in tests/test_sw_keep.c. */
#ifndef SW_KEEP_H
#define SW_KEEP_H

#include <stdint.h>

#define SW_KEEP_BLOCKS 14u

enum {
    SW_KIND_PLAIN = 0, /* no ring memory */
    SW_KIND_MOD1  = 1, /* chorus-type: ring A / B by run order */
    SW_KIND_ROT   = 2, /* rotary: ring A / B by run order */
    SW_KIND_PITCH = 3  /* pitch: ring of its time instance */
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
    uint8_t plays_on[SW_KEEP_BLOCKS];
    uint8_t slot[SW_KEEP_BLOCKS];  /* state slot per block, SW_NO_SLOT for NAM / cab / Delay / Reverb */
    uint8_t inst[SW_KEEP_BLOCKS];  /* pitch: its time instance (0/1), else SW_NO_INST */
} sw_keep_in_t;

typedef struct {
    uint16_t slots; /* state slots to keep */
    uint8_t  rings; /* SW_RING_* to keep */
} sw_keep_t;

static inline sw_keep_t sw_keep(const sw_keep_in_t *in) {
    sw_keep_t out = { 0u, 0u };
    uint8_t mod1 = 0u, rot = 0u; /* the next ring of each kind */
    /* A split runs lane by lane: pre, path A, path B, post */
    for (uint8_t lane = 0u; lane < (in->split ? 4u : 1u); lane++) {
        for (uint32_t s = 0; s < SW_KEEP_BLOCKS; s++) {
            const uint8_t b = in->order[s];
            if (b >= SW_KEEP_BLOCKS || !in->plays_on[b] || (in->split && in->lane[b] != lane)) continue;
            if (in->slot[b] < 16u) out.slots |= (uint16_t)(1u << in->slot[b]);
            if (in->kind[b] == SW_KIND_MOD1) {
                out.rings |= SW_RING_MOD1(mod1);
                mod1 = 1u;
            } else if (in->kind[b] == SW_KIND_ROT) {
                out.rings |= SW_RING_ROT(rot);
                rot = 1u;
            } else if (in->kind[b] == SW_KIND_PITCH && in->inst[b] < 2u) {
                out.rings |= SW_RING_PITCH(in->inst[b]);
            }
        }
    }
    return out;
}

#endif
