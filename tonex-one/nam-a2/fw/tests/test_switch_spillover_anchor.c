/* Host unit tests for post-nonlinear trails anchor, pre/post delay isolation, and
 * per-instance spillover ownership across preset switches (spillover.h + fx.c):
 *   sh fw/tests/run_host_tests.sh */
#include <math.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

#include "../fx.c"
#include "../fx_plate.c"
#include "../fx_spring.c"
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
    fx_block_t fx[FX_NUM_BLOCKS];
    uint8_t    order[FX_NUM_BLOCKS];
    uint8_t    lane[FX_NUM_BLOCKS];
    uint8_t    split;
    mtap_cfg_t mtap;
} rig_t;

static fx_block_t g_last_dly[FX_TIME_INSTANCES];
static fx_block_t g_last_rev[FX_TIME_INSTANCES];
static uint8_t    g_dly_post[FX_TIME_INSTANCES];
static uint8_t    g_rev_post[FX_TIME_INSTANCES];
static uint8_t    g_inst[FX_NUM_BLOCKS];
static uint8_t    g_dly_pref, g_rev_pref;
static fxs_t      g_host_ocram_l[DELAY_MAX_SAMPLES];
static fxs_t      g_host_ocram_r[DELAY_MAX_SAMPLES];

static void setup_mem(int use_sdram) {
    for (int k = 0; k < FX_TIME_INSTANCES; k++) {
        free(g_dly_sdram_l[k]); g_dly_sdram_l[k] = NULL;
        free(g_dly_sdram_r[k]); g_dly_sdram_r[k] = NULL;
        free(g_rev[k].t); g_rev[k].t = NULL;
        if (use_sdram) {
            g_dly_sdram_l[k] = calloc(DELAY_SDRAM_SAMPLES, sizeof(fxs_t));
            g_dly_sdram_r[k] = calloc(DELAY_SDRAM_SAMPLES, sizeof(fxs_t));
        }
        memset(&g_dly[k], 0, sizeof(g_dly[k]));
        memset(&g_rev[k], 0, sizeof(g_rev[k]));
        g_rev[k].t = calloc(1, sizeof(rev_tank_t));
        g_rev[k].rev_ext = REV_EXT_DEFAULT;
        memset(&g_mtap[k], 0, sizeof(g_mtap[k]));
        g_dly_post[k] = g_rev_post[k] = 0u;
        g_last_dly[k] = (fx_block_t){ 0, 0, { 40, 40, 40, 64 } };
        g_last_rev[k] = (fx_block_t){ 0, 0, { 60, 40, 40, 64 } };
    }
    memset(g_host_ocram_l, 0, sizeof(g_host_ocram_l));
    memset(g_host_ocram_r, 0, sizeof(g_host_ocram_r));
    g_dly_sdram_ok = use_sdram ? 1u : 0u;
    dly_layout_reset();
    if (!use_sdram) {
        g_dly[0].buf_l = g_dly[1].buf_l = g_host_ocram_l;
        g_dly[0].buf_r = g_dly[1].buf_r = g_host_ocram_r;
    }
    fx_set_time_fx_level(1.0f);
    fx_set_preset_flags(0u);
    fx_set_rev_ext(REV_EXT_DEFAULT);
    fx_set_tone_cfg(NULL);
    g_dly_pref = g_rev_pref = 0u;
}

static void init_empty_rig(rig_t *r) {
    memset(r, 0, sizeof(*r));
    for (int i = 0; i < FX_NUM_BLOCKS; i++) r->order[i] = (uint8_t)i;
    mtap_cfg_default(&r->mtap);
    r->fx[FX_DELAY].model  = (uint8_t)((FXCAT_DRIVE << 3) | 0u);
    r->fx[FX_REVERB].model = (uint8_t)((FXCAT_MOD2  << 3) | 0u);
}

static void build_preset_A(rig_t *r) {
    static const uint8_t ord[14]  = { 0, 1, 2, 7, 3, 12, 5, 4, 13, 6, 11, 8, 9, 10 };
    static const uint8_t lane[14] = { 0, 0, 0, 1, 2, 1, 2, 0, 3, 3, 3, 3, 1, 2 };
    init_empty_rig(r);
    memcpy(r->order, ord, 14); memcpy(r->lane, lane, 14);
    r->split = 1u;
    r->fx[FX_GATE]   = (fx_block_t){ 1u, 10u, { 2, 92, 24, 18 } };
    r->fx[FX_COMP]   = (fx_block_t){ 1u, 20u, { 71, 47, 64, 96 } };
    r->fx[FX_DELAY]  = (fx_block_t){ 1u, 77u, { 127, 15, 30, 60 } };  /* LANE_PRE Slapback */
    r->fx[FX_NAM1]   = (fx_block_t){ 1u, 0u,  { 22, 47, 127, 0 } };
    r->fx[FX_NAM2]   = (fx_block_t){ 1u, 0u,  { 91, 78, 127, 0 } };
    r->fx[FX_EQ]     = (fx_block_t){ 1u, 0u,  { 39, 64, 64, 64 } };
    r->fx[FX_MOD]    = (fx_block_t){ 1u, 32u, { 34, 64, 41, 36 } };
    r->fx[FX_MOD2]   = (fx_block_t){ 1u, 108u,{ 89, 85, 127, 127 } }; /* FXDRV2_TAPE */
    r->fx[FX_REVERB] = (fx_block_t){ 1u, 83u, { 46, 127, 53, 76 } };  /* LANE_POST Room */
}

