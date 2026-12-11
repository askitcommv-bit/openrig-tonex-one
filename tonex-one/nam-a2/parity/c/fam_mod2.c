#include "harness.h"
#include "../../fw/fx.h"
#include <string.h>

/* Mod 2: slot 0, fx_begin_block() every block like dsp.c, so slot 0 gets rotary pool ring A
 * and the dual block ring B (the firmware lends its two rings in processing order).
 * Extras:
 *   pre=N   run the stimulus N times first (output discarded), then record one more pass: long
 *           runs (LFO phase, ring and filter state over minutes) with a short stimulus.
 *   dual=1  a second block in series on slot 1 with sub "sub2" and knobs "a0".."a3" (each
 *           defaulting to the case's own), output after both. */
static void pass(const case_t *c, const float *il, const float *ir, float *ol, float *orr, int nb) {
    int dual = extra_int(c, "dual", 0);
    fx_block_t b2 = { 1, 0, { 0 } };
    b2.model = (uint8_t)((FXCAT_MOD2 << 3) | (extra_int(c, "sub2", c->sub) & 7));
    static const char *ak[4] = { "a0", "a1", "a2", "a3" };
    for (int j = 0; j < 4; j++) b2.p[j] = (uint8_t)extra_int(c, ak[j], c->p[j]);
    for (int k = 0; k < nb; k++) {
        float l[48], r[48];
        memcpy(l, il + k * 48, sizeof l);
        memcpy(r, ir + k * 48, sizeof r);
        fx_block_t b = { 1, 0, { 0 } };
        int sub; case_knobs_at(c, k, &sub, b.p);
        b.model = (uint8_t)((FXCAT_MOD2 << 3) | (sub & 7));
        fx_begin_block();
        fx_process_mod2(0, l, r, &b);
        if (dual) fx_process_mod2(1, l, r, &b2);
        memcpy(ol + k * 48, l, sizeof l);
        memcpy(orr + k * 48, r, sizeof r);
    }
}

int run_mod2(const case_t *c, const float *il, const float *ir, float *ol, float *orr, int nb) {
    fx_reset_state();
    int pre = extra_int(c, "pre", 0);
    for (int n = 0; n < pre; n++) pass(c, il, ir, ol, orr, nb);
    pass(c, il, ir, ol, orr, nb);
    return 0;
}
