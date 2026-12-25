#ifndef STILL_H
#define STILL_H
/* An effect runs with an fx_run_t (fx.h). For tests that turn no knob: the block with all of them in place. */
#include "../fx_run.h"

static inline const fx_run_t *still(const fx_block_t *b) {
    static fx_run_t run;
    fx_run_set(&run, b);
    return &run;
}
#endif