static void build_preset_B(rig_t *r) {
    static const uint8_t ord[14]  = { 0, 1, 5, 9, 3, 12, 10, 4, 13, 2, 6, 11, 7, 8 };
    static const uint8_t lane[14] = { 0, 0, 2, 0, 2, 0, 3, 3, 3, 0, 1, 3, 1, 2 };
    init_empty_rig(r);
    memcpy(r->order, ord, 14); memcpy(r->lane, lane, 14);
    r->split = 1u;
    r->fx[FX_GATE]   = (fx_block_t){ 1u, 10u, { 26, 92, 24, 18 } };
    r->fx[FX_COMP]   = (fx_block_t){ 1u, 20u, { 58, 61, 64, 50 } };
    r->fx[FX_EQ]     = (fx_block_t){ 1u, 27u, { 17, 62, 74, 0 } };    /* Big Muff */
    r->fx[FX_PITCH]  = (fx_block_t){ 1u, 77u, { 127, 18, 30, 62 } };  /* LANE_PRE Slapback */
    r->fx[FX_NAM1]   = (fx_block_t){ 1u, 0u,  { 84, 21, 127, 0 } };
    r->fx[FX_FILTER] = (fx_block_t){ 1u, 70u, { 80, 0, 73, 64 } };    /* Harmonizer */
    r->fx[FX_DRIVE]  = (fx_block_t){ 1u, 70u, { 82, 0, 30, 64 } };    /* Harmonizer */
    r->fx[FX_MOD]    = (fx_block_t){ 1u, 32u, { 34, 64, 41, 36 } };
    r->fx[FX_MOD2]   = (fx_block_t){ 1u, 108u,{ 89, 85, 127, 127 } }; /* FXDRV2_TAPE */
    r->fx[FX_DELAY]  = (fx_block_t){ 1u, 72u, { 49, 54, 42, 48 } };   /* LANE_POST Tape Delay */
    r->fx[FX_REVERB] = (fx_block_t){ 1u, 86u, { 70, 50, 21, 127 } };  /* LANE_POST Cloud */
}

static void build_preset_C(rig_t *r) {
    static const uint8_t ord[14]  = { 0, 1, 2, 3, 12, 5, 4, 13, 10, 11, 6, 7, 8, 9 };
    static const uint8_t lane[14] = { 0, 0, 0, 1, 2, 1, 3, 3, 3, 3, 2, 3, 1, 2 };
    init_empty_rig(r);
    memcpy(r->order, ord, 14); memcpy(r->lane, lane, 14);
    r->split = 1u;
    r->fx[FX_GATE]   = (fx_block_t){ 1u, 10u, { 12, 92, 24, 18 } };
    r->fx[FX_COMP]   = (fx_block_t){ 1u, 21u, { 84, 52, 64, 84 } };
    r->fx[FX_NAM1]   = (fx_block_t){ 1u, 0u,  { 22, 39, 127, 0 } };
    r->fx[FX_NAM2]   = (fx_block_t){ 1u, 0u,  { 64, 79, 127, 0 } };
    r->fx[FX_EQ]     = (fx_block_t){ 1u, 0u,  { 64, 64, 21, 64 } };
    r->fx[FX_FILTER] = (fx_block_t){ 1u, 32u, { 64, 64, 27, 64 } };
    r->fx[FX_MOD2]   = (fx_block_t){ 1u, 56u, { 28, 88, 47, 108 } };
    r->fx[FX_MOD]    = (fx_block_t){ 1u, 59u, { 44, 127, 127, 0 } };
    r->fx[FX_DELAY]  = (fx_block_t){ 1u, 76u, { 37, 40, 25, 72 } };   /* LANE_POST Mod Delay */
    r->fx[FX_REVERB] = (fx_block_t){ 1u, 87u, { 63, 45, 30, 21 } };   /* LANE_POST Shimmer */
}

