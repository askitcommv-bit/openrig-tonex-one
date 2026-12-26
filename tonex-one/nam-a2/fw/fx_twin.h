#ifndef TONEX_FX_TWIN_H
#define TONEX_FX_TWIN_H

/* Twin Echo (Delay sub-model FXDLY_TWIN): two stereo echoes in a row, the first at 3/4 of the second.
 *
 *   guitar -> saturation -> low-pass -+-> echo 1 -+----------------> out
 *                                     |           |
 *                                     +-> ( + ) <-+-> (-1) -> echo 2 -> out
 *
 * Echo 2 repeats the guitar and everything echo 1 plays, so a few notes spread out into a pattern dense enough
 * to pass for a reverb. Written from Robert Keeley's public description of the "halo" sound he built with Andy
 * Timmons (Fractal forum): the order of the parts, the 3/4, the turned phase, the filters' range and how far each
 * echo's time swings are his; the curves in between are ours. No code or measurement of a pedal went into it.
 *
 * It plays on the Delay's own line (echo 2) and one more in SDRAM (echo 1). fx.c does what every Delay does:
 * trails, ducking, kill dry, mix and the wet cuts, which act on both echoes. Both echoes are far longer than an
 * audio block, so a whole block of them can be read before the block goes in. */

#include <stdint.h>

#include "cold.h"
#include "dsp_block.h"
#include "dsp_math.h"
#include "fx_store.h"

/* How far the times swing at full Mod Depth, end to end: 9 and 15 ms */
#define TWIN_SWING1 432.0f
#define TWIN_SWING2 720.0f
/* Echo 1's line: 1500 ms, half its swing, a block and the interpolation */
#define TWIN_LINE   72320u

/* How loud both echoes are heard: as loud together as the other Delays */
#define TWIN_OUT 0.49f

/* Echo 1's place between two repeats of echo 2 (setting Spacing) */
enum { TWIN_3_4 = 0, TWIN_2_3, TWIN_1_2, TWIN_GOLDEN, TWIN_SPACINGS };

/* The settings besides the knobs, 0..127. Rate and Saturation: 0 = never set. */
typedef struct {
    uint8_t rate, sat, spacing;
} twin_set_t;
#define TWIN_RATE_DEFAULT 45u /* 0.5 Hz */
#define TWIN_SAT_DEFAULT  39u /* 30 % */

typedef struct {
    twin_set_t set;
    uint8_t    on;             /* it played the block before this one: its line and filters go on */
    uint32_t   wr, heard;      /* echo 1's line: write position, samples in it that are its own */
    uint32_t   ph;             /* modulation */
    float      depth, sat;     /* as they play, on their way to the settings: 0..1 */
    float      rate, rate_to;  /* ... in two steps */
    float      part, part_to;  /* echo 2's sides apart, in quarter turns */
    float      swing[2][2];    /* where the modulation has each head, in samples: [echo][left / right] */
    float      at[2], to[2];   /* both times in samples, and where they go over to */
    uint32_t   swap;           /* samples until they are there; 0 = settled */
    float      in_lp[2];       /* input low-pass, left / right */
    float      dc[2][2];       /* the offset kept out of each line */
    float      lp[2][2];       /* each echo's low-pass */
} twin_t;

/* One of the two stereo lines */
typedef struct {
    fxs_t   *l, *r;
    uint32_t len, wr, heard;
} twin_line_t;

/* What one block of the lines plays: [echo][left / right] */
typedef float twin_wet_t[2][2][DSP_MAX_BLOCK_SIZE];

/* The block's worth of both echoes. time: echo 2's, in samples; depth: Mod Depth, 0..1.
 * line1 is the Twin Echo's own (its wr and heard are filled in here), line2 the Delay's. */
EXT_ITCM void twin_read(twin_t *T, twin_line_t *line1, const twin_line_t *line2, uint32_t time, float depth, twin_wet_t wet);

/* Puts the guitar and what came out of the echoes (after the wet cuts) back in. fb: feedback before and after
 * the block; lvl: the level the signal has here (fx_set_time_fx_level). Moves line1 and line2 on. */
EXT_ITCM void twin_write(twin_t *T, twin_line_t *line1, twin_line_t *line2, const float in_l[DSP_MAX_BLOCK_SIZE],
                         const float in_r[DSP_MAX_BLOCK_SIZE], twin_wet_t wet, float fb0, float fb1, float lvl);

/* The longest it may be silent between two echoes, in samples */
static inline DSP_ALWAYS_INLINE uint32_t twin_longest(const twin_t *T) {
    const float t = T->at[1] > T->to[1] ? T->at[1] : T->to[1];
    return (uint32_t)(t + 0.5f * TWIN_SWING2);
}

#endif /* TONEX_FX_TWIN_H */
