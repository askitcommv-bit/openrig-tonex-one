/* Host unit tests for #100 Delay/Reverb spillover independent of destination slot positions:
 *   sh fw/tests/run_host_tests.sh
 * Covers:
 *   (a) Delay+Reverb preset -> preset with NO Delay/Reverb
 *   (b) Delay in slot X -> Delay in slot Y
 *   (c) 2 Delays -> 1 Delay
 *   (d) Trails OFF clears tails
 *   (e) Studio Plate Reverb -> Hall Reverb hands off to inst 1
 *   (f) Delay -> different model hands off to inst 1
 *   (g) 2 Reverbs / 2 Delays still assign inst 0 and inst 1.
 *   (h) Rapid A -> B -> C handoff evicts older A tail on inst 0 and keeps B on inst 1. */
#include <math.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

#include "../fx.c"
#include "../fx_plate.c"
#include "../fx_spring.c"
#include "../fx_twin.c"
#include "../spillover.h"

int g_ext_itcm = 0;
int sdram_ok(void) { return 1; }
int cold_code_ready(void) { return 1; }
void *sdram_alloc(size_t n) { return calloc(1, n); }
void comp_reset(comp_state_t *st) { memset(st, 0, sizeof *st); }
void acoustic_reset_slot(int slot_idx) { (void)slot_idx; }
void feedback_reset_slot(int slot_idx) { (void)slot_idx; }
void dyneq_reset_slot(int slot_idx) { (void)slot_idx; }

static int g_failed;
#define CHECK(cond, ...) do { if (!(cond)) { printf("  FAIL %s:%d ", __FILE__, __LINE__); printf(__VA_ARGS__); printf("\n"); g_failed = 1; } } while (0)

typedef struct {
    fx_block_t  fx[FX_NUM_BLOCKS];
    uint8_t     order[FX_NUM_BLOCKS];
    mtap_cfg_t  mtap;
    uint8_t     ext_p[FX_NUM_BLOCKS][4];
} rig_t;

static fx_run_t g_last_dly[FX_TIME_INSTANCES];
static fx_run_t g_last_rev[FX_TIME_INSTANCES];
static uint8_t    g_inst_map[FX_NUM_BLOCKS];
static uint8_t    g_dly_pref;
static uint8_t    g_rev_pref;
static spill_t    g_tails;

static void setup_fx_mem(void) {
    for (int k = 0; k < FX_TIME_INSTANCES; k++) {
        free(g_dly_sdram_l[k]);
        free(g_dly_sdram_r[k]);
        free(g_rev[k].t);
        g_dly_sdram_l[k] = calloc(DELAY_SDRAM_SAMPLES, sizeof(fxs_t));
        g_dly_sdram_r[k] = calloc(DELAY_SDRAM_SAMPLES, sizeof(fxs_t));
        memset(&g_dly[k], 0, sizeof(g_dly[k]));
        memset(&g_rev[k], 0, sizeof(g_rev[k]));
        g_rev[k].t = calloc(1, sizeof(rev_tank_t));
        memset(&g_mtap[k], 0, sizeof(g_mtap[k]));
    }
    g_dly_sdram_ok = 1u;
    dly_layout_reset();
    fx_set_time_fx_level(1.0f);
    fx_set_tone_cfg(NULL);
    for (int k = 0; k < FX_TIME_INSTANCES; k++) {
        fx_run_set(&g_last_dly[k], &(fx_block_t){ 0, 2u, { 16u, 50u, 80u, 64u } });
        fx_run_set(&g_last_rev[k], &(fx_block_t){ 0, 0u, { 70u, 40u, 80u, 96u } });
    }
    g_dly_pref = 0u;
    g_rev_pref = 0u;
    memset(&g_tails, 0, sizeof(g_tails));
}

static void init_base_rig(rig_t *r) {
    memset(r, 0, sizeof(*r));
    for (int i = 0; i < FX_NUM_BLOCKS; i++) r->order[i] = (uint8_t)i;
    mtap_cfg_default(&r->mtap);
    /* Make every assignable slot non-time-FX by default (e.g. EQ/Drive/etc. bypassed). */
    r->fx[FX_DELAY].model  = (uint8_t)((FXCAT_DRIVE << 3) | 0u);
    r->fx[FX_REVERB].model = (uint8_t)((FXCAT_MOD2  << 3) | 0u);
}

static uint32_t no_clock(void) { return 0u; }

/* A Delay / Reverb block as dsp.c runs it (run_time_fx) */
static void run_time(int t, float *l, float *r, const fx_run_t *b, int on, uint8_t trails_en, float gl, float gr) {
    if (trails_en && !spill_settled(&g_tails, t, on)) {
        spill_play(&g_tails, t, l, r, b, on, on, gl, gr);
    } else if (on) {
        spill_set_gain(&g_tails, t, gl, gr);
        g_tails.ran |= (uint8_t)(1u << t);
        spill_run(t, l, r, b, 1);
    }
}

/* One block of `r`. behind: what the rest of the chain does with the sound after its Delays and Reverbs;
 * env: the fade of a chain on its way out or in, from phase t0 to t1 (NULL, 1, 1: it plays). */
static void run_chain(const rig_t *r, uint8_t trails_en, float l[DSP_BLOCK_SIZE], float r_ch[DSP_BLOCK_SIZE],
                      float behind, const float *env, float t0, float t1) {
    spillover_assign_time_fx(r->fx, &r->mtap, trails_en, g_last_dly,
                             g_dly_pref, g_rev_pref, g_inst_map);
    spill_begin(&g_tails, t0, t1);
    for (int step = 0; step < FX_NUM_BLOCKS; step++) {
        uint8_t blk = r->order[step];
        if (blk >= FX_NUM_BLOCKS) continue;
        const fx_block_t *fb = &r->fx[blk];
        uint8_t cat = fx_effective_cat(blk, fb->model);
        uint8_t inst = g_inst_map[blk];
        if (cat != FXCAT_DELAY && cat != FXCAT_REVERB) continue;
        if (inst == TIME_INST_NONE) continue;
        fx_run_t *last = (cat == FXCAT_DELAY) ? &g_last_dly[inst] : &g_last_rev[inst];
        if (fb->enabled) fx_run_set(last, fb);
        if (fb->enabled && cat == FXCAT_DELAY) fx_delay_set_ext_p(inst, r->ext_p[blk]);
        run_time(cat == FXCAT_DELAY ? SPILL_DELAY(inst) : SPILL_REVERB(inst), l, r_ch, last, fb->enabled, trails_en, 1.0f, 1.0f);
    }
    for (int i = 0; i < DSP_BLOCK_SIZE; i++) {
        const float g = behind * (env ? env[i] : 1.0f);
        l[i] *= g;
        r_ch[i] *= g;
    }
    spillover_finish_tails(&g_tails, trails_en, l, r_ch, g_last_dly, g_last_rev, no_clock);
}

static void run_block(const rig_t *r, uint8_t trails_en, float l[DSP_BLOCK_SIZE], float r_ch[DSP_BLOCK_SIZE]) {
    run_chain(r, trails_en, l, r_ch, 1.0f, NULL, 1.0f, 1.0f);
}

