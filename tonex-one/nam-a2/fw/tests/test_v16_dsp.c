/* Host unit tests for v1.6 Milestone 2 DSP fixes & Gear Forum usability upgrades:
 *   #90 4-Tap Modulated MTAP_FLAG_LOUD + feedback normalization
 *   #95 Audio Log MIX taper (fx_curve_time_mix_log)
 *   #84 Drive Unity Output Level (fx_curve_drive_unity_lvl & cal)
 *   #93 Output Volume / Makeup Gain (fx_curve_out_vol)
 *   #64 Tremolo Sweepable Shape (Optical & Harmonic, Sine/Tri/Square)
 *   #76 Clean-Room MIT Spring Reverb (impulse + 100% decay stability)
 *   #77 Clean-Room MIT AcuSim (all 6 voices stability + body-box depth)
 *   Usability #1: Footswitch mode mask/order sanitization & cycling
 *   Usability #2: Momentary stutter looper buffer capture/repeat/fade-out
 *   Usability #3: Pre-Chain / Post-Chain looper routing state */
#include <math.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

#include "../fx.h"
#include "../dsp.h"
#include "../fx_curves.h"
#include "../looper.h"
#include "../preset_store.h"

int g_ext_itcm = 1;
static uint8_t g_fake_sdram[2u * 1024u * 1024u];
static size_t  g_sdram_off = 0u;
int    sdram_ok(void) { return 1; }
size_t sdram_bytes_free(void) { return sizeof(g_fake_sdram) - g_sdram_off; }
void  *sdram_alloc(size_t n) {
    n = (n + 3u) & ~(size_t)3u;
    if (g_sdram_off + n > sizeof(g_fake_sdram)) return NULL;
    void *p = &g_fake_sdram[g_sdram_off];
    g_sdram_off += n;
    return p;
}
int cold_code_ready(void) { return 1; }

#include "../comp.c"
#include "../acoustic.c"
#include "../feedback.c"
#include "../dyneq.c"
#include "../fx_plate.c"
#include "../fx_spring.c"
#include "../fx_twin.c"
#include "../fx.c"
#include "../looper.c"

void board_led_color_idx(int led, uint8_t idx) { (void)led; (void)idx; }
void board_led_set(int led, int r, int g, int b) { (void)led; (void)r; (void)g; (void)b; }
void board_led_set_rgb15(int led, uint8_t r, uint8_t g, uint8_t b) { (void)led; (void)r; (void)g; (void)b; }
void tuner_set_active(int a) { (void)a; }
float tuner_tracked_hz(void) { return 0.0f; }
#include "../tuner.h"
#include "still.h"
static tuner_state_t g_ts_stub;
const tuner_state_t *tuner_state(void) { return &g_ts_stub; }
void usb_midi_send_sysex(const uint8_t *buf, int len) { (void)buf; (void)len; }

static int g_fails = 0;
#define CHECK(cond, msg) do { \
    if (!(cond)) { fprintf(stderr, "FAIL: %s\n", msg); g_fails++; } \
} while (0)

static fx_ocram_t g_fake_fxram;

static void test_fx_setup(void) {
    memset(&g_fake_fxram, 0, sizeof(g_fake_fxram));
    memset(&g_rev_ram, 0, sizeof(g_rev_ram));
    memset(g_dly, 0, sizeof(g_dly));
    memset(g_rev, 0, sizeof(g_rev));
    g_dly[0].buf_l = g_fake_fxram.dly_l;
    g_dly[0].buf_r = g_fake_fxram.dly_r;
    g_dly[0].len   = DELAY_MAX_SAMPLES;
    g_dly[0].max_len = DELAY_MAX_SAMPLES;
    g_dly[0].dir   = 1;
    g_rev[0].t = &g_rev_ram.rev_a;
    g_rev[1].t = &g_fake_fxram.rev_b;
    g_dly_sdram_ok = 0u;
    for (int i = 0; i < FX_ASSIGNABLE_SLOTS; i++) {
        memset(&g_slot_fx[i], 0, sizeof(g_slot_fx[i]));
        g_slot_fx[i].gate_gain = 1.0f;
    }
}

static void test_95_log_mix(void) {
    float prev = fx_curve_time_mix_log(0u);
    CHECK(prev == 0.0f, "#95 cc=0 must be exact 0.0");
    for (uint8_t cc = 1u; cc <= 127u; cc++) {
        float v = fx_curve_time_mix_log(cc);
        CHECK(isfinite(v) && v >= prev, "#95 log mix must be finite & monotonic");
        prev = v;
    }
    float m127 = fx_curve_time_mix_log(127u);
    CHECK(m127 > 0.99f && m127 < 1.01f, "#95 cc=127 ~ 0 dB (1.0)");
    float m64 = fx_curve_time_mix_log(64u);
    CHECK(m64 > 0.05f && m64 < 0.16f, "#95 cc=64 ~ -20 dB (0.10)");
    printf("  #95 log mix: cc=64 -> %.4f, cc=127 -> %.4f\n", m64, m127);
}

static void test_93_out_vol(void) {
    CHECK(fx_curve_out_vol(0u) == 1.0f, "#93 cc=0 is unity");
    CHECK(fx_curve_out_vol(64u) == 1.0f, "#93 cc=64 is unity");
    float v1 = fx_curve_out_vol(1u);
    float v127 = fx_curve_out_vol(127u);
    CHECK(v1 > 0.10f && v1 < 0.16f, "#93 cc=1 ~ -18 dB");
    CHECK(v127 > 3.80f && v127 < 4.20f, "#93 cc=127 ~ +12 dB");
    printf("  #93 out vol: cc=1 -> %.4f, cc=64 -> 1.0000, cc=127 -> %.4f\n", v1, v127);
}

static void test_84_drive_unity(void) {
    CHECK(fx_curve_drive_unity_lvl(0u, 0.32f) == 0.0f, "#84 cc=0 silent");
    float u = fx_curve_drive_unity_cal(0, 0u);
    float g64 = fx_curve_drive_unity_lvl(64u, u);
    float g127 = fx_curve_drive_unity_lvl(127u, u);
    CHECK(fabsf(g64 - u) < 1e-4f, "#84 cc=64 == unity_gain");
    CHECK(g127 > u * 5.4f && g127 < u * 5.8f, "#84 cc=127 == +15 dB over unity");

    const int bpm = 48 / DSP_BLOCK_SIZE;
    const float amp = 0.14142136f; /* 0.10 RMS (-20 dBFS guitar DI) */
    const double dry_rms = 0.10;
    const uint8_t d1_cnt = 7u, d2_cnt = 3u;
    float leg_rms = 0.0f, uni_rms = 0.0f, bst_rms = 0.0f;

    /* Check all 10 Drive / Drive2 models: unity (-1.6..+0.6 dB), boost (+15 dB), legacy untouched. */
    for (int is_d2 = 0; is_d2 < 2; is_d2++) {
        uint8_t cnt = is_d2 ? d2_cnt : d1_cnt;
        for (uint8_t sub = 0u; sub < cnt; sub++) {
            uint8_t p3 = is_d2 ? ((sub > 0u) ? 127u : 64u) : 0u;
            double rms_uni = 0.0, rms_bst = 0.0, rms_leg = 0.0;
            for (int pass = 0; pass < 3; pass++) {
                /* pass 0: unity cc=64, pass 1: unity cc=127 (+15 dB), pass 2: legacy cc=64 */
                test_fx_setup();
                fx_set_preset_flags((pass < 2) ? PRESET_V2_FLAG_UNITY_DRIVE : 0u);
                uint8_t lvl_cc = (pass == 1) ? 127u : 64u;
                fx_block_t b = { .enabled = 1u, .model = sub, .p = { 64u, 64u, lvl_cc, p3 } };
                double acc = 0.0;
                int ns = 0;
                for (int blk = 0; blk < 60 * bpm; blk++) {
                    float l[DSP_BLOCK_SIZE], r[DSP_BLOCK_SIZE];
                    for (int i = 0; i < DSP_BLOCK_SIZE; i++) {
                        int n = blk * DSP_BLOCK_SIZE + i;
                        l[i] = r[i] = amp * sinf(6.2831853f * 220.0f * (float)n / 48000.0f);
                    }
                    if (is_d2) fx_process_drive2(2, l, r, still(&b));
                    else fx_process_drive(2, l, r, still(&b));
                    for (int i = 0; i < DSP_BLOCK_SIZE; i++) {
                        CHECK(isfinite(l[i]) && fabsf(l[i]) < 4.0f, "#84 drive finite");
                        if (blk >= 20 * bpm) { acc += (double)(l[i] * l[i]); ns++; }
                    }
                }
                double rms = sqrt(acc / (double)ns);
                if (pass == 0) rms_uni = rms;
                else if (pass == 1) rms_bst = rms;
                else rms_leg = rms;
            }
            double db_uni = 20.0 * log10((rms_uni + 1e-12) / dry_rms);
            double db_bst = 20.0 * log10((rms_bst + 1e-12) / (rms_uni + 1e-12));
            printf("    #84 %s sub=%u: uni=%.4f (%.2f dB) bst=+%.2f dB leg=%.4f\n",
                   is_d2 ? "drive2" : "drive ", sub, rms_uni, db_uni, db_bst, rms_leg);
            CHECK(db_uni >= -1.6 && db_uni <= 0.6, "#84 drive unity within -1.6..+0.6 dB of -20 dBFS DI");
            CHECK(db_bst > 14.5 && db_bst < 15.5, "#84 cc=127 boosts ~+15.0 dB over cc=64");
            double ratio_expected = (double)(64.0f * (2.2f / 127.0f)) / (double)fx_curve_drive_unity_cal(is_d2, sub);
            double ratio_actual = rms_leg / (rms_uni + 1e-12);
            CHECK(ratio_actual >= ratio_expected * 0.98 && ratio_actual <= ratio_expected * 1.02,
                  "#84 legacy/unity RMS ratio matches exact output-level ratio within +-2%");
            if (!is_d2 && sub == 0u) {
                uni_rms = (float)rms_uni;
                bst_rms = (float)rms_bst;
                leg_rms = (float)rms_leg;
            }
        }
    }

    /* Regression: validates fx_set_preset_flags isolation for fx_process_drive on Big Muff (sub=3),
     * paired with the g_aud_preset_flags snapshot in dsp.c so outgoing audio keeps old flags until fade hits 0. */
    {
        uint16_t old_flags = PRESET_V2_FLAG_UNITY_DRIVE;
        uint16_t new_flags = 0u;
        test_fx_setup();
        fx_block_t bm = { .enabled = 1u, .model = 3u, .p = { 64u, 64u, 64u, 0u } };
        float rms_fade = 0.0f, rms_new = 0.0f;
        for (int phase = 0; phase < 2; phase++) {
            int use_old = (phase == 0);
            fx_set_preset_flags(use_old ? old_flags : new_flags);
            double acc = 0.0; int ns = 0;
            for (int blk = 0; blk < 40 * bpm; blk++) {
                float l[DSP_BLOCK_SIZE], r[DSP_BLOCK_SIZE];
                for (int i = 0; i < DSP_BLOCK_SIZE; i++) {
                    int n = blk * DSP_BLOCK_SIZE + i;
                    l[i] = r[i] = amp * sinf(6.2831853f * 220.0f * (float)n / 48000.0f);
                }
                fx_process_drive(2, l, r, still(&bm));
                if (blk >= 20 * bpm) { for (int i = 0; i < DSP_BLOCK_SIZE; i++) { acc += (double)(l[i] * l[i]); ns++; } }
            }
            if (phase == 0) rms_fade = (float)sqrt(acc / (double)ns);
            else rms_new = (float)sqrt(acc / (double)ns);
        }
        double jump_db = 20.0 * log10((double)rms_new / ((double)rms_fade + 1e-12));
        CHECK(rms_fade < 0.12f && jump_db > 15.0, "#84 switch snapshot separates unity fade from legacy");
    }
    fx_set_preset_flags(0u);
    printf("  #84 drive unity: cc=64 -> %.4f (rms=%.4f), cc=127 -> %.4f (rms=%.4f), legacy rms=%.4f\n",
           g64, uni_rms, g127, bst_rms, leg_rms);
}

