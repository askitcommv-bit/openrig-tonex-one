/* Host unit tests for Milestone 3 extended FX DSP engines (fw/fx_v16.c).
 * Compiled and run with ASan/UBSan via fw/tests/run_host_tests.sh.
 */
#include <assert.h>
#include <math.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

/* Exact beat clock globals (normally defined in fx.c) */
#include "../fx.h"
volatile uint32_t g_beat_phase = 0u;
volatile uint32_t g_beat_inc = 0u;
volatile uint8_t  g_beat_held = 0u;
uint8_t           g_fx_beat_cycles[FX_ASSIGNABLE_SLOTS];

#include "../fx_v16.c"
#include "still.h"

/* Minimal mock SDRAM allocator for host testing */
static uint8_t g_mock_sdram[4u * 1024u * 1024u];
static size_t  g_mock_off = 0u;

int sdram_ok(void) { return 1; }

void *sdram_alloc(size_t bytes) {
    size_t p = (g_mock_off + 31u) & ~31u;
    if (p + bytes > sizeof(g_mock_sdram)) return NULL;
    g_mock_off = p + bytes;
    return &g_mock_sdram[p];
}

static void run_fx(int id, int sidx, float l[48], float r[48], const fx_block_t *b) {
    switch (id) {
    case 0:  fx_v16_process_slicer(sidx, l, r, still(b)); break;
    case 1:  fx_v16_process_bitcrusher(sidx, l, r, still(b)); break;
    case 2:  fx_v16_process_tape(sidx, l, r, still(b)); break;
    case 3:  fx_v16_process_sag(sidx, l, r, still(b)); break;
    case 4:  fx_v16_process_auto_swell(sidx, l, r, still(b)); break;
    case 5:  fx_v16_process_grabber(sidx, l, r, still(b), 0); break;
    case 6:  fx_v16_process_aw_galactic(sidx, l, r, still(b)); break;
    case 7:  fx_v16_process_aw_cybercity(sidx, l, r, still(b)); break;
    case 8:  fx_v16_process_lofi_delay(sidx, l, r, still(b)); break;
    case 9:  fx_v16_process_lofi_reverb(sidx, l, r, still(b)); break;
    case 10: fx_v16_process_resonator(sidx, l, r, still(b)); break;
    case 11: fx_v16_process_fb_looper(sidx, l, r, still(b)); break;
    default: assert(0);
    }
}

static const char *fx_name(int id) {
    static const char *names[12] = {
        "slicer", "bitcrusher", "tape", "sag", "auto_swell", "grabber",
        "aw_galactic", "aw_cybercity", "lofi_delay", "lofi_reverb",
        "resonator", "fb_looper"
    };
    return names[id];
}

static void check_silence_in_out(int id) {
    fx_v16_reset_all();
    fx_v16_set_preset_flags(0u);
    uint8_t ep[4] = { 64, 0, 0, 0 };
    fx_v16_set_ext_p(0, ep);
    fx_block_t b = { 1, 0, { 80, 80, 100, 100 } };
    float max_abs = 0.0f;
    for (int blk = 0; blk < 200; blk++) {
        float l[48] = {0}, r[48] = {0};
        fx_v16_begin_block();
        run_fx(id, 0, l, r, &b);
        for (int i = 0; i < 48; i++) {
            assert(isfinite(l[i]) && isfinite(r[i]));
            float al = fabsf(l[i]), ar = fabsf(r[i]);
            if (al > max_abs) max_abs = al;
            if (ar > max_abs) max_abs = ar;
        }
    }
    if (max_abs > 1e-4f) {
        fprintf(stderr, "FAIL silence %s: max_abs=%g\n", fx_name(id), max_abs);
        exit(1);
    }
}

