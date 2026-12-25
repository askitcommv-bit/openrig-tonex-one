/* A cab that starts playing something else: another IR, or another type.
 *
 * Each cab has one engine, so the new sound can't be put in while the old one is heard: that is a click,
 * and building a factory cab inside an audio block drops audio. The change waits (CAB_ASKED) until the
 * block has faded out on what its engine holds. Then the main loop puts the new one in, slice by slice
 * (CAB_BUILDING), and the block fades in on it. A preset switch that starts in the meantime does it with
 * its own changes (CAB_WITH_SWITCH).
 *
 * A block the chain doesn't run never fades out, so the wait has a limit. Pure: host tests in
 * tests/test_cab_change.c. */
#ifndef CAB_CHANGE_H
#define CAB_CHANGE_H

#include <stdint.h>

enum { CAB_AT_REST = 0, CAB_ASKED, CAB_BUILDING, CAB_WITH_SWITCH };

typedef struct {
    uint8_t  units; /* bit per cab whose engine is about to change */
    uint8_t  phase;
    uint32_t at;    /* when it was asked for, in CPU cycles */
} cab_change_t;

/* Asks for a change of the cabs in `units`. One that lands during another adds to it, and all start over. */
static inline void cab_change_ask(cab_change_t *c, uint8_t units, uint32_t now) {
    c->units |= units;
    c->phase = CAB_ASKED;
    c->at    = now;
}

/* The cab stays silent (its input passes) from its fade-out until its new sound is in. */
static inline int cab_change_waits(const cab_change_t *c, int unit) { return (c->units >> unit) & 1; }

/* Nobody hears the old sound any more: `heard` has a bit per cab that is still in the sound. */
static inline int cab_change_may_build(const cab_change_t *c, uint8_t heard, uint32_t now, uint32_t limit) {
    return c->phase == CAB_ASKED && (!(heard & c->units) || (uint32_t)(now - c->at) > limit);
}

static inline void cab_change_done(cab_change_t *c) {
    c->units = 0u;
    c->phase = CAB_AT_REST;
}

/* A preset switch starts, and loads the cabs of the preset it puts in place. */
static inline void cab_change_to_switch(cab_change_t *c) {
    if (c->units) c->phase = CAB_WITH_SWITCH;
}

/* The switch has loaded its cabs. A change asked for since then is still to be made. */
static inline void cab_change_switched(cab_change_t *c) {
    if (c->phase == CAB_WITH_SWITCH) cab_change_done(c);
}

#endif /* CAB_CHANGE_H */
