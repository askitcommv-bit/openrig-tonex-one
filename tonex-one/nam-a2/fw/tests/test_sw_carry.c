/* Host unit tests for the blocks that play on through a preset switch (fw/sw_carry.h):
 *   sh fw/tests/run_host_tests.sh
 * The cases that matter by name, then random pairs of chains against the rules. */
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

#include "../sw_carry.h"

static int g_failed;
#define CHECK(cond) do { if (!(cond)) { printf("  FAIL %s:%d  %s\n", __FILE__, __LINE__, #cond); g_failed = 1; } } while (0)

enum { GATE, COMP, DRIVE, NAM1, NAM2, EQ, MOD, DELAY, REVERB, PITCH, FILTER, MOD2, CAB1, CAB2 };
#define BIT(b) (1 << (b))

/* The amp (NAM 1) and its cab on, every effect off */
static swc_chain_t rig(void) {
    static const uint8_t order[SWC_BLOCKS] = { GATE, PITCH, COMP, FILTER, DRIVE, NAM1, NAM2, CAB1, CAB2, EQ, MOD, MOD2, DELAY, REVERB };
    swc_chain_t c;
    memset(&c, 0, sizeof c);
    memcpy(c.order, order, sizeof order);
    for (int b = 0; b < SWC_BLOCKS; b++) c.sound[b] = 100u + (uint32_t)b;
    c.trait[NAM1] = c.trait[NAM2] = c.trait[CAB1] = c.trait[CAB2] = SWC_CORE;
    c.trait[GATE] = SWC_NO_GAP | SWC_MOVES;
    c.trait[PITCH] = SWC_NO_GAP;
    c.group[MOD] = SWC_MOD1;
    c.group[DELAY] = SWC_DELAY;
    c.group[REVERB] = SWC_REVERB;
    c.group[PITCH] = SWC_PITCH;
    c.on[NAM1] = c.on[CAB1] = 1u;
    return c;
}
static const int AMP = BIT(NAM1) | BIT(CAB1);

static void swap_order(swc_chain_t *c, int x, int y) {
    for (int s = 0; s < SWC_BLOCKS; s++) {
        if (c->order[s] == x) c->order[s] = (uint8_t)y;
        else if (c->order[s] == y) c->order[s] = (uint8_t)x;
    }
}

static void test_shared_amp(void) {
    printf("the same amp and cab play on, whatever effects come and go\n");
    swc_chain_t a = rig(), b = rig();
    CHECK(sw_carry(&a, &b, 1) == AMP);
    b.on[DRIVE] = b.on[DELAY] = 1u;
    CHECK(sw_carry(&a, &b, 1) == AMP);
    CHECK(sw_carry(&b, &a, 1) == AMP);
    a.on[DRIVE] = 1u;
    CHECK(sw_carry(&a, &b, 1) == (AMP | BIT(DRIVE)));
    b.sound[DRIVE]++; /* another drive: the old one fades out, the new one in */
    CHECK(sw_carry(&a, &b, 1) == AMP);
}

static void test_another_amp(void) {
    printf("another capture or cab: the fade; one that only comes, or only goes, does without\n");
    static const int blk[] = { NAM1, CAB1 };
    for (int i = 0; i < 2; i++) {
        swc_chain_t a = rig(), b = rig();
        b.sound[blk[i]]++;
        CHECK(sw_carry(&a, &b, 1) == SW_CARRY_NONE);
        b = rig();
        b.on[blk[i]] = 0u;
        CHECK(sw_carry(&a, &b, 1) == (AMP & ~BIT(blk[i])));
        CHECK(sw_carry(&b, &a, 1) == (AMP & ~BIT(blk[i])));
    }
    swc_chain_t a = rig(), b = rig();
    b.on[NAM2] = b.on[CAB2] = 1u; /* a second amp, with its cab */
    CHECK(sw_carry(&a, &b, 1) == AMP);
    CHECK(sw_carry(&b, &a, 1) == AMP);
    b.on[CAB1] = 0u; /* it comes, the first one's cab goes */
    CHECK(sw_carry(&a, &b, 1) == SW_CARRY_NONE);
    CHECK(sw_carry(&b, &a, 1) == SW_CARRY_NONE);
    b.on[CAB1] = 1u;
    b.on[CAB2] = 0u;
    a.on[NAM2] = 1u;
    CHECK(sw_carry(&a, &b, 1) == (AMP | BIT(NAM2)));
    b.sound[CAB2]++; /* off in both: it doesn't matter */
    CHECK(sw_carry(&a, &b, 1) == (AMP | BIT(NAM2)));
}