static void test_90_mtap_loud(void) {
    mtap_unit_t u;
    mtap_unit_default(&u, FX_DELAY);
    u.flags = MTAP_FLAG_LOUD;
    for (int t = 0; t < 4; t++) {
        u.tap[t].lvl_cc = 127u;
        u.tap[t].fb_cc = 127u;
    }
    fx_set_mtap(0, &u);
    fx_block_t b = { .enabled = 1u, .model = (FXCAT_DELAY << 3) | 6u, .p = { 40u, 120u, 100u, 20u } };
    fx_set_delay_needs(fx_delay_need(&b, 0), 0u);
    const int bpm = 48 / DSP_BLOCK_SIZE;
    float peak = 0.0f;
    for (int blk = 0; blk < 200 * bpm; blk++) {
        float l[DSP_BLOCK_SIZE] = {0}, r[DSP_BLOCK_SIZE] = {0};
        if (blk == 0) l[0] = r[0] = 0.8f;
        fx_process_delay_trails(0, l, r, still(&b), 1);
        for (int i = 0; i < DSP_BLOCK_SIZE; i++) {
            CHECK(isfinite(l[i]) && isfinite(r[i]), "#90 mtap loud finite");
            float a = fmaxf(fabsf(l[i]), fabsf(r[i]));
            if (a > peak) peak = a;
        }
    }
    CHECK(peak < 8.0f, "#90 mtap loud normalized feedback must not run away");
    printf("  #90 mtap loud: peak=%.4f (no runaway)\n", peak);

    /* Verify MTAP_FLAG_LOUD survives dsp_set_mtap() flag masking and check unity/hard-pan tap gains. */
    uint8_t masked = mtap_sanitize_flags((uint8_t)(MTAP_FLAG_FREE | MTAP_FLAG_LOUD | 0xFCu));
    CHECK((masked & MTAP_FLAG_LOUD) != 0u, "#90 MTAP_FLAG_LOUD survives mtap_sanitize_flags()");
    CHECK((masked & MTAP_FLAG_FREE) != 0u, "#90 MTAP_FLAG_FREE survives mtap_sanitize_flags()");
    CHECK((masked & 0xFCu) == 0u, "#90 unknown flag bits stripped by mtap_sanitize_flags()");

    const uint8_t pans[3] = { 64u, 0u, 127u };
    for (int p = 0; p < 3; p++) {
        test_fx_setup();
        mtap_unit_t ug;
        mtap_unit_default(&ug, FX_DELAY);
        ug.flags = MTAP_FLAG_LOUD;
        for (int t = 0; t < 4; t++) {
            ug.tap[t].lvl_cc = (t == 0) ? 127u : 0u;
            ug.tap[t].fb_cc = 0u;
            ug.tap[t].pan_cc = pans[p];
            /* ~12.21 ms free-mode tap time (code 100 * 2000 / 16383 ms ~= 586 samples) */
            uint32_t code = 100u;
            ug.flags = (uint8_t)(MTAP_FLAG_LOUD | MTAP_FLAG_FREE);
            ug.tap[t].time_hi = (uint8_t)((code >> 7) & 0x7Fu);
            ug.tap[t].time_lo = (uint8_t)(code & 0x7Fu);
        }
        fx_set_mtap(0, &ug);
        fx_block_t bg = { .enabled = 1u, .model = (FXCAT_DELAY << 3) | 6u,
                          .p = { 40u, 0u, 127u, 0u } }; /* fb=0, mix=127, mod=0 */
        fx_set_delay_needs(fx_delay_need(&bg, 0), 0u);
        float pk_l = 0.0f, pk_r = 0.0f;
        const float amp = 0.25f;
        const int bpm = 48 / DSP_BLOCK_SIZE;
        for (int blk = 0; blk < 40 * bpm; blk++) {
            float l[DSP_BLOCK_SIZE], r[DSP_BLOCK_SIZE];
            for (int i = 0; i < DSP_BLOCK_SIZE; i++) l[i] = r[i] = (blk < 6 * bpm) ? amp : 0.0f;
            fx_process_delay_trails(0, l, r, still(&bg), 1);
            if (blk >= 13 * bpm && blk < 18 * bpm) { /* steady-state echo after dry pulse ends */
                for (int i = 0; i < DSP_BLOCK_SIZE; i++) {
                    if (fabsf(l[i]) > pk_l) pk_l = fabsf(l[i]);
                    if (fabsf(r[i]) > pk_r) pk_r = fabsf(r[i]);
                }
            }
        }
        float gl = pk_l / amp, gr = pk_r / amp;
        if (pans[p] == 64u) {
            CHECK(gl > 0.85f && gl < 1.15f && gr > 0.85f && gr < 1.15f,
                  "#90 centered loud tap outputs ~1.0 unity per side");
            printf("  #90 centered (pan=64): gain_l=%.3f, gain_r=%.3f\n", gl, gr);
        } else if (pans[p] == 0u) {
            CHECK(gl > 1.70f && gl < 2.30f && gr < 0.05f,
                  "#90 hard-left loud tap outputs ~2.0 (+6 dB) on L");
            printf("  #90 hard-left (pan=0): gain_l=%.3f, gain_r=%.3f\n", gl, gr);
        } else {
            CHECK(gr > 1.70f && gr < 2.30f && gl < 0.05f,
                  "#90 hard-right loud tap outputs ~2.0 (+6 dB) on R");
            printf("  #90 hard-right (pan=127): gain_l=%.3f, gain_r=%.3f\n", gl, gr);
        }
    }
}