static void check_stress_and_effect(int id) {
    static const uint8_t corners[4][4] = {
        { 0, 0, 0, 0 },
        { 127, 127, 127, 127 },
        { 127, 0, 127, 127 },
        { 0, 127, 127, 127 }
    };
    float ceil_lim = (id == 11) ? 1.0f : 1.6f;

    for (int c = 0; c < 4; c++) {
        for (int mode = 0; mode < 3; mode++) {
            fx_v16_reset_all();
            fx_v16_set_preset_flags(0u);
            uint8_t ep[4] = { (uint8_t)mode, (uint8_t)mode, 0, 0 };
            fx_v16_set_ext_p(0, ep);
            fx_block_t b = { 1, 0, { corners[c][0], corners[c][1], corners[c][2], corners[c][3] } };

            double sum = 0.0;
            int cnt = 0;
            float max_abs = 0.0f;
            float diff_sum = 0.0f;

            for (int blk = 0; blk < 120; blk++) {
                float l[48], r[48], dl[48];
                for (int i = 0; i < 48; i++) {
                    int n = blk * 48 + i;
                    float x = 0.0f;
                    if (blk < 60) {
                        x = 0.45f * sinf(2.0f * 3.14159265f * 220.0f * (float)n / 48000.0f);
                        if (blk == 5 && i == 0) x = 2.0f;      /* loud impulse */
                        if (blk == 10) x = (i < 24) ? 1.5f : -1.5f; /* step */
                    } else if (blk == 65 && i == 10) {
                        x = NAN; /* NaN injection */
                    } else if (blk == 66 && i == 10) {
                        x = INFINITY; /* Inf injection */
                    }
                    l[i] = x;
                    r[i] = x * 0.9f;
                    dl[i] = x;
                }
                fx_v16_begin_block();
                run_fx(id, 0, l, r, &b);
                for (int i = 0; i < 48; i++) {
                    assert(isfinite(l[i]) && isfinite(r[i]));
                    float al = fabsf(l[i]), ar = fabsf(r[i]);
                    if (al > max_abs) max_abs = al;
                    if (ar > max_abs) max_abs = ar;
                    float lim = (id == 11) ? ceil_lim : ((id == 0 || id == 4 || corners[c][2] == 0u || corners[c][3] == 0u) ? 2.1f : ceil_lim);
                    if (al > lim || ar > lim) {
                        fprintf(stderr, "FAIL ceiling %s c=%d mode=%d: %g / %g > %g\n",
                                fx_name(id), c, mode, al, ar, lim);
                        exit(1);
                    }
                    if (blk >= 1 && blk < 60) {
                        diff_sum += fabsf(l[i] - dl[i]);
                    }
                    if (blk >= 70) {
                        sum += (double)l[i];
                        cnt++;
                    }
                }
            }
            float mean = (cnt > 0) ? (float)(sum / (double)cnt) : 0.0f;
            if (fabsf(mean) >= 0.05f) {
                fprintf(stderr, "FAIL DC %s c=%d mode=%d: mean=%g\n", fx_name(id), c, mode, mean);
                exit(1);
            }
            /* At corner 1 (all 127), every effect must audibly alter the signal */
            if (c == 1 && mode == 0 && diff_sum < 1.0f) {
                fprintf(stderr, "FAIL dry-passthrough %s: diff_sum=%g\n", fx_name(id), diff_sum);
                exit(1);
            }
        }
    }
}

static void check_sag_collapse_and_recover(void) {
    fx_v16_reset_all();
    uint8_t ep[4] = { 0, 0, 0, 0 }; /* mode 0: Voltage Sag */
    fx_v16_set_ext_p(0, ep);
    fx_block_t b = { 1, 0, { 20, 120, 20, 127 } }; /* low trigger, high sag, fast recovery */
    float rail_start = g_v16->sag[0].v_rail;
    assert(rail_start > 0.99f);

    for (int blk = 0; blk < 40; blk++) {
        float l[48], r[48];
        for (int i = 0; i < 48; i++) { l[i] = 0.9f; r[i] = 0.9f; }
        fx_v16_begin_block();
        fx_v16_process_sag(0, l, r, still(&b));
    }
    float rail_sagged = g_v16->sag[0].v_rail;
    if (!(rail_sagged < 0.70f)) {
        fprintf(stderr, "FAIL sag did not collapse: v_rail=%g\n", rail_sagged);
        exit(1);
    }

    for (int blk = 0; blk < 300; blk++) {
        float l[48] = {0}, r[48] = {0};
        fx_v16_begin_block();
        fx_v16_process_sag(0, l, r, still(&b));
    }
    float rail_rec = g_v16->sag[0].v_rail;
    if (!(rail_rec > rail_sagged + 0.25f)) {
        fprintf(stderr, "FAIL sag did not recover: sagged=%g recovered=%g\n", rail_sagged, rail_rec);
        exit(1);
    }
    printf("  sag collapse/recover OK (1.00 -> %.3f -> %.3f)\n", rail_sagged, rail_rec);
}

static void check_log_mix_taper(int id) {
    float rms[2] = { 0.0f, 0.0f };
    for (int use_log = 0; use_log < 2; use_log++) {
        fx_v16_reset_all();
        fx_v16_set_preset_flags(use_log ? V16_LOG_MIX_BIT : 0u);
        uint8_t ep[4] = { 0, 0, 0, 0 };
        fx_v16_set_ext_p(0, ep);
        /* p3 = 32 (25%): linear=0.25, log taper is much quieter */
        fx_block_t b = { 1, 0, { 30, 80, 40, 32 } };
        double acc = 0.0;
        for (int blk = 0; blk < 100; blk++) {
            float l[48], r[48];
            for (int i = 0; i < 48; i++) {
                float x = (blk < 20) ? 0.5f * sinf(2.0f * 3.14159265f * 330.0f * (float)(blk * 48 + i) / 48000.0f) : 0.0f;
                l[i] = x; r[i] = x;
            }
            fx_v16_begin_block();
            run_fx(id, 0, l, r, &b);
            if (blk >= 30) {
                for (int i = 0; i < 48; i++) acc += (double)(l[i] * l[i]);
            }
        }
        rms[use_log] = sqrtf((float)(acc / (70.0 * 48.0)));
    }
    if (!(rms[1] < rms[0] * 0.5f)) {
        fprintf(stderr, "FAIL log mix taper %s: lin_rms=%g log_rms=%g\n", fx_name(id), rms[0], rms[1]);
        exit(1);
    }
    printf("  log mix taper OK on %s (lin=%.5f, log=%.5f)\n", fx_name(id), rms[0], rms[1]);
}