static void test_order(void) {
    printf("an effect that moved past the amp fades, amps that changed places need the fade\n");
    swc_chain_t a = rig(), b = rig();
    a.on[EQ] = b.on[EQ] = a.on[COMP] = b.on[COMP] = 1u;
    swap_order(&b, EQ, DRIVE);
    CHECK(sw_carry(&a, &b, 1) == (AMP | BIT(COMP)));
    b = a;
    swap_order(&b, NAM1, CAB1);
    CHECK(sw_carry(&a, &b, 1) == SW_CARRY_NONE);
    b = a;
    swap_order(&b, EQ, DELAY); /* the volume now sits ahead of the EQ */
    CHECK(sw_carry(&a, &b, 1) == SW_CARRY_NONE);
    a.on[EQ] = 0u;
    CHECK(sw_carry(&a, &b, 1) == (AMP | BIT(COMP)));

    printf("a gate that changed places plays on, and what it moved past too\n");
    a = rig();
    a.on[GATE] = a.on[COMP] = 1u;
    b = a;
    swap_order(&b, GATE, COMP);
    CHECK(sw_carry(&a, &b, 1) == (AMP | BIT(GATE) | BIT(COMP)));
    b = a;
    swap_order(&b, GATE, EQ); /* behind the amp now */
    CHECK(sw_carry(&a, &b, 1) == (AMP | BIT(GATE) | BIT(COMP)));
    b = a;
    swap_order(&b, GATE, REVERB); /* past the volume */
    CHECK(sw_carry(&a, &b, 1) == SW_CARRY_NONE);
}

static void test_no_gap(void) {
    printf("a gate or pitch shift in both presets has to be the same one\n");
    static const int blk[] = { GATE, PITCH };
    for (int i = 0; i < 2; i++) {
        swc_chain_t a = rig(), b = rig();
        a.on[blk[i]] = 1u;
        CHECK(sw_carry(&a, &b, 1) == AMP);
        CHECK(sw_carry(&b, &a, 1) == AMP);
        b.on[blk[i]] = 1u;
        CHECK(sw_carry(&a, &b, 1) == (AMP | BIT(blk[i])));
        b.sound[blk[i]]++;
        CHECK(sw_carry(&a, &b, 1) == SW_CARRY_NONE);
    }
    swc_chain_t a = rig(), b = rig(); /* a gate in one, a pitch shift in the other */
    a.on[GATE] = b.on[PITCH] = 1u;
    CHECK(sw_carry(&a, &b, 1) == AMP);
}

static void test_trails(void) {
    printf("trails off: Delay and Reverb have to be off in both\n");
    static const int blk[] = { DELAY, REVERB };
    for (int i = 0; i < 2; i++) {
        swc_chain_t a = rig(), b = rig();
        CHECK(sw_carry(&a, &b, 0) == AMP);
        b.on[blk[i]] = 1u;
        CHECK(sw_carry(&a, &b, 0) == SW_CARRY_NONE);
        CHECK(sw_carry(&b, &a, 0) == SW_CARRY_NONE);
        CHECK(sw_carry(&b, &b, 1) == (AMP | BIT(blk[i])));
    }
}

static void test_shared_memory(void) {
    printf("effects that share memory: all of them or none\n");
    swc_chain_t a = rig(), b = rig();
    a.on[MOD] = b.on[MOD] = 1u;
    b.on[EQ] = 1u;
    b.group[EQ] = SWC_MOD1; /* a second chorus, ahead of the first: it takes the first one's ring */
    CHECK(sw_carry(&a, &b, 1) == AMP);
    b.on[EQ] = 0u;
    CHECK(sw_carry(&a, &b, 1) == (AMP | BIT(MOD)));
    a = rig(), b = rig();
    a.on[PITCH] = b.on[PITCH] = 1u;
    b.group[COMP] = SWC_PITCH; /* off, but it takes an instance */
    CHECK(sw_carry(&a, &b, 1) == SW_CARRY_NONE);
}

static void test_traits(void) {
    printf("a howl plays on or needs the fade; an effect whose memory is cleared always fades\n");
    swc_chain_t a = rig(), b = rig();
    a.on[FILTER] = 1u;
    a.trait[FILTER] = b.trait[FILTER] = SWC_LINGERS;
    CHECK(sw_carry(&a, &b, 1) == SW_CARRY_NONE);
    CHECK(sw_carry(&b, &a, 1) == AMP);
    b.on[FILTER] = 1u;
    CHECK(sw_carry(&a, &b, 1) == (AMP | BIT(FILTER)));
    a.trait[FILTER] = b.trait[FILTER] = SWC_CLEARED;
    CHECK(sw_carry(&a, &b, 1) == AMP);
}