static void test_64_trem_shape(void) {
    fx_block_t b = { .enabled = 1u, .model = (FXCAT_MOD2 << 3) | 3u, .p = { 80u, 127u, 127u, 0u } };
    for (int shape_idx = 0; shape_idx < 3; shape_idx++) {
        uint8_t sh[4] = { (shape_idx == 0) ? 1u : ((shape_idx == 1) ? 64u : 127u), 0u, 0u, 0u };
        fx_set_ext_p(fx_slot_index(FX_MOD2), sh);
        float max_step = 0.0f, prev = 0.5f;
        const int bpm = 48 / DSP_BLOCK_SIZE;
        for (int blk = 0; blk < 30 * bpm; blk++) {
            float l[DSP_BLOCK_SIZE], r[DSP_BLOCK_SIZE];
            for (int i = 0; i < DSP_BLOCK_SIZE; i++) l[i] = r[i] = 0.5f;
            fx_process_mod2(fx_slot_index(FX_MOD2), l, r, still(&b));
            for (int i = 0; i < DSP_BLOCK_SIZE; i++) {
                CHECK(isfinite(l[i]) && fabsf(l[i]) <= 1.01f, "#64 optical trem finite");
                float d = fabsf(l[i] - prev);
                if (blk >= bpm && d > max_step) max_step = d;
                prev = l[i];
            }
        }
        CHECK(max_step < 0.08f, "#64 trem shape slew prevents hard clicks");
        printf("  #64 optical trem shape=%u: max_step=%.4f\n", sh[0], max_step);
    }
    /* Harmonic Tremolo */
    b.model = (FXCAT_MOD2 << 3) | 4u;
    uint8_t sq[4] = { 127u, 0u, 0u, 0u };
    fx_set_ext_p(fx_slot_index(FX_MOD2), sq);
    const int bpm = 48 / DSP_BLOCK_SIZE;
    for (int blk = 0; blk < 20 * bpm; blk++) {
        float l[DSP_BLOCK_SIZE], r[DSP_BLOCK_SIZE];
        for (int i = 0; i < DSP_BLOCK_SIZE; i++) l[i] = r[i] = 0.3f * sinf(0.1f * (float)(blk * DSP_BLOCK_SIZE + i));
        fx_process_mod2(fx_slot_index(FX_MOD2), l, r, still(&b));
        for (int i = 0; i < DSP_BLOCK_SIZE; i++) CHECK(isfinite(l[i]) && fabsf(l[i]) < 2.0f, "#64 harm trem finite");
    }
}

/* 10 ms of silence with the reverb on: past the input ramp of switching on */
static void reverb_settle(const fx_block_t *b) {
    for (int blk = 0; blk < 10 * (48 / DSP_BLOCK_SIZE); blk++) {
        float l[DSP_BLOCK_SIZE] = {0}, r[DSP_BLOCK_SIZE] = {0};
        fx_process_reverb_trails(0, l, r, still(b), 1);
    }
}