static void check_tape_positive_phase(void) {
    assert(v16_sin01(0.0f) == 0.0f);
    assert(v16_sin01(0.25f) > 0.99f);
    assert(fabsf(v16_sin01(0.5f)) < 1e-5f);
    assert(v16_sin01(0.75f) < -0.99f);

    fx_v16_reset_all();
    uint8_t ep[4] = { 0, 1, 0, 0 }; /* voicing 1: Cassette, no hiss */
    fx_v16_set_ext_p(0, ep);
    /* Low wow/flutter, open HF, 100% mix to check polarity vs input */
    fx_block_t b = { 1, 0, { 30, 0, 127, 127 } };
    double corr = 0.0;
    for (int blk = 0; blk < 20; blk++) {
        float l[48], r[48], dry[48];
        for (int i = 0; i < 48; i++) {
            float x = 0.35f * sinf(2.0f * 3.14159265f * 100.0f * (float)(blk * 48 + i) / 48000.0f);
            l[i] = x; r[i] = x; dry[i] = x;
        }
        fx_v16_begin_block();
        fx_v16_process_tape(0, l, r, still(&b));
        if (blk >= 6) {
            for (int i = 0; i < 48; i++) corr += (double)(l[i] * dry[i]);
        }
    }
    if (!(corr > 0.0)) {
        fprintf(stderr, "FAIL tape phase inverted: corr=%g\n", corr);
        exit(1);
    }
    printf("  tape positive phase OK (corr=%.2f)\n", corr);
}

static void check_grabber_forward_progression(void) {
    /* Mode 1: Continuous Slip (freeze_rec == 0), default pitch (rate == 1.0) */
    fx_v16_reset_all();
    uint8_t ep[4] = { 1, 0, 0, 0 };
    fx_v16_set_ext_p(0, ep);
    fx_block_t b = { 1, 0, { 30, 64, 0, 127 } }; /* p1=64 -> ~1.0x pitch, scrub=0, mix=100% */
    float prev = 0.0f;
    float delta_live = 0.0f;
    for (int blk = 0; blk < 40; blk++) {
        float l[48], r[48];
        for (int i = 0; i < 48; i++) {
            float x = 0.6f * sinf(2.0f * 3.14159265f * 300.0f * (float)(blk * 48 + i) / 48000.0f);
            l[i] = x; r[i] = x;
        }
        fx_v16_begin_block();
        fx_v16_process_grabber(0, l, r, still(&b), 0);
        if (blk >= 35) {
            for (int i = 0; i < 48; i++) {
                delta_live += fabsf(l[i] - prev);
                prev = l[i];
            }
        }
    }
    if (!(delta_live > 1.0f)) {
        fprintf(stderr, "FAIL grabber live/slip stuck: delta=%g\n", delta_live);
        exit(1);
    }

    /* Mode 2: Latch (freeze_rec == 1) with an ascending ramp inside the loop */
    fx_v16_reset_all();
    ep[0] = 2u;
    fx_v16_set_ext_p(0, ep);
    fx_block_t bl = { 1, 0, { 10, 64, 0, 127 } };
    /* Record ascending sawtooth ramp */
    for (int blk = 0; blk < 60; blk++) {
        float l[48], r[48];
        for (int i = 0; i < 48; i++) {
            int n = blk * 48 + i;
            float x = -0.8f + 1.6f * (float)(n % 1000) / 1000.0f;
            l[i] = x; r[i] = x;
        }
        fx_v16_begin_block();
        fx_v16_process_grabber(0, l, r, still(&bl), 0);
    }
    /* Toggle latch ON (freeze_rec = 1) */
    int pos_steps = 0, neg_steps = 0;
    float p_out = 0.0f;
    for (int blk = 0; blk < 12; blk++) {
        float l[48] = {0}, r[48] = {0};
        fx_v16_begin_block();
        fx_v16_process_grabber(0, l, r, still(&bl), 1);
        if (blk >= 1) {
            for (int i = 0; i < 48; i++) {
                float d = l[i] - p_out;
                if (d > 1e-4f) pos_steps++;
                else if (d < -1e-4f) neg_steps++;
                p_out = l[i];
            }
        } else {
            p_out = l[47];
        }
    }
    if (!(pos_steps > neg_steps * 3)) {
        fprintf(stderr, "FAIL grabber frozen did not play forward: pos=%d neg=%d\n", pos_steps, neg_steps);
        exit(1);
    }
    printf("  grabber forward progression OK (live_delta=%.2f, frozen pos=%d neg=%d)\n",
           delta_live, pos_steps, neg_steps);
}