static void switch_preset(const rig_t *next, uint8_t trails_en) {
    if (trails_en) {
        spillover_update_prefs(next->fx, next->ext_p, trails_en, g_last_dly, g_last_rev,
                               &g_dly_pref, &g_rev_pref);
        spillover_assign_time_fx(next->fx, &next->mtap, trails_en, g_last_dly,
                                 g_dly_pref, g_rev_pref, g_inst_map);
        fx_reset_pre_time_keep(0u, 0u);
    } else {
        for (int k = 0; k < FX_TIME_INSTANCES; k++) {
            memset(g_dly_sdram_l[k], 0, DELAY_SDRAM_SAMPLES * sizeof(fxs_t));
            memset(g_dly_sdram_r[k], 0, DELAY_SDRAM_SAMPLES * sizeof(fxs_t));
            memset(g_rev[k].t, 0, sizeof(rev_tank_t));
            rev_tank_t *t = g_rev[k].t;
            memset(&g_rev[k], 0, sizeof(g_rev[k]));
            g_rev[k].t = t;
        }
        dly_layout_reset();
        g_dly_pref = 0u;
        g_rev_pref = 0u;
        fx_reset_pre_time_state();
        spillover_assign_time_fx(next->fx, &next->mtap, trails_en, g_last_dly,
                                 g_dly_pref, g_rev_pref, g_inst_map);
    }
}

static void feed_burst(const rig_t *r, uint8_t trails_en, int blocks) {
    const int bpm = 48 / DSP_BLOCK_SIZE;
    for (int blk = 0; blk < blocks * bpm; blk++) {
        float l[DSP_BLOCK_SIZE], r_ch[DSP_BLOCK_SIZE];
        for (int i = 0; i < DSP_BLOCK_SIZE; i++) {
            float x = (blk < 25 * bpm) ? 0.35f * sinf(0.08f * (float)(blk * DSP_BLOCK_SIZE + i)) : 0.0f;
            l[i] = r_ch[i] = x;
        }
        run_block(r, trails_en, l, r_ch);
    }
}

static double run_silence_energy(const rig_t *r, uint8_t trails_en, int blocks, float *peak_out) {
    const int bpm = 48 / DSP_BLOCK_SIZE;
    double e = 0.0;
    float pk = 0.0f;
    for (int blk = 0; blk < blocks * bpm; blk++) {
        float l[DSP_BLOCK_SIZE], r_ch[DSP_BLOCK_SIZE];
        memset(l, 0, sizeof(l));
        memset(r_ch, 0, sizeof(r_ch));
        run_block(r, trails_en, l, r_ch);
        for (int i = 0; i < DSP_BLOCK_SIZE; i++) {
            float a = fabsf(l[i]);
            if (a > pk) pk = a;
            e += (double)l[i] * (double)l[i] + (double)r_ch[i] * (double)r_ch[i];
        }
    }
    if (peak_out) *peak_out = pk;
    return e;
}

static void test_a_delay_reverb_to_dry_preset(void) {
    printf("(a) Delay+Reverb preset -> preset with NO Delay/Reverb (trails ON)\n");
    setup_fx_mem();
    rig_t a, b;
    init_base_rig(&a);
    a.fx[FX_DELAY]  = (fx_block_t){ 1u, (uint8_t)((FXCAT_DELAY  << 3) | 2u), { 12u, 60u, 90u, 90u } };
    a.fx[FX_REVERB] = (fx_block_t){ 1u, (uint8_t)((FXCAT_REVERB << 3) | 0u), { 80u, 40u, 90u, 96u } };
    init_base_rig(&b); /* zero Delays and zero Reverbs */

    feed_burst(&a, 1u, 30);
    CHECK(fx_delay_has_tail(0) && fx_reverb_has_tail(0), "preset A built active Delay+Reverb tails");

    switch_preset(&b, 1u);
    CHECK(fx_delay_has_tail(0) && fx_reverb_has_tail(0), "switch to dry preset kept both tails");
    CHECK(g_dly[0].len >= DLY_MARGIN, "orphaned delay 0 buffer length kept (%u)", g_dly[0].len);

    float pk = 0.0f;
    double e = run_silence_energy(&b, 1u, 300, &pk);
    printf("  orphaned Delay+Reverb tail peak=%.4f energy=%.4f\n", pk, e);
    CHECK(pk > 0.01f && e > 0.01, "orphaned Delay+Reverb tails rang out cleanly");
}

static void test_b_delay_slot_x_to_slot_y(void) {
    printf("(b) Delay in slot X -> Delay in slot Y (trails ON)\n");
    setup_fx_mem();
    rig_t a, b_off, b_on;
    init_base_rig(&a);
    a.fx[FX_DELAY] = (fx_block_t){ 1u, (uint8_t)((FXCAT_DELAY << 3) | 2u), { 14u, 65u, 95u, 90u } };

    init_base_rig(&b_off);
    b_off.fx[FX_MOD] = (fx_block_t){ 0u, (uint8_t)((FXCAT_DELAY << 3) | 2u), { 40u, 20u, 40u, 64u } };

    feed_burst(&a, 1u, 30);
    CHECK(fx_delay_has_tail(0), "slot X built tail");
    switch_preset(&b_off, 1u);
    CHECK(fx_delay_has_tail(0), "slot X -> disabled slot Y kept tail");
    float pk = 0.0f;
    double e = run_silence_energy(&b_off, 1u, 250, &pk);
    printf("  slot X -> disabled slot Y tail peak=%.4f energy=%.4f\n", pk, e);
    CHECK(pk > 0.01f && e > 0.01, "outgoing slot X delay parameters rang out through inst 0");

    /* Also verify slot X -> enabled slot Y preserves ringing buffer without wiping */
    setup_fx_mem();
    init_base_rig(&b_on);
    b_on.fx[FX_MOD] = (fx_block_t){ 1u, (uint8_t)((FXCAT_DELAY << 3) | 2u), { 14u, 65u, 95u, 90u } };
    feed_burst(&a, 1u, 30);
    switch_preset(&b_on, 1u);
    CHECK(fx_delay_has_tail(0), "slot X -> enabled slot Y kept tail");
    e = run_silence_energy(&b_on, 1u, 250, &pk);
    printf("  slot X -> enabled slot Y tail peak=%.4f energy=%.4f\n", pk, e);
    CHECK(pk > 0.01f && e > 0.01, "slot X echoes continued into enabled slot Y");
}

