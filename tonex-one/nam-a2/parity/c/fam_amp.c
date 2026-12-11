#include "harness.h"
#include "../../fw/amp_sim.h"
#include <string.h>

/* Amp sims: unit 0 (NAM 1 slot), b.model = amp model 1..16 (the case's sub). */
int run_amp(const case_t *c, const float *il, const float *ir, float *ol, float *orr, int nb) {
    amp_sim_init();
    for (int k = 0; k < nb; k++) {
        float l[48], r[48];
        memcpy(l, il + k * 48, sizeof l);
        memcpy(r, ir + k * 48, sizeof r);
        fx_block_t b = { 1, 0, { 0 } };
        int sub; case_knobs_at(c, k, &sub, b.p);
        b.model = (uint8_t)sub;
        amp_sim_process(0, l, r, &b);
        memcpy(ol + k * 48, l, sizeof l);
        memcpy(orr + k * 48, r, sizeof r);
    }
    return 0;
}