static void check_slicer_rate_and_quant(void) {
    fx_v16_reset_all();
    uint8_t ep[4] = { 127, 0, 0, 0 };
    fx_v16_set_ext_p(0, ep);
    /* Pick p0 so hz ~ 2.0 Hz (120 BPM quarter): expected step_inc = 2.0 * 0.25 / 48000 */
    uint8_t p0 = 17u;
    float hz = fx_curve_mod2_hz(FX_MOD2_SLICER, p0);
    fx_block_t b = { 1, 0, { p0, 127, 127, 0 } };
    float l[48] = {0}, r[48] = {0};
    fx_v16_begin_block();
    fx_v16_process_slicer(0, l, r, still(&b));
    float expected = 48.0f * hz * 0.25f * (1.0f / 48000.0f);
    float actual = g_v16->slicer[0].phase;
    if (fabsf(actual - expected) > expected * 0.05f) {
        fprintf(stderr, "FAIL slicer rate: actual=%.8f expected=%.8f\n", actual, expected);
        exit(1);
    }
    printf("  slicer rate OK (hz=%.3f, phase48=%.8f)\n", hz, actual);
}

static void check_stepped_dirty_reset(void) {
    fx_v16_reset_all();
    fx_v16_set_preset_flags(0x55AAu);
    uint8_t ep[4] = { 11, 22, 33, 44 };
    fx_v16_set_ext_p(2, ep);

    /* When nothing is dirty, clear_dirty_step finishes immediately in 1 call */
    uint32_t reg = 0u, off = 0u;
    int done_clean = fx_v16_clear_dirty_step(&reg, &off, 4096u);
    assert(done_clean == 1);
    assert(g_v16->preset_flags == 0x55AAu);
    assert(g_v16->ext_p[2][0] == 11 && g_v16->ext_p[2][3] == 44);

    /* Dirty galactic[0] by running one block */
    float l[48] = { 0.5f }, r[48] = { 0.5f };
    fx_block_t b = { 1, 0, { 100, 100, 0, 127 } };
    fx_v16_begin_block();
    fx_v16_process_aw_galactic(0, l, r, still(&b));
    assert(g_v16->dirty_mask != 0u);

    reg = 0u; off = 0u;
    int steps = 0;
    while (!fx_v16_clear_dirty_step(&reg, &off, 8192u)) {
        steps++;
        assert(steps < 200);
    }
    assert(steps >= 2); /* cleared in multiple bounded chunks */
    assert(g_v16->dirty_mask == 0u);
    assert(g_v16->preset_flags == 0x55AAu);
    assert(g_v16->ext_p[2][0] == 11 && g_v16->ext_p[2][3] == 44);
    printf("  stepped dirty reset OK (%d chunks, config preserved)\n", steps);
}

static void check_galactic_brightness_and_size(void) {
    /* Brightness: p1=127 must pass more HF energy than p1=0 */
    float hf_energy[2] = { 0.0f, 0.0f };
    for (int bright = 0; bright < 2; bright++) {
        fx_v16_reset_all();
        fx_v16_set_preset_flags(0u);
        uint8_t ep[4] = { 64, 0, 0, 0 };
        fx_v16_set_ext_p(0, ep);
        fx_block_t b = { 1, 0, { 100, bright ? 127 : 0, 0, 127 } };
        double acc = 0.0;
        for (int blk = 0; blk < 120; blk++) {
            float l[48], r[48];
            for (int i = 0; i < 48; i++) {
                float x = (blk < 40) ? 0.5f * sinf(2.0f * 3.14159265f * 6000.0f * (float)(blk * 48 + i) / 48000.0f) : 0.0f;
                l[i] = x; r[i] = x;
            }
            fx_v16_begin_block();
            fx_v16_process_aw_galactic(0, l, r, still(&b));
            if (blk >= 40) {
                for (int i = 0; i < 48; i++) acc += (double)(l[i] * l[i]);
            }
        }
        hf_energy[bright] = (float)acc;
    }
    if (!(hf_energy[1] > hf_energy[0] * 1.2f)) {
        fprintf(stderr, "FAIL galactic brightness: dark=%g bright=%g\n", hf_energy[0], hf_energy[1]);
        exit(1);
    }

    /* Size: ext_p[0]=127 vs ext_p[0]=1 must differ with Detune=0 */
    float tail[2][200];
    for (int big_idx = 0; big_idx < 2; big_idx++) {
        fx_v16_reset_all();
        fx_v16_set_preset_flags(0u);
        uint8_t ep[4] = { big_idx ? 127 : 1, 0, 0, 0 };
        fx_v16_set_ext_p(0, ep);
        fx_block_t b = { 1, 0, { 100, 90, 0, 127 } }; /* Detune = 0 */
        for (int blk = 0; blk < 200; blk++) {
            float l[48] = {0}, r[48] = {0};
            if (blk == 0) { l[0] = 0.8f; r[0] = 0.8f; }
            fx_v16_begin_block();
            fx_v16_process_aw_galactic(0, l, r, still(&b));
            double e = 0.0;
            for (int i = 0; i < 48; i++) e += (double)(l[i] * l[i]);
            tail[big_idx][blk] = (float)e;
        }
    }
    float diff = 0.0f;
    for (int blk = 10; blk < 200; blk++) diff += fabsf(tail[1][blk] - tail[0][blk]);
    if (!(diff > 0.01f)) {
        fprintf(stderr, "FAIL galactic size no effect with detune=0: diff=%g\n", diff);
        exit(1);
    }
    printf("  galactic brightness/size OK (dark=%.4f bright=%.4f size_diff=%.4f)\n",
           hf_energy[0], hf_energy[1], diff);
}