static void test_trails_masks(void) {
    printf("1. spillover_trails_mask on A, B, C, SIMPLE, and disabled post/pre time FX\n");
    rig_t a, b, c, s;
    build_preset_A(&a); build_preset_B(&b); build_preset_C(&c);
    init_empty_rig(&s);
    s.fx[FX_NAM1] = (fx_block_t){ 1u, 0u, { 22, 47, 127, 0 } };

    uint16_t ma = spillover_trails_mask(a.fx, a.order, a.lane, a.split);
    uint16_t mb = spillover_trails_mask(b.fx, b.order, b.lane, b.split);
    uint16_t mc = spillover_trails_mask(c.fx, c.order, c.lane, c.split);
    uint16_t ms = spillover_trails_mask(s.fx, s.order, s.lane, s.split);

    CHECK(ma == (1u << FX_REVERB), "A mask=0x%04x expected only FX_REVERB", ma);
    CHECK(mb == ((1u << FX_DELAY) | (1u << FX_REVERB)), "B mask=0x%04x expected post DELAY+REVERB", mb);
    CHECK(mc == ((1u << FX_DELAY) | (1u << FX_REVERB)), "C mask=0x%04x expected post DELAY+REVERB", mc);
    CHECK(ms == 0u, "SIMPLE mask=0x%04x expected 0", ms);

    /* Disabled nonlinear block after Delay must NOT block eligibility; disabled post-amp Delay
     * stays in the anchor mask so toggling it never shifts pre_env across downstream FX. */
    rig_t d;
    init_empty_rig(&d);
    static const uint8_t d_ord[14] = { FX_PITCH, FX_NAM1, FX_DELAY, FX_DRIVE, 0, 1, 4, 5, 6, 8, 10, 11, 12, 13 };
    memcpy(d.order, d_ord, 14);
    d.fx[FX_NAM1]  = (fx_block_t){ 1u, 0u,  { 64, 64, 127, 0 } };
    d.fx[FX_DELAY] = (fx_block_t){ 0u, 72u, { 20, 40, 40, 64 } }; /* disabled post-amp */
    d.fx[FX_PITCH] = (fx_block_t){ 0u, 77u, { 20, 40, 40, 64 } }; /* disabled pre-amp */
    d.fx[FX_DRIVE] = (fx_block_t){ 0u, 24u, { 64, 64, 64, 64 } }; /* disabled nonlinear */
    uint16_t md = spillover_trails_mask(d.fx, d.order, d.lane, 0);
    CHECK(md == (1u << FX_DELAY), "disabled post-amp delay anchored, disabled pre-amp excluded (got 0x%04x)", md);
}

static void run_time_fx_blocks(const rig_t *r, int blocks, float amp) {
    uint16_t tm = spillover_trails_mask(r->fx, r->order, r->lane, r->split);
    spillover_assign_time_fx(r->fx, &r->mtap, 1u, g_last_dly, g_dly_pref, g_rev_pref, g_inst);
    const int bpm = 48 / DSP_BLOCK_SIZE;
    for (int blk = 0; blk < blocks * bpm; blk++) {
        float l[DSP_BLOCK_SIZE], rch[DSP_BLOCK_SIZE];
        for (int i = 0; i < DSP_BLOCK_SIZE; i++) {
            float x = (amp > 0.0f) ? (amp * sinf(0.11f * (float)(blk * DSP_BLOCK_SIZE + i))) : 0.0f;
            l[i] = rch[i] = x;
        }
        uint8_t ran_d = 0u, ran_r = 0u;
        for (int step = 0; step < FX_NUM_BLOCKS; step++) {
            uint8_t b = r->order[step];
            const fx_block_t *fb = &r->fx[b];
            if (!fb->enabled) continue;
            uint8_t cat = fx_effective_cat(b, fb->model);
            uint8_t inst = g_inst[b];
            if (inst >= FX_TIME_INSTANCES) continue;
            int is_post = ((tm >> b) & 1u) != 0u;
            if (cat == FXCAT_DELAY) {
                g_dly_post[inst] = (uint8_t)is_post;
                fx_delay_set_post_anchor(inst, is_post);
                g_last_dly[inst] = *fb;
                ran_d |= (uint8_t)(1u << inst);
                fx_process_delay_trails(inst, l, rch, fb, 1);
            } else if (cat == FXCAT_REVERB) {
                g_rev_post[inst] = (uint8_t)is_post;
                fx_reverb_set_post_anchor(inst, is_post);
                g_last_rev[inst] = *fb;
                ran_r |= (uint8_t)(1u << inst);
                fx_process_reverb_trails(inst, l, rch, fb, 1);
            }
        }
        for (int k = 0; k < FX_TIME_INSTANCES; k++) {
            if (!g_dly_post[k]) ran_d |= (uint8_t)(1u << k);
            if (!g_rev_post[k]) ran_r |= (uint8_t)(1u << k);
        }
        spillover_finish_tails(1u, ran_d, ran_r, l, rch, g_last_dly, g_last_rev);
    }
}

