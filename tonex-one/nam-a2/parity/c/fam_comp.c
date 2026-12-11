#include "harness.h"
#include "../../fw/fx.h"
#include <string.h>

/* Comp: slot 0 (and slot 1 in series with extra sub2=N: a second compressor, model N, same knobs).
 * Extra meters=1: every 40 blocks (the pedal's 25 Hz meter rate) fx_take_comp_meters is read and
 * written over the first samples of that block: L[0..2] = slot 0 gain code, in peak, out peak;
 * R[0..2] = the same for slot 1. */
int run_comp(const case_t *c, const float *il, const float *ir, float *ol, float *orr, int nb) {
    fx_reset_state();
    uint8_t mg[FX_ASSIGNABLE_SLOTS];
    float mi[FX_ASSIGNABLE_SLOTS], mo[FX_ASSIGNABLE_SLOTS];
    fx_take_comp_meters(mg, mi, mo); /* the holds outlive fx_reset_state: clear the last case's */
    int meters = extra_int(c, "meters", 0);
    int sub2 = extra_int(c, "sub2", -1);
    for (int k = 0; k < nb; k++) {
        float l[48], r[48];
        memcpy(l, il + k * 48, sizeof l);
        memcpy(r, ir + k * 48, sizeof r);
        fx_block_t b = { 1, 0, { 0 } };
        int sub; case_knobs_at(c, k, &sub, b.p);
        b.model = (uint8_t)((FXCAT_COMP << 3) | (sub & 7));
        fx_process_comp(0, l, r, &b);
        if (sub2 >= 0) {
            b.model = (uint8_t)((FXCAT_COMP << 3) | (sub2 & 7));
            fx_process_comp(1, l, r, &b);
        }
        if (meters && (k + 1) % 40 == 0) {
            fx_take_comp_meters(mg, mi, mo);
            l[0] = (float)mg[0]; l[1] = mi[0]; l[2] = mo[0];
            r[0] = (float)mg[1]; r[1] = mi[1]; r[2] = mo[1];
        }
        memcpy(ol + k * 48, l, sizeof l);
        memcpy(orr + k * 48, r, sizeof r);
    }
    return 0;
}
