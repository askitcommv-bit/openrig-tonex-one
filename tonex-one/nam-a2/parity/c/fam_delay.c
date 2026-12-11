#include "harness.h"
#include "../../fw/fx.h"
#include <stdio.h>
#include <string.h>

/* fx.c's 4-Tap settings check cold_code_ready() (custom taps need the SDRAM code). Weak, so a
 * cold_code_ready() added to stubs.c later wins without a clash. */
__attribute__((weak)) int cold_code_ready(void) { return 1; }

/* The harness never calls fx_init(), so without it the delay runs the OCRAM fallback. fx_init()
 * claims the SDRAM lines once (sdram_ok() is 1 in stubs.c) and resets everything after. */
void time_fx_case_init(void) {
    fx_init();
    /* g_time_lvl survives fx_reset_state: settle it at exactly 1.0. It only jumps when the new
     * level is higher, so pull it below 1.0 first (from any level up to ~1000), then jump. */
    for (int i = 0; i < 20000; i++) fx_set_time_fx_level(1e-3f);
    fx_set_time_fx_level(1.0f);
}

/* Time level for block k: extra tl=<permille> from block tl_at (default 0); 1.0 without tl. */
float time_fx_level_at(const case_t *c, int k) {
    int tl = extra_int(c, "tl", -1);
    if (tl < 0 || k < extra_int(c, "tl_at", 0)) return 1.0f;
    return (float)tl / 1000.0f;
}

/* Engine on/off: off from block off_at, on again from on_at (-1 = stays off). */
int time_fx_enabled_at(const case_t *c, int k) {
    int off = extra_int(c, "off_at", -1), on = extra_int(c, "on_at", -1);
    return !(off >= 0 && k >= off && (on < 0 || k < on));
}

/* 4-Tap per-tap settings at block k, or 0 for none (the original taps). Extras: mt=N (a unit from
 * block N), mt_off=N (none again from N), mtf=1 (Free times), per tap t=0..3 mt<t>t (14-bit time),
 * mt<t>f (feedback share), mt<t>p (pan), mt<t>l (level), each defaulting to mtap_unit_default;
 * mtq_at=N with mtq<t>t/f/p/l: changed values from block N. */
static int mtap_at(const case_t *c, int k, mtap_unit_t *u) {
    int from = extra_int(c, "mt", -1), off = extra_int(c, "mt_off", -1);
    if (from < 0 || k < from || (off >= 0 && k >= off)) return 0;
    mtap_unit_default(u, FX_DELAY);
    if (extra_int(c, "mtf", 0)) u->flags |= MTAP_FLAG_FREE;
    int q = extra_int(c, "mtq_at", -1);
    for (int t = 0; t < (int)MTAP_TAPS; t++) {
        for (int pass = 0; pass < 2; pass++) {
            if (pass == 1 && (q < 0 || k < q)) break;
            const char *pre = pass ? "mtq" : "mt";
            char key[16];
            mtap_tap_t *tp = &u->tap[t];
            int tm = (tp->time_hi << 7) | tp->time_lo;
            snprintf(key, sizeof key, "%s%dt", pre, t); tm = extra_int(c, key, tm);
            tp->time_hi = (uint8_t)((tm >> 7) & 0x7F); tp->time_lo = (uint8_t)(tm & 0x7F);
            snprintf(key, sizeof key, "%s%df", pre, t); tp->fb_cc  = (uint8_t)extra_int(c, key, tp->fb_cc);
            snprintf(key, sizeof key, "%s%dp", pre, t); tp->pan_cc = (uint8_t)extra_int(c, key, tp->pan_cc);
            snprintf(key, sizeof key, "%s%dl", pre, t); tp->lvl_cc = (uint8_t)extra_int(c, key, tp->lvl_cc);
        }
    }
    return 1;
}

/* Delay instance 0, driven like dsp.c (assign_time_fx_instances + run_single_block).
 * Extras: dlo / dhi (wet cuts cc), kd=1 (Kill Dry), trail_at=N (input_en 0 from block N),
 * tl / tl_at (time level), off_at / on_at (block off: rings out with its last settings, frees its
 * ring when silent; turning on requests a clear), bg=N (fx_background_step(N) after each block),
 * t2_at / t2 (a third Time value from block N), mt... (4-Tap per-tap settings, see mtap_at). */
int run_delay(const case_t *c, const float *il, const float *ir, float *ol, float *orr, int nb) {
    time_fx_case_init();
    fx_tone_cfg_t t; fx_tone_default(&t);
    t.dly_lo_cc = (uint8_t)extra_int(c, "dlo", 0);
    t.dly_hi_cc = (uint8_t)extra_int(c, "dhi", 127);
    if (extra_int(c, "kd", 0)) t.flags |= FX_TONE_FLAG_KILL_DRY;
    fx_set_tone_cfg(&t);
    int trail_at = extra_int(c, "trail_at", -1);
    int bg = extra_int(c, "bg", 0);
    int t2_at = extra_int(c, "t2_at", -1), t2 = extra_int(c, "t2", 0);
    fx_block_t last = { 0, 0, { 0 } };
    int was_on = 1;
    for (int k = 0; k < nb; k++) {
        float l[48], r[48];
        memcpy(l, il + k * 48, sizeof l);
        memcpy(r, ir + k * 48, sizeof r);
        fx_block_t b = { 1, 0, { 0 } };
        int sub; case_knobs_at(c, k, &sub, b.p);
        if (t2_at >= 0 && k >= t2_at) b.p[0] = (uint8_t)t2;
        b.model = (uint8_t)((FXCAT_DELAY << 3) | (sub & 7));
        int on = time_fx_enabled_at(c, k);
        if (on && !was_on) fx_delay_request_clear(0); /* dsp_set_fx_enable rising edge */
        was_on = on;
        fx_set_time_fx_level(time_fx_level_at(c, k));
        mtap_unit_t mu;
        fx_set_mtap(0, mtap_at(c, k, &mu) ? &mu : NULL); /* every block, before the need */
        uint32_t need = on ? fx_delay_need(&b, 0) : fx_delay_has_tail(0) ? fx_delay_need(&last, 0) : 0u;
        fx_set_delay_needs(need, 0u);
        if (on) {
            last = b;
            fx_process_delay_trails(0, l, r, &b, (trail_at >= 0 && k >= trail_at) ? 0 : 1);
        } else if (fx_delay_has_tail(0)) {
            fx_process_delay_trails(0, l, r, &last, 0);
        }
        if (bg > 0) fx_background_step((uint32_t)bg);
        memcpy(ol + k * 48, l, sizeof l);
        memcpy(orr + k * 48, r, sizeof r);
    }
    return 0;
}