static void check_sticky_instance_ownership(void) {
    fx_v16_reset_all();
    fx_block_t b = { 1, 0, { 90, 90, 40, 127 } };
    float l[48] = {0}, r[48] = {0};

    /* Slot 0 and Slot 1 both claim galactic instances */
    fx_v16_begin_block();
    fx_v16_process_aw_galactic(0, l, r, still(&b));
    fx_v16_process_aw_galactic(1, l, r, still(&b));
    int8_t inst0 = g_v16->slot_inst[V16_POOL_GALACTIC][0];
    int8_t inst1 = g_v16->slot_inst[V16_POOL_GALACTIC][1];
    assert(inst0 >= 0 && inst1 >= 0 && inst0 != inst1);

    /* Disable slot 0 for a block: slot 1 MUST keep its exact same instance */
    fx_v16_begin_block();
    fx_v16_process_aw_galactic(1, l, r, still(&b));
    assert(g_v16->slot_inst[V16_POOL_GALACTIC][1] == inst1);
    printf("  sticky ownership OK (slot0=%d, slot1 kept %d)\n", inst0, inst1);
}

static void check_lofi_reverb_rt60_and_damp(void) {
    float late_rms[2] = { 0.0f, 0.0f };
    const uint8_t dec_vals[2] = { 32u, 127u };
    for (int k = 0; k < 2; k++) {
        fx_v16_reset_all();
        uint8_t ep[4] = { 0u, 0u, 0u, 0u };
        fx_v16_set_ext_p(0, ep);
        fx_block_t b = { 1, 0, { dec_vals[k], 0u, 0u, 127u } };
        double acc = 0.0;
        int cnt = 0;
        for (int blk = 0; blk < 1200; blk++) {
            float l[48] = {0}, r[48] = {0};
            if (blk < 20) {
                for (int i = 0; i < 48; i++) l[i] = r[i] = 0.4f * sinf(0.05f * (float)(blk * 48 + i));
            }
            fx_v16_begin_block();
            fx_v16_process_lofi_reverb(0, l, r, still(&b));
            if (blk >= 800 && blk < 1000) {
                for (int i = 0; i < 48; i++) { acc += (double)(l[i] * l[i]); cnt++; }
            }
        }
        late_rms[k] = sqrtf((float)(acc / (double)cnt));
    }
    assert(late_rms[1] > late_rms[0] * 3.0f);

    /* Damping polarity: crush=0 must be brighter (higher sample-to-sample diff) than crush=127. */
    float diff[2] = { 0.0f, 0.0f };
    const uint8_t crush_vals[2] = { 0u, 127u };
    for (int k = 0; k < 2; k++) {
        fx_v16_reset_all();
        uint8_t ep[4] = { 0u, 0u, 0u, 0u };
        fx_v16_set_ext_p(0, ep);
        fx_block_t b = { 1, 0, { 90u, 0u, crush_vals[k], 127u } };
        float prev = 0.0f;
        double dacc = 0.0;
        for (int blk = 0; blk < 200; blk++) {
            float l[48], r[48];
            for (int i = 0; i < 48; i++) {
                float x = (blk < 100) ? 0.3f * sinf(0.65f * (float)(blk * 48 + i)) : 0.0f;
                l[i] = r[i] = x;
            }
            fx_v16_begin_block();
            fx_v16_process_lofi_reverb(0, l, r, still(&b));
            if (blk >= 110 && blk < 180) {
                for (int i = 0; i < 48; i++) {
                    dacc += (double)fabsf(l[i] - prev);
                    prev = l[i];
                }
            }
        }
        diff[k] = (float)dacc;
    }
    assert(diff[0] > diff[1]);
    printf("  lofi_reverb RT60 & damp OK (late25=%.5f late100=%.5f, bright=%.2f dark=%.2f)\n",
           late_rms[0], late_rms[1], diff[0], diff[1]);
}