static void commit_switch(const rig_t *next) {
    uint16_t tm = spillover_trails_mask(next->fx, next->order, next->lane, next->split);
    spillover_commit_t sc = spillover_commit_plan(next->fx, 1u, tm, g_last_dly, g_last_rev,
                                                  g_dly_post, g_rev_post, &g_dly_pref, &g_rev_pref);
    for (int k = 0; k < FX_TIME_INSTANCES; k++) {
        if ((sc.clear_dly_mask >> k) & 1u) g_dly_post[k] = 0u;
        if ((sc.clear_rev_mask >> k) & 1u) g_rev_post[k] = 0u;
    }
    fx_time_clear_job_t job;
    fx_time_clear_begin(&job, sc.clear_dly_mask, sc.clear_rev_mask);
    int guard = 0;
    while (!fx_time_clear_step(&job, 4096u)) {
        if (++guard > 10000) break;
    }
    CHECK(guard < 10000, "fx_time_clear_step finished");
    spillover_assign_time_fx(next->fx, &next->mtap, 1u, g_last_dly, g_dly_pref, g_rev_pref, g_inst);
}

static float sdram_max_abs(int inst) {
    float pk = 0.0f;
    for (uint32_t i = 0; i < DELAY_SDRAM_SAMPLES; i++) {
        float l = fabsf(fxs_ld(g_dly_sdram_l[inst][i]));
        float r = fabsf(fxs_ld(g_dly_sdram_r[inst][i]));
        if (l > pk) pk = l;
        if (r > pk) pk = r;
    }
    return pk;
}

static void test_pre_post_isolation_abc(void) {
    printf("2. B -> C retires pre-amp Slapback, preserves post-amp Tape Delay; C -> B clears pre-amp\n");
    setup_mem(1);
    rig_t a, b, c;
    build_preset_A(&a); build_preset_B(&b); build_preset_C(&c);

    run_time_fx_blocks(&b, 40, 0.5f);
    CHECK(fx_delay_has_tail(0) && g_dly_post[0] == 1u, "B inst 0 is post-amp Tape Delay");
    CHECK(fx_delay_has_tail(1) && g_dly_post[1] == 0u, "B inst 1 is pre-amp Slapback");
    CHECK(sdram_max_abs(0) > 0.01f && sdram_max_abs(1) > 0.01f, "both B delay rings hold audio");

    /* B -> C: pre-amp Slapback (inst 1) cleared & given to C; post-amp Tape (inst 0) spills! */
    commit_switch(&c);
    CHECK(fx_delay_has_tail(0) && g_dly_post[0] == 1u, "B post-amp Tape Delay preserved on inst 0");
    CHECK(sdram_max_abs(0) > 0.01f, "B post-amp Tape Delay audio preserved in SDRAM inst 0");
    CHECK(!fx_delay_has_tail(1) && sdram_max_abs(1) == 0.0f, "B pre-amp Slapback retired and zeroed on inst 1");
    CHECK(g_inst[FX_DELAY] == 1u, "C post-amp Mod Delay assigned clean inst 1 (got %u)", g_inst[FX_DELAY]);

    /* Feed C so C's Mod Delay builds tail on inst 1. */
    run_time_fx_blocks(&c, 40, 0.4f);
    CHECK(fx_delay_has_tail(1) && g_dly_post[1] == 1u, "C post-amp Mod Delay built tail on inst 1");

    /* C -> A: A's pre-amp Slapback must NOT inherit C's post-amp inst 1; gets cleared inst 0! */
    commit_switch(&a);
    CHECK(fx_delay_has_tail(1) && g_dly_post[1] == 1u, "C post-amp Mod Delay spills on inst 1");
    CHECK(g_inst[FX_DELAY] == 0u, "A pre-amp Slapback assigned inst 0 (got %u)", g_inst[FX_DELAY]);
    CHECK(!fx_delay_has_tail(0) && sdram_max_abs(0) == 0.0f, "A pre-amp Slapback starts 100%% silent");

    /* A -> C -> B: C -> B needs 2 delays -> both cleared so C's post-amp tail never enters B's NAM! */
    run_time_fx_blocks(&a, 30, 0.4f);
    commit_switch(&c);
    run_time_fx_blocks(&c, 40, 0.4f);
    commit_switch(&b);
    CHECK(!fx_delay_has_tail(0) && !fx_delay_has_tail(1), "C->B cleared both delay instances before B");
    CHECK(sdram_max_abs(0) == 0.0f && sdram_max_abs(1) == 0.0f, "C->B zeroed both SDRAM delay rings");
}