static void test_76_spring_reverb(void) {
    const int bpm = 48 / DSP_BLOCK_SIZE;
    test_fx_setup();
    fx_block_t b = { .enabled = 1u, .model = (FXCAT_REVERB << 3) | 2u, .p = { 127u, 64u, 100u, 127u } };
    float peak = 0.0f, tail_energy = 0.0f;
    reverb_settle(&b);
    for (int blk = 0; blk < 600 * bpm; blk++) {
        float l[DSP_BLOCK_SIZE] = {0}, r[DSP_BLOCK_SIZE] = {0};
        if (blk == 0) l[0] = r[0] = 1.0f;
        fx_process_reverb_trails(0, l, r, still(&b), 1);
        for (int i = 0; i < DSP_BLOCK_SIZE; i++) {
            CHECK(isfinite(l[i]) && isfinite(r[i]), "#76 spring finite");
            float a = fmaxf(fabsf(l[i]), fabsf(r[i]));
            if (a > peak) peak = a;
            if (blk >= 20 * bpm && blk < 300 * bpm) tail_energy += l[i] * l[i] + r[i] * r[i];
        }
    }
    CHECK(tail_energy > 0.001f, "#76 spring produces audible reverb tail");
    CHECK(peak < 4.0f, "#76 spring stays bounded at 100% decay + full-scale impulse");
    printf("  #76 spring: peak=%.4f, tail_energy=%.4f\n", peak, tail_energy);

    /* Soft-limiter C1 continuity across knee (x = 1.2f) and strict bound < 2.5f. */
    {
        float y0 = sp_soft_limit(1.199f);
        float y1 = sp_soft_limit(1.200f);
        float y2 = sp_soft_limit(1.201f);
        CHECK(fabsf(y1 - y0) < 0.005f && fabsf(y2 - y1) < 0.005f, "#76 sp_soft_limit continuous at +1.2");
        float n0 = sp_soft_limit(-1.199f);
        float n1 = sp_soft_limit(-1.200f);
        float n2 = sp_soft_limit(-1.201f);
        CHECK(fabsf(n1 - n0) < 0.005f && fabsf(n2 - n1) < 0.005f, "#76 sp_soft_limit continuous at -1.2");
        CHECK(sp_soft_limit(10.0f) < 2.5f && sp_soft_limit(100.0f) < 2.5f, "#76 sp_soft_limit < 2.5");
        CHECK(sp_soft_limit(-10.0f) > -2.5f && sp_soft_limit(-100.0f) > -2.5f, "#76 sp_soft_limit > -2.5");
    }

    /* Worst-case stability: max Decay (127), brightest Tone (0), max Mix (127), max Dwell (127),
     * plus max mod_cc=127 and max drip_cc=127. Run 4.5 s to verify very-late decay. */
    test_fx_setup();
    fx_reverb_set_ext_p(0, 127u, 127u);
    fx_block_t bw = { .enabled = 1u, .model = (FXCAT_REVERB << 3) | 2u, .p = { 127u, 0u, 127u, 127u } };
    float w_peak = 0.0f, e_early = 0.0f, e_late = 0.0f, e_4s = 0.0f;
    for (int blk = 0; blk < 4500 * bpm; blk++) {
        float l[DSP_BLOCK_SIZE] = {0}, r[DSP_BLOCK_SIZE] = {0};
        if (blk < 20 * bpm) {
            for (int i = 0; i < DSP_BLOCK_SIZE; i++) l[i] = r[i] = 0.8f * sinf(0.274889f * (float)(blk * DSP_BLOCK_SIZE + i)); /* ~2.1 kHz */
        }
        fx_process_reverb_trails(0, l, r, still(&bw), 1);
        for (int i = 0; i < DSP_BLOCK_SIZE; i++) {
            CHECK(isfinite(l[i]) && isfinite(r[i]), "#76 spring worst-case finite");
            float a = fmaxf(fabsf(l[i]), fabsf(r[i]));
            if (a > w_peak) w_peak = a;
            if (blk >= 40 * bpm && blk < 140 * bpm) e_early += l[i] * l[i] + r[i] * r[i];
            if (blk >= 1000 * bpm && blk < 1100 * bpm) e_late += l[i] * l[i] + r[i] * r[i];
            if (blk >= 4000 * bpm && blk < 4100 * bpm) e_4s += l[i] * l[i] + r[i] * r[i];
        }
    }
    CHECK(w_peak < 4.0f, "#76 spring worst-case stays bounded < 4.0 (no self-oscillation)");
    CHECK(e_early > 0.01f && e_late < e_early * 0.25f, "#76 spring worst-case tail decays cleanly at 1s");
    CHECK(e_4s < e_early * 0.05f, "#76 spring worst-case tail decays cleanly at 4s");
    CHECK(e_late > e_early * 0.04f, "#76 spring long decay sustained at 1s (decay=127)");
    printf("  #76 spring worst-case (127,0,127,127 mod=127 drip=127): peak=%.4f, e_early=%.4f, e_1s=%.4f, e_4s=%.4f\n",
           w_peak, e_early, e_late, e_4s);

    /* Long-decay ordering: decay=127 > decay=64 > decay=0 at 1.0 s. */
    float dec_e1s[3] = { 0.0f, 0.0f, 0.0f };
    const uint8_t dec_vals[3] = { 0u, 64u, 127u };
    for (int d = 0; d < 3; d++) {
        test_fx_setup();
        fx_reverb_set_ext_p(0, 0u, 0u);
        fx_block_t bd = { .enabled = 1u, .model = (FXCAT_REVERB << 3) | 2u, .p = { dec_vals[d], 48u, 127u, 64u } };
        for (int blk = 0; blk < 1200 * bpm; blk++) {
            float l[DSP_BLOCK_SIZE] = {0}, r[DSP_BLOCK_SIZE] = {0};
            if (blk < 20 * bpm) {
                for (int i = 0; i < DSP_BLOCK_SIZE; i++) l[i] = r[i] = 0.5f * sinf(0.12f * (float)(blk * DSP_BLOCK_SIZE + i));
            }
            fx_process_reverb_trails(0, l, r, still(&bd), 1);
            if (blk >= 1000 * bpm && blk < 1100 * bpm) {
                for (int i = 0; i < DSP_BLOCK_SIZE; i++) dec_e1s[d] += l[i] * l[i] + r[i] * r[i];
            }
        }
    }
    CHECK(dec_e1s[2] > dec_e1s[1] && dec_e1s[1] > dec_e1s[0], "#76 spring decay ordering 127 > 64 > 0 at 1s");
    printf("  #76 spring decay@1s: d0=%.4f, d64=%.4f, d127=%.4f\n", dec_e1s[0], dec_e1s[1], dec_e1s[2]);

    /* Chirp / Drip dispersion & splash energy sweep across drip_cc = 1, 64, 127. */
    {
        const uint8_t drips[3] = { 1u, 64u, 127u };
        double chirp_delta[3] = { 0.0, 0.0, 0.0 };
        double splash_e[3] = { 0.0, 0.0, 0.0 };
        const int n_win = 120 * 48; /* 120 ms window to capture full a_in=0.91 28-stage chirp */
        const int n_early = 34 * 48; /* 34 ms pure Chain A splash */
        const double lp_a = 1.0 - exp(-2.0 * 3.14159265358979323846 * 700.0 / 48000.0);
        const double w0_3k = 2.0 * 3.14159265358979323846 * 3000.0 / 48000.0;
        const double alpha_3k = sin(w0_3k) / (2.0 * 5.0);
        const double a0_3k = 1.0 + alpha_3k;
        const double b0_3k = alpha_3k / a0_3k, a1_3k = (-2.0 * cos(w0_3k)) / a0_3k, a2_3k = (1.0 - alpha_3k) / a0_3k;
        const double w0_sp = 2.0 * 3.14159265358979323846 * 2500.0 / 48000.0;
        const double alpha_sp = sin(w0_sp) / (2.0 * 2.5);
        const double a0_sp = 1.0 + alpha_sp;
        const double b0_sp = alpha_sp / a0_sp, a1_sp = (-2.0 * cos(w0_sp)) / a0_sp, a2_sp = (1.0 - alpha_sp) / a0_sp;
        for (int di = 0; di < 3; di++) {
            spring_state_t sp;
            static float smem[SPRING_MEM_NEED];
            spring_reset(&sp, smem);
            static float ir[80 * 48];
            for (int blk = 0; blk < 80 * bpm; blk++) {
                float in[DSP_BLOCK_SIZE] = {0}, ol[DSP_BLOCK_SIZE], or_[DSP_BLOCK_SIZE];
                if (blk < 5 * bpm) {
                    for (int i = 0; i < DSP_BLOCK_SIZE; i++) {
                        int n = blk * DSP_BLOCK_SIZE + i;
                        in[i] = 0.6f * sinf(2.0f * 3.14159265f * 1500.0f * (float)n / 48000.0f) * expf(-(float)n / 120.0f);
                    }
                }
                spring_block(&sp, smem, in, ol, or_, 0.8f, 0.2f, 0.8f, 0u, drips[di]);
                for (int i = 0; i < DSP_BLOCK_SIZE; i++) ir[blk * DSP_BLOCK_SIZE + i] = 0.5f * (ol[i] + or_[i]);
            }
            double lp_st = 0.0, lp_num = 0.0, lp_den = 0.0;
            double bp_z1 = 0.0, bp_z2 = 0.0, bp_num = 0.0, bp_den = 0.0;
            double sp_z1 = 0.0, sp_z2 = 0.0, sp_sum = 0.0;
            /* Run Chain A directly for pure 65 ms dispersion chirp centroid (unmasked by 35.4 ms tank bounce). */
            static float ap_mem[SPRING_DISP_A_N * SPRING_DISP_A_M];
            memset(ap_mem, 0, sizeof(ap_mem));
            uint32_t ap_idx = 0u;
            float drip_n = (float)(drips[di] - 1u) * (1.0f / 126.0f);
            float d2 = drip_n * drip_n;
            float dc_a = 0.40f * drip_n + 0.60f * d2;
            float a_in = 0.15f + 0.76f * dc_a;
            if (a_in > 0.91f) a_in = 0.91f;
            for (int i = 0; i < n_win; i++) {
                double t_ms = (double)i * (1000.0 / 48000.0);
                double xd_ap = (double)sp_disp_chain(ap_mem, SPRING_DISP_A_N, ap_idx, (i == 0) ? 1.0f : 0.0f, a_in);
                ap_idx = (ap_idx + 1u) & (SPRING_DISP_A_M - 1u);
                lp_st += lp_a * (xd_ap - lp_st);
                double bp = b0_3k * xd_ap + bp_z1;
                bp_z1 = -a1_3k * bp + bp_z2;
                bp_z2 = -b0_3k * xd_ap - a2_3k * bp;
                double el = lp_st * lp_st, eb = bp * bp;
                lp_num += t_ms * el; lp_den += el;
                bp_num += t_ms * eb; bp_den += eb;

                if (i < n_early) {
                    double x = (double)ir[i];
                    double sbp = b0_sp * x + sp_z1;
                    sp_z1 = -a1_sp * sbp + sp_z2;
                    sp_z2 = -b0_sp * x - a2_sp * sbp;
                    sp_sum += sbp * sbp;
                }
            }
            double c_lp = (lp_den > 0.0) ? (lp_num / lp_den) : 0.0;
            double c_bp = (bp_den > 0.0) ? (bp_num / bp_den) : 0.0;
            chirp_delta[di] = c_bp - c_lp;
            splash_e[di] = sp_sum;
        }
        CHECK(chirp_delta[2] >= 18.0, "#76 spring drip=127 3kHz chirp centroid delta >= 18 ms (120 ms window)");
        CHECK((chirp_delta[2] - chirp_delta[0]) >= 10.0, "#76 spring drip=127 vs drip=1 delta >= +10 ms");
        CHECK(splash_e[2] > splash_e[1] && splash_e[1] > splash_e[0], "#76 spring splash energy 127 > 64 > 1");
        CHECK(splash_e[2] >= 5.0 * splash_e[0], "#76 spring splash energy drip=127 >= 5x drip=1");
        printf("  #76 spring drip chirp delta (ms): d1=%.2f, d64=%.2f, d127=%.2f (span=+%.2f ms)\n",
               chirp_delta[0], chirp_delta[1], chirp_delta[2], chirp_delta[2] - chirp_delta[0]);
        printf("  #76 spring drip 2.5k splash E (0..34ms): d1=%.4f, d64=%.4f, d127=%.4f (ratio=%.1fx)\n",
               splash_e[0], splash_e[1], splash_e[2], (splash_e[0] > 0.0) ? (splash_e[2] / splash_e[0]) : 999.0);
    }

    /* 2.4 kHz worst-case burst test (Decay=127, Tone=0, Mix=127, Dwell=127, Mod=127, Drip=127). */
    {
        test_fx_setup();
        fx_reverb_set_ext_p(0, 127u, 127u);
        fx_block_t b24 = { .enabled = 1u, .model = (FXCAT_REVERB << 3) | 2u, .p = { 127u, 0u, 127u, 127u } };
        float pk24 = 0.0f, e24_early = 0.0f, e24_4s = 0.0f;
        for (int blk = 0; blk < 4500 * bpm; blk++) {
            float l[DSP_BLOCK_SIZE] = {0}, r[DSP_BLOCK_SIZE] = {0};
            if (blk < 20 * bpm) {
                for (int i = 0; i < DSP_BLOCK_SIZE; i++) {
                    int n = blk * DSP_BLOCK_SIZE + i;
                    l[i] = r[i] = 0.8f * sinf(2.0f * 3.14159265f * 2400.0f * (float)n / 48000.0f);
                }
            }
            fx_process_reverb_trails(0, l, r, still(&b24), 1);
            for (int i = 0; i < DSP_BLOCK_SIZE; i++) {
                CHECK(isfinite(l[i]) && isfinite(r[i]), "#76 spring 2.4kHz worst-case finite");
                float a = fmaxf(fabsf(l[i]), fabsf(r[i]));
                if (a > pk24) pk24 = a;
                if (blk >= 40 * bpm && blk < 140 * bpm) e24_early += l[i] * l[i] + r[i] * r[i];
                if (blk >= 4000 * bpm && blk < 4100 * bpm) e24_4s += l[i] * l[i] + r[i] * r[i];
            }
        }
        CHECK(pk24 < 4.0f, "#76 spring 2.4kHz worst-case peak < 4.0");
        CHECK(e24_early > 0.01f && e24_4s < e24_early * 0.05f, "#76 spring 2.4kHz worst-case decays cleanly");
        printf("  #76 spring 2.4kHz burst worst-case: peak=%.4f, e_early=%.4f, e_4s=%.4f\n", pk24, e24_early, e24_4s);
    }

    /* Drip 1 -> 127 mid-stream step test (drip_init snap + smooth finite slew). */
    {
        spring_state_t sp;
        static float smem[SPRING_MEM_NEED];
        spring_reset(&sp, smem);
        float in[DSP_BLOCK_SIZE], ol[DSP_BLOCK_SIZE], or_[DSP_BLOCK_SIZE];
        for (int i = 0; i < DSP_BLOCK_SIZE; i++) in[i] = 0.25f * sinf(0.2f * (float)i);
        spring_block(&sp, smem, in, ol, or_, 0.7f, 0.3f, 0.7f, 0u, 1u);
        CHECK(sp.drip_init == 1u && sp.drip_slew == 0.0f, "#76 drip_init snaps on first call");
        for (int blk = 0; blk < bpm; blk++) {
            spring_block(&sp, smem, in, ol, or_, 0.7f, 0.3f, 0.7f, 0u, 127u);
        }
        CHECK(sp.drip_slew > 0.05f && sp.drip_slew < 0.95f, "#76 drip_slew ramps smoothly on mid-stream step");
        for (int i = 0; i < DSP_BLOCK_SIZE; i++) {
            CHECK(isfinite(ol[i]) && isfinite(or_[i]), "#76 drip step finite");
        }
        for (int blk = 0; blk < 60 * bpm; blk++) {
            spring_block(&sp, smem, in, ol, or_, 0.7f, 0.3f, 0.7f, 0u, 127u);
        }
        CHECK(sp.drip_slew > 0.999f, "#76 drip_slew converges to 1.0");
    }
}

