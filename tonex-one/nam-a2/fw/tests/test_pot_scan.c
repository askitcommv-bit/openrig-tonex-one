/* pot_scan.h: the knobs read one after the other in the background (board.c). */
#include <assert.h>
#include <stdio.h>
#include "../pot_scan.h"

/* A converter that takes `takes` cycles, or never answers for knob `dead` */
static uint32_t scan(pot_scan_t *s, uint32_t now, uint32_t takes, int dead, uint16_t base) {
    pot_scan_begin(s, now);
    uint32_t started = now;
    while (s->left) {
        now += 1000u;
        const int done = (int)pot_scan_at(s) != dead && (uint32_t)(now - started) >= takes;
        if (!done && !pot_scan_late(s, now)) continue;
        const uint8_t at = pot_scan_at(s);
        const int more = pot_scan_next(s, done, (uint16_t)(base + at), now);
        assert(more == (at + 1u < POT_COUNT));
        started = now;
    }
    return now;
}

int main(void) {
    pot_scan_t s = { 0 };

    /* (a) every knob gets its own value, in order */
    uint32_t t = scan(&s, 0u, 27000u, -1, 100u);
    for (unsigned k = 0; k < POT_COUNT; k++) assert(s.raw[k] == 100u + k);
    assert(t == 4u * 27000u);

    /* (b) a knob whose conversion never ends keeps its last value; the others still move on */
    t = scan(&s, 0u, 27000u, 2, 200u);
    assert(s.raw[0] == 200u && s.raw[1] == 201u && s.raw[2] == 102u && s.raw[3] == 203u);
    assert(t == 3u * 27000u + POT_TIMEOUT);

    /* (c) the same across the cycle counter's wrap */
    scan(&s, 0xFFFFFFFFu - 40000u, 27000u, -1, 300u);
    for (unsigned k = 0; k < POT_COUNT; k++) assert(s.raw[k] == 300u + k);

    /* (d) started again halfway (the converter was needed elsewhere): from the first knob on */
    pot_scan_begin(&s, 0u);
    assert(pot_scan_next(&s, 1, 7u, 10u));
    pot_scan_begin(&s, 20u);
    assert(pot_scan_at(&s) == 0u && s.left == POT_COUNT && s.raw[0] == 7u);

    printf("test_pot_scan: OK\n");
    return 0;
}