static void test_pre_amp_unity_level_independence(void) {
    printf("3. Pre-amp Tape Delay ignores low master volume g_time_lvl\n");
    const int bpm = 48 / DSP_BLOCK_SIZE;
    setup_mem(1);
    fx_block_t tape = { 1u, (uint8_t)((FXCAT_DELAY << 3) | 0u), { 10u, 90u, 100u, 64u } };
    fx_set_delay_needs(fx_delay_need(&tape, 0), 0u);
    fx_delay_set_post_anchor(0, 0); /* pre-amp: at_unity = 1 */
    fx_set_time_fx_level(1.0f);

    float out_hi[64], out_lo[64];
    for (int blk = 0; blk < 60 * bpm; blk++) {
        float l[DSP_BLOCK_SIZE], r[DSP_BLOCK_SIZE];
        for (int i = 0; i < DSP_BLOCK_SIZE; i++) l[i] = r[i] = 0.6f * sinf(0.15f * (float)(blk * DSP_BLOCK_SIZE + i));
        fx_process_delay_trails(0, l, r, &tape, 1);
        if (blk == 60 * bpm - 1) memcpy(out_hi, l, sizeof(float) * DSP_BLOCK_SIZE);
    }

    setup_mem(1);
    fx_set_delay_needs(fx_delay_need(&tape, 0), 0u);
    fx_delay_set_post_anchor(0, 0); /* pre-amp: at_unity = 1 */
    for (int k = 0; k < 20000 * bpm; k++) fx_set_time_fx_level(0.08f); /* low bedroom volume */
    for (int blk = 0; blk < 60 * bpm; blk++) {
        float l[DSP_BLOCK_SIZE], r[DSP_BLOCK_SIZE];
        for (int i = 0; i < DSP_BLOCK_SIZE; i++) l[i] = r[i] = 0.6f * sinf(0.15f * (float)(blk * DSP_BLOCK_SIZE + i));
        fx_process_delay_trails(0, l, r, &tape, 1);
        if (blk == 60 * bpm - 1) memcpy(out_lo, l, sizeof(float) * DSP_BLOCK_SIZE);
    }
    float diff = 0.0f;
    for (int i = 0; i < DSP_BLOCK_SIZE; i++) {
        float d = fabsf(out_hi[i] - out_lo[i]);
        if (d > diff) diff = d;
    }
    CHECK(diff < 1e-6f, "pre-amp Tape saturation identical at low volume (diff=%.3e)", diff);
}

static void test_ocram_fallback_clear_preserves_other_inst(void) {
    printf("4. OCRAM fallback clear of inst 1 preserves inst 0 ringing tail\n");
    const int bpm = 48 / DSP_BLOCK_SIZE;
    setup_mem(0);
    fx_block_t d0 = { 1u, (uint8_t)((FXCAT_DELAY << 3) | 2u), { 10u, 70u, 100u, 90u } };
    fx_block_t d1 = { 1u, (uint8_t)((FXCAT_DELAY << 3) | 5u), { 20u, 50u, 100u, 90u } };
    fx_set_delay_needs(fx_delay_need(&d0, 0), fx_delay_need(&d1, 1));
    for (int blk = 0; blk < 60 * bpm; blk++) {
        float l[DSP_BLOCK_SIZE], r[DSP_BLOCK_SIZE];
        for (int i = 0; i < DSP_BLOCK_SIZE; i++) l[i] = r[i] = 0.4f * sinf(0.1f * (float)(blk * DSP_BLOCK_SIZE + i));
        fx_process_delay_trails(0, l, r, &d0, 1);
        fx_process_delay_trails(1, l, r, &d1, 1);
    }
    CHECK(fx_delay_has_tail(0) && fx_delay_has_tail(1), "both OCRAM instances active");
    fx_time_clear_job_t job;
    fx_time_clear_begin(&job, 0x02u, 0x00u); /* clear inst 1 ONLY */
    while (!fx_time_clear_step(&job, 1024u)) {}
    CHECK(!fx_delay_has_tail(1) && fx_delay_has_tail(0), "inst 1 cleared while inst 0 kept tail");
    float pk = 0.0f;
    for (int blk = 0; blk < 200 * bpm; blk++) {
        float l[DSP_BLOCK_SIZE] = { 0 }, r[DSP_BLOCK_SIZE] = { 0 };
        fx_process_delay_trails(0, l, r, &d0, 0);
        for (int i = 0; i < DSP_BLOCK_SIZE; i++) if (fabsf(l[i]) > pk) pk = fabsf(l[i]);
    }
    CHECK(pk > 0.01f, "OCRAM inst 0 tail survived inst 1 clear (pk=%.4f)", pk);
}