static void test_90_delay_kill_dry(void) {
    const int bpm = 48 / DSP_BLOCK_SIZE;
    test_fx_setup();
    /* Set up second delay instance using fake SDRAM buffers for concurrent testing. */
    static fxs_t d1_l[DELAY_MAX_SAMPLES], d1_r[DELAY_MAX_SAMPLES];
    g_dly[1].buf_l = d1_l;
    g_dly[1].buf_r = d1_r;
    g_dly[1].len = DELAY_MAX_SAMPLES;
    g_dly[1].max_len = DELAY_MAX_SAMPLES;
    g_dly[1].dir = 1;
    memset(d1_l, 0, sizeof(d1_l));
    memset(d1_r, 0, sizeof(d1_r));

    fx_tone_cfg_t tc;
    fx_tone_default(&tc);
    tc.flags = 0u; /* global Kill Dry OFF */
    fx_set_tone_cfg(&tc);

    fx_delay_set_ext_p(0, (const uint8_t[4]){ DLY_KILL_DRY_ON });
    fx_delay_set_ext_p(1, (const uint8_t[4]){ DLY_KILL_DRY_OFF });
    fx_block_t bd = { .enabled = 1u, .model = (FXCAT_DELAY << 3) | 2u, .p = { 64u, 0u, 64u, 64u } };
    float l0[DSP_BLOCK_SIZE], r0[DSP_BLOCK_SIZE], l1[DSP_BLOCK_SIZE], r1[DSP_BLOCK_SIZE];
    /* Converge input slew (~30 ms). */
    for (int blk = 0; blk < 30 * bpm; blk++) {
        memset(l0, 0, sizeof(l0)); memset(r0, 0, sizeof(r0));
        memset(l1, 0, sizeof(l1)); memset(r1, 0, sizeof(r1));
        fx_process_delay_trails(0, l0, r0, still(&bd), 1);
        fx_process_delay_trails(1, l1, r1, still(&bd), 1);
    }
    memset(l0, 0, sizeof(l0)); memset(r0, 0, sizeof(r0));
    memset(l1, 0, sizeof(l1)); memset(r1, 0, sizeof(r1));
    l0[0] = r0[0] = 0.5f;
    l1[0] = r1[0] = 0.5f;
    fx_process_delay_trails(0, l0, r0, still(&bd), 1);
    fx_process_delay_trails(1, l1, r1, still(&bd), 1);
    CHECK(fabsf(l0[0]) < 1e-4f && fabsf(r0[0]) < 1e-4f, "#90 inst0 DLY_KILL_DRY_ON mutes dry");
    CHECK(fabsf(l1[0] - 0.5f) < 1e-4f && fabsf(r1[0] - 0.5f) < 1e-4f, "#90 inst1 DLY_KILL_DRY_OFF passes dry");

    /* INHERIT follows preset FX_TONE_FLAG_KILL_DRY. */
    fx_delay_set_ext_p(1, (const uint8_t[4]){ DLY_KILL_DRY_INHERIT });
    tc.flags = FX_TONE_FLAG_KILL_DRY;
    fx_set_tone_cfg(&tc);
    for (int blk = 0; blk < 10 * bpm; blk++) {
        memset(l1, 0, sizeof(l1)); memset(r1, 0, sizeof(r1));
        fx_process_delay_trails(1, l1, r1, still(&bd), 1);
    }
    memset(l1, 0, sizeof(l1)); memset(r1, 0, sizeof(r1));
    l1[0] = r1[0] = 0.5f;
    fx_process_delay_trails(1, l1, r1, still(&bd), 1);
    CHECK(fabsf(l1[0]) < 1e-4f, "#90 INHERIT follows global FX_TONE_FLAG_KILL_DRY=1");

    /* Trails drain keeps per-instance Kill Dry mode while fading out. */
    g_dly[0].drain_blocks = 2u;
    fx_process_delay_trails(0, l0, r0, still(&bd), 0);
    CHECK(g_dly[0].kill_dry_mode == DLY_KILL_DRY_ON, "#90 trails drain preserves kill_dry_mode");

    /* Pending clear_req (dly_clear_inst) must preserve a freshly set per-instance Kill Dry override. */
    fx_delay_set_ext_p(0, (const uint8_t[4]){ DLY_KILL_DRY_ON });
    fx_delay_request_clear(0);
    memset(l0, 0, sizeof(l0)); memset(r0, 0, sizeof(r0));
    fx_process_delay_trails(0, l0, r0, still(&bd), 1);
    CHECK(g_dly[0].kill_dry_mode == DLY_KILL_DRY_ON, "#90 dly_clear_inst preserves kill_dry_mode");
    printf("  #90 per-block delay kill dry: inst0 ON, inst1 OFF, INHERIT, trails/clear OK\n");
}

static void test_77_acusim(void) {
    const int bpm = 48 / DSP_BLOCK_SIZE;
    for (uint8_t v = 0u; v < 6u; v++) {
        acoustic_reset_slot(2);
        acoustic_set_ext_p(2, (v & 1u) ? 127u : 0u, 0u);
        fx_block_t b = { .enabled = 1u, .model = (FXCAT_ACOUSTIC << 3) | v, .p = { 110u, 64u, 80u, 64u } };
        float peak = 0.0f;
        for (int blk = 0; blk < 80 * bpm; blk++) {
            float l[DSP_BLOCK_SIZE], r[DSP_BLOCK_SIZE];
            for (int i = 0; i < DSP_BLOCK_SIZE; i++) {
                float t = (float)(blk * DSP_BLOCK_SIZE + i) * (1.0f / 48000.0f);
                l[i] = r[i] = 0.35f * sinf(6.2831853f * 196.0f * t);
            }
            acoustic_process(2, l, r, still(&b));
            for (int i = 0; i < DSP_BLOCK_SIZE; i++) {
                CHECK(isfinite(l[i]) && isfinite(r[i]), "#77 acusim finite");
                float a = fmaxf(fabsf(l[i]), fabsf(r[i]));
                if (a > peak) peak = a;
            }
        }
        CHECK(peak > 0.01f && peak < 2.0f, "#77 acusim voice bounded & audible");
    }
    /* Regression: ext_depth_cc and ext_attack_cc must survive acoustic_reset_slot(). */
    acoustic_set_ext_p(2, 99u, 77u);
    acoustic_reset_slot(2);
    CHECK(g_ac[2].ext_depth_cc == 99u, "#77 acusim ext_depth_cc survives acoustic_reset_slot()");
    CHECK(g_ac[2].ext_attack_cc == 77u, "#77 acusim ext_attack_cc survives acoustic_reset_slot()");

    /* Pick attack scaling: ext_attack_cc = 1 (0%) < 0 (default 100%) < 127 (200%). */
    float atk_pk[3] = { 0.0f, 0.0f, 0.0f };
    double atk_e[3] = { 0.0, 0.0, 0.0 };
    const uint8_t atk_vals[3] = { 1u, 0u, 127u };
    for (int k = 0; k < 3; k++) {
        acoustic_reset_slot(2);
        acoustic_set_ext_p(2, 64u, atk_vals[k]);
        fx_block_t ba = { .enabled = 1u, .model = (FXCAT_ACOUSTIC << 3) | 0u, .p = { 127u, 64u, 127u, 64u } };
        for (int blk = 0; blk < 20 * bpm; blk++) {
            float l[DSP_BLOCK_SIZE], r[DSP_BLOCK_SIZE];
            for (int i = 0; i < DSP_BLOCK_SIZE; i++) {
                int n = blk * DSP_BLOCK_SIZE + i;
                /* Short plucked mid-high burst resembling electric guitar pick transient. */
                float x = (n < 120) ? (0.45f * sinf(6.2831853f * 1800.0f * (float)n / 48000.0f)) : 0.0f;
                l[i] = r[i] = x;
            }
            acoustic_process(2, l, r, still(&ba));
            for (int i = 0; i < DSP_BLOCK_SIZE; i++) {
                CHECK(isfinite(l[i]) && fabsf(l[i]) < 4.0f, "#77 acusim pick attack bounded");
                float a = fabsf(l[i]);
                if (a > atk_pk[k]) atk_pk[k] = a;
                if (blk < 6 * bpm) atk_e[k] += (double)(l[i] * l[i]);
            }
        }
    }
    CHECK(atk_pk[1] > atk_pk[0] && atk_pk[2] > atk_pk[1], "#77 acusim attack pk 0% < 100% < 200%");
    CHECK(atk_e[1] > atk_e[0] && atk_e[2] > atk_e[1], "#77 acusim attack E 0% < 100% < 200%");

    /* Guitar-level clean-headroom regression: realistic 0.25-peak strum burst must stay below
     * ac_soft_limit's 0.90f clip knee at both default 100% and max 200% Pick Attack. */
    float strum_pk[2] = { 0.0f, 0.0f };
    const uint8_t s_atk[2] = { 0u, 127u };
    for (int k = 0; k < 2; k++) {
        acoustic_reset_slot(2);
        acoustic_set_ext_p(2, 64u, s_atk[k]);
        fx_block_t bs = { .enabled = 1u, .model = (FXCAT_ACOUSTIC << 3) | 0u, .p = { 110u, 64u, 80u, 64u } };
        for (int blk = 0; blk < 40 * bpm; blk++) {
            float l[DSP_BLOCK_SIZE], r[DSP_BLOCK_SIZE];
            for (int i = 0; i < DSP_BLOCK_SIZE; i++) {
                int n = blk * DSP_BLOCK_SIZE + i;
                float t = (float)n / 48000.0f;
                float raw = sinf(6.2831853f * 220.0f * t)
                          + 0.6f * sinf(6.2831853f * 880.0f * t)
                          + 0.4f * sinf(6.2831853f * 2800.0f * t);
                float env = (n < 2400) ? expf(-(float)n / 960.0f) : 0.0f;
                float x = (raw / 2.0f) * 0.25f * env;
                l[i] = r[i] = x;
            }
            acoustic_process(2, l, r, still(&bs));
            for (int i = 0; i < DSP_BLOCK_SIZE; i++) {
                CHECK(isfinite(l[i]) && isfinite(r[i]), "#77 acusim strum finite");
                float a = fmaxf(fabsf(l[i]), fabsf(r[i]));
                if (a > strum_pk[k]) strum_pk[k] = a;
            }
        }
    }
    CHECK(strum_pk[0] < 0.88f && strum_pk[1] < 0.88f, "#77 acusim guitar-level strum stays below 0.88f (no clip knee)");

    /* Bright worst-case strum regression: 220 + 880 + 3520 Hz normalized to 0.214 peak,
     * Tone=127, Piezo=127, Body=110, Level=64, Attack=200% must stay below 0.88f. */
    float bright_pk = 0.0f;
    {
        acoustic_reset_slot(2);
        acoustic_set_ext_p(2, 64u, 127u);
        fx_block_t bb = { .enabled = 1u, .model = (FXCAT_ACOUSTIC << 3) | 0u, .p = { 110u, 127u, 127u, 64u } };
        float sig[40 * 48];
        float max_raw = 0.0f;
        for (int n = 0; n < 40 * 48; n++) {
            float t = (float)n / 48000.0f;
            float env = (n < 2400) ? expf(-(float)n / 960.0f) : 0.0f;
            float v = (sinf(6.2831853f * 220.0f * t)
                     + 0.6f * sinf(6.2831853f * 880.0f * t)
                     + 0.5f * sinf(6.2831853f * 3520.0f * t)) * env;
            sig[n] = v;
            if (fabsf(v) > max_raw) max_raw = fabsf(v);
        }
        float scale = (max_raw > 0.0f) ? (0.214f / max_raw) : 0.0f;
        for (int blk = 0; blk < 40 * bpm; blk++) {
            float l[DSP_BLOCK_SIZE], r[DSP_BLOCK_SIZE];
            for (int i = 0; i < DSP_BLOCK_SIZE; i++) {
                l[i] = r[i] = sig[blk * DSP_BLOCK_SIZE + i] * scale;
            }
            acoustic_process(2, l, r, still(&bb));
            for (int i = 0; i < DSP_BLOCK_SIZE; i++) {
                CHECK(isfinite(l[i]) && isfinite(r[i]), "#77 acusim bright strum finite");
                float a = fmaxf(fabsf(l[i]), fabsf(r[i]));
                if (a > bright_pk) bright_pk = a;
            }
        }
    }
    CHECK(bright_pk < 0.88f, "#77 acusim bright worst-case strum stays below 0.88f (no clip knee)");
    printf("  #77 acusim: all 6 voices stable, ext preserved, attack pk %.3f < %.3f < %.3f, E %.2f < %.2f < %.2f, strum pk 100%%=%.3f 200%%=%.3f bright=%.3f\n",
           atk_pk[0], atk_pk[1], atk_pk[2], atk_e[0], atk_e[1], atk_e[2], strum_pk[0], strum_pk[1], bright_pk);
}

