#include "harness.h"
#include "fx.h"
#include "freeze.h"
#include <stdio.h>
#include <string.h>

void pitchfam_knobs(const case_t *c, int g, int *sub, uint8_t p[4]); /* fam_pitch.c */

/* Audio Freeze. Extras: on0..on3 / off0..off3 = global block at which the trigger is pressed /
 * released (before that block runs; press then release in one block = a short tap), rep=N,
 * rst=N (freeze_reset at block N), ramp_* (as fam_pitch.c). */
int run_freeze(const case_t *c, const float *il, const float *ir, float *ol, float *orr, int nb) {
    fx_reset_state();
    freeze_init(); /* allocates the rings once (stubs.c sdram_alloc), then freeze_reset */
    int on[4], off[4];
    for (int i = 0; i < 4; i++) {
        char kn[8], kf[8];
        snprintf(kn, sizeof kn, "on%d", i);
        snprintf(kf, sizeof kf, "off%d", i);
        on[i] = extra_int(c, kn, -1);
        off[i] = extra_int(c, kf, -1);
    }
    int rep = extra_int(c, "rep", 1);
    int rst = extra_int(c, "rst", -1);
    if (rep < 1) rep = 1;
    for (int pass = 0; pass < rep; pass++) {
        for (int k = 0; k < nb; k++) {
            int g = pass * nb + k;
            float l[48], r[48];
            memcpy(l, il + k * 48, sizeof l);
            memcpy(r, ir + k * 48, sizeof r);
            if (g == rst) freeze_reset();
            for (int i = 0; i < 4; i++) {
                if (g == on[i]) freeze_set_trigger(1);
                if (g == off[i]) freeze_set_trigger(0);
            }
            fx_block_t b = { 1, 0, { 0 } };
            int sub; pitchfam_knobs(c, g, &sub, b.p);
            b.model = (uint8_t)((FXCAT_FREEZE << 3) | (sub & 7));
            freeze_process(l, r, &b);
            memcpy(ol + k * 48, l, sizeof l);
            memcpy(orr + k * 48, r, sizeof r);
        }
    }
    return 0;
}
