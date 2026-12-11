#include "harness.h"
#include "../../fw/cab_ir.h"
#include <string.h>

/* Cab: unit 0 (CAB 1) or unit 1 (extra unit=1, CAB 2), driven the way dsp.c drives it.
 * Extras:
 *   m1t m1p m1a m1d m2t m2p m2a m2d mb ph rm fl  mic setup over the unit's default (fl = reserved flags);
 *                                                after chg, q<name> (e.g. qmb=100) changes it.
 *   chg2=N q2sub=M   a second model change at block N.
 *   ir=K ir2=K       IR 1 / IR 2 (synthetic, K = 1, 2: 1024 samples; 3: 2048-sample long IR).
 *   swap=N swapir=K  loads IR K as IR 1 at block N (dsp_load_ir_unit_ex, silent).
 *   chain=1 sub2=M   CAB 1 (sub) then CAB 2 (model M, CAB 2 mic default) in series. */

static const char *MIC_KEYS[12] = { "m1t", "m1p", "m1a", "m1d", "m2t", "m2p", "m2a", "m2d", "mb", "ph", "rm", "fl" };

static void mic_at(const case_t *c, int unit, int blk, cab_mic_cfg_t *m) {
    cab_ir_default_mic(m, unit);
    uint8_t *f = (uint8_t *)m;
    for (int i = 0; i < 12; i++) f[i] = (uint8_t)extra_int(c, MIC_KEYS[i], f[i]);
    int chg = extra_int(c, "chg", -1);
    if (chg >= 0 && blk >= chg) {
        char k[8];
        for (int i = 0; i < 12; i++) {
            k[0] = 'q'; strcpy(k + 1, MIC_KEYS[i]);
            f[i] = (uint8_t)extra_int(c, k, f[i]);
        }
    }
}

/* Synthetic IR, integer-only (the Rust side generates the same): LCG noise under an integer decay. */
static int16_t g_pcm[4][2048];
static const float IR_SCALE[4] = { 0.0f, 2.288818359375e-05f, 1.52587890625e-05f, 1.1444091796875e-05f };
static void make_irs(void) {
    static const uint32_t seed[4] = { 0u, 0x1234u, 0xBEEFu, 0xC0FFEEu };
    static const int len[4] = { 0, 1024, 1024, 2048 }, shift[4] = { 0, 6, 5, 9 };
    for (int id = 1; id <= 3; id++) {
        uint32_t s = seed[id];
        int32_t amp = 32767;
        for (int i = 0; i < len[id]; i++) {
            s = s * 1664525u + 1013904223u;
            int32_t v = (int32_t)(s >> 16) - 32768;
            g_pcm[id][i] = (int16_t)((v * amp) >> 15);
            amp -= amp >> shift[id];
            if (amp < 64) amp = 64;
        }
        g_pcm[id][0] = 30000;
        g_pcm[id][3] = (int16_t)(id == 2 ? 20000 : -12000);
    }
}

static void load_cab1(int ir1, int ir2, const cab_mic_cfg_t *cfg) {
    if (ir1 == 3) {
        cab_ir_load_long(g_pcm[3], g_pcm[3] + 1024, IR_SCALE[3]);
    } else if ((cfg->reserved & CAB_FLAG_DUAL_IR_MIX) && ir2 > 0) {
        cab_ir_load_dual_i16(g_pcm[ir1], IR_SCALE[ir1], g_pcm[ir2], IR_SCALE[ir2], cfg);
    } else {
        cab_ir_load_i16(0, g_pcm[ir1], IR_SCALE[ir1]);
    }
}

static int mix_changed(const cab_mic_cfg_t *a, const cab_mic_cfg_t *b) {
    uint8_t mask = CAB_FLAG_DUAL_IR_MIX | CAB_FLAG_MIC1_MUTE | CAB_FLAG_MIC2_MUTE;
    int was = (a->reserved & CAB_FLAG_DUAL_IR_MIX) != 0, now = (b->reserved & CAB_FLAG_DUAL_IR_MIX) != 0;
    return was != now || (now && (a->mic_blend != b->mic_blend || a->mic2_phase != b->mic2_phase ||
                                  (a->reserved & mask) != (b->reserved & mask)));
}

int run_cab(const case_t *c, const float *il, const float *ir, float *ol, float *orr, int nb) {
    make_irs();
    cab_ir_init();
    cab_ir_reset_all(); /* init leaves the shared delay line (g_fdl_*) as it was: zeroed at boot on the pedal */
    int unit = extra_int(c, "unit", 0) ? 1 : 0;
    int chain = extra_int(c, "chain", 0);
    int ir1 = extra_int(c, "ir", 0), ir2 = extra_int(c, "ir2", 0);
    int swap = extra_int(c, "swap", -1), swapir = extra_int(c, "swapir", 0);
    int chg2 = extra_int(c, "chg2", -1);
    cab_mic_cfg_t prev; memset(&prev, 0, sizeof prev);
    int prev_model = -1;
    for (int k = 0; k < nb; k++) {
        float l[48], r[48];
        memcpy(l, il + k * 48, sizeof l);
        memcpy(r, ir + k * 48, sizeof r);
        fx_block_t b = { 1, 0, { 0 } };
        int sub; case_knobs_at(c, k, &sub, b.p);
        if (chg2 >= 0 && k >= chg2) sub = extra_int(c, "q2sub", sub);
        b.model = (uint8_t)sub;

        cab_mic_cfg_t want, cur;
        mic_at(c, unit, k, &want);
        cab_ir_set_mic_cfg(unit, &want);          /* dsp_set_cab_mic */
        cab_ir_get_mic_cfg(unit, &cur);
        if (ir1 > 0 && unit == 0) {
            if (k == swap) {
                ir1 = swapir;                       /* dsp_load_ir_unit_ex(silent): loads at once */
                load_cab1(ir1, ir2, &cur);
            } else if (sub == 0 && (prev_model != 0 || mix_changed(&prev, &cur))) {
                load_cab1(ir1, ir2, &cur);          /* preset load / dsp_set_fx_model / dsp_set_cab_mic */
            }
        } else if (ir1 > 0 && unit == 1 && sub == 0 && prev_model != 0) {
            cab_ir_load_i16(1, g_pcm[ir1], IR_SCALE[ir1]);
        }
        prev = cur;
        prev_model = sub;

        cab_ir_process(unit, l, r, &b);
        if (chain) {
            fx_block_t b2 = b;
            b2.model = (uint8_t)extra_int(c, "sub2", 2);
            cab_ir_process(1, l, r, &b2);
        }
        memcpy(ol + k * 48, l, sizeof l);
        memcpy(orr + k * 48, r, sizeof r);
    }
    return 0;
}