static void check_sag_erratic_chaos(void) {
    /* chaos=0% (ext[2]=1) must be strictly deterministic with zero sputter. */
    fx_v16_reset_all();
    uint8_t ep0[4] = { 0u, 127u, 1u, 0u };
    fx_v16_set_ext_p(0, ep0);
    fx_block_t b = { 1, 0, { 15u, 120u, 60u, 127u } };
    for (int blk = 0; blk < 200; blk++) {
        float l[DSP_BLOCK_SIZE], r[DSP_BLOCK_SIZE];
        for (int i = 0; i < DSP_BLOCK_SIZE; i++) {
            float x = 0.75f * sinf(0.05f * (float)(blk * DSP_BLOCK_SIZE + i));
            l[i] = r[i] = x;
        }
        fx_v16_begin_block();
        fx_v16_process_sag(0, l, r, still(&b));
        assert(g_v16->sag[0].hit_scale == 1.0f);
        assert(g_v16->sag[0].sputter_env == 0.0f);
    }
    /* Measure steady-state rail variance at chaos=0% vs chaos=100% across sustained audio. */
    double rail_var[2] = { 0.0, 0.0 };
    const uint8_t chaos_vals[2] = { 1u, 127u };
    for (int c = 0; c < 2; c++) {
        fx_v16_reset_all();
        uint8_t ep[4] = { 0u, 127u, chaos_vals[c], 0u };
        fx_v16_set_ext_p(0, ep);
        double sum = 0.0, sum2 = 0.0;
        int n = 0;
        for (int blk = 0; blk < 800 * (48 / DSP_BLOCK_SIZE); blk++) {
            float l[DSP_BLOCK_SIZE], r[DSP_BLOCK_SIZE];
            for (int i = 0; i < DSP_BLOCK_SIZE; i++) {
                float x = 0.70f * sinf(0.05f * (float)(blk * DSP_BLOCK_SIZE + i));
                l[i] = r[i] = x;
            }
            fx_v16_begin_block();
            fx_v16_process_sag(0, l, r, still(&b));
            for (int i = 0; i < DSP_BLOCK_SIZE; i++) {
                assert(isfinite(l[i]) && isfinite(r[i]));
                assert(fabsf(l[i]) <= 1.501f && fabsf(r[i]) <= 1.501f);
            }
            if (blk >= 100 * (48 / DSP_BLOCK_SIZE)) {
                double vr = (double)g_v16->sag[0].v_rail;
                sum += vr;
                sum2 += vr * vr;
                n++;
            }
        }
        double mean = sum / (double)n;
        rail_var[c] = (sum2 / (double)n) - mean * mean;
    }
    assert(rail_var[1] > rail_var[0] + 1e-4);
    /* Verify all 3 modes remain finite & bounded at chaos=100%, collapse=100%. */
    for (uint8_t m = 0u; m < 3u; m++) {
        fx_v16_reset_all();
        uint8_t ep[4] = { m, 127u, 127u, 0u };
        fx_v16_set_ext_p(0, ep);
        for (int blk = 0; blk < 120 * (48 / DSP_BLOCK_SIZE); blk++) {
            float l[DSP_BLOCK_SIZE], r[DSP_BLOCK_SIZE];
            for (int i = 0; i < DSP_BLOCK_SIZE; i++) {
                l[i] = r[i] = 0.80f * sinf(0.04f * (float)(blk * DSP_BLOCK_SIZE + i));
            }
            fx_v16_begin_block();
            fx_v16_process_sag(0, l, r, still(&b));
            for (int i = 0; i < DSP_BLOCK_SIZE; i++) {
                assert(isfinite(l[i]) && isfinite(r[i]));
                assert(fabsf(l[i]) <= 1.501f && fabsf(r[i]) <= 1.501f);
            }
        }
    }
    printf("  sag erratic chaos OK (var0=%.6f vs var100=%.6f, all 3 modes bounded)\n",
           rail_var[0], rail_var[1]);

    /* Regression #1: Silence recovery — no self-sustaining sputter noise after 100 ms burst + 12 s silence. */
    {
        const int bpm = 48 / DSP_BLOCK_SIZE;
        fx_v16_reset_all();
        uint8_t ep[4] = { 0u, 0u, 127u, 0u }; /* mode 0, default collapse, max erratic */
        fx_v16_set_ext_p(0, ep);
        fx_block_t bs = { 1, 0, { 15u, 127u, 127u, 127u } }; /* max sag, max recovery */
        for (int blk = 0; blk < 100 * bpm; blk++) {
            float l[DSP_BLOCK_SIZE], r[DSP_BLOCK_SIZE];
            for (int i = 0; i < DSP_BLOCK_SIZE; i++) {
                l[i] = r[i] = 0.85f * sinf(0.05f * (float)(blk * DSP_BLOCK_SIZE + i));
            }
            fx_v16_begin_block();
            fx_v16_process_sag(0, l, r, still(&bs));
        }
        double acc = 0.0;
        int cnt = 0;
        for (int blk = 0; blk < 12000 * bpm; blk++) {
            float l[DSP_BLOCK_SIZE] = {0}, r[DSP_BLOCK_SIZE] = {0};
            fx_v16_begin_block();
            fx_v16_process_sag(0, l, r, still(&bs));
            if (blk >= 11000 * bpm) {
                for (int i = 0; i < DSP_BLOCK_SIZE; i++) {
                    acc += (double)(l[i] * l[i]);
                    cnt++;
                }
            }
        }
        float sil_rms = sqrtf((float)(acc / (double)cnt));
        float vr_end = g_v16->sag[0].v_rail;
        assert(sil_rms < 1e-4f);
        assert(vr_end >= 0.99f);
        printf("  sag silence recovery OK (last 1s rms=%.2e, v_rail=%.4f)\n", sil_rms, vr_end);
    }

    /* Regression #2: Turning Erratic (ext[2]) from 100% to 0% mid-sustain clears hit_scale immediately. */
    {
        const int bpm = 48 / DSP_BLOCK_SIZE;
        fx_v16_reset_all();
        uint8_t ep_hi[4] = { 0u, 127u, 127u, 0u };
        uint8_t ep_lo[4] = { 0u, 127u, 1u,   0u };
        fx_block_t bs = { 1, 0, { 15u, 120u, 60u, 127u } };
        fx_v16_set_ext_p(0, ep_hi);
        for (int blk = 0; blk < 150 * bpm; blk++) {
            float l[DSP_BLOCK_SIZE], r[DSP_BLOCK_SIZE];
            for (int i = 0; i < DSP_BLOCK_SIZE; i++) {
                l[i] = r[i] = 0.75f * sinf(0.05f * (float)(blk * DSP_BLOCK_SIZE + i));
            }
            fx_v16_begin_block();
            fx_v16_process_sag(0, l, r, still(&bs));
        }
        fx_v16_set_ext_p(0, ep_lo);
        for (int blk = 0; blk < 20 * bpm; blk++) {
            float l[DSP_BLOCK_SIZE], r[DSP_BLOCK_SIZE];
            for (int i = 0; i < DSP_BLOCK_SIZE; i++) {
                l[i] = r[i] = 0.75f * sinf(0.05f * (float)(blk * DSP_BLOCK_SIZE + i));
            }
            fx_v16_begin_block();
            fx_v16_process_sag(0, l, r, still(&bs));
            assert(g_v16->sag[0].hit_scale == 1.0f);
            assert(g_v16->sag[0].sputter_env == 0.0f);
        }
        printf("  sag Erratic 100%%->0%% live reset OK (hit_scale=1.0, sputter_env=0.0)\n");
    }
}