static void test_usability_1_2_3(void) {
    /* Usability #1: sanitization & cycling */
    CHECK(fs_mode_mask_sanitize(0u) == 0x1Fu, "mask 0 sanitizes to 0x1F");
    uint8_t bad_ord[5] = { 0, 0, 1, 2, 9 };
    uint8_t out_ord[5];
    fs_mode_order_sanitize(out_ord, bad_ord);
    CHECK(out_ord[0] == 0 && out_ord[4] == 4, "bad order falls back to 0..4");
    uint8_t custom_ord[5] = { 4, 2, 0, 3, 1 };
    uint8_t custom_mask = (uint8_t)((1u << 4) | (1u << 0)); /* only modes 4 and 0 */
    CHECK(fs_mode_next(4u, custom_mask, custom_ord) == 0u, "4 -> 0 in custom order/mask");
    CHECK(fs_mode_next(0u, custom_mask, custom_ord) == 4u, "0 -> 4 wraps in custom order/mask");

    /* Usability #2: momentary stutter looper */
    const int bpm = 48 / DSP_BLOCK_SIZE;
    g_sdram_off = 0u;
    looper_init();
    for (int blk = 0; blk < 400 * bpm; blk++) {
        float l[DSP_BLOCK_SIZE], r[DSP_BLOCK_SIZE];
        for (int i = 0; i < DSP_BLOCK_SIZE; i++) l[i] = r[i] = 0.4f * sinf(0.05f * (float)(blk * DSP_BLOCK_SIZE + i));
        looper_stutter_process_block(l, r, DSP_BLOCK_SIZE);
    }
    looper_stutter_set(1, 1200u); /* 120 BPM -> 250 ms slice */
    CHECK(looper_stutter_active() == 1, "stutter active after press");
    float st_energy = 0.0f;
    for (int blk = 0; blk < 100 * bpm; blk++) {
        float l[DSP_BLOCK_SIZE] = {0}, r[DSP_BLOCK_SIZE] = {0};
        looper_stutter_process_block(l, r, DSP_BLOCK_SIZE);
        for (int i = 0; i < DSP_BLOCK_SIZE; i++) {
            CHECK(isfinite(l[i]) && isfinite(r[i]), "stutter finite");
            st_energy += l[i] * l[i];
        }
    }
    CHECK(st_energy > 1.0f, "stutter replays captured audio");
    looper_stutter_set(0, 1200u);
    for (int blk = 0; blk < 20 * bpm; blk++) {
        float l[DSP_BLOCK_SIZE] = {0}, r[DSP_BLOCK_SIZE] = {0};
        looper_stutter_process_block(l, r, DSP_BLOCK_SIZE);
    }
    CHECK(looper_stutter_active() == 0, "stutter fades out cleanly after release");
    printf("  usability #1/#2/#3: passed (stutter energy=%.2f)\n", st_energy);
}

static void test_116_ambient_shimmer(void) {
    /* 1. Unconditional stability at {127, 0, 127, 127} and {127, 127, 127, 127} for 6s (6000 blocks). */
    const uint8_t cfgs[2][4] = {
        { 127u, 0u,   127u, 127u },
        { 127u, 127u, 127u, 127u }
    };
    const int bpm = 48 / DSP_BLOCK_SIZE;
    for (int c = 0; c < 2; c++) {
        test_fx_setup();
        fx_block_t b = { .enabled = 1u, .model = (FXCAT_REVERB << 3) | 4u,
                         .p = { cfgs[c][0], cfgs[c][1], cfgs[c][2], cfgs[c][3] } };
        float peak = 0.0f;
        double sum_late = 0.0;
        int n_late = 0;
        for (int blk = 0; blk < 6000 * bpm; blk++) {
            float l[DSP_BLOCK_SIZE] = {0}, r[DSP_BLOCK_SIZE] = {0};
            if (blk < 50 * bpm) {
                for (int i = 0; i < DSP_BLOCK_SIZE; i++) {
                    float s = 0.6f * sinf(2.0f * 3.14159265f * 220.0f * (float)(blk * DSP_BLOCK_SIZE + i) / 48000.0f);
                    l[i] = r[i] = s;
                }
            }
            fx_process_reverb_trails(0, l, r, still(&b), 1);
            for (int i = 0; i < DSP_BLOCK_SIZE; i++) {
                CHECK(isfinite(l[i]) && isfinite(r[i]), "#116 shimmer finite");
                float a = fmaxf(fabsf(l[i]), fabsf(r[i]));
                if (a > peak) peak = a;
                if (blk >= 5000 * bpm) { sum_late += (double)(l[i] + r[i]) * 0.5; n_late++; }
            }
        }
        float dc_late = (float)fabs(sum_late / (double)n_late);
        CHECK(peak < 4.0f, "#116 shimmer stays bounded");
        CHECK(dc_late < 0.05f, "#116 shimmer zero DC drift");
        printf("  #116 shimmer stability (%u,%u,%u,%u): peak=%.4f, dc=%.5f\n",
               cfgs[c][0], cfgs[c][1], cfgs[c][2], cfgs[c][3], peak, dc_late);
    }

    /* 2. Multi-second decay: 50 ms note burst tail RMS at t = 2.0 s with p={115,32,100,100}. */
    test_fx_setup();
    fx_block_t bd = { .enabled = 1u, .model = (FXCAT_REVERB << 3) | 4u, .p = { 115u, 32u, 100u, 100u } };
    double sq_05s = 0.0, sq_2s = 0.0;
    int n_05s = 0, n_2s = 0;
    for (int blk = 0; blk < 2200 * bpm; blk++) {
        float l[DSP_BLOCK_SIZE] = {0}, r[DSP_BLOCK_SIZE] = {0};
        if (blk < 50 * bpm) {
            for (int i = 0; i < DSP_BLOCK_SIZE; i++) {
                float s = 0.5f * sinf(2.0f * 3.14159265f * 220.0f * (float)(blk * DSP_BLOCK_SIZE + i) / 48000.0f);
                l[i] = r[i] = s;
            }
        }
        fx_process_reverb_trails(0, l, r, still(&bd), 1);
        if (blk >= 500 * bpm && blk < 600 * bpm) {
            for (int i = 0; i < DSP_BLOCK_SIZE; i++) {
                sq_05s += (double)l[i] * l[i] + (double)r[i] * r[i];
                n_05s += 2;
            }
        }
        if (blk >= 2000 * bpm && blk < 2100 * bpm) {
            for (int i = 0; i < DSP_BLOCK_SIZE; i++) {
                sq_2s += (double)l[i] * l[i] + (double)r[i] * r[i];
                n_2s += 2;
            }
        }
    }
    float rms_05s = sqrtf((float)(sq_05s / (double)n_05s));
    float rms_2s = sqrtf((float)(sq_2s / (double)n_2s));
    CHECK(rms_2s > 0.005f, "#116 shimmer tail RMS at 2.0s > 0.005");
    printf("  #116 shimmer decay (50ms burst): RMS@0.5s=%.5f, RMS@2.0s=%.5f\n", rms_05s, rms_2s);

    /* 3. Audible +1 Oct (440 Hz) shimmer energy on a 220 Hz sine: p3=127 vs p3=0. */
    float oct_mag[2] = { 0.0f, 0.0f };
    const uint8_t p3_vals[2] = { 0u, 127u };
    for (int k = 0; k < 2; k++) {
        test_fx_setup();
        fx_block_t bo = { .enabled = 1u, .model = (FXCAT_REVERB << 3) | 4u,
                          .p = { 110u, 20u, 127u, p3_vals[k] } };
        double re = 0.0, im = 0.0;
        int n_dft = 0;
        for (int blk = 0; blk < 1200 * bpm; blk++) {
            float l[DSP_BLOCK_SIZE], r[DSP_BLOCK_SIZE];
            for (int i = 0; i < DSP_BLOCK_SIZE; i++) {
                float s = 0.35f * sinf(2.0f * 3.14159265f * 220.0f * (float)(blk * DSP_BLOCK_SIZE + i) / 48000.0f);
                l[i] = r[i] = s;
            }
            fx_process_reverb_trails(0, l, r, still(&bo), 1);
            if (blk >= 600 * bpm) {
                for (int i = 0; i < DSP_BLOCK_SIZE; i++) {
                    int idx = blk * DSP_BLOCK_SIZE + i;
                    double ang = 2.0 * 3.14159265358979323846 * 440.0 * (double)idx / 48000.0;
                    double y = 0.5 * (double)(l[i] + r[i]);
                    re += y * cos(ang);
                    im -= y * sin(ang);
                    n_dft++;
                }
            }
        }
        oct_mag[k] = (float)(sqrt(re * re + im * im) / (double)n_dft);
    }
    float ratio = (oct_mag[0] > 1e-7f) ? (oct_mag[1] / oct_mag[0]) : 999.0f;
    CHECK(oct_mag[1] > oct_mag[0] * 3.0f, "#116 shimmer 440Hz oct p3=127 vs p3=0 ratio > 3x");
    printf("  #116 shimmer +1 Oct DFT@440Hz: p3=0 %.6f, p3=127 %.6f (ratio %.2fx)\n",
           oct_mag[0], oct_mag[1], ratio);
}

