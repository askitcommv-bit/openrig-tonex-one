/* The levels (NAM calibration) of a capture loaded into a preset and not saved yet.
 *
 * A capture loaded into the preset that's playing goes into its slot at once, while the settings there
 * stay the saved ones until Save. Every setting but one can wait: the level belongs to the capture. A
 * switch to another preset and back played the new capture at the saved one's level (12 dB too loud with
 * a hot capture over a quiet one), until the app sent the edit again, or for good without the app.
 *
 * So the slot's unsaved capture has its level here. It counts while the slot holds unsaved edits (the
 * draft bits); Save and Reset end those. Pure: host tests in tests/test_unsaved_cal.c. */
#ifndef UNSAVED_CAL_H
#define UNSAVED_CAL_H

#include <stdint.h>

#include "dsp.h"

typedef struct {
    nam_cal_cfg_t  *of;    /* [slots], or NULL: no memory for them, the saved levels play */
    const uint32_t *draft; /* bit per slot: holds unsaved edits */
} unsaved_cal_t;

static inline int unsaved_edits(const unsaved_cal_t *u, int slot) {
    return u->draft && ((u->draft[slot >> 5] >> (slot & 31)) & 1u);
}

/* The levels that go with the captures in `slot`, or NULL: the saved ones do. */
static inline nam_cal_cfg_t *unsaved_cal_get(const unsaved_cal_t *u, int slot) {
    if (!u->of || !unsaved_edits(u, slot)) return 0;
    return (u->of[slot].magic == NAM_CAL_MAGIC) ? &u->of[slot] : 0;
}

/* A capture went into `slot` while it plays, at the levels `live`; the ones it needs follow. */
static inline void unsaved_cal_begin(const unsaved_cal_t *u, int slot, const nam_cal_cfg_t *live) {
    if (u->of) u->of[slot] = *live;
}

/* The levels changed while `slot` plays. */
static inline void unsaved_cal_follow(const unsaved_cal_t *u, int slot, const nam_cal_cfg_t *live) {
    nam_cal_cfg_t *c = unsaved_cal_get(u, slot);
    if (c) *c = *live;
}

/* New unsaved edits begin in `slot`: levels left from earlier ones aren't theirs. */
static inline void unsaved_cal_drop(const unsaved_cal_t *u, int slot) {
    if (u->of) u->of[slot].magic = 0u;
}

#endif