static void check_sag_volume_collapse(void) {
    float out_rms[2] = { 0.0f, 0.0f };
    const uint8_t col_vals[2] = { 1u, 127u }; /* tonal-only vs deep collapse */
    for (int k = 0; k < 2; k++) {
        fx_v16_reset_all();
        uint8_t ep[4] = { 0u, col_vals[k], 0u, 0u };
        fx_v16_set_ext_p(0, ep);
        fx_block_t b = { 1, 0, { 10u, 127u, 80u, 127u } };
        double acc = 0.0;
        int cnt = 0;
        for (int blk = 0; blk < 60; blk++) {
            float l[48], r[48];
            for (int i = 0; i < 48; i++) {
                float x = 0.85f * sinf(0.05f * (float)(blk * 48 + i));
                l[i] = r[i] = x;
            }
            fx_v16_begin_block();
            fx_v16_process_sag(0, l, r, still(&b));
            if (blk >= 30) {
                for (int i = 0; i < 48; i++) { acc += (double)(l[i] * l[i]); cnt++; }
            }
        }
        out_rms[k] = sqrtf((float)(acc / (double)cnt));
    }
    assert(out_rms[1] < out_rms[0] * 0.5f);
    printf("  sag volume collapse OK (ext[1]=1 rms=%.4f vs ext[1]=127 rms=%.4f)\n",
           out_rms[0], out_rms[1]);
}

static void check_tape_latency_and_vhs_bounds(void) {
    /* #133: at wf_n == 0, impulse peak arrives within <= 4 samples across Studio/Cassette/VHS. */
    for (uint8_t voice = 0u; voice < 3u; voice++) {
        fx_v16_reset_all();
        uint8_t ep[4] = { 0u, voice, 0u, 0u };
        fx_v16_set_ext_p(0, ep);
        fx_block_t b = { 1, 0, { 20u, 0u, 127u, 127u } }; /* wf=0, open HF, 100% wet */
        float l[48] = {0}, r[48] = {0};
        l[0] = r[0] = 0.8f;
        fx_v16_begin_block();
        fx_v16_process_tape(0, l, r, still(&b));
        int pk_l = 0, pk_r = 0;
        for (int i = 1; i < 48; i++) {
            if (fabsf(l[i]) > fabsf(l[pk_l])) pk_l = i;
            if (fabsf(r[i]) > fabsf(r[pk_r])) pk_r = i;
        }
        assert(pk_l <= 4 && pk_r <= 6);
    }

    /* VHS at max wow/flutter (wf=127): finite, bounded, no ring wrap. */
    fx_v16_reset_all();
    uint8_t ep_vhs[4] = { 64u, 2u, 0u, 0u };
    fx_v16_set_ext_p(0, ep_vhs);
    fx_block_t bv = { 1, 0, { 127u, 127u, 127u, 127u } };
    for (int blk = 0; blk < 200; blk++) {
        float l[48], r[48];
        for (int i = 0; i < 48; i++) {
            l[i] = r[i] = 0.5f * sinf(0.05f * (float)(blk * 48 + i));
        }
        fx_v16_begin_block();
        fx_v16_process_tape(0, l, r, still(&bv));
        for (int i = 0; i < 48; i++) {
            assert(isfinite(l[i]) && isfinite(r[i]) && fabsf(l[i]) < 2.0f && fabsf(r[i]) < 2.0f);
        }
    }
    /* Abrupt wf_n step (0 -> 127 -> 0): smoothed read tap produces no NaN/Inf or click jump. */
    fx_v16_reset_all();
    uint8_t ep_vhs_clean[4] = { 0u, 2u, 0u, 0u }; /* VHS, hiss off so max_dy measures modulation smoothness */
    fx_v16_set_ext_p(0, ep_vhs_clean);
    float prev_s = 0.0f, max_dy = 0.0f;
    for (int blk = 0; blk < 120; blk++) {
        uint8_t wf = (blk >= 20 && blk < 70) ? 127u : 0u;
        fx_block_t bs = { 1, 0, { 40u, wf, 127u, 127u } };
        float l[48], r[48];
        for (int i = 0; i < 48; i++) {
            l[i] = r[i] = 0.4f * sinf(0.03f * (float)(blk * 48 + i));
        }
        fx_v16_begin_block();
        fx_v16_process_tape(0, l, r, still(&bs));
        for (int i = 0; i < 48; i++) {
            assert(isfinite(l[i]) && isfinite(r[i]));
            float dy = fabsf(l[i] - prev_s);
            if (blk > 2 && dy > max_dy) max_dy = dy;
            prev_s = l[i];
        }
    }
    if (max_dy >= 0.12f) fprintf(stderr, "FAIL tape sweep max_dy=%.5f\n", max_dy);
    assert(max_dy < 0.12f);
    printf("  tape latency & VHS max wf + sweep OK (pk <= 4 smp @ wf=0, max_dy=%.4f)\n", max_dy);
}

