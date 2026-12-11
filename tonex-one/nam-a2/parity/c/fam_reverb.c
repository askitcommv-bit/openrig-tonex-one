#include "harness.h"
#include "../../fw/fx.h"
#include <string.h>

void  time_fx_case_init(void);                     /* fam_delay.c */
float time_fx_level_at(const case_t *c, int k);
int   time_fx_enabled_at(const case_t *c, int k);

/* Reverb instance 0, driven like dsp.c. Extras: rlo / rhi (wet cuts cc), trail_at, tl / tl_at,
 * off_at / on_at (as in fam_delay.c). A sub-model change (chg + qsub) requests a clear, like
 * dsp_set_fx_model. */
int run_reverb(const case_t *c, const float *il, const float *ir, float *ol, float *orr, int nb) {
    time_fx_case_init();
    fx_tone_cfg_t t; fx_tone_default(&t);
    t.rev_lo_cc = (uint8_t)extra_int(c, "rlo", 0);
    t.rev_hi_cc = (uint8_t)extra_int(c, "rhi", 127);
    fx_set_tone_cfg(&t);
    int trail_at = extra_int(c, "trail_at", -1);
    fx_block_t last = { 0, 0, { 0 } };
    int was_on = 1, prev_sub = c->sub;
    for (int k = 0; k < nb; k++) {
        float l[48], r[48];
        memcpy(l, il + k * 48, sizeof l);
        memcpy(r, ir + k * 48, sizeof r);
        fx_block_t b = { 1, 0, { 0 } };
        int sub; case_knobs_at(c, k, &sub, b.p);
        b.model = (uint8_t)((FXCAT_REVERB << 3) | (sub & 7));
        if ((sub & 7) != (prev_sub & 7)) fx_reverb_request_clear(0);
        prev_sub = sub;
        int on = time_fx_enabled_at(c, k);
        if (on && !was_on) fx_reverb_request_clear(0);
        was_on = on;
        fx_set_time_fx_level(time_fx_level_at(c, k));
        if (on) {
            last = b;
            fx_process_reverb_trails(0, l, r, &b, (trail_at >= 0 && k >= trail_at) ? 0 : 1);
        } else if (fx_reverb_has_tail(0)) {
            fx_process_reverb_trails(0, l, r, &last, 0);
        }
        memcpy(ol + k * 48, l, sizeof l);
        memcpy(orr + k * 48, r, sizeof r);
    }
    return 0;
}