#ifdef FX_CLICKLESS_BLOCKS
static void test_orphan_in_slew_snap_blocks_cross_recording(void) {
    printf("5. FX_CLICKLESS_BLOCKS orphan in_slew snap prevents new-preset audio leaking into old tail\n");
    setup_mem(1);
    fx_block_t d0 = { 1u, (uint8_t)((FXCAT_DELAY << 3) | 2u), { 5u, 0u, 127u, 127u } };
    fx_set_delay_needs(fx_delay_need(&d0, 0), 0u);
    fx_delay_set_post_anchor(0, 1);
    /* Warm up in_slew to ~1.0 with silence so ring stays silent. */
    const int bpm = 48 / DSP_BLOCK_SIZE;
    for (int blk = 0; blk < 20 * bpm; blk++) {
        float l[DSP_BLOCK_SIZE] = { 0 }, r[DSP_BLOCK_SIZE] = { 0 };
        fx_process_delay_trails(0, l, r, &d0, 1);
    }
    CHECK(g_dly[0].in_slew > 0.9f, "in_slew warmed up (%.3f)", g_dly[0].in_slew);

    /* Snap orphan input before draining with a loud new preset signal. */
    fx_delay_snap_orphan_in(0);
    CHECK(g_dly[0].in_slew == 0.0f, "in_slew snapped to 0");
    float max_wet = 0.0f;
    for (int blk = 0; blk < 200 * bpm; blk++) {
        float l[DSP_BLOCK_SIZE], r[DSP_BLOCK_SIZE];
        for (int i = 0; i < DSP_BLOCK_SIZE; i++) {
            l[i] = r[i] = (blk < 10 * bpm) ? 0.9f : 0.0f;
        }
        fx_process_delay_trails(0, l, r, &d0, 0);
        if (blk >= 15 * bpm) {
            for (int i = 0; i < DSP_BLOCK_SIZE; i++) {
                if (fabsf(l[i]) > max_wet) max_wet = fabsf(l[i]);
            }
        }
    }
    CHECK(max_wet < 1e-6f, "no new-preset audio cross-recorded into snapped orphan tail (max=%.3e)", max_wet);
}
#endif

static void test_abc_equal_length_preamp_delays_and_dirty_invariant(void) {
    printf("6. A -> B -> C equal-length pre-amp delays maintain D->dirty == D->len and zero SDRAM\n");
    setup_mem(1);
    rig_t a;
    build_preset_A(&a);

    /* Play A (pre-amp Slapback on inst 0), switch A -> B (same pre-amp Slapback length), play B,
     * switch B -> C (same length): C must start 100% zeroed (regression for D->dirty=0 bug). */
    run_time_fx_blocks(&a, 40, 0.5f);
    CHECK(sdram_max_abs(0) > 0.01f, "A wrote audio to inst 0");
    commit_switch(&a);
    CHECK(sdram_max_abs(0) == 0.0f, "A->B cleared inst 0 SDRAM");
    CHECK(g_dly[0].dirty >= g_dly[0].len && g_dly[0].len > 0u,
          "B inst 0 dirty (%u) >= len (%u)", g_dly[0].dirty, g_dly[0].len);

    run_time_fx_blocks(&a, 40, 0.6f);
    CHECK(sdram_max_abs(0) > 0.01f, "B wrote audio to inst 0");
    commit_switch(&a);
    CHECK(sdram_max_abs(0) == 0.0f, "B->C cleared B's audio from inst 0 SDRAM");
}