static void test_122_reverb_mix_and_mod(void) {
    const int bpm = 48 / DSP_BLOCK_SIZE;

    /* 1. Mix=127 reaches exact 0% dry bleed (steady-state); Mix<=64 preserves 100% dry;
     *    Trails drain (input_en=0) preserves 100% dry. Use Hall (model 1) for pure 0-latency
     *    dry-bleed check (Spring has intentional early Chain A surf-splash tap). */
    test_fx_setup();
    fx_block_t b_wet = { .enabled = 1u, .model = (FXCAT_REVERB << 3) | 1u, .p = { 64u, 64u, 127u, 64u } };
    float dry_test = 0.25f;
    float l[DSP_BLOCK_SIZE], r[DSP_BLOCK_SIZE];
    /* Converge dry_cut_slew to 1.0 over ~40 ms while feeding silence. */
    for (int blk = 0; blk < 40 * bpm; blk++) {
        memset(l, 0, sizeof(l));
        memset(r, 0, sizeof(r));
        fx_process_reverb_trails(0, l, r, still(&b_wet), 1);
    }
    /* First sample with non-zero dry has zero tank delay yet -> pure dry bleed check. */
    memset(l, 0, sizeof(l));
    memset(r, 0, sizeof(r));
    l[0] = r[0] = dry_test;
    fx_process_reverb_trails(0, l, r, still(&b_wet), 1);
    CHECK(fabsf(l[0]) < 1e-4f && fabsf(r[0]) < 1e-4f, "#122 Mix=127 exact 0% dry bleed");
    /* Trails drain (input_en=0) with drain_blocks forced to 0 must STILL smoothly restore full dry (1.0). */
    g_rev[0].drain_blocks = 0u;
    CHECK(g_rev[0].dry_cut_slew == 1.0f, "#122 dry_cut_slew at 1.0 before direct drain transition");
    for (int blk = 0; blk < 12 * bpm; blk++) {
        for (int i = 0; i < DSP_BLOCK_SIZE; i++) l[i] = r[i] = dry_test;
        fx_process_reverb_trails(0, l, r, still(&b_wet), 0);
    }
    CHECK(g_rev[0].dry_cut_slew == 0.0f, "#122 direct full-wet -> drain_blocks=0 restores dry_cut_slew to exact 0.0");
    CHECK(fabsf(l[DSP_BLOCK_SIZE - 1] - dry_test) < 1e-5f && fabsf(r[DSP_BLOCK_SIZE - 1] - dry_test) < 1e-5f,
          "#122 direct full-wet -> drain_blocks=0 restores dry gain to exact unity");

    /* Mix=64 keeps 100% dry (dry_cut_slew stays 0.0). */
    test_fx_setup();
    fx_block_t b_mid = { .enabled = 1u, .model = (FXCAT_REVERB << 3) | 3u, .p = { 64u, 64u, 64u, 64u } };
    for (int blk = 0; blk < 10 * bpm; blk++) {
        for (int i = 0; i < DSP_BLOCK_SIZE; i++) l[i] = r[i] = 0.2f;
        fx_process_reverb_trails(0, l, r, still(&b_mid), 1);
    }
    CHECK(g_rev[0].dry_cut_slew == 0.0f, "#122 Mix=64 preserves 100% dry");

    /* 2. Studio Room extended decay stays bounded and rings out audibly. */
    test_fx_setup();
    fx_block_t b_room = { .enabled = 1u, .model = (FXCAT_REVERB << 3) | 3u, .p = { 127u, 32u, 100u, 96u } };
    double room_late = 0.0;
    float room_pk = 0.0f;
    reverb_settle(&b_room);
    for (int blk = 0; blk < 800 * bpm; blk++) {
        memset(l, 0, sizeof(l));
        memset(r, 0, sizeof(r));
        if (blk == 0) l[0] = r[0] = 0.8f;
        fx_process_reverb_trails(0, l, r, still(&b_room), 1);
        for (int i = 0; i < DSP_BLOCK_SIZE; i++) {
            CHECK(isfinite(l[i]) && isfinite(r[i]), "#122 room finite");
            float a = fmaxf(fabsf(l[i]), fabsf(r[i]));
            if (a > room_pk) room_pk = a;
            if (blk >= 400 * bpm && blk < 600 * bpm) room_late += (double)(l[i] * l[i] + r[i] * r[i]);
        }
    }
    CHECK(room_pk < 6.0f && room_late > 1e-4, "#122 Studio Room extended decay audible & bounded");

    /* 3. mod_cc=127 modulation bounds check on Spring & Plate (no ASan/UBSan violations). */
    test_fx_setup();
    fx_reverb_set_ext_p(0, 127u, 127u);
    fx_block_t b_sp_mod = { .enabled = 1u, .model = (FXCAT_REVERB << 3) | 2u, .p = { 110u, 40u, 100u, 100u } };
    for (int blk = 0; blk < 60 * bpm; blk++) {
        for (int i = 0; i < DSP_BLOCK_SIZE; i++) l[i] = r[i] = (blk < 5 * bpm) ? 0.3f : 0.0f;
        fx_process_reverb_trails(0, l, r, still(&b_sp_mod), 1);
        for (int i = 0; i < DSP_BLOCK_SIZE; i++) CHECK(isfinite(l[i]) && fabsf(l[i]) < 8.0f, "#122 spring mod=127 bounded");
    }
    plate_t pl;
    float pfast[PLATE_FAST_SAMPLES];
    float pslow[PLATE_SLOW_SAMPLES];
    memset(pfast, 0, sizeof(pfast));
    memset(pslow, 0, sizeof(pslow));
    plate_setup(&pl, PLATE_SHIMMER);
    for (int blk = 0; blk < 40 * bpm; blk++) {
        float pin[DSP_BLOCK_SIZE], pol[DSP_BLOCK_SIZE], por[DSP_BLOCK_SIZE];
        for (int i = 0; i < DSP_BLOCK_SIZE; i++) pin[i] = (blk < 4 * bpm) ? 0.3f : 0.0f;
        plate_block(&pl, pfast, pslow, pin, pol, por, 0.9f, 0.2f, 0.8f, 0u, 127u);
        for (int i = 0; i < DSP_BLOCK_SIZE; i++) CHECK(isfinite(pol[i]) && isfinite(por[i]), "#122 plate mod=127 finite");
    }
    fx_reverb_set_ext_p(0, 0u, 0u);
    printf("  #122 reverb mix/mod/room: wet bleed=0, room pk=%.3f late=%.4f, mod=127 OK\n", room_pk, room_late);
}

