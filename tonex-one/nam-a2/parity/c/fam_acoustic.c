#include "harness.h"
#include "fx.h"
#include "acoustic.h"
#include <string.h>

void pitchfam_knobs(const case_t *c, int g, int *sub, uint8_t p[4]); /* fam_pitch.c */

/* Acoustic Sim. Extras: slot=0..9 (default 7), rep=N, rst=N (fx_reset_slot_state at block N:
 * category change), ramp_* (as fam_pitch.c). */
int run_acoustic(const case_t *c, const float *il, const float *ir, float *ol, float *orr, int nb) {
    fx_reset_state();
    int slot = extra_int(c, "slot", 7);
    int rep = extra_int(c, "rep", 1);
    int rst = extra_int(c, "rst", -1);
    if (rep < 1) rep = 1;
    for (int pass = 0; pass < rep; pass++) {
        for (int k = 0; k < nb; k++) {
            int g = pass * nb + k;
            float l[48], r[48];
            memcpy(l, il + k * 48, sizeof l);
            memcpy(r, ir + k * 48, sizeof r);
            if (g == rst) fx_reset_slot_state(slot);
            fx_block_t b = { 1, 0, { 0 } };
            int sub; pitchfam_knobs(c, g, &sub, b.p);
            b.model = (uint8_t)((FXCAT_ACOUSTIC << 3) | (sub & 7));
            acoustic_process(slot, l, r, &b);
            memcpy(ol + k * 48, l, sizeof l);
            memcpy(orr + k * 48, r, sizeof r);
        }
    }
    return 0;
}
