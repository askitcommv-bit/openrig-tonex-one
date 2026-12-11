#include "harness.h"
#include "../../fw/fx.h"
#include <string.h>

/* Gate: slot 0. Extras: gate_sc=1 detects from the clean input (the stimulus' left channel). */
int run_gate(const case_t *c, const float *il, const float *ir, float *ol, float *orr, int nb) {
    fx_reset_state();
    fx_tone_cfg_t t; fx_tone_default(&t);
    if (extra_int(c, "gate_sc", 0)) t.flags |= FX_TONE_FLAG_GATE_SC;
    fx_set_tone_cfg(&t);
    for (int k = 0; k < nb; k++) {
        float l[48], r[48], dry[48];
        memcpy(l, il + k * 48, sizeof l);
        memcpy(r, ir + k * 48, sizeof r);
        memcpy(dry, il + k * 48, sizeof dry);
        fx_block_t b = { 1, 0, { 0 } };
        int sub; case_knobs_at(c, k, &sub, b.p);
        b.model = (uint8_t)((FXCAT_GATE << 3) | (sub & 7));
        fx_set_gate_sidechain(dry);
        fx_process_gate(0, l, r, &b);
        memcpy(ol + k * 48, l, sizeof l);
        memcpy(orr + k * 48, r, sizeof r);
    }
    return 0;
}