static void test_split(void) {
    printf("a split plays on when it is the same split, with its blocks in the same lanes\n");
    swc_chain_t a = rig(), b = rig();
    a.split = 7u;
    CHECK(sw_carry(&a, &b, 1) == SW_CARRY_NONE);
    b.split = 8u;
    CHECK(sw_carry(&a, &b, 1) == SW_CARRY_NONE);
    b.split = 7u;
    a.on[NAM2] = b.on[NAM2] = a.on[EQ] = b.on[EQ] = 1u;
    a.lane[NAM1] = b.lane[NAM1] = 1u;
    a.lane[NAM2] = b.lane[NAM2] = 2u;
    a.lane[EQ] = b.lane[EQ] = 3u;
    CHECK(sw_carry(&a, &b, 1) == (AMP | BIT(NAM2) | BIT(EQ)));
    swap_order(&b, NAM1, NAM2); /* in different lanes: the order between them says nothing */
    CHECK(sw_carry(&a, &b, 1) == (AMP | BIT(NAM2) | BIT(EQ)));
    b.lane[EQ] = 1u;
    CHECK(sw_carry(&a, &b, 1) == (AMP | BIT(NAM2)));
    b.lane[NAM2] = 1u;
    CHECK(sw_carry(&a, &b, 1) == SW_CARRY_NONE);
}

static swc_chain_t random_chain(const swc_chain_t *like) {
    swc_chain_t c = like ? *like : rig();
    int edits = like ? rand() % 4 : 12;
    for (int k = 0; k < edits; k++) {
        int b = rand() % SWC_BLOCKS;
        switch (rand() % 5) {
        case 0: c.sound[b] = 100u + (uint32_t)(rand() % 3); break;
        case 1: swap_order(&c, b, rand() % SWC_BLOCKS); break;
        case 2: if (!(c.trait[b] & SWC_CORE)) c.group[b] = (uint8_t)(rand() % SWC_GROUPS); break;
        case 3: if (!(c.trait[b] & SWC_CORE)) c.trait[b] = (uint8_t)((rand() % 2) << (1 + rand() % 4)); break;
        default: c.on[b] ^= 1u; break;
        }
    }
    return c;
}

static void test_random(void) {
    printf("random pairs: what is carried is the same in both, and nothing heard drops out that may not\n");
    srand(1);
    int seamless = 0;
    for (int n = 0; n < 200000; n++) {
        swc_chain_t a = random_chain(NULL), b = random_chain(&a);
        int trails = rand() & 1, r = sw_carry(&a, &b, trails);
        if (r == SW_CARRY_NONE) continue;
        seamless++;
        int one_way = 0;
        for (int k = 0; k < SWC_BLOCKS; k++) {
            int c = (r >> k) & 1;
            if (c) CHECK(a.on[k] && b.on[k] && a.sound[k] == b.sound[k] && a.group[k] == b.group[k] &&
                         !((a.trait[k] | b.trait[k]) & SWC_CLEARED));
            if (a.on[k] && b.on[k] && (a.trait[k] & SWC_CORE)) CHECK(c);
            if (a.trait[k] & SWC_CORE) one_way |= (a.on[k] && !b.on[k]) ? 1 : (b.on[k] && !a.on[k]) ? 2 : 0;
            if (a.on[k] && (a.trait[k] & SWC_LINGERS)) CHECK(c);
            if (!trails && (a.on[k] || b.on[k])) {
                CHECK(!(a.on[k] && (a.group[k] == SWC_DELAY || a.group[k] == SWC_REVERB)));
                CHECK(!(b.on[k] && (b.group[k] == SWC_DELAY || b.group[k] == SWC_REVERB)));
            }
        }
        CHECK(one_way != 3);
        /* The carried blocks run in the same order in both, but for the ones that may move */
        uint8_t sa[SWC_BLOCKS], sb[SWC_BLOCKS];
        int na = 0, nb = 0;
        for (int s = 0; s < SWC_BLOCKS; s++) {
            const uint8_t x = a.order[s], y = b.order[s];
            if (((r >> x) & 1) && !(a.trait[x] & b.trait[x] & SWC_MOVES)) sa[na++] = x;
            if (((r >> y) & 1) && !(a.trait[y] & b.trait[y] & SWC_MOVES)) sb[nb++] = y;
        }
        CHECK(na == nb && memcmp(sa, sb, (size_t)na) == 0);
        if (g_failed) return;
    }
    CHECK(seamless > 1000);
}

int main(void) {
    test_shared_amp();
    test_another_amp();
    test_order();
    test_no_gap();
    test_trails();
    test_shared_memory();
    test_traits();
    test_split();
    test_random();
    if (g_failed) return 1;
    puts("sw_carry: ok");
    return 0;
}
