/* Host unit tests for fw/sw_keep.h (what a preset switch keeps), built with the host gcc:
 *   sh fw/tests/run_host_tests.sh
 * The click on Clean -> Dirty: the chorus's ring kept old audio through the reset. Effects ahead
 * of the switch fade are reset and their rings cleared; effects after it carry the tails on. */
#include <stdio.h>
#include <string.h>

#include "../sw_keep.h"

static int g_failed;
#define CHECK(cond) do { if (!(cond)) { printf("  FAIL %s:%d  %s\n", __FILE__, __LINE__, #cond); g_failed = 1; } } while (0)

/* Block ids as fx.h numbers them */
enum { GATE, COMP, DRIVE, NAM1, NAM2, EQ, MOD, DELAY, REVERB, PITCH, FILTER, MOD2, CAB1, CAB2 };

/* The user's chain (GitHub #25 follow-up): everything ahead of Delay / Reverb */
static const uint8_t k_default_order[14] = { GATE, COMP, PITCH, FILTER, DRIVE, NAM2, NAM1, CAB1, CAB2,
                                             EQ, MOD, MOD2, DELAY, REVERB };

static sw_keep_in_t chain(const uint8_t order[14]) {
    sw_keep_in_t in;
    memset(&in, 0, sizeof(in));
    memcpy(in.order, order, 14);
    for (int b = 0; b < 14; b++) {
        in.slot[b] = (uint8_t)b; /* any distinct numbers: the tests only follow them */
        in.inst[b] = SW_NO_INST;
    }
    in.slot[NAM1] = in.slot[NAM2] = in.slot[CAB1] = in.slot[CAB2] = SW_NO_SLOT;
    in.kind[DELAY] = in.kind[REVERB] = SW_KIND_TIME;
    in.kind[MOD] = SW_KIND_MOD1;
    in.kind[PITCH] = SW_KIND_PITCH;
    in.inst[PITCH] = 0u;
    in.enabled[NAM1] = in.enabled[CAB1] = in.enabled[EQ] = in.enabled[MOD] = 1u;
    in.enabled[DELAY] = in.enabled[REVERB] = 1u;
    return in;
}

static void test_default_chain_resets_everything(void) {
    printf("chorus ahead of Delay / Reverb (the user's presets): reset, ring cleared\n");
    sw_keep_in_t in = chain(k_default_order);
    sw_keep_t k = sw_keep(&in);
    CHECK(k.slots == 0u);
    CHECK(k.rings == 0u);
}

static void test_mod_after_delay_carries_the_tail(void) {
    printf("chorus after the Delay: its state and ring A are kept\n");
    const uint8_t order[14] = { GATE, COMP, PITCH, FILTER, DRIVE, NAM2, NAM1, CAB1, CAB2, EQ, DELAY, MOD, MOD2, REVERB };
    sw_keep_in_t in = chain(order);
    sw_keep_t k = sw_keep(&in);
    CHECK(k.slots == (1u << MOD));
    CHECK(k.rings == SW_RING_MOD1(0));
}

static void test_fade_point_ignores_enable(void) {
    printf("an Off Delay still marks the fade point (as dsp.c applies it)\n");
    const uint8_t order[14] = { GATE, COMP, PITCH, FILTER, DRIVE, NAM2, NAM1, CAB1, CAB2, DELAY, EQ, MOD, MOD2, REVERB };
    sw_keep_in_t in = chain(order);
    in.enabled[DELAY] = 0u;
    sw_keep_t k = sw_keep(&in);
    CHECK(k.slots == ((1u << EQ) | (1u << MOD)));
    CHECK(k.rings == SW_RING_MOD1(0));
}

static void test_two_choruses_take_rings_in_run_order(void) {
    printf("two choruses: the first run takes ring A, the second ring B; only the post one is kept\n");
    const uint8_t order[14] = { GATE, COMP, PITCH, FILTER, DRIVE, NAM2, NAM1, CAB1, CAB2, EQ, MOD, DELAY, MOD2, REVERB };
    sw_keep_in_t in = chain(order);
    in.kind[MOD2] = SW_KIND_MOD1;
    in.enabled[MOD2] = 1u;
    sw_keep_t k = sw_keep(&in);
    CHECK(k.slots == (1u << MOD2));
    CHECK(k.rings == SW_RING_MOD1(1));
}

static void test_off_effect_takes_no_ring(void) {
    printf("an Off chorus takes no ring and keeps nothing; the next one still gets ring A\n");
    const uint8_t order[14] = { GATE, COMP, PITCH, FILTER, DRIVE, NAM2, NAM1, CAB1, CAB2, EQ, DELAY, MOD, MOD2, REVERB };
    sw_keep_in_t in = chain(order);
    in.enabled[MOD] = 0u;
    in.kind[MOD2] = SW_KIND_MOD1;
    in.enabled[MOD2] = 1u;
    sw_keep_t k = sw_keep(&in);
    CHECK(k.slots == (1u << MOD2));
    CHECK(k.rings == SW_RING_MOD1(0));
}

