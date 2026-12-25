/* Host unit tests for fw/sw_keep.h (what a preset switch keeps), built with the host gcc:
 *   sh fw/tests/run_host_tests.sh
 * Only the blocks that play on keep their state, and the ring each one of them reads. */
#include <stdio.h>
#include <string.h>

#include "../sw_keep.h"

static int g_failed;
#define CHECK(cond) do { if (!(cond)) { printf("  FAIL %s:%d  %s\n", __FILE__, __LINE__, #cond); g_failed = 1; } } while (0)

/* Block ids as fx.h numbers them */
enum { GATE, COMP, DRIVE, NAM1, NAM2, EQ, MOD, DELAY, REVERB, PITCH, FILTER, MOD2, CAB1, CAB2 };

static sw_keep_in_t chain(void) {
    static const uint8_t order[14] = { GATE, COMP, PITCH, FILTER, DRIVE, NAM2, NAM1, CAB1, CAB2, EQ, MOD, MOD2, DELAY, REVERB };
    sw_keep_in_t in;
    memset(&in, 0, sizeof(in));
    memcpy(in.order, order, 14);
    for (int b = 0; b < 14; b++) {
        in.slot[b] = (uint8_t)b; /* any distinct numbers: the tests only follow them */
        in.inst[b] = SW_NO_INST;
    }
    in.slot[NAM1] = in.slot[NAM2] = in.slot[CAB1] = in.slot[CAB2] = in.slot[DELAY] = in.slot[REVERB] = SW_NO_SLOT;
    in.kind[MOD] = SW_KIND_MOD1;
    in.kind[PITCH] = SW_KIND_PITCH;
    in.inst[PITCH] = 0u;
    return in;
}

static void test_nothing_plays_on(void) {
    printf("nothing plays on: everything starts from silence\n");
    sw_keep_in_t in = chain();
    sw_keep_t k = sw_keep(&in);
    CHECK(k.slots == 0u && k.rings == 0u);
}

static void test_what_plays_on(void) {
    printf("the blocks that play on keep their state, a chorus its ring too\n");
    sw_keep_in_t in = chain();
    in.plays_on[NAM1] = in.plays_on[CAB1] = in.plays_on[EQ] = in.plays_on[MOD] = in.plays_on[REVERB] = 1u;
    sw_keep_t k = sw_keep(&in);
    CHECK(k.slots == ((1u << EQ) | (1u << MOD)));
    CHECK(k.rings == SW_RING_MOD1(0));
}

static void test_choruses_take_rings_in_run_order(void) {
    printf("two choruses: the first run has ring A, the second ring B, a third shares it\n");
    sw_keep_in_t in = chain();
    in.kind[MOD2] = SW_KIND_MOD1;
    in.plays_on[MOD2] = 1u;
    CHECK(sw_keep(&in).rings == SW_RING_MOD1(0));
    in.plays_on[MOD] = 1u;
    CHECK(sw_keep(&in).rings == (SW_RING_MOD1(0) | SW_RING_MOD1(1)));
    in.kind[COMP] = SW_KIND_MOD1;
    in.plays_on[COMP] = 1u;
    sw_keep_t k = sw_keep(&in);
    CHECK(k.rings == (SW_RING_MOD1(0) | SW_RING_MOD1(1)));
    CHECK(k.slots == ((1u << COMP) | (1u << MOD) | (1u << MOD2)));
}

static void test_rotary_and_pitch_rings(void) {
    printf("rotary and pitch keep their own rings\n");
    sw_keep_in_t in = chain();
    in.kind[MOD2] = SW_KIND_ROT;
    in.plays_on[MOD2] = in.plays_on[PITCH] = 1u;
    in.inst[PITCH] = 1u;
    sw_keep_t k = sw_keep(&in);
    CHECK(k.slots == ((1u << MOD2) | (1u << PITCH)));
    CHECK(k.rings == (SW_RING_ROT(0) | SW_RING_PITCH(1)));
    in.inst[PITCH] = SW_NO_INST; /* it doesn't run */
    CHECK(sw_keep(&in).rings == SW_RING_ROT(0));
}

static void test_split(void) {
    printf("split: rings go in lane order (pre, A, B, post), not in table order\n");
    sw_keep_in_t in = chain();
    in.split = 1u;
    in.kind[COMP] = SW_KIND_MOD1;
    in.lane[COMP] = 3u; /* first in the table, last to run */
    in.lane[MOD] = 1u;
    in.plays_on[COMP] = in.plays_on[MOD] = 1u;
    in.kind[MOD2] = SW_KIND_ROT;
    in.lane[MOD2] = 2u;
    in.plays_on[MOD2] = 1u;
    sw_keep_t k = sw_keep(&in);
    CHECK(k.slots == ((1u << COMP) | (1u << MOD) | (1u << MOD2)));
    CHECK(k.rings == (SW_RING_MOD1(0) | SW_RING_MOD1(1) | SW_RING_ROT(0)));
    in.order[1] = 0xFFu; /* a hole in the table */
    CHECK(sw_keep(&in).rings == (SW_RING_MOD1(0) | SW_RING_ROT(0)));
}

int main(void) {
    test_nothing_plays_on();
    test_what_plays_on();
    test_choruses_take_rings_in_run_order();
    test_rotary_and_pitch_rings();
    test_split();
    printf(g_failed ? "sw_keep: FAILED\n" : "sw_keep: all passed\n");
    return g_failed;
}