static void test_126_gate_upgrades(void) {
    const int bpm = 48 / DSP_BLOCK_SIZE;

    /* 1. Threshold curve: p0=0 -> -96 dB, p0=64 ~ -49.8 dB, monotonic. */
    float t0 = fx_curve_gate_thresh_db(0u);
    float t64 = fx_curve_gate_thresh_db(64u);
    float t127 = fx_curve_gate_thresh_db(127u);
    CHECK(fabsf(t0 - (-96.0f)) < 0.05f, "#126 gate thresh p0=0 == -96 dB");
    CHECK(t64 > -52.0f && t64 < -47.0f, "#126 gate thresh p0=64 ~ -50 dB");
    CHECK(fabsf(t127 - (-20.0f)) < 0.05f, "#126 gate thresh p0=127 == -20 dB");

    /* 2. Downward Expander: ext_p[0] max reduction floor clamps attenuation. */
    test_fx_setup();
    uint8_t ep_floor[4] = { 127u, 0u, 0u, 0u }; /* ~6 dB max reduction */
    fx_set_ext_p(0, ep_floor);
    fx_block_t b_exp = { .enabled = 1u, .model = (FXCAT_GATE << 3) | 2u, .p = { 127u, 127u, 0u, 0u } };
    float l[DSP_BLOCK_SIZE], r[DSP_BLOCK_SIZE];
    for (int blk = 0; blk < 120 * bpm; blk++) {
        for (int i = 0; i < DSP_BLOCK_SIZE; i++) l[i] = r[i] = 0.001f; /* -60 dBFS, far below -20 dB */
        fx_process_gate(0, l, r, still(&b_exp));
    }
    CHECK(g_slot_fx[0].gate_gain > 0.40f, "#126 expander ext_p[0]=127 caps reduction near -6 dB");
    uint8_t ep_zero[4] = { 0u, 0u, 0u, 0u };
    fx_set_ext_p(0, ep_zero);

    /* 3. Classic Gate 3 dB close hysteresis + live gate meter readout. */
    test_fx_setup();
    uint8_t mg[FX_ASSIGNABLE_SLOTS];
    float min_pk[FX_ASSIGNABLE_SLOTS], mout_pk[FX_ASSIGNABLE_SLOTS];
    fx_take_comp_meters(mg, min_pk, mout_pk); /* clear */
    fx_block_t b_cl = { .enabled = 1u, .model = (FXCAT_GATE << 3) | 0u, .p = { 100u, 20u, 0u, 0u } };
    float thr_lin = db_to_lin_approx(fx_curve_gate_thresh_db(100u));
    /* Open gate with loud signal above threshold. */
    for (int blk = 0; blk < 30 * bpm; blk++) {
        for (int i = 0; i < DSP_BLOCK_SIZE; i++) l[i] = r[i] = thr_lin * 4.0f;
        fx_process_gate(0, l, r, still(&b_cl));
    }
    CHECK(g_slot_fx[0].gate_gain > 0.9f, "#126 classic gate opened above thresh");
    /* Drop to -1.5 dB below thresh (still inside 3 dB hysteresis window): gate stays open! */
    for (int blk = 0; blk < 80 * bpm; blk++) {
        for (int i = 0; i < DSP_BLOCK_SIZE; i++) l[i] = r[i] = thr_lin * 0.84f;
        fx_process_gate(0, l, r, still(&b_cl));
    }
    CHECK(g_slot_fx[0].gate_gain > 0.9f, "#126 classic gate stays open inside 3 dB hysteresis");
    /* Now feed silence so gate closes and meter records negative GR. */
    for (int blk = 0; blk < 200 * bpm; blk++) {
        memset(l, 0, sizeof(l));
        memset(r, 0, sizeof(r));
        fx_process_gate(0, l, r, still(&b_cl));
    }
    fx_take_comp_meters(mg, min_pk, mout_pk);
    CHECK(mg[0] < 64u, "#126 gate meter reports gain reduction (< 64)");
    CHECK(min_pk[0] > 0.0f, "#126 gate meter reports key peak");
    /* 4. fx_reset_slot_state() must clear g_comp_meter[slot_idx]. */
    for (int blk = 0; blk < 10 * bpm; blk++) {
        for (int i = 0; i < DSP_BLOCK_SIZE; i++) l[i] = r[i] = 0.0f;
        fx_process_gate(0, l, r, still(&b_cl));
    }
    fx_reset_slot_state(0);
    fx_take_comp_meters(mg, min_pk, mout_pk);
    CHECK(mg[0] == 64u && min_pk[0] == 0.0f && mout_pk[0] == 0.0f,
          "#126 fx_reset_slot_state clears gate/comp meter");
    printf("  #126 gate: t0=%.1f t64=%.1f t127=%.1f dB, reset meter OK\n", t0, t64, t127);
}

static void test_pr145_rev_clear_req(void) {
    static float fake_plate_slow[PLATE_SLOW_SAMPLES];
    test_fx_setup();
    memset(fake_plate_slow, 0, sizeof(fake_plate_slow));
    g_rev[0].plate_mem = fake_plate_slow;
    fx_reverb_set_ext_p(0, 77u, 91u);
    g_rev[0].sp.drip_init = 1u;
    /* Run Studio Plate (mode 5) to populate plate_mem and set pl.mode != 0. */
    fx_block_t b_pl = { .enabled = 1u, .model = (FXCAT_REVERB << 3) | 5u, .p = { 100u, 32u, 100u, 64u } };
    float l[DSP_BLOCK_SIZE], r[DSP_BLOCK_SIZE];
    for (int blk = 0; blk < 20 * (48 / DSP_BLOCK_SIZE); blk++) {
        for (int i = 0; i < DSP_BLOCK_SIZE; i++) l[i] = r[i] = (blk < 4) ? 0.5f : 0.0f;
        fx_process_reverb_trails(0, l, r, still(&b_pl), 1);
    }
    CHECK(g_rev[0].pl.mode != 0u, "pr145 plate reverb sets pl.mode != 0");
    CHECK(g_rev[0].plate_mem != NULL && g_rev[0].plate_dirty != 0u, "pr145 plate_dirty set before clear");
    int nz_before = 0;
    for (size_t i = 0; i < PLATE_SLOW_SAMPLES; i++) {
        if (g_rev[0].plate_mem[i] != 0.0f) { nz_before = 1; break; }
    }
    CHECK(nz_before, "pr145 plate_mem non-zero before clear_req");

    fx_reverb_request_clear(0);
    memset(l, 0, sizeof(l));
    memset(r, 0, sizeof(r));
    fx_process_reverb_trails(0, l, r, still(&b_pl), 0);

    CHECK(g_rev[0].plate_dirty == 0u, "pr145 clear_req clears plate_dirty (need_slow=1)");
    int nz_after = 0;
    for (size_t i = 0; i < PLATE_SLOW_SAMPLES; i++) {
        if (g_rev[0].plate_mem[i] != 0.0f) { nz_after = 1; break; }
    }
    CHECK(!nz_after, "pr145 clear_req zeroes plate_mem completely");
    CHECK(g_rev[0].mod_cc == 77u && g_rev[0].drip_cc == 91u, "pr145 clear_req preserves mod_cc and drip_cc");
    CHECK(g_rev[0].sp.drip_init == 0u, "pr145 clear_req resets sp.drip_init to 0");

    /* Finding #3: incremental clear with dry_cut_slew == 1.0f and Mix=127 keeps dry muted. */
    g_rev[0].clearing = 1u;
    g_rev[0].clr_fast_off = 0u;
    g_rev[0].clr_slow_off = 0u;
    g_rev[0].dry_cut_slew = 1.0f;
    fx_block_t b_wet = { .enabled = 1u, .model = (FXCAT_REVERB << 3) | 5u, .p = { 100u, 32u, 127u, 64u } };
    for (int i = 0; i < DSP_BLOCK_SIZE; i++) l[i] = r[i] = 0.5f;
    fx_process_reverb_trails(0, l, r, still(&b_wet), 1);
    float pk_dry = 0.0f;
    for (int i = 0; i < DSP_BLOCK_SIZE; i++) {
        CHECK(isfinite(l[i]) && isfinite(r[i]), "incremental clear output must be finite");
        float a = fmaxf(fabsf(l[i]), fabsf(r[i]));
        if (a > pk_dry) pk_dry = a;
    }
    CHECK(pk_dry < 1e-5f, "pass1 #3 incremental reverb clear keeps 100% wet dry muted");
    g_rev[0].clearing = 0u;
    printf("  pr145 rev_clear_req: plate_mem cleared, mod_cc/drip_cc preserved, drip_init=0, dry_cut muted OK\n");
}

int main(void) {
    test_fx_setup();
    printf("test_v16_dsp\n");
    test_95_log_mix();
    test_93_out_vol();
    test_84_drive_unity();
    test_90_mtap_loud();
    test_90_delay_kill_dry();
    test_64_trem_shape();
    test_76_spring_reverb();
    test_116_ambient_shimmer();
    test_122_reverb_mix_and_mod();
    test_126_gate_upgrades();
    test_pr145_rev_clear_req();
    test_77_acusim();
    test_usability_1_2_3();
    if (g_fails) {
        fprintf(stderr, "test_v16_dsp: %d FAILURES\n", g_fails);
        return 1;
    }
    printf("test_v16_dsp: ALL PASSED\n");
    return 0;
}