static void test_c_two_delays_to_one_delay(void) {
    printf("(c) 2 Delays -> 1 Delay (orphaned 2nd delay tail rings out)\n");
    setup_fx_mem();
    rig_t a, b;
    init_base_rig(&a);
    /* In SLOT_BLOCKS order: FX_COMP is inst 0, FX_DELAY is inst 1. */
    a.fx[FX_COMP]  = (fx_block_t){ 1u, (uint8_t)((FXCAT_DELAY << 3) | 2u), { 8u,  10u, 20u, 90u } };
    a.fx[FX_DELAY] = (fx_block_t){ 1u, (uint8_t)((FXCAT_DELAY << 3) | 2u), { 20u, 70u, 110u, 100u } };
    init_base_rig(&b);
    b.fx[FX_DELAY] = (fx_block_t){ 1u, (uint8_t)((FXCAT_DELAY << 3) | 2u), { 8u,  0u,  0u,  90u } }; /* inst 0, mix=0 */

    feed_burst(&a, 1u, 40);
    CHECK(fx_delay_has_tail(0) && fx_delay_has_tail(1), "both delay instances have active tails");

    switch_preset(&b, 1u);
    CHECK(fx_delay_has_tail(1), "orphaned delay inst 1 tail survived switch");
    CHECK(g_dly[1].len >= DLY_MARGIN, "orphaned delay inst 1 buffer kept (%u)", g_dly[1].len);

    float pk = 0.0f;
    double e = run_silence_energy(&b, 1u, 300, &pk);
    printf("  orphaned 2nd delay tail (mix=0 on 1st delay) peak=%.4f energy=%.4f\n", pk, e);
    CHECK(pk > 0.01f && e > 0.01, "orphaned 2nd delay tail rang out cleanly");
}

static void test_d_trails_off_clears_tails(void) {
    printf("(d) Trails OFF clears tails completely\n");
    setup_fx_mem();
    rig_t a, b;
    init_base_rig(&a);
    a.fx[FX_DELAY]  = (fx_block_t){ 1u, (uint8_t)((FXCAT_DELAY  << 3) | 2u), { 14u, 70u, 100u, 90u } };
    a.fx[FX_REVERB] = (fx_block_t){ 1u, (uint8_t)((FXCAT_REVERB << 3) | 0u), { 80u, 40u, 90u,  96u } };
    init_base_rig(&b);

    feed_burst(&a, 1u, 30);
    CHECK(fx_delay_has_tail(0) && fx_reverb_has_tail(0), "tails active before switch");

    switch_preset(&b, 0u);
    CHECK(!fx_delay_has_tail(0) && !fx_reverb_has_tail(0), "trails OFF cleared delay and reverb tails");
    CHECK(g_dly[0].len == 0u, "trails OFF freed delay buffer");

    float pk = 0.0f;
    double e = run_silence_energy(&b, 0u, 100, &pk);
    CHECK(pk == 0.0f && e == 0.0, "silent output after Trails OFF switch (pk=%.6f)", pk);
}

static void test_e_reverb_model_handoff(void) {
    printf("(e) Studio Plate Reverb -> Hall Reverb hands off to inst 1 (trails ON)\n");
    setup_fx_mem();
    rig_t a, b;
    init_base_rig(&a);
    a.fx[FX_REVERB] = (fx_block_t){ 1u, (uint8_t)((FXCAT_REVERB << 3) | 1u), { 100u, 40u, 100u, 96u } }; /* Plate */
    init_base_rig(&b);
    b.fx[FX_REVERB] = (fx_block_t){ 1u, (uint8_t)((FXCAT_REVERB << 3) | 0u), { 60u,  50u, 0u,   96u } }; /* Hall, mix=0 */

    feed_burst(&a, 1u, 30);
    CHECK(fx_reverb_has_tail(0) && !fx_reverb_has_tail(1), "Plate built tail on inst 0 only");

    switch_preset(&b, 1u);
    CHECK(g_rev_pref == 1u && g_inst_map[FX_REVERB] == 1u,
          "Hall handed off to inst 1 (pref=%u, inst=%u)", g_rev_pref, g_inst_map[FX_REVERB]);
    CHECK(fx_reverb_has_tail(0), "Plate tail on inst 0 preserved");

    float pk = 0.0f;
    double e = run_silence_energy(&b, 1u, 300, &pk);
    printf("  orphaned Plate tail while Hall mix=0 on inst 1: peak=%.4f energy=%.4f\n", pk, e);
    CHECK(pk > 0.01f && e > 0.01, "Plate tail drained cleanly via spillover_finish_tails");
}

static void test_f_delay_model_handoff(void) {
    printf("(f) Delay -> different model hands off to inst 1 (trails ON)\n");
    setup_fx_mem();
    rig_t a, b;
    init_base_rig(&a);
    a.fx[FX_DELAY] = (fx_block_t){ 1u, (uint8_t)((FXCAT_DELAY << 3) | 2u), { 14u, 70u, 100u, 90u } }; /* Analog */
    init_base_rig(&b);
    b.fx[FX_DELAY] = (fx_block_t){ 1u, (uint8_t)((FXCAT_DELAY << 3) | 0u), { 10u, 20u, 0u,   90u } }; /* Digital, mix=0 */

    feed_burst(&a, 1u, 30);
    CHECK(fx_delay_has_tail(0) && !fx_delay_has_tail(1), "Delay A built tail on inst 0 only");

    switch_preset(&b, 1u);
    CHECK(g_dly_pref == 1u && g_inst_map[FX_DELAY] == 1u,
          "Delay B handed off to inst 1 (pref=%u, inst=%u)", g_dly_pref, g_inst_map[FX_DELAY]);
    CHECK(fx_delay_has_tail(0) && g_dly[0].len >= DLY_MARGIN,
          "Delay A buffer & tail on inst 0 preserved (%u)", g_dly[0].len);

    float pk = 0.0f;
    double e = run_silence_energy(&b, 1u, 300, &pk);
    printf("  orphaned Delay A tail while Delay B mix=0 on inst 1: peak=%.4f energy=%.4f\n", pk, e);
    CHECK(pk > 0.01f && e > 0.01, "Delay A tail drained cleanly via spillover_finish_tails");
}

static void test_g_dual_instances_assign_0_and_1(void) {
    printf("(g) 2 Reverbs / 2 Delays get both instances, the first one the preferred one\n");
    setup_fx_mem();
    rig_t r;
    init_base_rig(&r);
    g_dly_pref = 0u;
    g_rev_pref = 1u;
    r.fx[FX_COMP]   = (fx_block_t){ 1u, (uint8_t)((FXCAT_DELAY  << 3) | 1u), { 10u, 50u, 50u, 64u } };
    r.fx[FX_DELAY]  = (fx_block_t){ 1u, (uint8_t)((FXCAT_DELAY  << 3) | 2u), { 20u, 50u, 50u, 64u } };
    r.fx[FX_MOD]    = (fx_block_t){ 1u, (uint8_t)((FXCAT_REVERB << 3) | 0u), { 60u, 40u, 50u, 64u } };
    r.fx[FX_REVERB] = (fx_block_t){ 1u, (uint8_t)((FXCAT_REVERB << 3) | 1u), { 80u, 40u, 50u, 64u } };
    spillover_assign_time_fx(r.fx, &r.mtap, 1u, g_last_dly, g_dly_pref, g_rev_pref, g_inst_map);
    CHECK(g_inst_map[FX_COMP] == 0u && g_inst_map[FX_DELAY] == 1u, "2 Delays assigned 0 and 1");
    CHECK(g_inst_map[FX_MOD] == 1u && g_inst_map[FX_REVERB] == 0u, "2 Reverbs assigned 1 and 0");

    /* A preset with one Delay, then one where that Delay is the second of two */
    setup_fx_mem();
    rig_t a;
    init_base_rig(&a);
    a.fx[FX_DELAY] = r.fx[FX_DELAY];
    feed_burst(&a, 1u, 30);
    switch_preset(&r, 1u);
    CHECK(g_inst_map[FX_DELAY] == 0u && g_inst_map[FX_COMP] == 1u, "the one that rings plays on");
    CHECK(spillover_in_the_way(r.fx, r.ext_p, g_dly_pref, g_rev_pref, g_last_dly, g_last_rev) == 0u, "nothing in the way");
}

