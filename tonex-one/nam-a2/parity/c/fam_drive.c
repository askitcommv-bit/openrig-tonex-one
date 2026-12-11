#include "harness.h"
#include "../../fw/fx.h"
#include <string.h>

/* Drive: slot 0. */
int run_drive(const case_t *c, const float *il, const float *ir, float *ol, float *orr, int nb) {
    fx_reset_state();
    for (int k = 0; k < nb; k++) {
        float l[48], r[48];
        memcpy(l, il + k * 48, sizeof l);
        memcpy(r, ir + k * 48, sizeof r);
        fx_block_t b = { 1, 0, { 0 } };
        int sub; case_knobs_at(c, k, &sub, b.p);
        b.model = (uint8_t)((FXCAT_DRIVE << 3) | (sub & 7));
        fx_process_drive(0, l, r, &b);
        memcpy(ol + k * 48, l, sizeof l);
        memcpy(orr + k * 48, r, sizeof r);
    }
    return 0;
}
