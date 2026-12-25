#ifndef NAM_REST_H
#define NAM_REST_H
/* Brings a capture to rest: the state it is in after a long silence, without playing the silence.
 *
 * A capture has to be at rest before it is heard, or it starts with a thump (nam_plan.h). Its memory
 * reaches 6347 samples back, and playing that much silence takes 0.1 s of the time the preset in use
 * leaves over, up to 2 s for a heavy one. In silence, though, every layer sees one and the same column
 * over and over, and hands the next layer one column in turn. So each layer's column is worked out once,
 * from the layer before it, and written over its whole ring: ~7000 columns to copy, no audio to run.
 *
 *     nam_rest_begin(&job);
 *     while (!nam_rest_step(inst, &job, 256)) { ... }     in slices, inst's weights set
 *
 * Same result as NAM_A2LITE_PREWARM_SAMPLES of zeros, whatever was in the state before
 * (fw/tests/test_nam_rest.c). nam_a2lite_prewarm() uses it too. */

#include "../deps/tone3000-embedded/engines/cortex-m7/a2lite/nam_a2lite.h"

typedef struct {
    float   in[3];   /* the layer's column, and what it hands to the next one */
    float   out[3];
    float   head[3]; /* the sum of the layers' outputs so far */
    int16_t col;     /* next column of the ring to write; 0: the layer still has to be worked out */
    uint8_t layer;
} nam_rest_t;

void nam_rest_begin(nam_rest_t *j);
/* Writes up to `max_cols` columns. Returns 1 when the engine is at rest. */
int  nam_rest_step(nam_a2lite_t *inst, nam_rest_t *j, int max_cols);

#endif