static void test_h_rapid_abc_handoff(void) {
    printf("(h) Rapid A -> B -> C handoff keeps B on inst 1 and puts C on inst 0\n");
    setup_fx_mem();
    rig_t a, b, c;
    init_base_rig(&a);
    a.fx[FX_DELAY]  = (fx_block_t){ 1u, (uint8_t)((FXCAT_DELAY  << 3) | 2u), { 14u, 70u, 100u, 90u } }; /* Analog */
    a.fx[FX_REVERB] = (fx_block_t){ 1u, (uint8_t)((FXCAT_REVERB << 3) | 1u), { 100u, 40u, 100u, 96u } }; /* Plate */
    init_base_rig(&b);
    b.fx[FX_DELAY]  = (fx_block_t){ 1u, (uint8_t)((FXCAT_DELAY  << 3) | 0u), { 10u, 70u, 100u, 90u } }; /* Digital */
    b.fx[FX_REVERB] = (fx_block_t){ 1u, (uint8_t)((FXCAT_REVERB << 3) | 0u), { 90u, 40u, 100u, 96u } }; /* Hall */
    init_base_rig(&c);
    c.fx[FX_DELAY]  = (fx_block_t){ 1u, (uint8_t)((FXCAT_DELAY  << 3) | 1u), { 12u, 20u, 0u,   90u } }; /* Tape, mix=0 */
    c.fx[FX_REVERB] = (fx_block_t){ 1u, (uint8_t)((FXCAT_REVERB << 3) | 2u), { 60u, 50u, 0u,   96u } }; /* Room, mix=0 */

    feed_burst(&a, 1u, 30);
    CHECK(fx_delay_has_tail(0) && fx_reverb_has_tail(0), "Preset A built tails on inst 0");

    switch_preset(&b, 1u);
    CHECK(g_dly_pref == 1u && g_inst_map[FX_DELAY] == 1u, "Preset B delay assigned inst 1");
    CHECK(g_rev_pref == 1u && g_inst_map[FX_REVERB] == 1u, "Preset B reverb assigned inst 1");
    feed_burst(&b, 1u, 30);
    CHECK(fx_delay_has_tail(0) && fx_delay_has_tail(1), "both delay insts have tails before C");
    CHECK(fx_reverb_has_tail(0) && fx_reverb_has_tail(1), "both reverb insts have tails before C");

    switch_preset(&c, 1u);
    CHECK(g_dly_pref == 0u && g_inst_map[FX_DELAY] == 0u,
          "Preset C delay evicted older A on inst 0 (pref=%u, inst=%u)", g_dly_pref, g_inst_map[FX_DELAY]);
    CHECK(g_rev_pref == 0u && g_inst_map[FX_REVERB] == 0u,
          "Preset C reverb evicted older A on inst 0 (pref=%u, inst=%u)", g_rev_pref, g_inst_map[FX_REVERB]);
    CHECK(fx_delay_has_tail(1) && fx_reverb_has_tail(1), "Preset B tails stayed on inst 1");

    float pk = 0.0f;
    double e = run_silence_energy(&c, 1u, 300, &pk);
    printf("  Preset B tails on inst 1 while C mix=0 on inst 0: peak=%.4f energy=%.4f\n", pk, e);
    CHECK(pk > 0.01f && e > 0.01, "Preset B tails drained cleanly on inst 1");
}

static void test_i_bypassed_delay_before_closed_gate(void) {
    printf("(i) Bypassed Delay before active closed Noise Gate keeps tail post-gate (#100)\n");
    setup_fx_mem();
    rig_t a, b;
    init_base_rig(&a);
    a.fx[FX_DELAY] = (fx_block_t){ 1u, (uint8_t)((FXCAT_DELAY << 3) | 2u), { 14u, 70u, 100u, 90u } };
    init_base_rig(&b);
    b.fx[FX_DELAY] = (fx_block_t){ 0u, (uint8_t)((FXCAT_DELAY << 3) | 2u), { 40u, 20u, 40u, 64u } };
    feed_burst(&a, 1u, 30);
    CHECK(fx_delay_has_tail(0), "preset A built active Delay tail");

    switch_preset(&b, 1u);
    CHECK(fx_delay_has_tail(0), "switch to bypassed Delay before gate kept tail");

    float pk = 0.0f;
    double e = 0.0;
    const int bpm = 48 / DSP_BLOCK_SIZE;
    for (int blk = 0; blk < 250 * bpm; blk++) {
        float l[DSP_BLOCK_SIZE], r_ch[DSP_BLOCK_SIZE];
        memset(l, 0, sizeof(l));
        memset(r_ch, 0, sizeof(r_ch));
        run_chain(&b, 1u, l, r_ch, 0.0f, NULL, 1.0f, 1.0f); /* a closed Noise Gate kills everything before it */
        for (int i = 0; i < DSP_BLOCK_SIZE; i++) {
            float av = fabsf(l[i]);
            if (av > pk) pk = av;
            e += (double)l[i] * (double)l[i] + (double)r_ch[i] * (double)r_ch[i];
        }
    }
    printf("  post-gate bypassed Delay tail peak=%.4f energy=%.4f\n", pk, e);
    CHECK(pk > 0.01f && e > 0.01, "delay tail survived untouched after closed Noise Gate");
}

/* The biggest step between two samples, against what a sine like the one that plays makes */
static float g_was;
static float block_jump(const float *l) {
    float j = 0.0f;
    for (int i = 0; i < DSP_BLOCK_SIZE; i++) {
        j = fmaxf(j, fabsf(l[i] - g_was));
        g_was = l[i];
    }
    return j;
}

static void tone(float *l, float *r, int blk, float level) {
    for (int i = 0; i < DSP_BLOCK_SIZE; i++) {
        l[i] = r[i] = level * sinf(0.02f * (float)(blk * DSP_BLOCK_SIZE + i));
    }
}