/* Another root or chord while the strings ring: no click, and it is there within 15 ms (found by
 * fw/exp_sweep_probe.py: +35 dB above 6 kHz). */
static void check_resonator_retunes_quietly(void) {
    fx_v16_reset_all();
    fx_v16_set_preset_flags(0u);
    uint8_t ep[4] = { 0, 0, 0, 0 };
    fx_v16_set_ext_p(0, ep);
    fx_block_t b = { 1, 0, { 110, 0, 40, 127 } };
    float y1 = 0.0f, y2 = 0.0f, still_d2 = 0.0f, tuned_d2 = 0.0f, ph = 0.0f;
    const int per100ms = 4800 / DSP_BLOCK_SIZE;
    for (int blk = 0; blk < 30 * per100ms; blk++) {
        int part = blk / per100ms, in = blk % per100ms;
        if (part >= 10 && in == 0) {
            if (part & 1) b.p[1] = (uint8_t)((part * 37) % 128);
            else { ep[0] = (uint8_t)((part / 2) % 6); fx_v16_set_ext_p(0, ep); }
        }
        float l[DSP_BLOCK_SIZE], r[DSP_BLOCK_SIZE];
        for (int i = 0; i < DSP_BLOCK_SIZE; i++) {
            l[i] = r[i] = 0.3f * sinf(ph);
            ph += 2.0f * 3.14159265f * 147.0f / 48000.0f;
            if (ph > 6.2831853f) ph -= 6.2831853f;
        }
        fx_v16_begin_block();
        run_fx(10, 0, l, r, &b);
        for (int i = 0; i < DSP_BLOCK_SIZE; i++) {
            float d2 = fabsf(l[i] - 2.0f * y1 + y2);
            y2 = y1; y1 = l[i];
            if (part >= 2 && part < 10 && d2 > still_d2) still_d2 = d2;
            if (part >= 10 && d2 > tuned_d2) tuned_d2 = d2;
        }
        if (part >= 10 && in * DSP_BLOCK_SIZE >= 720) {
            const v16_res_st_t *st = &g_v16->res[v16_pick_inst(V16_POOL_RESONATOR, 0)];
            assert(st->note == ((uint32_t)b.p[1] * 23u + 63u) / 127u && st->chord == ep[0] && st->ring == 1.0f);
        }
    }
    printf("  resonator: sharpest corner %.5f ringing, %.5f retuned\n", still_d2, tuned_d2);
    if (tuned_d2 > 0.0005f) { fprintf(stderr, "FAIL the resonator clicks when it is retuned\n"); exit(1); }
}

int main(void) {
    assert(fx_v16_init() == 1);
    size_t sz = fx_v16_sdram_bytes();
    size_t limit = (size_t)(2.2 * 1024.0 * 1024.0);
    printf("fx_v16 SDRAM bytes: %zu (%.3f MB, limit %.3f MB)\n",
           sz, (double)sz / (1024.0 * 1024.0), (double)limit / (1024.0 * 1024.0));
    assert(sz > 0u && sz <= limit);

    for (int id = 0; id < 12; id++) {
        check_silence_in_out(id);
        check_stress_and_effect(id);
        printf("  [%2d] %s OK\n", id, fx_name(id));
    }

    check_sag_collapse_and_recover();
    check_sag_volume_collapse();
    check_sag_erratic_chaos();
    check_lofi_reverb_rt60_and_damp();
    check_log_mix_taper(6); /* aw_galactic */
    check_log_mix_taper(7); /* aw_cybercity */
    check_log_mix_taper(8); /* lofi_delay */
    check_log_mix_taper(9); /* lofi_reverb */
    check_tape_positive_phase();
    check_tape_latency_and_vhs_bounds();
    check_grabber_forward_progression();
    check_slicer_rate_and_quant();
    check_stepped_dirty_reset();
    check_galactic_brightness_and_size();
    check_sticky_instance_ownership();
    check_resonator_retunes_quietly();

    printf("ALL test_v16_new_fx CHECKS PASSED!\n");
    return 0;
}
