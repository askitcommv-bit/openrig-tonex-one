/* Which blocks play on through a preset switch.
 *
 * Two presets often share their amp: the same capture and cab, with other effects around them. Such a
 * switch needs no fade to silence. The blocks both presets run the same way play on untouched, the ones
 * that differ fade out and in on their own (dsp.c, blk_change_step), and the amp never stops.
 *
 * sw_carry() compares the chain heard now with the incoming one, block by block, and returns the blocks
 * to carry, or SW_CARRY_NONE when the switch needs the fade:
 * - an amp or cab that is on in both must be the same one: dropping out for even a few milliseconds is
 *   what the fade is there to hide (SWC_CORE). Ones that only the old preset has on may go, or ones that
 *   only the new one has on may come, but not both: what plays in between then has the amps and cabs of
 *   one of the two presets, never fewer;
 * - a gate or a pitch shift that both presets use must be the same one: without it the noise, or the
 *   wrong notes, would be heard for a moment (SWC_NO_GAP);
 * - a block that sounds on after it is switched off must be carried (SWC_LINGERS);
 * - a split must be the same in both, and the preset volume must sit at the same place in the chain;
 * - with trails off, Delay and Reverb must be off in both: their old echoes have to go.
 *
 * Carried blocks run in the same order in both, but for a gate (SWC_MOVES).
 *
 * Any other block that can't be carried is left out, and fades. Some effects share memory by the order
 * they run in, or by which blocks hold one, so they are carried all together or not at all.
 *
 * Pure: the caller describes both chains; host tests in tests/test_sw_carry.c. */
#ifndef SW_CARRY_H
#define SW_CARRY_H

#include <stdint.h>

#define SWC_BLOCKS    14
#define SW_CARRY_NONE (-1)

/* Whose memory a block uses */
enum {
    SWC_OWN = 0, /* its own */
    SWC_MOD1,    /* a ring, by run order of the ones that are on */
    SWC_ROTARY,  /* the same */
    SWC_DELAY,   /* an instance, by which blocks hold one (on or off) */
    SWC_REVERB,  /* the same */
    SWC_PITCH,   /* the same */
    SWC_GROUPS
};

/* What leaving it out for a moment does (bits) */
enum {
    SWC_CORE    = 1, /* an amp, capture or cab */
    SWC_NO_GAP  = 2, /* not between two presets that both use one: a gate, a pitch shift */
    SWC_LINGERS = 4, /* it sounds on after it is switched off */
    SWC_CLEARED = 8, /* every switch clears its memory: never carried */
    SWC_MOVES   = 16 /* it only turns the level down, on a guitar too quiet to hear: it can change places */
};

typedef struct {
    uint8_t  order[SWC_BLOCKS]; /* run order, block ids */
    uint8_t  lane[SWC_BLOCKS];  /* per block; only read in a split */
    uint32_t split;             /* 0: serial, else a fingerprint of the split's settings */
    uint8_t  on[SWC_BLOCKS];
    uint8_t  group[SWC_BLOCKS]; /* SWC_OWN.. */
    uint8_t  trait[SWC_BLOCKS]; /* SWC_CORE.. */
    uint32_t sound[SWC_BLOCKS]; /* fingerprint of what must be equal for the block to play on: its type
                                 * and the settings that can't move smoothly */
} swc_chain_t;

/* Blocks, as bits: on (or all of them) and in `group` / with any of `trait`. */
static inline uint32_t swc_in_group(const swc_chain_t *c, uint8_t group, int only_on) {
    uint32_t m = 0u;
    for (int b = 0; b < SWC_BLOCKS; b++) {
        if (c->group[b] == group && (c->on[b] || !only_on)) m |= 1u << b;
    }
    return m;
}
static inline uint32_t swc_on_with(const swc_chain_t *c, uint8_t trait) {
    uint32_t m = 0u;
    for (int b = 0; b < SWC_BLOCKS; b++) {
        if (c->on[b] && (c->trait[b] & trait)) m |= 1u << b;
    }
    return m;
}