static void test_j_tail_moves_behind_the_chain(void) {
    printf("(j) a tail whose block sits ahead of an amp or in a split lane goes behind the chain without a step\n");
    for (int how = 0; how < 3; how++) { /* 0: a preset switch, 1: the block off and on, 2: a switch back to the same Delay */
        setup_fx_mem();
        rig_t a, b;
        init_base_rig(&a);
        a.fx[FX_DELAY] = (fx_block_t){ 1u, (uint8_t)((FXCAT_DELAY << 3) | 2u), { 14u, 70u, 100u, 90u } };
        init_base_rig(&b);
        if (how == 2) b.fx[FX_DELAY] = a.fx[FX_DELAY];
        const float lane_a = 2.0f, lane_b = 0.4f; /* what each chain does with it after the Delay */
        float l[DSP_BLOCK_SIZE], r[DSP_BLOCK_SIZE], steady = 0.0f, worst = 0.0f, pk = 0.0f;
        int blk = 0;
        g_was = 0.0f;
        for (; blk < 24000 / DSP_BLOCK_SIZE; blk++) {
            tone(l, r, blk, 0.2f);
            run_chain(&a, 1u, l, r, lane_a, NULL, 1.0f, 1.0f);
            const float j = block_jump(l);
            if (blk > 100) steady = fmaxf(steady, j);
        }
        if (how == 1) {
            for (int part = 0; part < 2; part++) {
                a.fx[FX_DELAY].enabled = (uint8_t)part;
                for (int k = 0; k < 4800 / DSP_BLOCK_SIZE; k++, blk++) {
                    tone(l, r, blk, 0.2f);
                    run_chain(&a, 1u, l, r, lane_a, NULL, 1.0f, 1.0f);
                    worst = fmaxf(worst, block_jump(l));
                }
            }
        } else {
            float t = 1.0f, env[DSP_BLOCK_SIZE];
            while (t > 0.0f) { /* the fade, at the input too */
                const float t0 = t;
                (void)sw_fade_block(&t, SW_FADE_DOWN, env, DSP_BLOCK_SIZE);
                tone(l, r, blk++, 0.2f);
                for (int i = 0; i < DSP_BLOCK_SIZE; i++) { l[i] *= env[i]; r[i] *= env[i]; }
                run_chain(&a, 1u, l, r, lane_a, env, t0, t);
                worst = fmaxf(worst, block_jump(l));
            }
            for (int k = 0; k < 8; k++) { /* the commit: only the tails */
                memset(l, 0, sizeof(l));
                memset(r, 0, sizeof(r));
                spill_begin(&g_tails, 0.0f, 0.0f);
                spillover_finish_tails(&g_tails, 1u, l, r, g_last_dly, g_last_rev, no_clock);
                worst = fmaxf(worst, block_jump(l));
            }
            switch_preset(&b, 1u);
            for (int k = 0; k < 9600 / DSP_BLOCK_SIZE; k++) {
                const float t0 = t;
                (void)sw_fade_block(&t, SW_FADE_UP, env, DSP_BLOCK_SIZE);
                memset(l, 0, sizeof(l));
                memset(r, 0, sizeof(r));
                run_chain(&b, 1u, l, r, lane_b, env, t0, t);
                worst = fmaxf(worst, block_jump(l));
                for (int i = 0; i < DSP_BLOCK_SIZE; i++) pk = fmaxf(pk, fabsf(l[i]));
            }
            CHECK(pk > 0.01f, "it rings on");
        }
        printf("  %d: biggest step %.5f, playing %.5f\n", how, worst, steady);
        CHECK(worst < 1.6f * steady, "no step");
    }
}

static void test_k_sent_out(void) {
    printf("(k) a tail that has to go fades out without a step, and gives its instance back\n");
    for (int rev = 0; rev < 2; rev++) {
        setup_fx_mem();
        rig_t a, b;
        init_base_rig(&a);
        if (rev) a.fx[FX_REVERB] = (fx_block_t){ 1u, (uint8_t)((FXCAT_REVERB << 3) | 0u), { 90u, 40u, 100u, 96u } };
        else     a.fx[FX_DELAY]  = (fx_block_t){ 1u, (uint8_t)((FXCAT_DELAY << 3) | 2u), { 14u, 70u, 100u, 90u } };
        init_base_rig(&b);
        const int t = rev ? SPILL_REVERB(0) : SPILL_DELAY(0);
        float l[DSP_BLOCK_SIZE], r[DSP_BLOCK_SIZE], steady = 0.0f, worst = 0.0f;
        for (int blk = 0; blk < 24000 / DSP_BLOCK_SIZE; blk++) {
            tone(l, r, blk, 0.2f);
            run_block(&a, 1u, l, r);
        }
        switch_preset(&b, 1u);
        for (int k = 0; k < 20; k++) {
            memset(l, 0, sizeof(l));
            memset(r, 0, sizeof(r));
            run_block(&b, 1u, l, r);
            const float j = block_jump(l);
            if (k) steady = fmaxf(steady, j);
        }
        CHECK(spill_behind(&g_tails) == 0u || spill_behind(&g_tails) == (1u << t), "behind the chain");
        spill_send_out(&g_tails, (uint8_t)(1u << t), SPILL_OUT_MAX);
        for (int k = 0; k < SPILL_OUT_MAX; k++) {
            if (k == SPILL_OUT_MAX / 2) spill_send_out(&g_tails, (uint8_t)(1u << t), SPILL_OUT_MIN); /* in a hurry now */
            memset(l, 0, sizeof(l));
            memset(r, 0, sizeof(r));
            run_block(&b, 1u, l, r);
            worst = fmaxf(worst, block_jump(l));
        }
        printf("  %s: biggest step %.5f, ringing %.5f\n", rev ? "reverb" : "delay", worst, steady);
        CHECK(worst < 2.0f * steady + 0.002f, "no step");
        CHECK(!spill_has_tail(t), "it is gone");
        CHECK(rev || g_dly[0].len == 0u, "and so is its part of the delay memory");
        run_block(&b, 1u, l, r);
        CHECK(!spill_has_tail(t) && g_tails.left[t] == 0u, "and it stays away");
    }
}

static void test_l_in_the_way(void) {
    printf("(l) tails that ring where a preset needs its own Delay or Reverb\n");
    setup_fx_mem();
    rig_t a, b;
    init_base_rig(&a);
    a.fx[FX_COMP]   = (fx_block_t){ 1u, (uint8_t)((FXCAT_DELAY  << 3) | 1u), { 10u, 50u, 50u, 64u } };
    a.fx[FX_DELAY]  = (fx_block_t){ 1u, (uint8_t)((FXCAT_DELAY  << 3) | 2u), { 20u, 50u, 50u, 64u } };
    a.fx[FX_REVERB] = (fx_block_t){ 1u, (uint8_t)((FXCAT_REVERB << 3) | 1u), { 80u, 40u, 50u, 64u } };
    feed_burst(&a, 1u, 30);
    b = a;
    CHECK(spillover_in_the_way(b.fx, b.ext_p, g_dly_pref, g_rev_pref, g_last_dly, g_last_rev) == 0u, "the same ones play on");
    b.fx[FX_DELAY].p[1] = 90u;
    CHECK(spillover_in_the_way(b.fx, b.ext_p, g_dly_pref, g_rev_pref, g_last_dly, g_last_rev) == 0u, "other feedback");
    b.fx[FX_DELAY].p[0] = 21u;
    CHECK(spillover_in_the_way(b.fx, b.ext_p, g_dly_pref, g_rev_pref, g_last_dly, g_last_rev) == (1u << SPILL_DELAY(1)), "another time");
    b.fx[FX_DELAY].p[0] = 20u;
    b.ext_p[FX_DELAY][3] = TWIN_1_2;
    CHECK(spillover_in_the_way(b.fx, b.ext_p, g_dly_pref, g_rev_pref, g_last_dly, g_last_rev) == 0u, "a Spacing it doesn't have");
    a.fx[FX_DELAY].model = b.fx[FX_DELAY].model = FX_MODEL_TWIN_ECHO;
    feed_burst(&a, 1u, 30);
    CHECK(spillover_in_the_way(a.fx, a.ext_p, g_dly_pref, g_rev_pref, g_last_dly, g_last_rev) == 0u, "the same Twin Echo");
    CHECK(spillover_in_the_way(b.fx, b.ext_p, g_dly_pref, g_rev_pref, g_last_dly, g_last_rev) == (1u << SPILL_DELAY(1)), "another Spacing");
    b.fx[FX_DELAY].enabled = 0u;
    b.fx[FX_REVERB].model = (uint8_t)((FXCAT_REVERB << 3) | 0u);
    CHECK(spillover_in_the_way(b.fx, b.ext_p, g_dly_pref, g_rev_pref, g_last_dly, g_last_rev) == (1u << SPILL_REVERB(0)), "another reverb");
}

