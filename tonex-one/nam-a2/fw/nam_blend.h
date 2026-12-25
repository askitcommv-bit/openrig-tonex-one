#ifndef NAM_BLEND_H
#define NAM_BLEND_H
/* One NAM taking over from another in the same block (dsp.c), apart so the host tests run it
 * (fw/tests/test_nam_blend.c). Both play for NAM_BLEND_SAMPLES:
 *
 *   0 .. LEAD         the new one runs unheard, its input ramping in: it was warmed with silence, and
 *                     a signal that starts mid-waveform rings in it;
 *   LEAD .. SAMPLES   it takes over, on the curve of sw_fade.h. The shares add up to 1, as two captures
 *                     of the same guitar are mostly in step. */

#include <stdint.h>
#include "sw_fade.h"

#define NAM_BLEND_LEAD    240 /* 5 ms at 48 kHz */
#define NAM_BLEND_FADE    480 /* 10 ms */
#define NAM_BLEND_SAMPLES (NAM_BLEND_LEAD + NAM_BLEND_FADE)

/* The level of the new NAM's input at sample `pos` */
static inline float nam_blend_ramp(int pos) {
    return pos >= NAM_BLEND_LEAD ? 1.0f : (float)pos * (1.0f / (float)NAM_BLEND_LEAD);
}

/* The new NAM's share of what is heard at sample `pos`, 0 .. 1 */
static inline float nam_blend_share(int pos) {
    if (pos <= NAM_BLEND_LEAD) return 0.0f;
    if (pos >= NAM_BLEND_SAMPLES) return 1.0f;
    return sw_fade_shape((float)(pos - NAM_BLEND_LEAD) * (1.0f / (float)NAM_BLEND_FADE));
}

/* Is there time for a second NAM? busy: the longest recent audio block, in cycles; nam: what one block of
 * a NAM costs; budget: a block's worth of time. The rest is left for USB, the panel and MIDI. */
static inline int nam_blend_fits(uint32_t busy, uint32_t nam, uint32_t budget) {
    return busy + nam <= budget - budget / 8u;
}

#endif