/* The blocks that run ahead of the first Delay / Reverb (on or off), where the preset volume sits. */
static inline uint32_t swc_ahead_of_volume(const swc_chain_t *c) {
    uint32_t m = 0u;
    for (int s = 0; s < SWC_BLOCKS; s++) {
        uint8_t b = c->order[s];
        if (b >= SWC_BLOCKS) continue;
        if (c->group[b] == SWC_DELAY || c->group[b] == SWC_REVERB) break;
        m |= 1u << b;
    }
    return m;
}

static inline int sw_carry_has(int carry, int blk) { return (carry >> blk) & 1; }

static inline int sw_carry(const swc_chain_t *was, const swc_chain_t *next, int trails) {
    if (was->split != next->split) return SW_CARRY_NONE;

    uint32_t carry = 0u;
    uint8_t pos_was[SWC_BLOCKS] = { 0u }, pos_next[SWC_BLOCKS] = { 0u };
    for (uint8_t b = 0; b < SWC_BLOCKS; b++) {
        if (was->order[b] < SWC_BLOCKS) pos_was[was->order[b]] = b;
        if (next->order[b] < SWC_BLOCKS) pos_next[next->order[b]] = b;
        if (was->on[b] && next->on[b] && was->sound[b] == next->sound[b] && was->group[b] == next->group[b] &&
            !((was->trait[b] | next->trait[b]) & SWC_CLEARED) && (!was->split || was->lane[b] == next->lane[b])) {
            carry |= 1u << b;
        }
    }

    const uint32_t core_was = swc_on_with(was, SWC_CORE), core_next = swc_on_with(next, SWC_CORE);
    const uint32_t core = core_was & core_next;
    const uint32_t moves = swc_on_with(was, SWC_MOVES) & swc_on_with(next, SWC_MOVES);
    /* An effect that moved past another one fades instead. */
    for (int x = 0; x < SWC_BLOCKS; x++) {
        for (int y = x + 1; y < SWC_BLOCKS && ((carry >> x) & 1u); y++) {
            if (!((carry >> y) & 1u) || (pos_was[x] < pos_was[y]) == (pos_next[x] < pos_next[y])) continue;
            if (was->split && was->lane[x] != was->lane[y]) continue; /* the lanes set their order */
            if (((moves >> x) | (moves >> y)) & 1u) continue;
            carry &= ~(1u << (((core >> x) & 1u) ? y : x));
        }
    }
    for (uint8_t g = SWC_MOD1; g < SWC_GROUPS; g++) {
        const int by_order = (g == SWC_MOD1 || g == SWC_ROTARY);
        const uint32_t a = swc_in_group(was, g, by_order), b = swc_in_group(next, g, by_order);
        if (a != b || (by_order && (carry & a) != a)) carry &= ~(a | b);
    }

    if ((core_was & ~core_next) && (core_next & ~core_was)) return SW_CARRY_NONE;
    if ((carry & core) != core || (swc_on_with(was, SWC_LINGERS) & ~carry)) return SW_CARRY_NONE;
    for (uint8_t g = 0; g < SWC_GROUPS; g++) {
        const uint32_t a = swc_on_with(was, SWC_NO_GAP) & swc_in_group(was, g, 1);
        const uint32_t b = swc_on_with(next, SWC_NO_GAP) & swc_in_group(next, g, 1);
        if (a && b && !(carry & a & b)) return SW_CARRY_NONE;
        if (!trails && (g == SWC_DELAY || g == SWC_REVERB) &&
            (swc_in_group(was, g, 1) | swc_in_group(next, g, 1))) return SW_CARRY_NONE;
    }
    if ((swc_ahead_of_volume(was) ^ swc_ahead_of_volume(next)) & carry) return SW_CARRY_NONE;
    return (int)carry;
}

#endif