static void test_n_ends_with_its_block(void) {
    printf("(n) a tail in the way that only sounds in the chain ends with it, one behind it gets its fade\n");
    for (int behind = 0; behind < 2; behind++) {
        setup_fx_mem();
        rig_t a, b;
        init_base_rig(&a);
        a.fx[FX_DELAY] = (fx_block_t){ 1u, (uint8_t)((FXCAT_DELAY << 3) | 2u), { 14u, 70u, 100u, 90u } };
        init_base_rig(&b);
        float l[DSP_BLOCK_SIZE], r[DSP_BLOCK_SIZE], env[DSP_BLOCK_SIZE], steady = 0.0f, worst = 0.0f, t = 1.0f;
        int blk = 0, n = 0;
        g_was = 0.0f;
        for (; blk < 24000 / DSP_BLOCK_SIZE; blk++) {
            tone(l, r, blk, 0.2f);
            run_block(&a, 1u, l, r);
            const float j = block_jump(l);
            if (blk > 100) steady = fmaxf(steady, j);
        }
        const rig_t *now = &a;
        if (behind) { /* its block is off: it rings behind the chain */
            a.fx[FX_DELAY].enabled = 0u;
            for (int k = 0; k < 1200 / DSP_BLOCK_SIZE; k++, blk++) {
                tone(l, r, blk, 0.2f);
                run_block(&a, 1u, l, r);
                (void)block_jump(l);
            }
        }
        spill_make_room(&g_tails, (uint8_t)(1u << SPILL_DELAY(0)), SPILL_OUT_MAX);
        CHECK(g_tails.ends == (behind ? 0u : 1u), "ends");
        while (t > 0.0f) {
            const float t0 = t;
            (void)sw_fade_block(&t, SW_FADE_DOWN, env, DSP_BLOCK_SIZE);
            tone(l, r, blk++, 0.2f);
            run_chain(now, 1u, l, r, 1.0f, env, t0, t);
            worst = fmaxf(worst, block_jump(l));
        }
        for (; n < 100 && spill_has_tail(SPILL_DELAY(0)); n++) {
            memset(l, 0, sizeof(l));
            memset(r, 0, sizeof(r));
            spill_begin(&g_tails, 0.0f, 0.0f);
            spillover_finish_tails(&g_tails, 1u, l, r, g_last_dly, g_last_rev, no_clock);
            worst = fmaxf(worst, block_jump(l));
        }
        printf("  %s: biggest step %.5f, playing %.5f, %d blocks after the fade\n", behind ? "behind" : "in the chain", worst, steady, n);
        CHECK(worst < 1.6f * steady, "no step");
        CHECK(n <= 1, "gone at the end of the fade");
    }
}

static void test_m_too_much(void) {
    printf("(m) no time for every tail: the costliest go, as few as it takes\n");
    const uint32_t cost[SPILL_TAILS] = { 10u, 0u, 30u, 20u };
    CHECK(spill_too_much(100u, 100u, cost) == 0u, "it fits");
    CHECK(spill_too_much(130u, 100u, cost) == (1u << 2), "one");
    CHECK(spill_too_much(131u, 100u, cost) == ((1u << 2) | (1u << 3)), "two");
    CHECK(spill_too_much(999u, 100u, cost) == ((1u << 0) | (1u << 2) | (1u << 3)), "all that play");
    CHECK(spill_out_blocks(110u, 100u, 300u) == 20 || SPILL_OUT_MAX < 20, "what the reserve allows");
    CHECK(spill_out_blocks(200u, 100u, 300u) == SPILL_OUT_MIN, "at least a few blocks");
    CHECK(spill_out_blocks(101u, 100u, 300000u) == SPILL_OUT_MAX, "never longer than needed");
}

/* Simulates Split A/B (Y) with separate outputs: Path A -> (al, ar), Path B -> (bl, br).
 * Time FX in Path B pass (bl, br) into spill_play / spill_set_gain just like dsp.c (#195). */
static void run_split_b_chain(const rig_t *r, uint8_t trails_en,
                              float in_l[DSP_BLOCK_SIZE], float in_r[DSP_BLOCK_SIZE],
                              float al, float ar, float bl, float br,
                              const float *env, float t0, float t1) {
    float pb_l[DSP_BLOCK_SIZE], pb_r[DSP_BLOCK_SIZE];
    memcpy(pb_l, in_l, sizeof(pb_l));
    memcpy(pb_r, in_r, sizeof(pb_r));
    spillover_assign_time_fx(r->fx, &r->mtap, trails_en, g_last_dly,
                             g_dly_pref, g_rev_pref, g_inst_map);
    spill_begin(&g_tails, t0, t1);
    for (int step = 0; step < FX_NUM_BLOCKS; step++) {
        uint8_t blk = r->order[step];
        if (blk >= FX_NUM_BLOCKS) continue;
        const fx_block_t *fb = &r->fx[blk];
        uint8_t cat = fx_effective_cat(blk, fb->model);
        uint8_t inst = g_inst_map[blk];
        if ((cat != FXCAT_DELAY && cat != FXCAT_REVERB) || inst == TIME_INST_NONE) continue;
        fx_run_t *last = (cat == FXCAT_DELAY) ? &g_last_dly[inst] : &g_last_rev[inst];
        if (fb->enabled) fx_run_set(last, fb);
        if (fb->enabled && cat == FXCAT_DELAY) fx_delay_set_ext_p(inst, r->ext_p[blk]);
        run_time(cat == FXCAT_DELAY ? SPILL_DELAY(inst) : SPILL_REVERB(inst),
                 pb_l, pb_r, last, fb->enabled, trails_en, bl, br);
    }
    for (int i = 0; i < DSP_BLOCK_SIZE; i++) {
        const float fe = env ? env[i] : 1.0f;
        const float la = in_l[i] * al + pb_l[i] * bl;
        const float ra = in_r[i] * ar + pb_r[i] * br;
        in_l[i] = la * fe;
        in_r[i] = ra * fe;
    }
    spillover_finish_tails(&g_tails, trails_en, in_l, in_r, g_last_dly, g_last_rev, no_clock);
}