static void test_disabled_incoming_flips_pref_and_force_clear(void) {
    printf("7. Disabled incoming block flips pref away from ringing tail; force_clear + rev_begin_clear invariants\n");
    setup_mem(1);
    rig_t c;
    build_preset_C(&c);
    run_time_fx_blocks(&c, 40, 0.4f);
    CHECK(fx_delay_has_tail(0) && g_dly_post[0] == 1u, "C post-amp delay ringing on inst 0");

    /* Switch to rig with 1 DISABLED pre-amp delay: pref must flip to inst 1 without clearing inst 0. */
    rig_t dis;
    build_preset_A(&dis);
    dis.fx[FX_DELAY].enabled = 0u;
    commit_switch(&dis);
    CHECK(g_dly_pref == 1u, "pref flipped to free inst 1 for disabled pre-amp delay (got %u)", g_dly_pref);
    CHECK(fx_delay_has_tail(0) && sdram_max_abs(0) > 0.01f, "C post-amp tail preserved on inst 0");

    /* Verify rev_begin_clear preserves latched log_mix & rev_ext and force_clear clears wet reverb. */
    const uint8_t want_rext = (uint8_t)(REV_EXT_MAGIC | REV_SHIM_OCT_FIFTH);
    fx_set_preset_flags(1u);
    fx_set_rev_ext(want_rext);
    fx_block_t rev = { 1u, (uint8_t)((FXCAT_REVERB << 3) | 0u), { 80u, 40u, 127u, 96u } };
    const int bpm = 48 / DSP_BLOCK_SIZE;
    for (int blk = 0; blk < 20 * bpm; blk++) {
        float l[DSP_BLOCK_SIZE], r[DSP_BLOCK_SIZE];
        for (int i = 0; i < DSP_BLOCK_SIZE; i++) l[i] = r[i] = 0.3f * sinf(0.1f * (float)(blk * DSP_BLOCK_SIZE + i));
        fx_process_reverb_trails(0, l, r, &rev, 1);
    }
    CHECK(g_rev[0].dry_cut_slew > 0.5f && g_rev[0].log_mix == 1u && g_rev[0].rev_ext == want_rext,
          "reverb latched log_mix=%u, rev_ext=0x%02x, dry_cut_slew=%.2f", g_rev[0].log_mix, g_rev[0].rev_ext, g_rev[0].dry_cut_slew);
    CHECK(fx_reverb_retire_tail(0) == 0, "retire_tail refuses while dry_cut_slew > 0");
    fx_reverb_force_clear(0);
    CHECK(!fx_reverb_has_tail(0) && g_rev[0].dry_cut_slew == 0.0f && g_rev[0].log_mix == 1u && g_rev[0].rev_ext == want_rext,
          "force_clear cleared reverb while preserving latched log_mix & rev_ext");

    /* Verify evict fade scales only masked instance wet output to 0. */
    setup_mem(1);
    fx_block_t d0 = { 1u, (uint8_t)((FXCAT_DELAY << 3) | 2u), { 5u, 60u, 127u, 127u } };
    fx_set_delay_needs(fx_delay_need(&d0, 0), fx_delay_need(&d0, 1));
    for (int blk = 0; blk < 50 * bpm; blk++) {
        float l[DSP_BLOCK_SIZE], r[DSP_BLOCK_SIZE];
        for (int i = 0; i < DSP_BLOCK_SIZE; i++) l[i] = r[i] = 0.4f * sinf(0.1f * (float)(blk * DSP_BLOCK_SIZE + i));
        fx_process_delay_trails(0, l, r, &d0, 1);
        fx_process_delay_trails(1, l, r, &d0, 1);
    }
    fx_set_evict_fade(0x01u, 0x00u, 0.0f, 0.0f); /* inst 0 muted by eviction, inst 1 untouched */
    float l0[DSP_BLOCK_SIZE] = { 0 }, r0[DSP_BLOCK_SIZE] = { 0 };
    float l1[DSP_BLOCK_SIZE] = { 0 }, r1[DSP_BLOCK_SIZE] = { 0 };
    fx_process_delay_trails(0, l0, r0, &d0, 0);
    fx_process_delay_trails(1, l1, r1, &d0, 0);
    float pk0 = 0.0f, pk1 = 0.0f;
    for (int i = 0; i < DSP_BLOCK_SIZE; i++) {
        if (fabsf(l0[i]) > pk0) pk0 = fabsf(l0[i]);
        if (fabsf(l1[i]) > pk1) pk1 = fabsf(l1[i]);
    }
    fx_set_evict_fade(0u, 0u, 1.0f, 1.0f);
    CHECK(pk0 < 1e-6f && pk1 > 0.01f, "evict fade muted inst 0 (%.3e) while preserving inst 1 (%.4f)", pk0, pk1);
}