static void test_third_chorus_shares_ring_b(void) {
    printf("a third chorus shares ring B (fx.c clamps the pool index)\n");
    const uint8_t order[14] = { GATE, MOD, COMP, PITCH, FILTER, DRIVE, NAM2, NAM1, CAB1, CAB2, EQ, DELAY, MOD2, REVERB };
    sw_keep_in_t in = chain(order);
    in.kind[COMP] = SW_KIND_MOD1;
    in.enabled[COMP] = 1u;
    in.kind[MOD2] = SW_KIND_MOD1;
    in.enabled[MOD2] = 1u;
    sw_keep_t k = sw_keep(&in);
    CHECK(k.rings == SW_RING_MOD1(1));
}

static void test_rotary_and_pitch_rings(void) {
    printf("rotary and pitch after the Reverb keep their own rings\n");
    const uint8_t order[14] = { GATE, COMP, FILTER, DRIVE, NAM2, NAM1, CAB1, CAB2, EQ, MOD, DELAY, REVERB, MOD2, PITCH };
    sw_keep_in_t in = chain(order);
    in.kind[MOD2] = SW_KIND_ROT;
    in.enabled[MOD2] = 1u;
    in.enabled[PITCH] = 1u;
    in.inst[PITCH] = 1u;
    sw_keep_t k = sw_keep(&in);
    CHECK(k.slots == ((1u << MOD2) | (1u << PITCH)));
    CHECK(k.rings == (SW_RING_ROT(0) | SW_RING_PITCH(1)));
}

static void test_pitch_without_instance_keeps_no_ring(void) {
    printf("a pitch block with no time instance doesn't run: no ring of its own\n");
    const uint8_t order[14] = { GATE, COMP, FILTER, DRIVE, NAM2, NAM1, CAB1, CAB2, EQ, MOD, DELAY, REVERB, MOD2, PITCH };
    sw_keep_in_t in = chain(order);
    in.enabled[PITCH] = 1u;
    in.inst[PITCH] = SW_NO_INST;
    sw_keep_t k = sw_keep(&in);
    CHECK(k.rings == 0u);
}

static void test_split_paths(void) {
    printf("split: path B without a Delay is ahead of the fade; post-merge is after it\n");
    const uint8_t order[14] = { GATE, COMP, DRIVE, NAM1, NAM2, CAB1, CAB2, DELAY, MOD, PITCH, FILTER, EQ, MOD2, REVERB };
    sw_keep_in_t in = chain(order);
    in.split = 1u;
    memset(in.lane, 0, sizeof(in.lane));
    in.lane[DELAY] = 1u; in.lane[MOD] = 1u;  /* path A: Delay then chorus -> kept */
    in.lane[FILTER] = 2u; in.lane[MOD2] = 2u; /* path B: no Delay -> reset */
    in.lane[EQ] = 3u; in.lane[REVERB] = 3u;  /* post: after A's Delay -> kept */
    in.enabled[FILTER] = 1u;
    in.kind[MOD2] = SW_KIND_MOD1;
    in.enabled[MOD2] = 1u;
    sw_keep_t k = sw_keep(&in);
    CHECK(k.slots == ((1u << MOD) | (1u << EQ)));
    CHECK(k.rings == SW_RING_MOD1(0)); /* path A runs first: its chorus has ring A */
}

static void test_split_order_follows_lanes(void) {
    printf("split: rings go in lane order (pre, A, B, post), not in table order\n");
    const uint8_t order[14] = { GATE, COMP, DRIVE, NAM1, NAM2, CAB1, CAB2, MOD2, DELAY, MOD, PITCH, FILTER, EQ, REVERB };
    sw_keep_in_t in = chain(order);
    in.split = 1u;
    memset(in.lane, 0, sizeof(in.lane));
    in.lane[MOD2] = 2u;                       /* path B, first in the table, reset */
    in.lane[DELAY] = 1u; in.lane[MOD] = 1u;  /* path A runs first: ring A, kept */
    in.lane[REVERB] = 3u;
    in.kind[MOD2] = SW_KIND_MOD1;
    in.enabled[MOD2] = 1u;
    sw_keep_t k = sw_keep(&in);
    CHECK(k.slots == (1u << MOD));
    CHECK(k.rings == SW_RING_MOD1(0));
}

int main(void) {
    test_default_chain_resets_everything();
    test_mod_after_delay_carries_the_tail();
    test_fade_point_ignores_enable();
    test_two_choruses_take_rings_in_run_order();
    test_off_effect_takes_no_ring();
    test_third_chorus_shares_ring_b();
    test_rotary_and_pitch_rings();
    test_pitch_without_instance_keeps_no_ring();
    test_split_paths();
    test_split_order_follows_lanes();
    printf(g_failed ? "sw_keep: FAILED\n" : "sw_keep: all passed\n");
    return g_failed;
}