static void test_o_split_ab_path_level_pop(void) {
    printf("(o) Split A/B separate outputs: toggling/scene-switching Delay or Reverb at 10%% Path Level has zero pop and zero cross-bleed (#195)\n");
    const float br_levels[3] = { 0.104f, 0.0f, -0.104f }; /* 10%, 0% muted, 10% phase-inverted */
    for (int rev = 0; rev < 2; rev++) {
        for (int lv = 0; lv < 3; lv++) {
            const float br = br_levels[lv];
            setup_fx_mem();
            rig_t a;
            init_base_rig(&a);
            if (rev) {
                /* Mix=102 (~80%) exercises dry_cut_slew > 0 alongside Path A live audio! */
                a.fx[FX_REVERB] = (fx_block_t){ 1u, (uint8_t)((FXCAT_REVERB << 3) | 0u), { 90u, 35u, 102u, 96u } };
            } else {
                a.fx[FX_DELAY]  = (fx_block_t){ 1u, (uint8_t)((FXCAT_DELAY  << 3) | 2u), { 14u, 70u, 100u, 90u } };
            }
            const uint8_t blk_id = rev ? FX_REVERB : FX_DELAY;
            float l[DSP_BLOCK_SIZE], r[DSP_BLOCK_SIZE];
            float steady_r_step = 0.0f, steady_r_pk = 0.0f;
            float worst_r_step = 0.0f, worst_l_err = 0.0f, off_r_pk = 0.0f;
            int blk = 0;
            g_was = 0.0f;

            /* Prime Path B Delay/Reverb while Path A plays continuous tone on Left only (al=1, ar=0, bl=0, br=level) */
            for (; blk < 24000 / DSP_BLOCK_SIZE; blk++) {
                float ref_l[DSP_BLOCK_SIZE];
                tone(l, r, blk, 0.25f);
                memcpy(ref_l, l, sizeof(ref_l));
                run_split_b_chain(&a, 1u, l, r, 1.0f, 0.0f, 0.0f, br, NULL, 1.0f, 1.0f);
                const float j = block_jump(r);
                if (blk * DSP_BLOCK_SIZE >= 9600) {
                    steady_r_step = fmaxf(steady_r_step, j);
                    for (int i = 0; i < DSP_BLOCK_SIZE; i++) {
                        steady_r_pk = fmaxf(steady_r_pk, fabsf(r[i]));
                        worst_l_err = fmaxf(worst_l_err, fabsf(l[i] - ref_l[i]));
                    }
                }
            }
            CHECK(br == 0.0f ? (steady_r_pk == 0.0f) : (steady_r_pk > 0.01f && steady_r_pk < 0.12f),
                  "steady Path B level matches br=%.3f (pk=%.4f)", br, steady_r_pk);

            /* Toggle OFF (or switch to Scene 2 where Path B FX is OFF), then back ON */
            for (int part = 0; part < 2; part++) {
                a.fx[blk_id].enabled = (uint8_t)part;
                for (int k = 0; k < 4800 / DSP_BLOCK_SIZE; k++, blk++) {
                    float ref_l[DSP_BLOCK_SIZE];
                    tone(l, r, blk, 0.25f);
                    memcpy(ref_l, l, sizeof(ref_l));
                    run_split_b_chain(&a, 1u, l, r, 1.0f, 0.0f, 0.0f, br, NULL, 1.0f, 1.0f);
                    worst_r_step = fmaxf(worst_r_step, block_jump(r));
                    for (int i = 0; i < DSP_BLOCK_SIZE; i++) {
                        worst_l_err = fmaxf(worst_l_err, fabsf(l[i] - ref_l[i]));
                        if (part == 0) off_r_pk = fmaxf(off_r_pk, fabsf(r[i]));
                    }
                }
            }
            printf("  %s br=%+.3f: off_r_pk=%.4f (steady=%.4f) worst_r_step=%.5f (steady=%.5f) l_err=%.6f\n",
                   rev ? "reverb" : "delay ", br, off_r_pk, steady_r_pk, worst_r_step, steady_r_step, worst_l_err);
            CHECK(worst_l_err < 1e-5f, "zero Path B bleed or ducking on Path A Left output (err=%.6f)", worst_l_err);
            if (br == 0.0f) {
                CHECK(off_r_pk == 0.0f && worst_r_step == 0.0f, "muted Path B stays strictly silent");
            } else {
                /* With Reverb Mix=80%, turning it off restores dry from ~40% to 100% (at br level),
                 * so off_r_pk = dry*br + tail*br (~0.044); without #195 fix it jumps to ~0.30+ (+20 dB)! */
                const float max_expected_pk = steady_r_pk + 0.25f * fabsf(br);
                CHECK(off_r_pk <= max_expected_pk * 1.15f, "no +20 dB level jump on Path B Right output (pk=%.4f max=%.4f)",
                      off_r_pk, max_expected_pk * 1.15f);
                CHECK(worst_r_step <= steady_r_step * 2.0f + 0.001f, "no click/step on Path B Right output");
            }
        }
    }

    /* Also verify orphaned Path B tail across preset switch to dry Serial preset keeps exact (0.0, 0.104) */
    setup_fx_mem();
    rig_t a, dry;
    init_base_rig(&a);
    a.fx[FX_DELAY] = (fx_block_t){ 1u, (uint8_t)((FXCAT_DELAY << 3) | 2u), { 14u, 70u, 100u, 90u } };
    init_base_rig(&dry);
    float l[DSP_BLOCK_SIZE], r[DSP_BLOCK_SIZE], env[DSP_BLOCK_SIZE];
    float steady_r_pk = 0.0f, steady_r_step = 0.0f, sw_r_step = 0.0f, sw_l_pk = 0.0f, sw_r_pk = 0.0f;
    int blk = 0;
    g_was = 0.0f;
    for (; blk < 24000 / DSP_BLOCK_SIZE; blk++) {
        tone(l, r, blk, 0.25f);
        run_split_b_chain(&a, 1u, l, r, 1.0f, 0.0f, 0.0f, 0.104f, NULL, 1.0f, 1.0f);
        const float j = block_jump(r);
        if (blk * DSP_BLOCK_SIZE >= 9600) {
            steady_r_step = fmaxf(steady_r_step, j);
            for (int i = 0; i < DSP_BLOCK_SIZE; i++) steady_r_pk = fmaxf(steady_r_pk, fabsf(r[i]));
        }
    }
    float t = 1.0f;
    while (t > 0.0f) {
        const float t0 = t;
        (void)sw_fade_block(&t, SW_FADE_DOWN, env, DSP_BLOCK_SIZE);
        tone(l, r, blk++, 0.25f);
        for (int i = 0; i < DSP_BLOCK_SIZE; i++) { l[i] *= env[i]; r[i] *= env[i]; }
        run_split_b_chain(&a, 1u, l, r, 1.0f, 0.0f, 0.0f, 0.104f, env, t0, t);
        sw_r_step = fmaxf(sw_r_step, block_jump(r));
    }
    switch_preset(&dry, 1u);
    for (int k = 0; k < 4800 / DSP_BLOCK_SIZE; k++) {
        memset(l, 0, sizeof(l));
        memset(r, 0, sizeof(r));
        run_block(&dry, 1u, l, r);
        sw_r_step = fmaxf(sw_r_step, block_jump(r));
        for (int i = 0; i < DSP_BLOCK_SIZE; i++) {
            sw_l_pk = fmaxf(sw_l_pk, fabsf(l[i]));
            sw_r_pk = fmaxf(sw_r_pk, fabsf(r[i]));
        }
    }
    printf("  preset switch to dry: l_pk=%.6f r_pk=%.4f (steady=%.4f) step=%.5f\n", sw_l_pk, sw_r_pk, steady_r_pk, sw_r_step);
    CHECK(sw_l_pk < 1e-6f, "orphaned Path B tail never bleeds into Left after preset switch");
    CHECK(sw_r_pk > 0.005f && sw_r_pk <= steady_r_pk * 1.15f, "orphaned Path B tail stays at 10%% on Right");
    CHECK(sw_r_step <= steady_r_step * 2.0f + 0.001f, "smooth preset switch handoff on Right");

    /* Changing Path B level from 10% -> 50% while tail rings behind chain, then toggling Delay back ON */
    setup_fx_mem();
    init_base_rig(&a);
    a.fx[FX_DELAY] = (fx_block_t){ 1u, (uint8_t)((FXCAT_DELAY << 3) | 2u), { 14u, 70u, 100u, 90u } };
    blk = 0;
    g_was = 0.0f;
    steady_r_step = 0.0f;
    float mid_step = 0.0f;
    for (; blk < 24000 / DSP_BLOCK_SIZE; blk++) {
        tone(l, r, blk, 0.25f);
        run_split_b_chain(&a, 1u, l, r, 1.0f, 0.0f, 0.0f, 0.104f, NULL, 1.0f, 1.0f);
        if (blk * DSP_BLOCK_SIZE >= 9600) steady_r_step = fmaxf(steady_r_step, block_jump(r));
        else (void)block_jump(r);
    }
    a.fx[FX_DELAY].enabled = 0u;
    /* Keep feeding continuous tone while Delay's own input ramp (5 ms) closes cleanly, then silence */
    for (int k = 0; k < 1200 / DSP_BLOCK_SIZE; k++, blk++) {
        tone(l, r, blk, 0.25f);
        run_split_b_chain(&a, 1u, l, r, 1.0f, 0.0f, 0.0f, 0.104f, NULL, 1.0f, 1.0f);
        (void)block_jump(r);
    }
    for (int k = 0; k < 1200 / DSP_BLOCK_SIZE; k++, blk++) {
        memset(l, 0, sizeof(l));
        memset(r, 0, sizeof(r));
        run_split_b_chain(&a, 1u, l, r, 1.0f, 0.0f, 0.0f, 0.104f, NULL, 1.0f, 1.0f);
        (void)block_jump(r);
    }
    /* Now raise Path B level to 50% (0.50) and re-enable Delay while tail rings behind chain at 0.104 */
    a.fx[FX_DELAY].enabled = 1u;
    for (int k = 0; k < 2400 / DSP_BLOCK_SIZE; k++, blk++) {
        memset(l, 0, sizeof(l));
        memset(r, 0, sizeof(r));
        run_split_b_chain(&a, 1u, l, r, 1.0f, 0.0f, 0.0f, 0.50f, NULL, 1.0f, 1.0f);
        mid_step = fmaxf(mid_step, block_jump(r));
    }
    printf("  re-enable after level change 10%%->50%%: step=%.5f (steady@10%%=%.5f)\n", mid_step, steady_r_step);
    CHECK(mid_step <= steady_r_step * 6.0f + 0.002f, "re-enabling after Path Level change crossfades smoothly");

    /* Reverb Mix=127 (Kill Dry, dry_cut_slew=1.0) toggle-off must have zero step at t=5.0 ms
     * handoff boundary (sample 240) in both Serial (100%) and Split A/B Path B (10%)! */
    for (int split_mode = 0; split_mode < 2; split_mode++) {
        setup_fx_mem();
        init_base_rig(&a);
        a.fx[FX_REVERB] = (fx_block_t){ 1u, (uint8_t)((FXCAT_REVERB << 3) | 0u), { 90u, 35u, 127u, 96u } };
        const float br = split_mode ? 0.104f : 1.0f;
        const float al = split_mode ? 1.0f : 0.0f;
        float handoff_step = 0.0f, post_steady_step = 0.0f;
        blk = 0;
        g_was = 0.0f;
        for (; blk < 24000 / DSP_BLOCK_SIZE; blk++) {
            for (int i = 0; i < DSP_BLOCK_SIZE; i++) {
                float x = 0.5f * sinf(6.2831853f * 110.0f * (float)(blk * DSP_BLOCK_SIZE + i) / 48000.0f);
                l[i] = r[i] = x;
            }
            if (split_mode) run_split_b_chain(&a, 1u, l, r, al, 0.0f, 0.0f, br, NULL, 1.0f, 1.0f);
            else            run_block(&a, 1u, l, r);
            (void)block_jump(r);
        }
        a.fx[FX_REVERB].enabled = 0u;
        for (int k = 0; k < 1440 / DSP_BLOCK_SIZE; k++, blk++) {
            for (int i = 0; i < DSP_BLOCK_SIZE; i++) {
                float x = 0.5f * sinf(6.2831853f * 110.0f * (float)(blk * DSP_BLOCK_SIZE + i) / 48000.0f);
                l[i] = r[i] = x;
            }
            if (split_mode) run_split_b_chain(&a, 1u, l, r, al, 0.0f, 0.0f, br, NULL, 1.0f, 1.0f);
            else            run_block(&a, 1u, l, r);
            const float j = block_jump(r);
            /* Inspect exact sample-240 handoff boundary (240..288) vs steady dry+wet tail after (384..1440) */
            if (k * DSP_BLOCK_SIZE >= 192 && k * DSP_BLOCK_SIZE < 336) {
                handoff_step = fmaxf(handoff_step, j);
            } else if (k * DSP_BLOCK_SIZE >= 384) {
                post_steady_step = fmaxf(post_steady_step, j);
            }
        }
        printf("  reverb Mix=127 %s handoff@5ms: step=%.5f (post_steady=%.5f, dc=%.6f)\n",
               split_mode ? "split-10%" : "serial   ", handoff_step, post_steady_step, g_rev[0].dry_cut_slew);
        CHECK(g_rev[0].dry_cut_slew == 0.0f, "dry_cut_slew reached exact 0.0");
        CHECK(handoff_step <= post_steady_step * 1.35f + 0.0005f,
              "zero sample-240 dry discontinuity on Reverb Mix=127 %s (step=%.5f steady=%.5f)",
              split_mode ? "split-10%" : "serial", handoff_step, post_steady_step);
    }
}

int main(void) {
    test_a_delay_reverb_to_dry_preset();
    test_b_delay_slot_x_to_slot_y();
    test_c_two_delays_to_one_delay();
    test_d_trails_off_clears_tails();
    test_e_reverb_model_handoff();
    test_f_delay_model_handoff();
    test_g_dual_instances_assign_0_and_1();
    test_h_rapid_abc_handoff();
    test_i_bypassed_delay_before_closed_gate();
    test_j_tail_moves_behind_the_chain();
    test_k_sent_out();
    test_l_in_the_way();
    test_m_too_much();
    test_n_ends_with_its_block();
    test_o_split_ab_path_level_pop();
    printf(g_failed ? "test_spillover: FAILED\n" : "test_spillover: all passed\n");
    return g_failed;
}