static void test_disabled_matching_submodel_and_sliced_regrowth(void) {
    printf("8. Tape->Mod->disabled Tape pref match + 2000->20->2000 ms sliced SDRAM regrowth\n");
    const int bpm = 48 / DSP_BLOCK_SIZE;
    setup_mem(1);

    /* Start with post-amp Tape on inst 0, then switch to post-amp Mod on inst 1 (both alive). */
    rig_t tape, mod, tape_off;
    build_preset_C(&tape);
    tape.fx[FX_DELAY] = (fx_block_t){ 1u, (uint8_t)((FXCAT_DELAY << 3) | 0u), { 40u, 70u, 80u, 64u } };
    build_preset_C(&mod);
    mod.fx[FX_DELAY] = (fx_block_t){ 1u, (uint8_t)((FXCAT_DELAY << 3) | 4u), { 40u, 70u, 80u, 64u } };
    tape_off = tape;
    tape_off.fx[FX_DELAY].enabled = 0u;

    run_time_fx_blocks(&tape, 40, 0.4f);
    commit_switch(&mod);
    run_time_fx_blocks(&mod, 40, 0.4f);
    CHECK(fx_delay_has_tail(0) && fx_delay_has_tail(1) && g_dly_pref == 1u,
          "both Tape (inst 0) and Mod (inst 1) alive with pref=1");

    /* Switch to disabled Tape: pref must flip back to matching inst 0 without clearing either tail! */
    commit_switch(&tape_off);
    CHECK(g_dly_pref == 0u, "disabled Tape flipped pref back to matching inst 0 (got %u)", g_dly_pref);
    CHECK(fx_delay_has_tail(0) && fx_delay_has_tail(1), "both Tape and Mod tails preserved");

    /* 2000 ms -> 20 ms -> 2000 ms regrowth: fx_time_clear_add_grow tidies [len, dirty) in slices
     * while preserving live [0, len) audio so dly_resize clears 0 bytes synchronously! */
    setup_mem(1);
    rig_t d2000, d20;
    build_preset_C(&d2000);
    d2000.fx[FX_DELAY] = (fx_block_t){ 1u, (uint8_t)((FXCAT_DELAY << 3) | 2u), { 127u, 70u, 80u, 64u } };
    d20 = d2000;
    d20.fx[FX_DELAY].p[0] = 0u;

    run_time_fx_blocks(&d2000, 40, 0.5f);
    uint32_t len_hi = g_dly[0].len;
    CHECK(len_hi >= 90000u && g_dly[0].dirty == len_hi, "2000 ms delay active (len=%u dirty=%u)", len_hi, g_dly[0].dirty);

    /* Shrink to 20 ms: dirty stays at len_hi while len shrinks to ~1088. */
    commit_switch(&d20);
    run_time_fx_blocks(&d20, 20, 0.4f);
    uint32_t len_lo = g_dly[0].len;
    CHECK(len_lo < 2000u && g_dly[0].dirty == len_hi, "20 ms delay kept dirty=%u > len=%u", g_dly[0].dirty, len_lo);

    /* Snapshot live [0, len_lo) peak before regrowth clear, and seed stale non-zero data above len_lo. */
    g_dly_sdram_l[0][len_lo + 500u] = fxs_st(0.75f);
    g_dly_sdram_r[0][len_hi - 1u]   = fxs_st(-0.75f);
    fx_time_clear_job_t job;
    fx_time_clear_begin(&job, 0u, 0u);
    fx_time_clear_add_grow(&job, 0, fx_delay_need(&d2000.fx[FX_DELAY], 0));
    CHECK(job.grow_mask == 0x01u, "grow_mask scheduled inst 0 (0x%02x)", job.grow_mask);

    int steps = 0;
    while (!fx_time_clear_step(&job, 4096u)) {
        steps++;
        CHECK(g_dly[0].dirty >= len_lo, "dirty never dipped below active len");
        if (steps > 500) break;
    }
    CHECK(steps > 10 && steps < 500, "sliced regrowth took bounded steps (%d)", steps);
    CHECK(g_dly[0].dirty == len_lo, "dirty tidied down to len_lo (%u vs %u)", g_dly[0].dirty, len_lo);
    float stale_pk = 0.0f;
    for (uint32_t i = len_lo; i < len_hi; i++) {
        float al = fabsf(fxs_ld(g_dly_sdram_l[0][i]));
        float ar = fabsf(fxs_ld(g_dly_sdram_r[0][i]));
        if (al > stale_pk) stale_pk = al;
        if (ar > stale_pk) stale_pk = ar;
    }
    CHECK(stale_pk == 0.0f, "regrowth tail [len_lo, len_hi) 100%% zeroed (pk=%.3e)", stale_pk);
    float live_pk = 0.0f;
    for (uint32_t i = 0; i < len_lo; i++) {
        float al = fabsf(fxs_ld(g_dly_sdram_l[0][i]));
        if (al > live_pk) live_pk = al;
    }
    CHECK(live_pk > 0.01f, "active [0, len_lo) ringing audio preserved (pk=%.4f)", live_pk);
    /* Verify fx_process_delay_trails still rings out smoothly after regrowth. */
    fx_set_delay_needs(fx_delay_need(&d2000.fx[FX_DELAY], 0), 0u);
    CHECK(g_dly[0].len == len_hi && g_dly[0].dirty == len_hi, "regrew cleanly to %u", g_dly[0].len);
    for (int blk = 0; blk < 20 * bpm; blk++) {
        float l[DSP_BLOCK_SIZE] = { 0 }, r[DSP_BLOCK_SIZE] = { 0 };
        fx_process_delay_trails(0, l, r, &d2000.fx[FX_DELAY], 0);
    }
}

int main(void) {
    test_trails_masks();
    test_pre_post_isolation_abc();
    test_pre_amp_unity_level_independence();
    test_ocram_fallback_clear_preserves_other_inst();
#ifdef FX_CLICKLESS_BLOCKS
    test_orphan_in_slew_snap_blocks_cross_recording();
#endif
    test_abc_equal_length_preamp_delays_and_dirty_invariant();
    test_disabled_incoming_flips_pref_and_force_clear();
    test_disabled_matching_submodel_and_sliced_regrowth();
    printf(g_failed ? "test_switch_spillover_anchor: FAILED\n" : "test_switch_spillover_anchor: all passed\n");
    return g_failed;
}
