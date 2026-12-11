/* Parity harness: runs the firmware DSP on x86-64 as the reference for openrig-fx.
 * One case = one family, sub-model, four knobs, a stimulus and optional extras (key=value). */
#ifndef PARITY_HARNESS_H
#define PARITY_HARNESS_H
#include <stdint.h>

#define PB 48 /* samples per block */

typedef struct {
    char name[96];
    char fam[24];
    int  sub;
    int  p[4];
    char stim[32];
    char extra[512]; /* space-separated key=value */
} case_t;

/* Processes nblocks of stereo input (in_l/in_r, nblocks*48 each) into out_l/out_r.
 * Returns 0 on success. A runner starts from fresh state. */
typedef int (*runner_fn)(const case_t *c, const float *in_l, const float *in_r,
                         float *out_l, float *out_r, int nblocks);

/* Integer extra `key` (e.g. "dly_lo=40"), or `def` when absent. */
int extra_int(const case_t *c, const char *key, int def);

/* Knob change event: extra "chg=N" switches at block N to sub "qsub" and knobs "q0".."q3"
 * (each defaulting to the case's own value). Fills *sub / p[4] for block `blk`. */
void case_knobs_at(const case_t *c, int blk, int *sub, uint8_t p[4]);

#endif
