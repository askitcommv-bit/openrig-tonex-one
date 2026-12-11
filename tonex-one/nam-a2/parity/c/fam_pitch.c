#include "harness.h"
#include "fx.h"
#include <string.h>

/* Knobs at global block g: the case's knobs (with its chg event), then an optional ramp on knob
 * ramp_k: linear ramp_a -> ramp_b over blocks ramp_s..ramp_e, or with ramp_per=P a triangle
 * a -> b -> a every P blocks from ramp_s. Same rule as the Rust `run::pitch::knobs`. */
void pitchfam_knobs(const case_t *c, int g, int *sub, uint8_t p[4]) {
    case_knobs_at(c, g, sub, p);
    int k = extra_int(c, "ramp_k", -1);
    if (k < 0 || k > 3) return;
    int a = extra_int(c, "ramp_a", 0), b = extra_int(c, "ramp_b", 127);
    int s = extra_int(c, "ramp_s", 0), e = extra_int(c, "ramp_e", s + 1);
    int per = extra_int(c, "ramp_per", 0);
    if (g < s) return;
    int v;
    if (per >= 2) {
        int ph = (g - s) % per, half = per / 2;
        v = (ph < half) ? a + (b - a) * ph / half : b - (b - a) * (ph - half) / (per - half);
    } else {
        v = (g >= e || e <= s) ? b : a + (b - a) * (g - s) / (e - s);
    }
    p[k] = (uint8_t)v;
}

/* Pitch, slot 7. Extras: inst=0|1 (pitch A's OCRAM ring or B's ITCM ring), rep=N (play the
 * stimulus N times, record the last pass; knob events count global blocks), rt=N (preset switch
 * with trails at block N: fx_reset_pre_time_state), dual=1 (the other instance in series after it,
 * sub b_sub, knobs b_p0..b_p3, default the case's), ramp_* (see pitchfam_knobs). */
int run_pitch(const case_t *c, const float *il, const float *ir, float *ol, float *orr, int nb) {
    fx_reset_state();
    int inst = extra_int(c, "inst", 0) & 1;
    int rep = extra_int(c, "rep", 1);
    int rt = extra_int(c, "rt", -1);
    int dual = extra_int(c, "dual", 0);
    if (rep < 1) rep = 1;
    for (int pass = 0; pass < rep; pass++) {
        for (int k = 0; k < nb; k++) {
            int g = pass * nb + k;
            float l[48], r[48];
            memcpy(l, il + k * 48, sizeof l);
            memcpy(r, ir + k * 48, sizeof r);
            if (g == rt) fx_reset_pre_time_state();
            fx_block_t b = { 1, 0, { 0 } };
            int sub; pitchfam_knobs(c, g, &sub, b.p);
            b.model = (uint8_t)((FXCAT_PITCH << 3) | (sub & 7));
            fx_process_pitch(7, inst, l, r, &b);
            if (dual) {
                fx_block_t b2 = { 1, 0, { 0 } };
                b2.model = (uint8_t)((FXCAT_PITCH << 3) | (extra_int(c, "b_sub", sub) & 7));
                b2.p[0] = (uint8_t)extra_int(c, "b_p0", b.p[0]);
                b2.p[1] = (uint8_t)extra_int(c, "b_p1", b.p[1]);
                b2.p[2] = (uint8_t)extra_int(c, "b_p2", b.p[2]);
                b2.p[3] = (uint8_t)extra_int(c, "b_p3", b.p[3]);
                fx_process_pitch(9, inst ^ 1, l, r, &b2);
            }
            memcpy(ol + k * 48, l, sizeof l);
            memcpy(orr + k * 48, r, sizeof r);
        }
    }
    return 0;
}
