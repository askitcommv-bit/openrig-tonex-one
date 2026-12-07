#ifndef TONEX_NAM_LOADER_H
#define TONEX_NAM_LOADER_H

#include "../deps/tone3000-embedded/engines/cortex-m7/a2lite/nam_a2lite.h"
#include "cold.h"

/* Fills `dst` from a capture's flat weight list, exactly like the engine's generated
 * nam_a2lite_load_weights() (same bytes, same order, same return codes), in ~0.6 KB instead of
 * 21 KB of unrolled code. Returns 0, or -1 if `num_weights` is not the engine's weight count. */
COLD_CALL int nam_loader_load(nam_a2lite_weights_t *dst, const float *weights, int num_weights);

#endif /* TONEX_NAM_LOADER_H */
