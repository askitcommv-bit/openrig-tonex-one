#include "harness.h"
#include "../../fw/fx.h"
#include <stdio.h>
#include <string.h>

/* EQ: slot 0 (and slot 1 in series with extra sub2=N: a second EQ, sub-model N, same knobs; the
 * firmware's coefficient cache is shared by both slots, openrig's is per instance).
 *
 * Settings from extras (defaults = the firmware defaults):
 *   f<i> g<i> q<i> (band i 0..9 freq / gain / Q cc), lvl (level cc), eqf (eq_ext flags; 64 =
 *   VALID only), lo / hi (EQ cut cc), los / his (cut slope codes into the tone flags).
 * Change event: extra xchg=N applies, at block N, the same keys prefixed with x (xg3=100, xlo=40,
 * xlos=3 ...), each defaulting to its value before the change. Settings are applied in the order
 * dsp.c applies a preset (CS_TONE): fx_set_eq_ext, fx_set_eq_cut, fx_set_tone_cfg. */

typedef struct { eq_ext_cfg_t ext; int lo, hi, los, his; } eq_set_t;

static int ex(const case_t *c, const char *pfx, const char *key, int def) {
    char k[16];
    snprintf(k, sizeof k, "%s%s", pfx, key);
    return extra_int(c, k, def);
}

static void eq_read(const case_t *c, const char *pfx, eq_set_t *s) {
    char k[8];
    for (int i = 0; i < EQ_EXT_MAX_BANDS; i++) {
        snprintf(k, sizeof k, "f%d", i); s->ext.bands[i].freq_cc = (uint8_t)ex(c, pfx, k, s->ext.bands[i].freq_cc);
        snprintf(k, sizeof k, "g%d", i); s->ext.bands[i].gain_cc = (uint8_t)ex(c, pfx, k, s->ext.bands[i].gain_cc);
        snprintf(k, sizeof k, "q%d", i); s->ext.bands[i].q_cc    = (uint8_t)ex(c, pfx, k, s->ext.bands[i].q_cc);
    }
    s->ext.level_cc = (uint8_t)ex(c, pfx, "lvl", s->ext.level_cc);
    s->ext.flags    = (uint8_t)ex(c, pfx, "eqf", s->ext.flags);
    s->lo  = ex(c, pfx, "lo", s->lo);
    s->hi  = ex(c, pfx, "hi", s->hi);
    s->los = ex(c, pfx, "los", s->los);
    s->his = ex(c, pfx, "his", s->his);
}

static void eq_apply(const eq_set_t *s) {
    fx_set_eq_ext(&s->ext);
    fx_set_eq_cut((uint8_t)s->lo, (uint8_t)s->hi);
    fx_tone_cfg_t t; fx_tone_default(&t);
    t.flags = (uint8_t)(((s->los & 3) << FX_TONE_EQ_LO_SLOPE_SH) | ((s->his & 3) << FX_TONE_EQ_HI_SLOPE_SH));
    fx_set_tone_cfg(&t);
}

int run_eq(const case_t *c, const float *il, const float *ir, float *ol, float *orr, int nb) {
    fx_reset_state();
    eq_set_t s;
    fx_eq_ext_default(&s.ext);
    s.lo = EQ_CUT_LO_OFF; s.hi = EQ_CUT_HI_OFF; s.los = 0; s.his = 0;
    eq_read(c, "", &s);
    eq_apply(&s);
    int xchg = extra_int(c, "xchg", -1);
    int sub2 = extra_int(c, "sub2", -1);
    for (int k = 0; k < nb; k++) {
        if (k == xchg) { eq_read(c, "x", &s); eq_apply(&s); }
        float l[48], r[48];
        memcpy(l, il + k * 48, sizeof l);
        memcpy(r, ir + k * 48, sizeof r);
        fx_block_t b = { 1, 0, { 0 } };
        int sub; case_knobs_at(c, k, &sub, b.p);
        b.model = (uint8_t)((FXCAT_EQ << 3) | (sub & 7));
        fx_process_eq(0, l, r, &b);
        if (sub2 >= 0) {
            b.model = (uint8_t)((FXCAT_EQ << 3) | (sub2 & 7));
            fx_process_eq(1, l, r, &b);
        }
        memcpy(ol + k * 48, l, sizeof l);
        memcpy(orr + k * 48, r, sizeof r);
    }
    return 0;
}
