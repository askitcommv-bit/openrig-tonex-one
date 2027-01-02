#include "dsp.h"
#include "fs_opts.h"
#include "dsp_math.h"
#include "ext_cfg.h"
#include "acoustic.h"
#include "freeze.h"
#include "fx_v16.h"
#include "feedback.h"
#include "dyneq.h"
#include "fx_ringmod.h"
#include "looper.h"
#include "sdram.h"
#include "preset_store.h"
#include "qspi_ro.h"
#include "board.h"
#include "codec.h"
#include "tuner.h"
#include "sw_fade.h"
#include "tempo.h"
#include "ptype.h"
#include "dyneq_store.h"
#include "eq_store.h"
#include "spillover.h"
#include "nam_plan.h"
#include "nam_dcb.h"
#include "sw_keep.h"
#include "sw_carry.h"
#include "vol_split.h"
#include "cap_id.h"
#include "unsaved_cal.h"
#include "cab_change.h"
#include "nam_blend.h"
#include "out_route.h"
#include "hdr_adc.h"
#include "usb_mono.h"
#include "out_hold.h"
#include "out_lim.h"
#include "usb_dev.h"
#include "usb_uac2.h"
#include "cold.h"
#include "nam_rest.h"
#include "namb_guard.h"
#include "nam_loader.h"
#include "spectrum.h"
#include "../deps/tone3000-embedded/namb/namb_reader.h"
#include <stddef.h>

extern void *memcpy(void *dst, const void *src, size_t n);
extern void *memset(void *dst, int c, size_t n);
extern int   memcmp(const void *a, const void *b, size_t n);

/* Per-NAM SDRAM micro-delay lines for phase alignment (0..5 ms fine) & Haas/ADT (5..40 ms).
 * 2 x 2048 floats = 16 KB in external SDRAM (zero DTCM cost; gracefully disabled if SDRAM fails). */
#define NAM_ALIGN_BUF_LEN  2048u
#define NAM_ALIGN_BUF_MASK (NAM_ALIGN_BUF_LEN - 1u)
static float   *g_nam_dly[2]      = { 0, 0 };
static uint32_t g_nam_dly_wr[2]   = { 0u, 0u };
static float    g_nam_dly_slew[2] = { 0.0f, 0.0f };

static void nam_align_reset_unit(int u) {
    if (g_nam_dly[u]) memset(g_nam_dly[u], 0, NAM_ALIGN_BUF_LEN * sizeof(float));
    g_nam_dly_wr[u] = 0u;
}

static void nam_align_reset_all(void) {
    nam_align_reset_unit(0);
    nam_align_reset_unit(1);
}

#ifndef TONEX_PEDAL_IK129
static hdr_adc_t        g_hdr_adc;
#endif
static volatile uint8_t g_out_hold_req = 0u;
static float            g_out_hold_gain = 1.0f;
static uint8_t          g_usb_primed = 0u;
static float            g_usb_last_l = 0.0f, g_usb_last_r = 0.0f;

#define SLOT_VALID_MAGIC 0x4E414D32u
#define CAP_VALID_MAGIC  0x43415032u
#define IR_VALID_MAGIC   0x49523130u /* "IR10": a 1024-sample IR */
#define IR_LONG_MAGIC    0x49523230u /* "IR20": first half of a long (2048-sample) CAB 1 IR */
#define IR_TAIL_MAGIC    0x49523254u /* "IR2T": second half of a long IR */

/* Per-preset/capture/IR storage lives in SDRAM via preset_store (v1.4.0, 150 slots / 160 caps / 160 IRs).
 * Cached base pointers are initialized by dsp_init() via preset_store_init(). */
static preset_v2_t         *g_ps_slots;
static capture_pool_slot_t *CAP_POOL;
static cab_ir_pool_slot_t  *IR_POOL;

/* The fingerprint of each pool slot's capture (cap_id.h), in SDRAM like the pool. */
static cap_id_entry_t *g_cap_ids;

COLD_TEXT static void cap_ids_init(void) {
    if (!CAP_POOL) return;
    if (!g_cap_ids) g_cap_ids = (cap_id_entry_t *)sdram_alloc(DSP_CAP_POOL_SIZE * sizeof(cap_id_entry_t));
    if (g_cap_ids) memset(g_cap_ids, 0, DSP_CAP_POOL_SIZE * sizeof(cap_id_entry_t));
}

static unsaved_cal_t g_unsaved_cal;

COLD_TEXT static void unsaved_cal_init(void) {
    if (!g_unsaved_cal.of) g_unsaved_cal.of = (nam_cal_cfg_t *)sdram_alloc(DSP_NUM_SLOTS * sizeof(nam_cal_cfg_t));
    if (g_unsaved_cal.of) memset(g_unsaved_cal.of, 0, DSP_NUM_SLOTS * sizeof(nam_cal_cfg_t));
}

/* The capture in pool slot `idx`; CAP_ID_NONE without one. Only with CAP_POOL set, like all of COLD_TEXT. */
COLD_TEXT static cap_id_t cap_id_of(uint8_t idx) {
    if (idx >= DSP_CAP_POOL_SIZE || CAP_POOL[idx].valid != CAP_VALID_MAGIC) return CAP_ID_NONE;
    cap_id_entry_t none = { 0 };
    return cap_id_get(g_cap_ids ? &g_cap_ids[idx] : &none, (const uint32_t *)CAP_POOL[idx].weights, DSP_A2LITE_WEIGHTS);
}

/* Works out the fingerprints ahead of the switches, one slice of one pool slot per call (~10 us, or
 * nothing). Returns 1 if there was something to do. Only with g_cap_ids set. */
COLD_TEXT static int cap_ids_learn_step(void) {
    static cap_id_job_t job;
    static uint8_t idx;
    const capture_pool_slot_t *c = &CAP_POOL[idx];
    const int todo = c->valid == CAP_VALID_MAGIC && g_cap_ids[idx].id == CAP_ID_NONE;
    if (!todo) job.off = 0u;
    if (!todo || cap_id_learn(&job, &g_cap_ids[idx], (const uint32_t *)c->weights, DSP_A2LITE_WEIGHTS, 128u)) {
        idx = (uint8_t)((idx + 1u) % DSP_CAP_POOL_SIZE);
    }
    return todo;
}

static void eq_cut_default(eq_cut_cfg_t *c);
COLD_TEXT static void nam_cal_default(nam_cal_cfg_t *c);
COLD_TEXT static void eq_cut_ext_default(eq_cut_ext_t *c);
COLD_TEXT static void dsp_apply_nam_cal(const nam_cal_cfg_t *c);
COLD_TEXT static void dsp_apply_eq_cut_ext(const eq_cut_ext_t *ext);

/* Exact element sizes for the persisted preset record tables. */
_Static_assert(sizeof(fx_tone_cfg_t) == 8u, "fx_tone_cfg_t size");
_Static_assert(sizeof(eq_cut_cfg_t) == 4u, "eq_cut_cfg_t size");
_Static_assert(sizeof(knob_map_t) == 16u, "knob_map_t size");
_Static_assert(sizeof(eq_ext_cfg_t) == 32u, "eq_ext_cfg_t size");
_Static_assert(sizeof(mtap_cfg_t) == 46u, "mtap_cfg_t size");
_Static_assert(sizeof(tempo_cfg_t) == 16u, "tempo_cfg_t size");
_Static_assert(sizeof(dyneq_cfg_t) == 34u, "dyneq_cfg_t size");
_Static_assert(sizeof(nam_cal_cfg_t) == 10u, "nam_cal_cfg_t size");
_Static_assert(sizeof(eq_cut_ext_t) == 12u, "eq_cut_ext_t size");

/* Live linear NAM 1/2 metadata calibration multipliers (1.0 = Raw / Off; separated from p[0]/p[1]) */
static float g_nam_in_cal[2]  = { 1.0f, 1.0f };
static float g_nam_out_cal[2] = { 1.0f, 1.0f };
/* v1.6 (#93): per-block output volume 2-stage gain slew (1.0 = 0 dB unity) */
static float g_blk_vol_slew[FX_NUM_BLOCKS] = {
    1.0f, 1.0f, 1.0f, 1.0f, 1.0f, 1.0f, 1.0f,
    1.0f, 1.0f, 1.0f, 1.0f, 1.0f, 1.0f, 1.0f
};
static float g_blk_vol_lead[FX_NUM_BLOCKS] = {
    1.0f, 1.0f, 1.0f, 1.0f, 1.0f, 1.0f, 1.0f,
    1.0f, 1.0f, 1.0f, 1.0f, 1.0f, 1.0f, 1.0f
};
/* v1.6 Usability #3: Pre-Chain / Post-Chain looper crossfade state */
static float   g_looper_mix     = 1.0f;
static uint8_t g_looper_run_pos = 0u;


/* TWO hot zero-wait DTCM NAM A2-Lite engines (e.g. NAM 2 = Pedal Capture -> NAM 1 = Amp Capture,
 * or in single-NAM rigs the spare engine runs zero-gap background prewarm for instant switching!) */
#ifdef DSP_RUNTIME_AUDIO_MODE
uint8_t  g_dsp_audio_mode   = AUDIO_MODE_LOW_LATENCY;
uint32_t g_dsp_block_size   = 12u;
uint32_t g_dsp_blk_per_ms   = 4u;
float    g_dsp_blk_ms_scale = 0.25f;
float    g_dsp_blk_inv      = (1.0f / 12.0f);

void dsp_audio_mode_set_vars(uint8_t mode) {
    uint8_t m = (mode == AUDIO_MODE_HIGH_HEADROOM) ? AUDIO_MODE_HIGH_HEADROOM : AUDIO_MODE_LOW_LATENCY;
    g_dsp_audio_mode   = m;
    g_dsp_block_size   = (m == AUDIO_MODE_LOW_LATENCY) ? 12u : 48u;
    g_dsp_blk_per_ms   = (m == AUDIO_MODE_LOW_LATENCY) ? 4u : 1u;
    g_dsp_blk_ms_scale = (m == AUDIO_MODE_LOW_LATENCY) ? 0.25f : 1.0f;
    g_dsp_blk_inv      = (m == AUDIO_MODE_LOW_LATENCY) ? (1.0f / 12.0f) : (1.0f / 48.0f);
}
#endif
static nam_a2lite_weights_t g_w[2]     __attribute__((section(".dtcm")));
static nam_a2lite_state_t   g_st[2]    __attribute__((section(".dtcm")));
static nam_a2lite_t         g_inst[2]  __attribute__((section(".dtcm")));
static float g_nam_in[DSP_MAX_BLOCK_SIZE]  __attribute__((section(".dtcm")));
static float g_nam_out[DSP_MAX_BLOCK_SIZE] __attribute__((section(".dtcm")));
static float g_buf_l[DSP_MAX_BLOCK_SIZE]   __attribute__((section(".dtcm")));
static float g_buf_r[DSP_MAX_BLOCK_SIZE]   __attribute__((section(".dtcm")));
static float g_pathb_l[DSP_MAX_BLOCK_SIZE] __attribute__((section(".dtcm")));
static env_trig_out_t g_et_out         __attribute__((section(".dtcm")));
static float g_et_dry_l[DSP_MAX_BLOCK_SIZE] __attribute__((section(".dtcm")));
static float g_et_dry_r[DSP_MAX_BLOCK_SIZE] __attribute__((section(".dtcm")));
static float g_pathb_r[DSP_MAX_BLOCK_SIZE] __attribute__((section(".dtcm")));

/* Crossover 2nd-order Linkwitz-Riley LPF filter state for Crossover Split mode */
static float g_xo_lp1_l, g_xo_lp2_l, g_xo_lp1_r, g_xo_lp2_r;

/* Preset-switch state machine: fade out -> put the new preset in place at 0.0 -> fade in.
 * Trails on: the fade sits before the first Delay / Reverb, so their tails ring on untouched.
 * Trails off: the whole output fades too, so the tails are silent before they are cleared.
 * Warming the spare engine (SW_PREWARM) and putting the preset in place (SW_COMMIT) take tens of
 * milliseconds of work. None of it runs inside an audio block: the main loop calls
 * dsp_background_step() for one short slice whenever no block is waiting, and polls USB between
 * slices. The main loop also feeds USB audio IN, one packet per millisecond: a pass over ~1 ms
 * drops a packet (a jump in the recorded stream), and a long block empties the codec's ~1.6 ms
 * output cushion (the DAC plays zeros). Either is a click. */
enum {
    SW_IDLE     = 0,
    SW_PREWARM  = 1, /* Spare DTCM engine warming up while OLD preset plays uninterrupted */
    SW_FADEOUT  = 2, /* 8 ms smooth S-curve 1.0 -> 0.0 while the OLD preset finishes */
    SW_HOLDZERO = 3, /* 8 ms hold at exact 0.0 after an un-prewarmed Dual-NAM swap to flush its initial transient */
    SW_FADEIN   = 4, /* 10 ms smooth S-curve 0.0 -> 1.0 with the NEW preset active */
    SW_COMMIT   = 5  /* at 0.0: commit_step() puts the NEW preset in place, slice by slice */
};
/* One background slice: work starts only while the slice is under this many cycles (0.15 ms);
 * no commit step takes more than ~0.3 ms, so a slice stays under ~0.45 ms. With the heaviest
 * block (~0.55 ms) and a program change in the USB poll (~0.35 ms) a main-loop pass stays < 1 ms. */
#ifdef DSP_RUNTIME_AUDIO_MODE
#define SW_SLICE_CYC          (DSP_IS_LOW_LATENCY ? 14000u : 90000u)
#define SW_COMMIT_CLEAR_BYTES (DSP_IS_LOW_LATENCY ? 2048u : 12288u)
#define SW_REST_COLS          (DSP_IS_LOW_LATENCY ? 128 : 256)
#elif DSP_BLOCK_SIZE <= 12
#define SW_SLICE_CYC 14000u
#define SW_COMMIT_CLEAR_BYTES 2048u
#define SW_REST_COLS 128
#elif DSP_BLOCK_SIZE == 24
#define SW_SLICE_CYC 45000u
#define SW_COMMIT_CLEAR_BYTES 6144u
#define SW_REST_COLS 256
#else
#define SW_SLICE_CYC 90000u
#define SW_COMMIT_CLEAR_BYTES 12288u /* effect memory cleared per step (OCRAM ~0.2 ms) */
#define SW_REST_COLS 256 /* columns of a capture's memory written before the clock is read again */
#endif

static uint8_t  g_nam1_eng       __attribute__((section(".dtcm"))) = 0u;
static scene_bank_t *g_live_scenes = NULL;
#ifndef __arm__
static scene_bank_t  g_live_scenes_host;
#endif
COLD_TEXT static void scene_load_slot_to_live(int slot);
COLD_TEXT static void scene_apply_slot_view(int slot, dsp_state_t *out);
COLD_TEXT static void scene_save_live_to_slot(int slot);
COLD_TEXT static void dsp_ext_fs_load_slot(int slot, ext_fs_cfg_t *dst, uint8_t *magic);
COLD_TEXT static void dsp_ext_fs_save_slot(int slot);
COLD_TEXT static int  dsp_ext_fs_differs_slot(int slot);
COLD_TEXT static int  scene_live_differs_from_slot(int slot);
static uint8_t  g_nam2_eng       __attribute__((section(".dtcm"))) = 1u;
static uint8_t  g_eng_valid[2]   __attribute__((section(".dtcm")));
static uint8_t  g_eng_cap[2]     __attribute__((section(".dtcm")));
static cap_id_t g_eng_id[2]      __attribute__((section(".dtcm"))); /* the capture each engine holds */

static uint8_t  g_sw_state       __attribute__((section(".dtcm"))) = SW_IDLE;
/* An engine being brought to rest in the background (nam_warm_step, nam_plan.h): before the fade-out, the
 * NAM the incoming preset plays (g_sw_warm, SW_PREWARM); after the fade-in, a NAM it holds but has
 * off (g_late, by unit), where nobody hears it. */
typedef struct {
    uint8_t  eng;   /* NAM_PLAN_NO_ENG when idle */
    uint8_t  cap;
    uint8_t  start; /* 1: load weights + bind, 0: bring it to rest (nam_rest.h) */
    uint8_t  load;
    uint8_t  hold;  /* late: the output stays at 0.0 (SW_HOLDZERO) until this engine is warm */
    cap_id_t id;
    nam_rest_t rest;
} nam_warm_t;
static nam_warm_t g_sw_warm  __attribute__((section(".dtcm"))) = { .eng = NAM_PLAN_NO_ENG };
static uint8_t g_sw_warm_unit __attribute__((section(".dtcm"))) = 0u; /* unit g_sw_warm serves */
static nam_warm_t g_late[2]  __attribute__((section(".dtcm"))) = { { .eng = NAM_PLAN_NO_ENG }, { .eng = NAM_PLAN_NO_ENG } };
static uint8_t g_sw_late[2]  __attribute__((section(".dtcm"))) = { 0u, 0u }; /* unit warms after the commit */
static uint8_t g_sw_set_roles __attribute__((section(".dtcm"))) = 0u; /* the commit sets g_sw_eng_of */
static uint8_t g_sw_eng_of[2] __attribute__((section(".dtcm"))) = { 0u, 1u };
/* Per-engine DC blocker on the NAM output (nam_dcb.h), indexed like g_inst; seeded settled with
 * the engine's level at silence when its warm-up ends. */
static nam_dcb_t g_nam_dcb[2] __attribute__((section(".dtcm")));
/* What each engine plays with, moved smoothly to its block's settings (in < 0: a fresh engine, which
 * takes them at once). */
typedef struct { float in, out, mix; } nam_gain_t;
static nam_gain_t g_nam_gain[2] __attribute__((section(".dtcm"))) = { { -1.0f, 0.0f, 0.0f }, { -1.0f, 0.0f, 0.0f } };

/* Engine `e` is at rest and can be played: its DC blocker starts from the level it has in silence. */
static void nam_engine_settled(uint8_t e) {
    float zero[2] = { 0.0f, 0.0f }, out[2];
    const float *ip[1] = { zero };
    float *op[1] = { out };
    nam_a2lite_process(&g_inst[e], ip, op, 2);
    nam_dcb_seed(&g_nam_dcb[e], out[1]);
    g_nam_gain[e].in = -1.0f;
    g_eng_valid[e]   = 1u;
}
static uint16_t g_sw_fade_pos    __attribute__((section(".dtcm"))) = 0u;   /* samples into SW_FADEOUT without the fade */
static float    g_sw_t           __attribute__((section(".dtcm"))) = 1.0f; /* fade phase (sw_fade.h) */
static uint8_t  g_cs_step        __attribute__((section(".dtcm"))) = 0u; /* next commit_step() */
static uint8_t  g_cs_hold        __attribute__((section(".dtcm"))) = 0u; /* SW_HOLDZERO after the commit */
static fx_reset_job_t g_cs_fx    __attribute__((section(".dtcm")));       /* trails off: effect memory clear */
static fx_ring_job_t  g_cs_ring  __attribute__((section(".dtcm")));       /* trails on: ring memory clear */
static uint8_t        g_cs_keep_rings __attribute__((section(".dtcm")));  /* rings the tails flow through */
static fx_gate_state_t g_cs_gate;     /* the outgoing preset's gate, handed to the incoming one */
static int8_t          g_cs_gate_ok;  /* 1 = g_cs_gate holds a running gate's state */
static uint8_t  g_sw_pending_nam1_ready __attribute__((section(".dtcm"))) = 1u;
static uint8_t  g_sw_pending_nam2_ready __attribute__((section(".dtcm"))) = 0u;
static uint8_t  g_sw_reload_n1   __attribute__((section(".dtcm"))) = 0u;
static uint8_t  g_sw_reload_n1_cap __attribute__((section(".dtcm"))) = DSP_CAP_NONE;
static cap_id_t g_sw_reload_n1_id __attribute__((section(".dtcm"))) = CAP_ID_NONE;
static uint8_t  g_sw_reload_n2   __attribute__((section(".dtcm"))) = 0u;
static uint8_t  g_sw_reload_n2_cap __attribute__((section(".dtcm"))) = DSP_CAP_NONE;
static cap_id_t g_sw_reload_n2_id __attribute__((section(".dtcm"))) = CAP_ID_NONE;

/* Snapshot of OLD preset's audio chain held during SW_PREWARM & SW_FADEOUT so g_dsp updates UI/LEDs
 * immediately at t=0 while audio smoothly fades the OLD preset down to exact 0.0 before swapping!
 * A switch without the fade holds it through SW_COMMIT too, and ends on it (g_sw_glide). */
static fx_block_t  g_aud_fx[FX_NUM_BLOCKS]    __attribute__((section(".dtcm")));
static uint8_t     g_aud_order[FX_NUM_BLOCKS] __attribute__((section(".dtcm")));
static uint8_t     g_aud_lanes[FX_NUM_BLOCKS] __attribute__((section(".dtcm")));
static split_cfg_t    g_aud_split                __attribute__((section(".dtcm")));
static env_trig_cfg_t g_aud_env_trig             __attribute__((section(".dtcm")));
static const env_trig_cfg_t *g_et_cfg            __attribute__((section(".dtcm")));
static const float *g_dry_sc                     __attribute__((section(".dtcm")));
static uint8_t     g_aud_nam1_ready           __attribute__((section(".dtcm"))) = 1u;
static uint8_t     g_aud_nam2_ready           __attribute__((section(".dtcm"))) = 0u;
static uint8_t     g_sw_pending_cab1_ir       __attribute__((section(".dtcm"))) = CAB_IR_NONE;
static uint8_t     g_sw_pending_cab2_ir       __attribute__((section(".dtcm"))) = CAB_IR_NONE;
static uint8_t     g_sw_reload_irs            __attribute__((section(".dtcm"))) = 0u;
static uint8_t     g_sw_nam_cal               __attribute__((section(".dtcm"))) = 0u; /* the commit sets the NAM levels (nam_cal_live) */
static float      g_aud_out_gain             __attribute__((section(".dtcm"))) = 1.0f;
static uint16_t   g_aud_preset_flags         __attribute__((section(".dtcm"))) = 0u;
static uint8_t    g_aud_out_vol[FX_NUM_BLOCKS] __attribute__((section(".dtcm")));
static uint8_t    g_aud_ext_p[FX_NUM_BLOCKS][4] __attribute__((section(".dtcm")));

/* A switch without the fade (sw_carry.h): the blocks in g_sw_carry play on, the others fade on their own.
 * SW_FADEOUT waits for the ones that go, SW_COMMIT puts the new preset in place around the carried ones,
 * which the snapshot above keeps playing, and in SW_FADEIN the new ones come in while the carried ones
 * move to their new settings (g_sw_glide, blocks left). */
static uint8_t     g_sw_seamless  __attribute__((section(".dtcm"))) = 0u;
static uint8_t     g_sw_can_carry __attribute__((section(".dtcm"))) = 0u; /* planned, from SW_FADEOUT on */
static uint8_t     g_sw_blend     __attribute__((section(".dtcm"))) = 0u; /* 1, 2: that NAM block changes its NAM by a blend */
static uint16_t    g_sw_carry     __attribute__((section(".dtcm"))) = 0u;
static uint8_t     g_sw_glide     __attribute__((section(".dtcm"))) = 0u;
static swc_chain_t g_sw_was       __attribute__((section(".dtcm")));      /* the chain heard now, described */
static uint8_t     g_sw_was_ir[2] __attribute__((section(".dtcm")));      /* ... and its IRs (pool index) */
static uint8_t     g_sw_nam_tag[2] __attribute__((section(".dtcm")));     /* per NAM block of the new preset: SW_NAM_* or its engine */
#define SW_NAM_NONE       0xFEu /* no capture */
#define SW_NAM_NOT_PLAYED 0xFFu /* a capture the old preset isn't playing in that block */
#define SW_DROP_SAMPLES   240u  /* a block's way out (FX_ONOFF_STEP) */
#define SW_GLIDE_BLOCKS   (20u * DSP_BLK_PER_MS) /* short of a knob's steps being heard */
/* A NAM taking over from another (nam_blend.h). The old one's engine keeps its block's settings from
 * SW_FADEOUT on; the new preset's NAMs get their engines at the end of the commit, and then both play. */
typedef struct {
    nam_gain_t gain;    /* the old NAM's */
    uint8_t    on;
    uint8_t    unit;    /* NAM block, 0 or 1 */
    uint8_t    from;    /* the old NAM's engine */
    uint8_t    dly_cc;  /* its align delay */
    uint8_t    keep;    /* `from` plays on, unheard, for the next switch: that one wants it back */
    uint16_t   pos;     /* samples both have played */
} nam_blend_t;
static nam_blend_t g_blend         __attribute__((section(".dtcm")));
static uint8_t     g_late_due      __attribute__((section(".dtcm"))) = 0u; /* late_arm() once the blend is done */
static uint32_t    g_blk_cyc_peak  __attribute__((section(".dtcm"))) = 0u; /* the longest recent block */
static uint32_t    g_nam_cyc       __attribute__((section(".dtcm"))) = 0u; /* one NAM's share of the last one */
#define CYC_PER_FRAME  12500u /* 600 MHz, 48 kHz */
#define BLK_CYC_BUDGET ((uint32_t)DSP_BLOCK_SIZE * CYC_PER_FRAME) /* a block's time */
static inline int nam_blending(void) {
    return g_blend.on && g_blend.from != (g_blend.unit ? g_nam2_eng : g_nam1_eng);
}
static inline int sw_carried(uint8_t blk) { return g_sw_seamless && ((g_sw_carry >> blk) & 1u); }
/* The old preset's snapshot is what plays, not g_dsp */
static inline int sw_old_plays(void) {
    return g_sw_state == SW_PREWARM || g_sw_state == SW_FADEOUT || (g_sw_state == SW_COMMIT && g_sw_seamless);
}
static float      g_out_gain_slew            __attribute__((section(".dtcm"))) = 1.0f;
static float      g_out_gain_lead            __attribute__((section(".dtcm"))) = 1.0f; /* the slew's first stage */
static float      g_in_trim_slew             __attribute__((section(".dtcm"))) = 1.0f;
static float      g_in_trim_lead             __attribute__((section(".dtcm"))) = 1.0f; /* the input trim slew's first stage */
/* Where the preset volume is applied: 0 = all at the output, 1 = before Delay/Reverb (see
 * volume_before_time_fx). Slewed so moving between the two never changes the level heard. */
static float      g_vol_split_slew           __attribute__((section(".dtcm"))) = 0.0f;
/* Bypass: phase of the fade between the rig (0) and the dry guitar (1), on the curve of sw_fade.h.
 * The rig plays on while it is bypassed: a NAM, cab or filter that stops and starts again meets its
 * own old audio, and that seam is a click after any fade, however smooth. */
static float      g_bypass_t                 __attribute__((section(".dtcm"))) = 0.0f;
static uint8_t    g_aud_bypass               __attribute__((section(".dtcm"))) = 0u; /* the old preset's, until it is silent */

/* Clickless block changes (fx.h, blk_change_step). Set to the blocks as they are when a preset is put in
 * place: the switch fade covers that.
 *   g_blk_on     on / off crossfade, 0 = off (dry) .. 1 = on;
 *   g_blk_run    the type and settings the audio runs: on a type change the old ones fade out first, and
 *                a knob that is turned glides (fx_run.h);
 *   g_blk_prime  blocks an effect that reads its own past runs unheard before it fades in, so old audio
 *                left in its memory never meets the new one (a seam there clicks after the fade). Its input
 *                ramps in over the first 5 ms, and a chorus / flanger line starts cleared: its feedback
 *                would carry the seam past any reasonable number of blocks. */
static float      g_blk_on[FX_NUM_BLOCKS]    __attribute__((section(".dtcm")));
static fx_run_t   g_blk_run[FX_NUM_BLOCKS]   __attribute__((section(".dtcm")));
static uint16_t   g_blk_prime[FX_NUM_BLOCKS] __attribute__((section(".dtcm")));

#ifdef __arm__
static __attribute__((noinline, optimize("Os"))) uint16_t blk_prime_blocks(uint8_t blk, uint8_t cat, uint8_t sub) {
#else
static __attribute__((noinline)) uint16_t blk_prime_blocks(uint8_t blk, uint8_t cat, uint8_t sub) {
#endif
    const uint16_t scale = (uint16_t)DSP_BLK_PER_MS;
    if (blk == FX_CAB1 || blk == FX_CAB2) return (uint16_t)(22u * scale);            /* the IR's first ~1000 taps */
    if (blk == FX_NAM1 || blk == FX_NAM2) return (uint16_t)(5u * scale);             /* only the input ramp: they start settled */
    if (cat == FXCAT_MOD) return (sub == FXMOD_STEREO_EXPANDER) ? 0u : (uint16_t)(22u * scale);
    if (cat == FXCAT_MOD2) return (uint16_t)(22u * scale);                           /* MOD_BUF_LEN, 1024 samples */
    if (cat == FXCAT_PITCH || cat == FXCAT_ACOUSTIC) return (uint16_t)(43u * scale); /* half of PITCH_BUF_LEN */
    if (cat == FXCAT_EXT && sub == FXEXT_DOUBLER) return (uint16_t)(6u * scale);
    return 0u;
}

/* The blocks of the preset just put in place: as they are behind the switch fade; without the fade the
 * carried ones play on, and the others come in from off. */
static __attribute__((noinline)) void blk_changes_snap(const fx_block_t *fx) {
    for (uint8_t b = 0; b < FX_NUM_BLOCKS; b++) {
        if (sw_carried(b)) continue;
        const fx_block_t *f = &fx[b];
        const int on = f->enabled && !g_sw_seamless;
        g_blk_on[b]    = on ? 1.0f : 0.0f;
        fx_run_set(&g_blk_run[b], f);
        g_blk_prime[b] = on ? 0u : blk_prime_blocks(b, fx_effective_cat(b, f->model), fx_sub_model(f->model));
    }
}
/* Output modes (v1.3.51): amp share of USB L/R, Headphones L/R, Headphones level, USB level.
 * Set in dsp_init: a .data initialiser isn't loaded on every boot path, and a
 * NaN here never slews back (it played as permanent USB silence). */
static float      g_out_w[6];

/* Last active Delay & Reverb parameters for Spillover / Trails */
static fx_run_t   g_last_dly_cfg[FX_TIME_INSTANCES] __attribute__((section(".dtcm")));
static fx_run_t   g_last_rev_cfg[FX_TIME_INSTANCES] __attribute__((section(".dtcm")));

/* Which Delay / Reverb / Pitch instance each block runs on in the current block (0, 1, or
 * TIME_INST_NONE for a third one, which is skipped: the app never makes one). By slot order,
 * so a block keeps its instance (and its tail) when the chain is reordered or a preset with its
 * delay in another slot comes in. */
static uint8_t g_time_inst[FX_NUM_BLOCKS];
static uint8_t g_dly_pref_inst __attribute__((section(".dtcm")));
static uint8_t g_rev_pref_inst __attribute__((section(".dtcm")));

static dsp_state_t g_dsp __attribute__((section(".dtcm")));

static inline void run_looper_with_crossfade(uint8_t run_pos) {
    float tgt = (g_dsp.looper_pos == run_pos) ? 1.0f : 0.0f;
    float mix = g_looper_mix;
    if (mix >= 0.999f && tgt == 1.0f) {
        looper_process_block(g_buf_l, g_buf_r, DSP_BLOCK_SIZE);
    } else {
        float lp_l[DSP_MAX_BLOCK_SIZE], lp_r[DSP_MAX_BLOCK_SIZE];
        for (int i = 0; i < DSP_BLOCK_SIZE; i++) { lp_l[i] = g_buf_l[i]; lp_r[i] = g_buf_r[i]; }
        looper_process_block(lp_l, lp_r, DSP_BLOCK_SIZE);
        for (int i = 0; i < DSP_BLOCK_SIZE; i++) {
            mix += 0.02f * (tgt - mix);
            g_buf_l[i] = g_buf_l[i] * (1.0f - mix) + lp_l[i] * mix;
            g_buf_r[i] = g_buf_r[i] * (1.0f - mix) + lp_r[i] * mix;
        }
        if (tgt == 1.0f && mix > 0.999f) mix = 1.0f;
        if (tgt == 0.0f && mix < 0.001f) {
            mix = 0.0f;
            g_looper_run_pos = g_dsp.looper_pos;
        }
        g_looper_mix = mix;
    }
}

static spill_t     g_tails                       __attribute__((section(".dtcm")));
#define TAIL_LOAD_BLOCKS 4u  /* a cab spreads its work over 4 blocks */
#ifdef DSP_RUNTIME_AUDIO_MODE
#define TAIL_FITS        (DSP_IS_LOW_LATENCY ? ((BLK_CYC_BUDGET * 4u) / 5u) : (BLK_CYC_BUDGET - BLK_CYC_BUDGET / 10u))
#define TAIL_ON_TIME     (DSP_IS_LOW_LATENCY ? (3u * (uint32_t)DSP_BLOCK_SIZE) : (2u * (uint32_t)DSP_BLOCK_SIZE))
#elif DSP_BLOCK_SIZE <= 12
#define TAIL_FITS        ((BLK_CYC_BUDGET * 4u) / 5u) /* 80% ceiling in Low Latency */
#define TAIL_ON_TIME     (3u * DSP_BLOCK_SIZE) /* frames the DAC holds when a block starts on time (codec.c: 48 - 12) */
#else
#define TAIL_FITS        (BLK_CYC_BUDGET - BLK_CYC_BUDGET / 10u) /* the converters and USB take ~7 % next to it */
#define TAIL_ON_TIME     (2u * DSP_BLOCK_SIZE) /* frames the DAC holds when a block starts on time (codec.c) */
#endif
static uint32_t    g_cyc_last[TAIL_LOAD_BLOCKS]  __attribute__((section(".dtcm")));
static uint8_t     g_cyc_at                      __attribute__((section(".dtcm")));

static uint32_t g_time_fx_sig = 0u;
static uint8_t  g_time_fx_sig_ok = 0u;

static inline uint32_t time_fx_signature(const fx_block_t *fx, const mtap_cfg_t *mt) {
    static const uint8_t slots[FX_ASSIGNABLE_SLOTS] = {
        FX_GATE, FX_COMP, FX_DRIVE, FX_EQ, FX_MOD, FX_DELAY, FX_REVERB, FX_PITCH, FX_FILTER, FX_MOD2
    };
    uint32_t h = (fx == g_aud_fx) ? 0x9E3779B9u : 0x517CC1B7u;
    uint32_t meta = ((uint32_t)g_dsp.trails_en)
                  | ((uint32_t)g_dly_pref_inst << 2)
                  | ((uint32_t)g_rev_pref_inst << 4)
                  | ((uint32_t)(fx_delay_has_tail(0) ? 1u : 0u) << 6)
                  | ((uint32_t)(fx_delay_has_tail(1) ? 1u : 0u) << 7)
                  | ((uint32_t)mt->magic << 8);
    h = (h ^ meta) * 16777619u;
    for (int s = 0; s < FX_ASSIGNABLE_SLOTS; s++) {
        const fx_block_t *b = &fx[slots[s]];
        uint32_t v = ((uint32_t)b->model) | ((uint32_t)b->enabled << 8) | ((uint32_t)b->p[0] << 16);
        h = (h ^ v) * 16777619u;
    }
    for (int k = 0; k < FX_TIME_INSTANCES; k++) {
        uint32_t v = ((uint32_t)g_last_dly_cfg[k].model) | ((uint32_t)g_last_dly_cfg[k].p[0] << 8)
                   | ((uint32_t)mt->u[k].block << 16) | ((uint32_t)mt->u[k].flags << 24);
        h = (h ^ v) * 16777619u;
        if (mt->u[k].block != MTAP_BLOCK_NONE) {
            for (unsigned t = 0u; t < MTAP_TAPS; t++) {
                uint32_t tv1 = ((uint32_t)mt->u[k].tap[t].time_hi << 8) | mt->u[k].tap[t].time_lo;
                uint32_t tv2 = ((uint32_t)mt->u[k].tap[t].fb_cc << 16)
                             | ((uint32_t)mt->u[k].tap[t].pan_cc << 8)
                             | (uint32_t)mt->u[k].tap[t].lvl_cc;
                h = (h ^ tv1) * 16777619u;
                h = (h ^ tv2) * 16777619u;
            }
        }
    }
    return h;
}

__attribute__((noinline, optimize("Os")))
static void assign_time_fx_instances_slow(const fx_block_t *fx, const mtap_cfg_t *mt) {
    spillover_assign_time_fx(fx, mt, g_dsp.trails_en, g_last_dly_cfg,
                             g_dly_pref_inst, g_rev_pref_inst, g_time_inst);
}

static inline void assign_time_fx_instances(const fx_block_t *fx, const mtap_cfg_t *mt) {
    uint32_t sig = time_fx_signature(fx, mt);
    if (g_time_fx_sig_ok && sig == g_time_fx_sig) return;
    assign_time_fx_instances_slow(fx, mt);
    g_time_fx_sig = sig;
    g_time_fx_sig_ok = 1u;
}

/* ---- Tempo sync, per slot (v1.3.52). Cold: none of it runs at audio rate. ---- */
COLD_TEXT static void tempo_cfg_default(tempo_cfg_t *t) {
    memset(t, 0, sizeof(*t)); /* TEMPO_FREE everywhere */
    t->magic = TEMPO_CFG_MAGIC;
}

/* Slot's tempo sync as dsp_select_slot puts it live (defaults for flash saved by older firmware). */
COLD_TEXT static void tempo_slot_read(int slot, tempo_cfg_t *out) {
    if (g_ps_slots[slot].tempo.magic == TEMPO_CFG_MAGIC) {
        *out = g_ps_slots[slot].tempo;
        for (int i = 0; i < FX_NUM_BLOCKS; i++) out->div[i] = tempo_div_valid(out->div[i]);
        out->rsv = 0u;
    } else {
        tempo_cfg_default(out);
    }
}

COLD_TEXT static void tempo_slot_load(int slot) {
    tempo_slot_read(slot, &g_dsp.tempo);
    g_ps_slots[slot].tempo = g_dsp.tempo;
}

COLD_TEXT static void tempo_slot_save(int slot) { g_ps_slots[slot].tempo = g_dsp.tempo; }
COLD_TEXT static void tempo_slot_clear(int slot) { tempo_cfg_default(&g_ps_slots[slot].tempo); }
COLD_TEXT static void tempo_slot_copy(int src, int dst) { g_ps_slots[dst].tempo = g_ps_slots[src].tempo; }

COLD_TEXT static void tempo_init_all(void) {
    if (g_ps_slots) {
        for (int i = 0; i < DSP_NUM_SLOTS; i++) tempo_cfg_default(&g_ps_slots[i].tempo);
    }
    tempo_cfg_default(&g_dsp.tempo);
    g_dsp.bpm_x10 = (uint16_t)TEMPO_X10_DEFAULT;
}
static float g_meter_in_hold  = 0.0f;
static float g_meter_out_hold = 0.0f;
static float g_meter_blk_hold[FX_NUM_BLOCKS] = { 0.0f };
/* Global Output Limiter runtime state (v1.3.60, #46). */
static float    g_out_lim_ceil    = 0.89125f; /* -1.0 dBFS default (CC 117) */
static float    g_out_lim_g       = 1.0f;
static uint16_t g_out_lim_hold    = 0u;
static float    g_meter_lim_min_g = 1.0f;
/* Per-preset OUTPUT block 180 deg phase invert crossfade state (v1.4.37: +1.0 <-> -1.0 over 5 ms). */
static float    g_out_phase_g     = 1.0f;
/* Global TRS balanced mono crossfade state (v1.4.43, #202: 0.0 stereo <-> 1.0 balanced mono over 5 ms). */
static float    g_out_bal_g       = 0.0f;
/* Separate global L/R analog output trim slew state (v1.4.45, #197: 1.0f unity default). */
static float    g_out_lr_gl       = 1.0f;
static float    g_out_lr_gr       = 1.0f;

/* DSP -> USB Audio IN: 24-bit samples (right-justified in int32), 256 frames (5.3 ms; UAC1
 * keeps at most 192, UAC2 about 1 ms). Single producer (the DSP) and single consumer (the UAC1
 * poll or the UAC2 interrupt), hence the volatile indices. */
#define TX_RING_FRAMES 256u
#define TX_RING_MASK   (TX_RING_FRAMES - 1u)
static int32_t  g_ring_l[TX_RING_FRAMES] __attribute__((section(".dtcm")));
static int32_t  g_ring_r[TX_RING_FRAMES] __attribute__((section(".dtcm")));
#ifdef TONEX_PEDAL_IK129
static int32_t  g_ring_di[TX_RING_FRAMES] __attribute__((section(".dtcm")));
#endif
static volatile uint32_t g_ring_wr = 0;
static volatile uint32_t g_ring_rd = 0;
#define TX_FULL_SCALE 8388352.0f /* 2^23 - 256: the same headroom the 16-bit path had (32760) */

/* Stereo float ring buffer from USB Audio OUT (Windows Speakers) -> DSP/Headphones (512 frames) */
#define RING_FRAMES 512u
#define RING_MASK   (RING_FRAMES - 1u)
static float    g_usb_rx_l[RING_FRAMES] __attribute__((section(".dtcm")));
static float    g_usb_rx_r[RING_FRAMES] __attribute__((section(".dtcm")));
static volatile uint32_t g_usb_rx_wr = 0;
static volatile uint32_t g_usb_rx_rd = 0;
static usb_mono_t g_usb_mono;
static int      g_hw_clock_seen = 0;

/* ============================================================================
 * Built-in 3-Voice Karplus-Strong Electric Guitar DI Riff Synth (test_riff, was route_mode 2)
 * Produces realistic plucked electric guitar power chords, palm-muted chugs,
 * and single-note rock phrases at calibrated guitar DI level (~-18 dBFS RMS)
 * so users can audition any NAM A2-Lite amp capture without plugging a guitar.
 * ============================================================================ */
#define KS_MAX_LEN 640u
#define KS_VOICES  3

typedef struct {
    float    buf[KS_MAX_LEN];
    uint32_t idx;
    uint32_t len;
    float    frac;
    float    prev_s;
    float    lp_y;
    float    damp;      /* 0.997 open ring, 0.980 palm mute, 0.935 hand mute */
    float    bright;    /* 0.48 open bright, 0.18 palm mute dark */
    int      active;
    int      delay_rem; /* strum delay in samples before plucking */
    float    pend_freq;
    float    pend_vel;
    float    pend_damp;
    float    pend_bright;
} ks_voice_t;

#ifdef __arm__
static ks_voice_t *g_ks;
#else
static ks_voice_t g_ks_host[KS_VOICES];
static ks_voice_t * const g_ks = g_ks_host;
#endif
static uint32_t   g_ks_rng        = 0x13579BDFu;
static uint32_t   g_ks_step_samp  = 0;
static uint32_t   g_ks_step_idx   = 0;
static float      g_ks_dc_x1      = 0.0f;
static float      g_ks_dc_y1      = 0.0f;
static float      g_ks_pk_lp1     = 0.0f;
static float      g_ks_pk_lp2     = 0.0f;
static int        g_ks_inited     = 0;

static inline float ks_rand_signed(void) {
    uint32_t x = g_ks_rng;
    x ^= x << 13;
    x ^= x >> 17;
    x ^= x << 5;
    g_ks_rng = x;
    return (float)(int32_t)x * (1.0f / 2147483648.0f);
}

COLD_TEXT static void ks_trigger_now(ks_voice_t *v, float freq_hz, float vel, float damp, float bright) {
    float exact_len = 48000.0f / freq_hz;
    if (exact_len < 40.0f) exact_len = 40.0f;
    if (exact_len > (float)(KS_MAX_LEN - 2u)) exact_len = (float)(KS_MAX_LEN - 2u);
    uint32_t L = (uint32_t)exact_len;
    v->len    = L;
    v->frac   = exact_len - (float)L;
    v->idx    = 0;
    v->damp   = damp;
    v->bright = bright;
    v->active = 1;

    /* Generate warm pick-filtered noise burst */
    float lp = 0.0f;
    float mean = 0.0f;
    for (uint32_t i = 0; i < L; i++) {
        float n = ks_rand_signed();
        lp += 0.38f * (n - lp);
        v->buf[i] = lp;
    }

    /* Pick-position comb filter (~18% from bridge = classic bridge humbucker bite) */
    uint32_t ppos = L / 5u;
    if (ppos < 4u) ppos = 4u;
    for (int i = (int)L - 1; i >= (int)ppos; i--) {
        v->buf[i] -= 0.72f * v->buf[i - (int)ppos];
    }

    /* Remove DC & scale by velocity */
    for (uint32_t i = 0; i < L; i++) mean += v->buf[i];
    mean /= (float)L;
    for (uint32_t i = 0; i < L; i++) {
        v->buf[i] = (v->buf[i] - mean) * vel;
    }
    v->prev_s = v->buf[L - 1u];
    v->lp_y   = v->buf[0];
}

static void ks_schedule(int voice, int delay_samp, float freq_hz, float vel, float damp, float bright) {
    if (voice < 0 || voice >= KS_VOICES) return;
    ks_voice_t *v = &g_ks[voice];
    if (delay_samp <= 0) {
        v->delay_rem = 0;
        ks_trigger_now(v, freq_hz, vel, damp, bright);
    } else {
        v->delay_rem   = delay_samp;
        v->pend_freq   = freq_hz;
        v->pend_vel    = vel;
        v->pend_damp   = damp;
        v->pend_bright = bright;
    }
}

static void ks_mute_all(float damp) {
    for (int i = 0; i < KS_VOICES; i++) {
        g_ks[i].delay_rem = 0;
        g_ks[i].damp   = damp;
        g_ks[i].bright = 0.14f;
    }
}

/* 32-step (4-bar, 8th notes @ ~130 BPM) E-minor rock/metal test riff */
typedef struct {
    uint8_t kind;   /* 0=hold, 1=open power chord, 2=palm-mute chug, 3=single note, 4=hand mute/rest */
    float   f0;     /* root frequency in Hz */
} riff_step_t;

static const riff_step_t TEST_RIFF[32] = {
    /* Bar 1: E5 open -> chug chug -> G5 -> chug -> A5 */
    { 1,  82.41f }, /* 0: E5 open */
    { 0,   0.00f }, /* 1: ring */
    { 2,  82.41f }, /* 2: E2 PM chug */
    { 2,  82.41f }, /* 3: E2 PM chug */
    { 1,  98.00f }, /* 4: G5 open */
    { 0,   0.00f }, /* 5: ring */
    { 2,  82.41f }, /* 6: E2 PM chug */
    { 1, 110.00f }, /* 7: A5 open */
    /* Bar 2: ring -> chug chug -> B5 A5 G5 E5 -> rest */
    { 0,   0.00f }, /* 8: ring */
    { 2,  82.41f }, /* 9: E2 PM chug */
    { 2,  82.41f }, /* 10: E2 PM chug */
    { 1, 123.47f }, /* 11: B5 open */
    { 1, 110.00f }, /* 12: A5 open */
    { 1,  98.00f }, /* 13: G5 open */
    { 1,  82.41f }, /* 14: E5 open */
    { 4,   0.00f }, /* 15: hand mute / rest */
    /* Bar 3: Single-note rock lead phrase (E3 G3 A3 B3 - A3 G3 E3) */
    { 3, 164.81f }, /* 16: E3 */
    { 3, 196.00f }, /* 17: G3 */
    { 3, 220.00f }, /* 18: A3 */
    { 3, 246.94f }, /* 19: B3 */
    { 0,   0.00f }, /* 20: ring */
    { 3, 220.00f }, /* 21: A3 */
    { 3, 196.00f }, /* 22: G3 */
    { 3, 164.81f }, /* 23: E3 */
    /* Bar 4: C5 -> D5 -> E5 big ring-out -> rest */
    { 1, 130.81f }, /* 24: C5 open */
    { 0,   0.00f }, /* 25: ring */
    { 1, 146.83f }, /* 26: D5 open */
    { 0,   0.00f }, /* 27: ring */
    { 1,  82.41f }, /* 28: E5 open */
    { 0,   0.00f }, /* 29: ring */
    { 0,   0.00f }, /* 30: ring */
    { 4,   0.00f }, /* 31: hand mute / rest */
};

COLD_TEXT static void ks_advance_step(void) {
    const riff_step_t *st = &TEST_RIFF[g_ks_step_idx & 31u];
    g_ks_step_idx = (g_ks_step_idx + 1u) & 31u;

    if (st->kind == 1) {
        /* Strumed 3-string power chord (Root + 5th + Octave) with realistic downstroke stagger */
        ks_schedule(0,   0, st->f0,        0.55f, 0.9978f, 0.46f);
        ks_schedule(1, 360, st->f0 * 1.5f, 0.46f, 0.9974f, 0.44f);
        ks_schedule(2, 720, st->f0 * 2.0f, 0.36f, 0.9970f, 0.42f);
    } else if (st->kind == 2) {
        /* Tight palm-muted chug (Root + quiet 5th, fast muted decay) */
        ks_mute_all(0.95f);
        ks_schedule(0,   0, st->f0,        0.65f, 0.9860f, 0.22f);
        ks_schedule(1, 220, st->f0 * 1.5f, 0.35f, 0.9820f, 0.18f);
        g_ks[2].active = 0;
    } else if (st->kind == 3) {
        /* Single articulated lead note */
        ks_mute_all(0.94f);
        ks_schedule(0, 0, st->f0, 0.52f, 0.9972f, 0.48f);
        g_ks[1].active = 0;
        g_ks[2].active = 0;
    } else if (st->kind == 4) {
        /* Clean palm stop */
        ks_mute_all(0.92f);
    }
}

COLD_TEXT static void ks_generate_48(float out[DSP_MAX_BLOCK_SIZE]) {
    if (!g_ks) {
        memset(out, 0, sizeof(float) * (size_t)DSP_BLOCK_SIZE);
        return;
    }
    if (!g_ks_inited) {
        memset(g_ks, 0, sizeof(ks_voice_t) * KS_VOICES);
        g_ks_step_samp = 0;
        g_ks_step_idx  = 0;
        g_ks_dc_x1 = g_ks_dc_y1 = 0.0f;
        g_ks_pk_lp1 = g_ks_pk_lp2 = 0.0f;
        g_ks_inited = 1;
        ks_advance_step();
    }

    const uint32_t STEP_LEN = 11040u; /* 230 ms = 8th note @ 130.4 BPM */
    for (int n = 0; n < DSP_BLOCK_SIZE; n++) {
        if (++g_ks_step_samp >= STEP_LEN) {
            g_ks_step_samp = 0;
            ks_advance_step();
        }

        float mix = 0.0f;
        for (int v = 0; v < KS_VOICES; v++) {
            ks_voice_t *s = &g_ks[v];
            if (s->delay_rem > 0) {
                if (--s->delay_rem == 0) {
                    ks_trigger_now(s, s->pend_freq, s->pend_vel, s->pend_damp, s->pend_bright);
                }
            }
            if (!s->active) continue;

            uint32_t i0 = s->idx;
            uint32_t i1 = i0 + 1u;
            if (i1 >= s->len) i1 = 0;

            /* Linear fractional delay read for exact guitar pitch */
            float x = s->buf[i0] + s->frac * (s->buf[i1] - s->buf[i0]);

            /* 1-pole string brightness filter + decay */
            float lp = s->lp_y + s->bright * (0.5f * (x + s->prev_s) - s->lp_y);
            s->prev_s = x;
            s->lp_y   = lp;
            s->buf[i0] = lp * s->damp;

            s->idx = i1;
            mix += x;
        }

        /* Electric guitar pickup warmth (gentle 2-pole ~4.5 kHz LP) + DC blocker */
        g_ks_pk_lp1 += 0.45f * (mix - g_ks_pk_lp1);
        g_ks_pk_lp2 += 0.45f * (g_ks_pk_lp1 - g_ks_pk_lp2);
        float y = g_ks_pk_lp2 - g_ks_dc_x1 + 0.995f * g_ks_dc_y1;
        g_ks_dc_x1 = g_ks_pk_lp2;
        g_ks_dc_y1 = y;

        /* Calibrated electric guitar DI level (~0.25 peak) */
        out[n] = y * 0.42f;
    }
}

static inline float fast_abs(float x) { return (x < 0.0f) ? -x : x; }

/* Input gain curve: norm 0..1 -> 0.25x (-12dB) at 0, 1.0x at 0.5, 4.0x (+12dB) at 1.0 */
static inline float input_gain_curve(float norm) {
    if (norm <= 0.5f) {
        return 0.25f + norm * 1.5f;
    } else {
        float t = (norm - 0.5f) * 2.0f;
        return 1.0f + t * t * 3.0f;
    }
}

/* Soft limiter: Pade approximant of tanh(x), clamped smoothly to [-1, 1] */
static inline float soft_clip(float x) {
    if (x > 2.5f) return 1.0f;
    if (x < -2.5f) return -1.0f;
    float x2 = x * x;
    return x * (27.0f + x2) / (27.0f + 9.0f * x2);
}

/* IEEE-754 bit-level finite check (100% immune to -ffast-math!) */
static inline int is_finite_f32(float x) {
    union { float f; uint32_t u; } v = { x };
    return ((v.u & 0x7F800000u) != 0x7F800000u);
}

/* Transparent top-5% stereo limiter with NaN/Inf protection: 100% bit-clean linear for |x| <= 0.95,
 * smooth asymptotic knee from 0.95..0.999, and guaranteed 0.0f if NaN/Inf ever occurs! */
static inline float limit_clean(float x) {
    if (!is_finite_f32(x)) return 0.0f;
    if (x > 0.95f) {
        float t = (x - 0.95f) * (1.0f / 0.049f);
        return 0.95f + 0.049f * (t / (1.0f + t));
    }
    if (x < -0.95f) {
        float t = (-x - 0.95f) * (1.0f / 0.049f);
        return -0.95f - 0.049f * (t / (1.0f + t));
    }
    return x;
}

static void copy_name(char dst[20], const char *src) {
    int i = 0;
    if (src) {
        while (i < 19 && src[i]) { dst[i] = src[i]; i++; }
    }
    while (i < 20) dst[i++] = '\0';
}

static inline uint8_t f_to_u7(float v) {
    if (v <= 0.0f) return 0u;
    if (v >= 1.0f) return 127u;
    return (uint8_t)(v * 127.0f + 0.5f);
}

static void init_default_split(split_cfg_t *sp, uint8_t lanes[FX_NUM_BLOCKS]) {
    sp->enabled    = 0u;   /* Default: Serial mode (zero clutter until user enables Split A/B!) */
    sp->split_type = 0u;   /* Y-Split */
    sp->xover_cc   = 44u;  /* ~350 Hz crossover when switched to Crossover mode */
    sp->level_a    = 96u;  /* 0.0 dB */
    sp->level_b    = 96u;  /* 0.0 dB */
    sp->pan_a      = 64u;  /* Center */
    sp->pan_b      = 64u;  /* Center */
    sp->flags      = 0u;   /* Phase 0 deg */
    sp->blend_cc   = 64u;  /* 100% A + 100% B equal blend */

    /* Musical default lanes when user turns Split ON:
     * PRE:  Gate, Comp, Pitch, Filter, Drive
     * A:    NAM1, CAB1, EQ
     * B:    NAM2, CAB2
     * POST: Mod1, Mod2, Delay, Reverb */
    lanes[FX_GATE]   = LANE_PRE;
    lanes[FX_COMP]   = LANE_PRE;
    lanes[FX_PITCH]  = LANE_PRE;
    lanes[FX_FILTER] = LANE_PRE;
    lanes[FX_DRIVE]  = LANE_PRE;
    lanes[FX_NAM1]   = LANE_A;
    lanes[FX_CAB1]   = LANE_A;
    lanes[FX_EQ]     = LANE_A;
    lanes[FX_NAM2]   = LANE_B;
    lanes[FX_CAB2]   = LANE_B;
    lanes[FX_MOD]    = LANE_POST;
    lanes[FX_MOD2]   = LANE_POST;
    lanes[FX_DELAY]  = LANE_POST;
    lanes[FX_REVERB] = LANE_POST;
}

static void init_default_fx_chain(preset_slot_t *s) {
    /* Default 14-slot freely reorderable order:
     * Gate -> Comp -> Pitch -> Filter -> Drive -> NAM2 -> NAM1 -> CAB1 -> CAB2 -> EQ -> Mod1 -> Mod2 -> Delay -> Reverb */
    static const uint8_t DEF_ORDER[FX_NUM_BLOCKS] = {
        FX_GATE, FX_COMP, FX_PITCH, FX_FILTER, FX_DRIVE, FX_NAM2, FX_NAM1,
        FX_CAB1, FX_CAB2, FX_EQ, FX_MOD, FX_MOD2, FX_DELAY, FX_REVERB
    };
    for (int i = 0; i < FX_NUM_BLOCKS; i++) s->chain_order[i] = DEF_ORDER[i];
    init_default_split(&s->split, s->block_lane);
    cab_ir_default_mic(&s->cab_mic[0], 0);
    cab_ir_default_mic(&s->cab_mic[1], 1);

    /* Sensible musical starting parameters: { enabled, model, { p0, p1, p2, p3 } } */
    s->fx[FX_GATE]   = (fx_block_t){ 0, 0, { 38, 32, 24,  0 } }; /* Classic Gate */
    s->fx[FX_COMP]   = (fx_block_t){ 0, 0, { 56, 48, 20, 56 } }; /* Optical Smooth Comp */
    s->fx[FX_DRIVE]  = (fx_block_t){ 0, 0, { 42, 68, 72,  0 } }; /* TS808 Overdrive */
    s->fx[FX_NAM1]   = (fx_block_t){ 1, 0, { 64, 64, 127, 0 } }; /* Primary NAM A2-Lite Amp ON */
    s->fx[FX_NAM2]   = (fx_block_t){ 0, 0, { 64, 64, 127, 0 } }; /* Optional 2nd NAM A2-Lite */
    s->fx[FX_EQ]     = (fx_block_t){ 1, 0, { 64, 64, 64, 64 } }; /* Flat 3-Band Amp Stack ON */
    s->fx[FX_MOD]    = (fx_block_t){ 0, 0, { 28, 52, 48, 24 } }; /* Lush Stereo Chorus */
    s->fx[FX_DELAY]  = (fx_block_t){ 0, 1, { 46, 46, 36, 72 } }; /* Stereo Ping-Pong Delay (~371 ms) */
    s->fx[FX_REVERB] = (fx_block_t){ 0, 0, { 62, 54, 34, 96 } }; /* Wide Stereo Hall Reverb */
    s->fx[FX_PITCH]  = (fx_block_t){ 0, 0, { 72, 108, 92, 48 } }; /* Poly Octave Down (-1 Oct) */
    s->fx[FX_FILTER] = (fx_block_t){ 0, 0, { 68, 78, 64, 108 } }; /* Funky Auto-Wah (Env Up) */
    s->fx[FX_MOD2]   = (fx_block_t){ 0, 0, { 34, 72, 64, 56 } }; /* 4-Stage Phaser (Phase 90) */
    s->fx[FX_CAB1]   = (fx_block_t){ 0, 1, { 36, 98, 64,  0 } }; /* Cab IR #1 (4x12 V30, bypassed by default) */
    s->fx[FX_CAB2]   = (fx_block_t){ 0, 2, { 36, 98, 64,  0 } }; /* Cab IR #2 (2x12 Greenback, bypassed by default) */
}

/* Only the (cold) upload / slot-write paths make a new slot */
COLD_TEXT static void init_default_slot_params(preset_slot_t *s, uint8_t color, const char *name) {
    s->gain         = 0.5f;
    s->bass         = 0.5f;
    s->mid          = 0.5f;
    s->treble       = 0.5f;
    s->volume       = 0.5f;
    s->color_idx    = color;
    s->bypass       = 0;
    s->route_mode   = OR_NEW; /* both outputs Global */
    s->nam1_cap_idx = DSP_CAP_NONE;
    s->nam2_cap_idx = DSP_CAP_NONE;
    s->cab1_ir_idx  = CAB_IR_NONE;
    s->cab2_ir_idx  = CAB_IR_NONE;
    init_default_fx_chain(s);
    copy_name(s->name, name);
}

void dsp_set_draft_bits(const uint32_t bits[DSP_SLOT_MASK_WORDS]) {
    g_unsaved_cal.draft = bits;
}

COLD_TEXT void dsp_unsaved_edits_begin(int slot) {
    if (slot >= 0 && slot < DSP_NUM_SLOTS) unsaved_cal_drop(&g_unsaved_cal, slot);
}

/* Loads and clears on the preset that's playing are edits: what's saved in its slot (block on/off, cab
 * model) stays until Save, like every other setting. */
static inline int is_live(int slot) { return g_dsp.active_slot == (uint8_t)slot; }

/* A Custom cab whose IR is gone plays a factory one. */
static void cab_without_ir(fx_block_t fx[FX_NUM_BLOCKS], int cab_unit) {
    fx_block_t *cab = &fx[cab_unit == 0 ? FX_CAB1 : FX_CAB2];
    if (cab->model == CAB_MODEL_CUSTOM) cab->model = (cab_unit == 0) ? CAB_MODEL_MESA_412_V30 : CAB_MODEL_MARSH_412_GB;
}

COLD_TEXT static int cap_in_use_by_other(uint8_t idx, int slot) {
    if (!g_ps_slots || idx >= DSP_CAP_POOL_SIZE) return 0;
    for (int k = 0; k < DSP_NUM_SLOTS; k++) {
        if (k == slot || g_ps_slots[k].base.valid != SLOT_VALID_MAGIC) continue;
        if (g_ps_slots[k].base.nam1_cap_idx == idx || g_ps_slots[k].base.nam2_cap_idx == idx) {
            return 1;
        }
    }
    return 0;
}

COLD_TEXT static int ir_in_use_by_other(uint8_t idx, int slot) {
    if (!g_ps_slots || !IR_POOL || idx >= CAB_IR_POOL_SIZE) return 0;
    for (int k = 0; k < DSP_NUM_SLOTS; k++) {
        if (k == slot || g_ps_slots[k].base.valid != SLOT_VALID_MAGIC) continue;
        uint8_t i1 = g_ps_slots[k].base.cab1_ir_idx;
        uint8_t i2 = g_ps_slots[k].base.cab2_ir_idx;
        if (i1 == idx || i2 == idx) return 1;
        if (i1 < CAB_IR_POOL_SIZE && IR_POOL[i1].valid == IR_LONG_MAGIC) {
            uint8_t t = (uint8_t)IR_POOL[i1].name[23];
            if (t < CAB_IR_POOL_SIZE && IR_POOL[t].valid == IR_TAIL_MAGIC &&
                (uint8_t)IR_POOL[t].name[23] == i1 && t == idx) {
                return 1;
            }
        }
        if (i2 < CAB_IR_POOL_SIZE && IR_POOL[i2].valid == IR_LONG_MAGIC) {
            uint8_t t = (uint8_t)IR_POOL[i2].name[23];
            if (t < CAB_IR_POOL_SIZE && IR_POOL[t].valid == IR_TAIL_MAGIC &&
                (uint8_t)IR_POOL[t].name[23] == i2 && t == idx) {
                return 1;
            }
        }
    }
    return 0;
}

/* Allocate a capture pool slot for (slot, nam_unit) with copy-on-write and NO destructive eviction:
 *   - Never overwrites a capture referenced by any other valid slot (nam1 or nam2).
 *   - When `slot` is a draft, never overwrites a capture referenced by a committed preset on flash.
 *   - Returns DSP_CAP_NONE if all 160 pool slots are genuinely in use. */
COLD_TEXT static uint8_t alloc_cap_idx(int slot, int nam_unit, uint8_t exclude) {
    if (!g_ps_slots || slot < 0 || slot >= DSP_NUM_SLOTS) return DSP_CAP_NONE;
    preset_slot_t *s = &g_ps_slots[slot].base;
    uint8_t cur = (nam_unit == 0) ? (uint8_t)slot : s->nam2_cap_idx;
    if (nam_unit == 0 && s->nam1_cap_idx < DSP_CAP_POOL_SIZE) cur = s->nam1_cap_idx;

    /* Copy-on-write safety: never overwrite a capture referenced by another slot OR by ANY
     * committed preset on flash (including this slot's own committed copy). */
    if (cur < DSP_CAP_POOL_SIZE && cur != exclude &&
        !cap_in_use_by_other(cur, slot) &&
        !preset_store_cap_in_committed((int)cur, -1)) {
        return cur;
    }
    for (int pass = 0; pass < 2; pass++) {
        /* Prefer secondary pool (150..159), then scan 0..149 for an unreferenced, non-committed slot. */
        for (uint8_t c = (uint8_t)DSP_NUM_SLOTS; c < DSP_CAP_POOL_SIZE; c++) {
            if (c == exclude || c == s->nam1_cap_idx || c == s->nam2_cap_idx) continue;
            if (!cap_in_use_by_other(c, slot) && !preset_store_cap_in_committed((int)c, -1)) return c;
        }
        for (uint8_t c = 0u; c < (uint8_t)DSP_NUM_SLOTS; c++) {
            if (c == exclude || c == s->nam1_cap_idx || c == s->nam2_cap_idx) continue;
            if (!cap_in_use_by_other(c, slot) && !preset_store_cap_in_committed((int)c, -1)) return c;
        }
        if (pass == 0 && preset_store_gc() > 0) continue;
        break;
    }
    /* Refuse destructive eviction when pool is genuinely full. */
    return DSP_CAP_NONE;
}

COLD_TEXT static uint8_t alloc_ir_idx(int slot, int cab_unit, uint8_t exclude) {
    if (!g_ps_slots || slot < 0 || slot >= DSP_NUM_SLOTS) return CAB_IR_NONE;
    preset_slot_t *s = &g_ps_slots[slot].base;
    uint8_t cur = (cab_unit == 0) ? (uint8_t)slot : s->cab2_ir_idx;
    if (cab_unit == 0 && s->cab1_ir_idx < CAB_IR_POOL_SIZE) cur = s->cab1_ir_idx;

    if (cur < CAB_IR_POOL_SIZE && cur != exclude &&
        !ir_in_use_by_other(cur, slot) &&
        !preset_store_ir_in_committed((int)cur, -1)) {
        return cur;
    }
    for (int pass = 0; pass < 2; pass++) {
        for (uint8_t c = (uint8_t)DSP_NUM_SLOTS; c < CAB_IR_POOL_SIZE; c++) {
            if (c == exclude || c == s->cab1_ir_idx || c == s->cab2_ir_idx) continue;
            if (!ir_in_use_by_other(c, slot) && !preset_store_ir_in_committed((int)c, -1)) return c;
        }
        for (uint8_t c = 0u; c < (uint8_t)DSP_NUM_SLOTS; c++) {
            if (c == exclude || c == s->cab1_ir_idx || c == s->cab2_ir_idx) continue;
            if (!ir_in_use_by_other(c, slot) && !preset_store_ir_in_committed((int)c, -1)) return c;
        }
        if (pass == 0 && preset_store_gc() > 0) continue;
        break;
    }
    /* Refuse destructive eviction when pool is genuinely full. */
    return CAB_IR_NONE;
}

/* Long (2048-sample) IRs live on CAB 1: the first half in the slot's CAB 1 pool entry
 * (IR_LONG_MAGIC, name[23] = index of the second half), the second half in the slot's CAB 2 entry
 * (IR_TAIL_MAGIC, name[23] = index of the first half). The slot's cab2_ir_idx points at the second
 * half, which reserves it; CAB 2 has no IR of its own then. If the second half was taken over by
 * another preset's CAB 2 IR, the first half still plays as a 1024-sample IR. */
static const cab_ac200_slot_t *ac200_slot_of(uint8_t idx) {
    if (!cab_ir_idx_is_ac200(idx)) return 0;
    int s = (int)cab_ir_idx_to_ac200_slot(idx);
    return preset_store_ac200_valid(s) ? preset_store_ac200(s) : 0;
}

static int ir_entry_usable(uint8_t idx) {
    if (cab_ir_idx_is_ac200(idx)) {
        return preset_store_ac200_valid((int)cab_ir_idx_to_ac200_slot(idx));
    }
    return idx < CAB_IR_POOL_SIZE && (IR_POOL[idx].valid == IR_VALID_MAGIC || IR_POOL[idx].valid == IR_LONG_MAGIC);
}

static const int16_t *long_tail_of(uint8_t head) {
    if (head >= CAB_IR_POOL_SIZE || IR_POOL[head].valid != IR_LONG_MAGIC) return 0;
    uint8_t t = (uint8_t)IR_POOL[head].name[23];
    if (t >= CAB_IR_POOL_SIZE || IR_POOL[t].valid != IR_TAIL_MAGIC || (uint8_t)IR_POOL[t].name[23] != head) return 0;
    return IR_POOL[t].pcm;
}

static uint8_t cab1_long_code_of(uint8_t ir1_idx) {
    if (ac200_slot_of(ir1_idx)) return (uint8_t)(2u + cab_ir_idx_to_ac200_slot(ir1_idx));
    if (long_tail_of(ir1_idx))  return 1u;
    return 0u;
}

static uint8_t cab1_long_code_for_fx(uint8_t ir1_idx, uint8_t cab1_model) {
    return (cab1_model == CAB_MODEL_CUSTOM) ? cab1_long_code_of(ir1_idx) : 0u;
}

/* Loads pool entry `idx` into CAB `unit` (whole long IR when it is one and the second half is there,
 * or dual 1024-sample blend into CAB 1 when CAB_FLAG_DUAL_IR_MIX is active and `ir2_idx` is usable). */
static void load_cab1_ir(uint8_t ir1_idx, uint8_t ir2_idx) {
    const cab_ac200_slot_t *ac = ac200_slot_of(ir1_idx);
    const int16_t *tail = ac ? 0 : long_tail_of(ir1_idx);
    if (ac) {
        cab_ir_load_ac200(ac->pcm, ac->scale);
        g_dsp.cab1_ir_long = (uint8_t)(2u + cab_ir_idx_to_ac200_slot(ir1_idx));
    } else if (tail) {
        cab_ir_load_long(IR_POOL[ir1_idx].pcm, tail, IR_POOL[ir1_idx].scale);
        g_dsp.cab1_ir_long = 1u;
    } else if ((g_dsp.cab_mic[0].reserved & CAB_FLAG_DUAL_IR_MIX) != 0u && ir_entry_usable(ir2_idx) && !cab_ir_idx_is_ac200(ir2_idx)) {
        cab_ir_load_dual_i16(IR_POOL[ir1_idx].pcm, IR_POOL[ir1_idx].scale,
                             IR_POOL[ir2_idx].pcm, IR_POOL[ir2_idx].scale,
                             &g_dsp.cab_mic[0]);
        g_dsp.cab1_ir_long = 0u;
    } else {
        cab_ir_load_i16(0, IR_POOL[ir1_idx].pcm, IR_POOL[ir1_idx].scale);
        g_dsp.cab1_ir_long = 0u;
    }
}

static void load_ir_entry(int unit, uint8_t idx) {
    if (unit == 0) {
        load_cab1_ir(idx, g_ps_slots[g_dsp.active_slot].base.cab2_ir_idx);
    } else if (!cab_ir_idx_is_ac200(idx)) {
        cab_ir_load_i16(1, IR_POOL[idx].pcm, IR_POOL[idx].scale);
    }
}

static void load_cab1_ir_switch_begin(uint8_t ir1_idx, uint8_t ir2_idx) {
    const cab_ac200_slot_t *ac = ac200_slot_of(ir1_idx);
    const int16_t *tail = ac ? 0 : long_tail_of(ir1_idx);
    if (ac) {
        cab_ir_switch_begin_custom_ac200(ac->pcm, ac->scale);
        g_dsp.cab1_ir_long = (uint8_t)(2u + cab_ir_idx_to_ac200_slot(ir1_idx));
    } else if (tail) {
        cab_ir_switch_begin_custom_long(IR_POOL[ir1_idx].pcm, tail, IR_POOL[ir1_idx].scale);
        g_dsp.cab1_ir_long = 1u;
    } else if ((g_dsp.cab_mic[0].reserved & CAB_FLAG_DUAL_IR_MIX) != 0u && ir_entry_usable(ir2_idx) && !cab_ir_idx_is_ac200(ir2_idx)) {
        cab_ir_switch_begin_custom_dual_i16(IR_POOL[ir1_idx].pcm, IR_POOL[ir1_idx].scale,
                                            IR_POOL[ir2_idx].pcm, IR_POOL[ir2_idx].scale,
                                            &g_dsp.cab_mic[0]);
        g_dsp.cab1_ir_long = 0u;
    } else {
        cab_ir_switch_begin_custom_i16(0, IR_POOL[ir1_idx].pcm, IR_POOL[ir1_idx].scale);
        g_dsp.cab1_ir_long = 0u;
    }
}

static void load_ir_entry_switch_begin(int unit, uint8_t idx) {
    if (unit == 0) {
        load_cab1_ir_switch_begin(idx, g_ps_slots[g_dsp.active_slot].base.cab2_ir_idx);
    } else if (!cab_ir_idx_is_ac200(idx)) {
        cab_ir_switch_begin_custom_i16(1, IR_POOL[idx].pcm, IR_POOL[idx].scale);
    }
}

static void apply_slot_irs_switch_begin(uint8_t ir1_idx, uint8_t ir2_idx, const fx_block_t *fx) {
    if (!sw_carried(FX_CAB1)) {
        g_dsp.cab1_ir_long = 0u; /* a cab that plays on has its IR */
        if (ir_entry_usable(ir1_idx) && fx[FX_CAB1].model == CAB_MODEL_CUSTOM) {
            load_cab1_ir_switch_begin(ir1_idx, ir2_idx);
        } else {
            cab_ir_switch_cancel(0);
            cab_ir_switch_leave_long(); /* ensure unit 1 has its partitions before queueing it */
        }
    }
    g_dsp.cab1_ir_ready = ir_entry_usable(ir1_idx) ? 1u : 0u;

    if (!sw_carried(FX_CAB2)) {
        if (ir_entry_usable(ir2_idx) && fx[FX_CAB2].model == CAB_MODEL_CUSTOM) {
            load_ir_entry_switch_begin(1, ir2_idx);
        } else {
            cab_ir_switch_cancel(1);
        }
    }
    g_dsp.cab2_ir_ready = ir_entry_usable(ir2_idx) ? 1u : 0u;
}

/* cab_change.h: the playing preset's cabs on their way to another IR or type */
static cab_change_t g_cab_change __attribute__((section(".dtcm")));
#define CAB_CHANGE_LIMIT_CYC (60u * 600000u) /* 60 ms: a fade-out takes 10 */

static inline int cab_waits(uint8_t blk) {
    return (blk == FX_CAB1 || blk == FX_CAB2) && cab_change_waits(&g_cab_change, blk == FX_CAB2);
}

/* CAB `unit` of the playing preset has another IR or type in g_dsp and its slot: the sound follows. */
COLD_TEXT static void cab_changed(int unit) {
    const uint8_t ir = g_ps_slots[g_dsp.active_slot].base.cab1_ir_idx;
    uint8_t units = (uint8_t)(1u << unit);
    if (cab_ir_long_active()) units = 3u; /* CAB 2 gets its memory back */
    if (g_dsp.fx[FX_CAB1].model == CAB_MODEL_CUSTOM && ir_entry_usable(ir)) {
        g_dsp.cab1_ir_long = cab1_long_code_of(ir);
        if (g_dsp.cab1_ir_long) units = 3u; /* or gives it away */
    } else {
        g_dsp.cab1_ir_long = 0u;
    }
    cab_change_ask(&g_cab_change, units, board_cycles());
}

/* One slice of a cab change; returns 0 when there is nothing to do (yet). */
COLD_TEXT static int cab_change_step(void) {
    if (g_cab_change.phase == CAB_BUILDING) {
        if (cab_ir_switch_step()) cab_change_done(&g_cab_change);
        return 1;
    }
    const uint8_t heard = (uint8_t)((g_blk_on[FX_CAB1] > 0.0f ? 1u : 0u) | (g_blk_on[FX_CAB2] > 0.0f ? 2u : 0u));
    if (!cab_change_may_build(&g_cab_change, heard, board_cycles(), CAB_CHANGE_LIMIT_CYC)) return 0;
    const preset_slot_t *s = &g_ps_slots[g_dsp.active_slot].base;
    for (int u = 0; u < (int)CAB_NUM_UNITS; u++) { /* CAB 1 first: it sets the memory layout */
        if (!cab_change_waits(&g_cab_change, u)) continue;
        const uint8_t model = g_dsp.fx[u ? FX_CAB2 : FX_CAB1].model;
        const uint8_t ir    = u ? s->cab2_ir_idx : s->cab1_ir_idx;
        if (model == CAB_MODEL_CUSTOM && ir_entry_usable(ir)) {
            load_ir_entry_switch_begin(u, ir);
        } else {
            cab_ir_switch_cancel(u);
            if (u == 0) cab_ir_switch_leave_long();
        }
        cab_ir_switch_begin(u, &g_dsp.cab_mic[u], model); /* a factory cab, if it needs one */
    }
    g_cab_change.phase = CAB_BUILDING;
    return 1;
}

static void apply_slot_irs_to_engines(uint8_t ir1_idx, uint8_t ir2_idx, const fx_block_t *fx) {
    if (!sw_carried(FX_CAB1)) g_dsp.cab1_ir_long = 0u; /* a cab that plays on has its IR */
    if (ir_entry_usable(ir1_idx)) {
        if (fx[FX_CAB1].model == CAB_MODEL_CUSTOM && !sw_carried(FX_CAB1)) {
            load_cab1_ir(ir1_idx, ir2_idx);
        }
        g_dsp.cab1_ir_ready = 1u;
    } else {
        g_dsp.cab1_ir_ready = 0u;
    }
    if (ir_entry_usable(ir2_idx)) {
        if (fx[FX_CAB2].model == CAB_MODEL_CUSTOM && !sw_carried(FX_CAB2)) {
            load_ir_entry(1, ir2_idx);
        }
        g_dsp.cab2_ir_ready = 1u;
    } else {
        g_dsp.cab2_ir_ready = 0u;
    }
}

int dsp_load_ir_unit_ex(int slot, int cab_unit, const int16_t pcm[CAB_IR_SAMPLES], float scale, const char *name, int silent) {
    if (!g_ps_slots || !IR_POOL || slot < 0 || slot >= DSP_NUM_SLOTS || (cab_unit != 0 && cab_unit != 1) || !is_finite_f32(scale)) return 0;
    preset_slot_t *s = &g_ps_slots[slot].base;
    int was_valid = (s->valid == SLOT_VALID_MAGIC);
    if (!was_valid) {
        init_default_slot_params(s, (uint8_t)(slot & 7), "Custom Rig");
        s->valid = SLOT_VALID_MAGIC;
    }
    /* Allocate the new short IR index FIRST (COW check against all committed refs including
     * long-IR heads and tails) before detaching or modifying any old long-IR head/tail. */
    uint8_t old_head = s->cab1_ir_idx;
    uint8_t old_tail = (cab_unit == 0 && old_head < CAB_IR_POOL_SIZE &&
                        IR_POOL[old_head].valid == IR_LONG_MAGIC && long_tail_of(old_head))
                       ? (uint8_t)IR_POOL[old_head].name[23]
                       : CAB_IR_NONE;
    const uint8_t was_idx = (cab_unit == 0) ? s->cab1_ir_idx : s->cab2_ir_idx;
    uint8_t ir_idx = alloc_ir_idx(slot, cab_unit, CAB_IR_NONE);
    if (ir_idx == CAB_IR_NONE || ir_idx >= CAB_IR_POOL_SIZE) {
        if (!was_valid) s->valid = 0u;
        return 0;
    }
    cab_ir_pool_slot_t *e = &IR_POOL[ir_idx];
    int unchanged = (e->valid == IR_VALID_MAGIC && e->scale == scale &&
                     memcmp(e->pcm, pcm, CAB_IR_SAMPLES * sizeof(int16_t)) == 0);
    if (!unchanged) {
        memcpy(e->pcm, pcm, CAB_IR_SAMPLES * sizeof(int16_t));
        e->scale = scale;
    }
    e->valid = IR_VALID_MAGIC;
    int ni = 0;
    if (name) {
        while (ni < 23 && name[ni]) { e->name[ni] = name[ni]; ni++; }
    }
    while (ni < 24) e->name[ni++] = '\0';

    int dual_cab1_mix = (cab_unit == 1 && (g_dsp.cab_mic[0].reserved & CAB_FLAG_DUAL_IR_MIX) != 0u);
    if (cab_unit == 0) {
        s->cab1_ir_idx = ir_idx;
        if (old_tail < CAB_IR_POOL_SIZE && s->cab2_ir_idx == old_tail) {
            s->cab2_ir_idx = CAB_IR_NONE;
        }
        /* Only release/downgrade old long-IR head/tail if unreferenced by other slots AND uncommitted. */
        if (old_head < CAB_IR_POOL_SIZE && old_head != ir_idx &&
            IR_POOL[old_head].valid == IR_LONG_MAGIC &&
            !ir_in_use_by_other(old_head, slot) && !preset_store_ir_in_committed((int)old_head, -1)) {
            if (old_tail < CAB_IR_POOL_SIZE && old_tail != ir_idx &&
                !ir_in_use_by_other(old_tail, slot) && !preset_store_ir_in_committed((int)old_tail, -1)) {
                IR_POOL[old_tail].valid = 0u;
                preset_store_mark_ir_dirty((int)old_tail);
            }
            IR_POOL[old_head].valid = IR_VALID_MAGIC;
            IR_POOL[old_head].name[23] = '\0';
            preset_store_mark_ir_dirty((int)old_head);
        }
        if (!silent && !is_live(slot)) {
            s->fx[FX_CAB1].model   = CAB_MODEL_CUSTOM;
            s->fx[FX_CAB1].enabled = 1u;
        }
    } else {
        s->cab2_ir_idx = ir_idx;
        if (!silent && !dual_cab1_mix && !is_live(slot)) {
            s->fx[FX_CAB2].model   = CAB_MODEL_CUSTOM;
            s->fx[FX_CAB2].enabled = 1u;
        }
    }

    if (is_live(slot)) {
        fx_block_t *cab = &g_dsp.fx[cab_unit == 0 ? FX_CAB1 : FX_CAB2];
        /* The same IR again changes nothing, unless it was cleared in between or a factory cab played. */
        const int plays = unchanged && ir_idx == was_idx && cab->model == CAB_MODEL_CUSTOM;
        if (cab_unit == 0) g_dsp.cab1_ir_ready = 1u;
        else               g_dsp.cab2_ir_ready = 1u;
        if (!silent && !dual_cab1_mix) {
            cab->model   = CAB_MODEL_CUSTOM;
            cab->enabled = 1u;
        }
        /* A factory cab plays on over a silent load: the IR is in its slot for when Custom is picked. */
        if (cab->model == CAB_MODEL_CUSTOM && (!plays || (cab_unit == 0 && cab_ir_long_active()))) cab_changed(cab_unit);
        if (dual_cab1_mix && g_dsp.fx[FX_CAB1].model == CAB_MODEL_CUSTOM) cab_changed(0); /* it feeds CAB 1's mix */
    }
    preset_store_mark_slot_dirty(slot);
    preset_store_mark_ir_dirty((int)ir_idx);
    return unchanged ? 2 : 1;
}

int dsp_load_ir_long_ex(int slot, const int16_t pcm[CAB_LONG_SAMPLES], float scale, const char *name, int silent) {
    if (!g_ps_slots || !IR_POOL || slot < 0 || slot >= DSP_NUM_SLOTS || !is_finite_f32(scale)) return 0;
    preset_slot_t *s = &g_ps_slots[slot].base;
    int was_valid = (s->valid == SLOT_VALID_MAGIC);
    if (!was_valid) {
        init_default_slot_params(s, (uint8_t)(slot & 7), "Custom Rig");
        s->valid = SLOT_VALID_MAGIC;
    }
    /* Allocate BOTH head and tail FIRST before releasing the previous long-IR tail so an
     * allocation failure never destroys the existing preset's IR. */
    uint8_t old_head = s->cab1_ir_idx;
    uint8_t old_tail = (old_head < CAB_IR_POOL_SIZE && IR_POOL[old_head].valid == IR_LONG_MAGIC && long_tail_of(old_head))
                       ? (uint8_t)IR_POOL[old_head].name[23]
                       : CAB_IR_NONE;
    uint8_t head = alloc_ir_idx(slot, 0, CAB_IR_NONE);
    uint8_t tail = (head != CAB_IR_NONE) ? alloc_ir_idx(slot, 1, head) : CAB_IR_NONE; /* distinct from head */
    if (head == CAB_IR_NONE || tail == CAB_IR_NONE || head >= CAB_IR_POOL_SIZE || tail >= CAB_IR_POOL_SIZE) {
        if (!was_valid) s->valid = 0u;
        return 0;
    }
    cab_ir_pool_slot_t *h = &IR_POOL[head];
    cab_ir_pool_slot_t *t = &IR_POOL[tail];
    memcpy(h->pcm, pcm, CAB_IR_SAMPLES * sizeof(int16_t));
    memcpy(t->pcm, pcm + CAB_IR_SAMPLES, CAB_IR_SAMPLES * sizeof(int16_t));
    h->scale = scale;
    t->scale = scale;
    int ni = 0;
    if (name) {
        while (ni < 22 && name[ni]) { h->name[ni] = name[ni]; ni++; }
    }
    while (ni < 24) h->name[ni++] = '\0';
    memset(t->name, 0, sizeof(t->name));
    h->name[23] = (char)tail;
    t->name[23] = (char)head;
    h->valid = IR_LONG_MAGIC;
    t->valid = IR_TAIL_MAGIC;
    s->cab1_ir_idx = head;
    s->cab2_ir_idx = tail;
    if (old_tail < CAB_IR_POOL_SIZE && old_tail != head && old_tail != tail &&
        !ir_in_use_by_other(old_tail, slot) && !preset_store_ir_in_committed((int)old_tail, -1)) {
        IR_POOL[old_tail].valid = 0u;
        preset_store_mark_ir_dirty((int)old_tail);
    }
    if (!silent && !is_live(slot)) {
        s->fx[FX_CAB1].model   = CAB_MODEL_CUSTOM;
        s->fx[FX_CAB1].enabled = 1u;
        s->fx[FX_CAB2].enabled = 0u;
    }
    if (is_live(slot)) {
        g_dsp.cab1_ir_ready = 1u;
        g_dsp.cab2_ir_ready = 0u;
        if (!silent) {
            g_dsp.fx[FX_CAB1].model   = CAB_MODEL_CUSTOM;
            g_dsp.fx[FX_CAB1].enabled = 1u;
            g_dsp.fx[FX_CAB2].enabled = 0u;
        }
        if (g_dsp.fx[FX_CAB1].model == CAB_MODEL_CUSTOM) cab_changed(0);
    }
    preset_store_mark_slot_dirty(slot);
    preset_store_mark_ir_dirty((int)head);
    preset_store_mark_ir_dirty((int)tail);
    return 1;
}

void dsp_clear_ir_unit(int slot, int cab_unit) {
    if (!g_ps_slots || slot < 0 || slot >= DSP_NUM_SLOTS || (cab_unit != 0 && cab_unit != 1)) return;
    preset_slot_t *s = &g_ps_slots[slot].base;
    if (cab_unit == 0) {
        uint8_t old_head = s->cab1_ir_idx;
        uint8_t old_tail = (IR_POOL && old_head < CAB_IR_POOL_SIZE &&
                            IR_POOL[old_head].valid == IR_LONG_MAGIC && long_tail_of(old_head))
                           ? (uint8_t)IR_POOL[old_head].name[23]
                           : CAB_IR_NONE;
        s->cab1_ir_idx = CAB_IR_NONE;
        if (old_tail < CAB_IR_POOL_SIZE && s->cab2_ir_idx == old_tail) {
            s->cab2_ir_idx = CAB_IR_NONE;
        }
        /* Never mutate a committed long-IR head/tail in place. */
        if (IR_POOL && old_head < CAB_IR_POOL_SIZE && IR_POOL[old_head].valid == IR_LONG_MAGIC &&
            !ir_in_use_by_other(old_head, slot) && !preset_store_ir_in_committed((int)old_head, -1)) {
            if (old_tail < CAB_IR_POOL_SIZE &&
                !ir_in_use_by_other(old_tail, slot) && !preset_store_ir_in_committed((int)old_tail, -1)) {
                IR_POOL[old_tail].valid = 0u;
                preset_store_mark_ir_dirty((int)old_tail);
            }
            IR_POOL[old_head].valid = IR_VALID_MAGIC;
            IR_POOL[old_head].name[23] = '\0';
            preset_store_mark_ir_dirty((int)old_head);
        }
        if (is_live(slot)) {
            g_dsp.cab1_ir_ready = 0u;
            g_dsp.cab1_ir_long  = 0u;
        }
    } else {
        s->cab2_ir_idx = CAB_IR_NONE;
        if (is_live(slot)) {
            g_dsp.cab2_ir_ready = 0u;
            if ((g_dsp.cab_mic[0].reserved & CAB_FLAG_DUAL_IR_MIX) != 0u &&
                g_dsp.fx[FX_CAB1].model == CAB_MODEL_CUSTOM) {
                cab_changed(0); /* it fed CAB 1's mix */
            }
        }
    }
    if (is_live(slot) && g_dsp.fx[cab_unit == 0 ? FX_CAB1 : FX_CAB2].model == CAB_MODEL_CUSTOM) cab_changed(cab_unit);
    cab_without_ir(is_live(slot) ? g_dsp.fx : s->fx, cab_unit);
    preset_store_mark_slot_dirty(slot);
}

COLD_TEXT int dsp_store_ac200_slot(int ac_slot, const int16_t pcm[CAB_AC200_SAMPLES], float scale, const char *name, int *saved_out) {
    if (saved_out) *saved_out = 0;
    if (!pcm || ac_slot < 0 || ac_slot >= (int)CAB_AC200_SLOTS || !is_finite_f32(scale)) return 0;
    cab_ac200_slot_t *a = preset_store_ac200(ac_slot);
    if (!a) return 0;
    memcpy(a->pcm, pcm, CAB_AC200_SAMPLES * sizeof(int16_t));
    a->scale = scale;
    int ni = 0;
    if (name) {
        while (ni < 23 && name[ni]) { a->name[ni] = name[ni]; ni++; }
    }
    while (ni < 24) a->name[ni++] = '\0';
    a->valid = CAB_AC200_MAGIC;
    int saved = preset_store_ac200_save(ac_slot);
    if (saved_out) *saved_out = saved;
    if (g_ps_slots && g_dsp.active_slot < DSP_NUM_SLOTS) {
        const uint8_t idx = g_ps_slots[g_dsp.active_slot].base.cab1_ir_idx;
        if (idx == cab_ir_ac200_slot_to_idx((uint8_t)ac_slot)) {
            g_dsp.cab1_ir_ready = 1u;
            if (g_dsp.fx[FX_CAB1].model == CAB_MODEL_CUSTOM) cab_changed(0);
        }
    }
    return 1;
}

COLD_TEXT int dsp_clear_ac200_slot(int ac_slot, int *saved_out) {
    if (saved_out) *saved_out = 0;
    if (ac_slot < 0 || ac_slot >= (int)CAB_AC200_SLOTS) return 0;
    cab_ac200_slot_t *a = preset_store_ac200(ac_slot);
    if (!a) return 0;
    memset(a, 0, sizeof(*a));
    int saved = preset_store_ac200_save(ac_slot);
    if (saved_out) *saved_out = saved;
    const uint8_t ac_idx = cab_ir_ac200_slot_to_idx((uint8_t)ac_slot);
    if (g_ps_slots) {
        for (int si = 0; si < DSP_NUM_SLOTS; si++) {
            preset_slot_t *s = &g_ps_slots[si].base;
            if (s->valid == SLOT_VALID_MAGIC && s->cab1_ir_idx == ac_idx) {
                s->cab1_ir_idx = CAB_IR_NONE;
                cab_without_ir(s->fx, 0);
                preset_store_mark_slot_dirty(si);
                if (si == (int)g_dsp.active_slot) {
                    int was_custom = (g_dsp.fx[FX_CAB1].model == CAB_MODEL_CUSTOM);
                    g_dsp.cab1_ir_ready = 0u;
                    g_dsp.cab1_ir_long  = 0u;
                    cab_without_ir(g_dsp.fx, 0);
                    if (was_custom) cab_changed(0);
                }
            }
        }
    }
    return 1;
}

COLD_TEXT int dsp_assign_ac200_to_slot(int slot, int ac_slot, int silent) {
    if (!g_ps_slots || slot < 0 || slot >= DSP_NUM_SLOTS) return 0;
    if (ac_slot < 0) {
        dsp_clear_ir_unit(slot, 0);
        return 1;
    }
    if (ac_slot >= (int)CAB_AC200_SLOTS || !preset_store_ac200_valid(ac_slot)) return 0;
    preset_slot_t *s = &g_ps_slots[slot].base;
    if (s->valid != SLOT_VALID_MAGIC) {
        init_default_slot_params(s, (uint8_t)(slot & 7), "Custom Rig");
        s->valid = SLOT_VALID_MAGIC;
    }
    uint8_t old_head = s->cab1_ir_idx;
    uint8_t old_tail = (IR_POOL && old_head < CAB_IR_POOL_SIZE &&
                        IR_POOL[old_head].valid == IR_LONG_MAGIC && long_tail_of(old_head))
                       ? (uint8_t)IR_POOL[old_head].name[23]
                       : CAB_IR_NONE;
    s->cab1_ir_idx = cab_ir_ac200_slot_to_idx((uint8_t)ac_slot);
    if (old_tail < CAB_IR_POOL_SIZE && s->cab2_ir_idx == old_tail) {
        s->cab2_ir_idx = CAB_IR_NONE;
    }
    if (IR_POOL && old_head < CAB_IR_POOL_SIZE && IR_POOL[old_head].valid == IR_LONG_MAGIC &&
        !ir_in_use_by_other(old_head, slot) && !preset_store_ir_in_committed((int)old_head, -1)) {
        if (old_tail < CAB_IR_POOL_SIZE &&
            !ir_in_use_by_other(old_tail, slot) && !preset_store_ir_in_committed((int)old_tail, -1)) {
            IR_POOL[old_tail].valid = 0u;
            preset_store_mark_ir_dirty((int)old_tail);
        }
        IR_POOL[old_head].valid = IR_VALID_MAGIC;
        IR_POOL[old_head].name[23] = '\0';
        preset_store_mark_ir_dirty((int)old_head);
    }
    if (!silent && !is_live(slot)) {
        s->fx[FX_CAB1].model   = CAB_MODEL_CUSTOM;
        s->fx[FX_CAB1].enabled = 1u;
        s->fx[FX_CAB2].enabled = 0u;
    }
    if (is_live(slot)) {
        g_dsp.cab1_ir_ready = 1u;
        if (!silent) {
            g_dsp.fx[FX_CAB1].model   = CAB_MODEL_CUSTOM;
            g_dsp.fx[FX_CAB1].enabled = 1u;
            g_dsp.fx[FX_CAB2].enabled = 0u;
        }
        g_dsp.cab1_ir_long = cab1_long_code_for_fx(s->cab1_ir_idx, g_dsp.fx[FX_CAB1].model);
        if (g_dsp.fx[FX_CAB1].model == CAB_MODEL_CUSTOM) cab_changed(0);
    }
    preset_store_mark_slot_dirty(slot);
    return 1;
}

int dsp_load_namb_to_slot(int slot, const void *namb_data, uint32_t namb_len, const char *name) {
    if (slot < 0 || slot >= DSP_NUM_SLOTS) return 0;
    namb_model_t m;
    if (namb_safe_parse(namb_data, namb_len, &m) != NAMB_OK) return 0;
    if (namb_verify_crc(namb_data, namb_len) != NAMB_OK) return 0;
    if (namb_check_a2lite(&m) != NAMB_OK) return 0;
    return dsp_load_raw_weights_unit(slot, 0, m.weights, (int)m.weight_count, name);
}

int dsp_load_raw_weights_unit_ex(int slot, int nam_unit, const float *weights, int count, const char *name, int silent) {
    if (!g_ps_slots || !CAP_POOL || slot < 0 || slot >= DSP_NUM_SLOTS || (nam_unit != 0 && nam_unit != 1) || count != DSP_A2LITE_WEIGHTS) return 0;
    /* Reject corrupted/NaN/Inf weights before they ever enter OCRAM2/DTCM! */
    for (int i = 0; i < count; i++) {
        if (!is_finite_f32(weights[i])) return 0;
    }
    preset_slot_t *s = &g_ps_slots[slot].base;
    if (s->valid != SLOT_VALID_MAGIC) {
        init_default_slot_params(s, (uint8_t)(slot & 7), name ? name : "Custom A2-Lite");
    } else if (nam_unit == 0 && name && name[0]) {
        copy_name(s->name, name);
    }

    uint8_t cap_idx = alloc_cap_idx(slot, nam_unit, DSP_CAP_NONE);
    if (cap_idx == DSP_CAP_NONE || !CAP_POOL) return 0;
    capture_pool_slot_t *cap = &CAP_POOL[cap_idx];
    int unchanged = (cap->valid == CAP_VALID_MAGIC &&
                     memcmp(cap->weights, weights, (size_t)DSP_A2LITE_WEIGHTS * sizeof(float)) == 0);
    if (!unchanged) {
        memcpy(cap->weights, weights, (size_t)DSP_A2LITE_WEIGHTS * sizeof(float));
    }
    cap->valid = CAP_VALID_MAGIC;
    int ni = 0;
    if (name) {
        while (ni < 23 && name[ni]) { cap->name[ni] = name[ni]; ni++; }
    }
    while (ni < 24) cap->name[ni++] = '\0';

    if (nam_unit == 0) s->nam1_cap_idx = cap_idx;
    else               s->nam2_cap_idx = cap_idx;
    if (!silent) {
        if (is_live(slot)) unsaved_cal_begin(&g_unsaved_cal, slot, &g_dsp.nam_cal);
        else               s->fx[nam_unit == 0 ? FX_NAM1 : FX_NAM2].enabled = 1u;
    }
    /* Only invalidate cached DTCM engine if weights actually changed (zero glitch on re-sync!) */
    if (!unchanged) {
        for (int u = 0; u < 2; u++) {
            if (g_eng_cap[u] == cap_idx) g_eng_valid[u] = 0u;
        }
        if (g_cap_ids) g_cap_ids[cap_idx].id = CAP_ID_NONE; /* learn it again before the next switch */
    }
    s->valid = SLOT_VALID_MAGIC;
    preset_store_mark_slot_dirty(slot);
    preset_store_mark_cap_dirty((int)cap_idx);
    return unchanged ? 2 : 1;
}

int dsp_load_raw_weights_unit(int slot, int nam_unit, const float *weights, int count, const char *name) {
    return dsp_load_raw_weights_unit_ex(slot, nam_unit, weights, count, name, 0) != 0;
}

void dsp_clear_nam2(int slot) {
    if (!g_ps_slots || slot < 0 || slot >= DSP_NUM_SLOTS) return;
    preset_slot_t *s = &g_ps_slots[slot].base;
    s->nam2_cap_idx = DSP_CAP_NONE;
    if (is_live(slot)) {
        g_dsp.nam2_ready = 0u;
        g_dsp.fx[FX_NAM2].enabled = 0u;
    } else {
        s->fx[FX_NAM2].enabled = 0u;
    }
    preset_store_mark_slot_dirty(slot);
}

/* Word by word and not inlined: memcmp goes byte by byte, and callers run from slow SDRAM. */
__attribute__((noinline)) static int words_equal(const void *a, const void *b, uint32_t n) {
    const uint32_t *x = (const uint32_t *)a, *y = (const uint32_t *)b;
    for (uint32_t i = 0; i < n; i++) {
        if (x[i] != y[i]) return 0;
    }
    return 1;
}

/* Whether each engine holds each wanted capture: holds[eng][unit], from whichever pool slot it came. */
static void engines_holding(const cap_id_t want[2], uint8_t holds[2][2]) {
    for (int u = 0; u < 2; u++) {
        for (uint8_t e = 0; e < 2u; e++) {
            holds[e][u] = (uint8_t)(want[u] != CAP_ID_NONE && g_eng_valid[e] && g_eng_id[e] == want[u]);
        }
    }
}

/* Musical audio-taper Master Volume curve:
 *   0.00 -> 0.000 (-inf dB, true dead mute!)
 *   0.10 -> 0.021 (-34 dB, silky whisper practice)
 *   0.25 -> 0.175 (-15 dB, bedroom volume)
 *   0.50 -> 1.000 (  0 dB, exact unity at noon!)
 *   1.00 -> 2.000 ( +6 dB, full boost) */
static inline float master_vol_curve(float v) {
    if (v <= 0.002f) return 0.0f;
    if (v >= 1.0f)   return 2.0f;
    if (v <= 0.5f) {
        float t = v * 2.0f;
        return t * t * (0.4f + 0.6f * t);
    }
    return 1.0f + (v - 0.5f) * 2.0f;
}

/* ---- What a switch carries (sw_carry.h). From ITCM: in SDRAM a program change would take longer than the
 * codec's output cushion lasts. ---- */
static inline uint32_t snd_mix(uint32_t h, uint32_t v) { return (h ^ v) * 16777619u; } /* FNV-1a by word */
static inline uint32_t snd_bytes(uint32_t h, const void *p, uint32_t n) {
    for (const uint8_t *b = (const uint8_t *)p; n > 0u; n--) h = snd_mix(h, *b++);
    return h;
}

static int nam_model(uint8_t blk, uint8_t model);
static nam_gain_t nam_gain_of(int nam_idx, const fx_block_t *b);

/* The Low / High Cut of the EQ in slot `sidx` */
static inline uint32_t snd_eq_cuts(uint32_t h, int sidx) {
    if (sidx == fx_slot_index(FX_EQ)) {
        h = snd_mix(h, ((uint32_t)g_dsp.eq_cut.lo_cc << 8) | g_dsp.eq_cut.hi_cc);
        return snd_mix(h, g_dsp.fx_tone.flags);
    }
    for (unsigned i = 0; i < EQ_CUT_EXT_MAX; i++) {
        const eq_cut_entry_t *e = &g_dsp.eq_cut_ext.e[i];
        if ((int)(e->sidx_slopes & 0x0Fu) == sidx) h = snd_bytes(h, e, sizeof(*e));
    }
    return h;
}

/* A fingerprint of what has to be equal for block `b` of the preset in g_dsp to play on in another one.
 * Settings left out move smoothly: the knobs of a gate, drive, EQ, chorus, reverb.. and every level. */
static inline uint32_t block_sound(uint8_t b, uint8_t cat, uint8_t nam_tag, const uint8_t ir[2]) {
    const fx_block_t *f = &g_dsp.fx[b];
    const uint8_t sub = fx_sub_model(f->model);
    const int sidx = fx_slot_index(b);
    uint32_t h = snd_mix(2166136261u, f->model);
    if (b == FX_NAM1 || b == FX_NAM2) return snd_mix(h, nam_model(b, f->model) ? nam_tag : 0u);
    if (b == FX_CAB1 || b == FX_CAB2) {
        const int u = (b == FX_CAB2);
        const cab_mic_cfg_t *m = &g_dsp.cab_mic[u];
        h = snd_mix(h, f->p[3]); /* the align delay */
        if (f->model != CAB_MODEL_CUSTOM) {
            h = snd_bytes(h, m, sizeof(*m));
        } else {
            h = snd_mix(snd_mix(h, ir[u]), m->reserved);
            if (!u && (m->reserved & CAB_FLAG_DUAL_IR_MIX)) {
                h = snd_mix(snd_mix(snd_mix(h, ir[1]), m->mic_blend), m->mic2_phase);
            }
        }
        /* a long (2048 or 200 ms) IR in CAB 1 takes CAB 2's memory, even while it is off */
        const int long1 = (cab1_long_code_for_fx(ir[0], g_dsp.fx[FX_CAB1].model) != 0u);
        return u ? snd_mix(h, (uint32_t)long1) : h;
    }
    h = snd_mix(h, (uint32_t)(g_dsp.preset_flags & ~PRESET_V2_FLAG_PHASE_INV));
    h = snd_bytes(h, g_dsp.fx_ext_p[b], 4u);
    switch (cat) {
    case FXCAT_GATE:
        return snd_mix(h, g_dsp.fx_tone.flags & FX_TONE_FLAG_GATE_SC);
    case FXCAT_EQ:
        h = snd_eq_cuts(h, sidx);
        if (sub >= 4u) {
            eq_ext_cfg_t c;
            eqs_live_get(sidx, &g_dsp.eq_ext, &c);
            h = snd_bytes(h, &c, sizeof(c));
        }
        return h;
    case FXCAT_EXT: {
        if (sub != FXEXT_DYNEQ) return h;
        dyneq_cfg_t c;
        dqs_live_get(sidx, &g_dsp.dyneq, &c);
        return snd_bytes(h, &c, sizeof(c));
    }
    case FXCAT_MOD:
    case FXCAT_MOD2:
        return snd_mix(h, g_dsp.tempo.div[b]);
    case FXCAT_FILTER:
        return (sub == FX_FLT_LFO) ? snd_mix(h, g_dsp.tempo.div[b]) : h;
    case FXCAT_DELAY: {
        const mtap_unit_t *m = (sub == 6u) ? mtap_find(&g_dsp.mtap, b) : 0;
        if (m) h = snd_bytes(h, m, sizeof(*m));
        h = snd_mix(snd_mix(h, g_dsp.fx_tone.dly_lo_cc), g_dsp.fx_tone.dly_hi_cc);
        return snd_mix(snd_mix(h, g_dsp.fx_tone.dly_duck_cc), f->p[0]);
    }
    case FXCAT_REVERB:
        h = snd_mix(snd_mix(h, g_dsp.fx_tone.rev_lo_cc), g_dsp.fx_tone.rev_hi_cc);
        return snd_mix(h, g_dsp.rev_ext);
    case FXCAT_FREEZE:
        h = snd_mix(h, g_dsp.fx_tone.frz_motion_cc);
        break;
    case FXCAT_COMP: /* else a hard-squeezed one holds a gentler one down for a second or more */
    case FXCAT_PITCH:
    case FXCAT_ACOUSTIC:
    case FXCAT_FEEDBACK:
        break;
    default:
        return h;
    }
    return snd_bytes(h, f->p, sizeof(f->p));
}

/* Whose memory a block of category `cat` uses, and what leaving it out for a moment does. */
static inline void block_nature(uint8_t b, uint8_t cat, uint8_t sub, uint8_t *group, uint8_t *trait) {
    uint8_t g = SWC_OWN, t = 0u;
    if (b == FX_NAM1 || b == FX_NAM2 || b == FX_CAB1 || b == FX_CAB2) t = SWC_CORE;
    else switch (cat) {
    case FXCAT_GATE:     t = SWC_NO_GAP | SWC_MOVES; break;
    case FXCAT_PITCH:    g = SWC_PITCH; t = (sub == 7u) ? (SWC_NO_GAP | SWC_LINGERS) : SWC_NO_GAP; break;
    case FXCAT_DELAY:    g = SWC_DELAY; break;
    case FXCAT_REVERB:   g = SWC_REVERB; break;
    case FXCAT_MOD:      if (sub >= FXMOD_MODERN_STEREO) t = SWC_CLEARED; else g = SWC_MOD1; break;
    case FXCAT_MOD2:     if (sub == FXMOD2_SLICER) t = SWC_CLEARED; else if (sub >= 5u) g = SWC_ROTARY; break;
    case FXCAT_DRIVE2:   if (sub >= FXDRV2_BITCRUSH) t = SWC_CLEARED; break;
    case FXCAT_FREEZE:   if (!g_dsp.trails_en || sub == FXFRZ_AUTO_SWELL || sub == FXFRZ_GRABBER) t = SWC_CLEARED; break;
    case FXCAT_FEEDBACK: t = SWC_LINGERS; break;
    case FXCAT_EXT:      if (sub != FXEXT_DYNEQ) t = SWC_CLEARED; break;
    default: break;
    }
    *group = g;
    *trait = t;
}

/* Describes the preset in g_dsp. nam_tag: per NAM block, SW_NAM_NONE or a mark that is equal in two
 * presets when the capture plays on; ir: the IR of each cab, by one name for equal IRs. */
COLD_TEXT static void chain_describe(swc_chain_t *c, const uint8_t nam_tag[2], const uint8_t ir[2]) {
    c->split = 0u;
    if (g_dsp.split.enabled) c->split = snd_bytes(2166136261u, &g_dsp.split, sizeof(g_dsp.split)) | 1u;
    for (uint8_t b = 0; b < FX_NUM_BLOCKS; b++) {
        const uint8_t cat = fx_effective_cat(b, g_dsp.fx[b].model);
        c->order[b] = g_dsp.chain_order[b];
        c->lane[b]  = g_dsp.block_lane[b];
        c->on[b]    = g_dsp.fx[b].enabled;
        block_nature(b, cat, fx_sub_model(g_dsp.fx[b].model), &c->group[b], &c->trait[b]);
        c->sound[b] = block_sound(b, cat, nam_tag[b == FX_NAM2], ir);
    }
}

COLD_TEXT static int chain_carry(const swc_chain_t *was, const swc_chain_t *next) {
    return sw_carry(was, next, g_dsp.trails_en);
}

/* A block is part of what is heard now while it is on, and until it has faded out or rung out. */
COLD_TEXT static void chain_was_on(const fx_block_t *fx) {
    for (uint8_t b = 0; b < FX_NUM_BLOCKS; b++) {
        const uint8_t cat = fx_effective_cat(b, fx[b].model);
        g_sw_was.on[b] = fx[b].enabled || g_blk_on[b] > 0.0f ||
                         (cat == FXCAT_FEEDBACK && feedback_ringing(fx_slot_index(b))) ||
                         (cat == FXCAT_PITCH && fx_sub_model(fx[b].model) == 7u && fx_pitch_gliding(g_time_inst[b]));
    }
}

COLD_TEXT static void chain_describe_was(void) {
    if (!ext_itcm_ready() || !g_ps_slots) return;
    const preset_slot_t *s = &g_ps_slots[g_dsp.active_slot].base;
    const uint8_t tag[2] = { g_dsp.nam1_ready ? g_nam1_eng : (uint8_t)SW_NAM_NONE,
                             g_dsp.nam2_ready ? g_nam2_eng : (uint8_t)SW_NAM_NONE };
    g_sw_was_ir[0] = s->cab1_ir_idx;
    g_sw_was_ir[1] = s->cab2_ir_idx;
    chain_describe(&g_sw_was, tag, g_sw_was_ir);
    /* A cab on its way to another sound can't play on through the switch: that loads it */
    for (int u = 0; u < (int)CAB_NUM_UNITS; u++) {
        if (cab_change_waits(&g_cab_change, u)) g_sw_was.sound[u ? FX_CAB2 : FX_CAB1] ^= 1u;
    }
}

/* The name of IR `idx`: `ref` when that one holds the same IR (presets often keep their own copy). */
COLD_TEXT static uint8_t ir_like(uint8_t idx, uint8_t ref) {
    if (idx == ref || !ir_entry_usable(idx) || !ir_entry_usable(ref)) return idx;
    if (cab_ir_idx_is_ac200(idx) || cab_ir_idx_is_ac200(ref)) return idx;
    const cab_ir_pool_slot_t *a = &IR_POOL[idx], *b = &IR_POOL[ref];
    if (a->valid != b->valid || a->scale != b->scale || !words_equal(a->pcm, b->pcm, sizeof(a->pcm) / 4u)) return idx;
    const int16_t *ta = long_tail_of(idx), *tb = long_tail_of(ref);
    if (!ta != !tb || (ta && !words_equal(ta, tb, sizeof(a->pcm) / 4u))) return idx;
    return ref;
}

/* SW_FADEOUT of a switch without the fade: the blocks that don't play on are switched off in the old
 * preset's snapshot, and fade out like any block does. */
COLD_TEXT static void switch_drop(void) {
    if (!g_sw_can_carry) return;
    if (!nam_blending()) g_blend.on = 0u;
    if (g_sw_blend) {
        uint32_t blend_budget = BLK_CYC_BUDGET;
        if (DSP_BLOCK_SIZE <= 12) {
            if (spill_behind(&g_tails) != 0u) return;
            blend_budget = (BLK_CYC_BUDGET * 7u) / 8u;
        }
        if (!nam_blend_fits(g_blk_cyc_peak, g_nam_cyc, blend_budget)) return;
        const uint8_t u = g_sw_blend - 1u;
        const fx_block_t *f = &g_aud_fx[u ? FX_NAM2 : FX_NAM1];
        g_blend.gain   = nam_gain_of(u, f);
        g_blend.dly_cc = f->p[3] & 0x7Fu;
        g_blend.unit   = u;
        g_blend.from   = u ? g_nam2_eng : g_nam1_eng;
        g_blend.keep   = 0u;
        g_blend.pos    = 0u;
        g_blend.on     = 1u;
    }
    g_sw_fade_pos = SW_DROP_SAMPLES;
    for (uint8_t b = 0; b < FX_NUM_BLOCKS; b++) {
        g_aud_fx[b].enabled = (uint8_t)sw_carry_has(g_sw_carry, b);
        if (g_sw_was.on[b] && !g_aud_fx[b].enabled) g_sw_fade_pos = 0u;
    }
    g_sw_seamless = 1u;
}

/* At the end of dsp_select_slot: can this switch do without the fade? */
COLD_TEXT static void switch_plan_carry(const preset_slot_t *s) {
    if ((g_sw_state != SW_FADEOUT && g_sw_state != SW_PREWARM) || !ext_itcm_ready()) return;
    if ((g_aud_env_trig.flags | g_dsp.env_trig.flags) & ENV_FLAG_ENABLED) return;
    swc_chain_t next;
    const uint8_t ir[2] = { ir_like(s->cab1_ir_idx, g_sw_was_ir[0]), ir_like(s->cab2_ir_idx, g_sw_was_ir[1]) };
    chain_describe(&next, g_sw_nam_tag, ir);
    chain_was_on(g_aud_fx);
    const int carry = chain_carry(&g_sw_was, &next);
    if (carry == SW_CARRY_NONE) return;
    g_sw_carry     = (uint16_t)carry;
    g_sw_can_carry = 1u;
    if (g_sw_state == SW_FADEOUT) switch_drop(); /* else once the new NAM is warm */
}

/* The blocks that don't play on have faded out */
static int sw_dropped_silent(void) {
    for (uint8_t b = 0; b < FX_NUM_BLOCKS; b++) {
        if (!sw_carried(b) && g_blk_on[b] > 0.0f) return 0;
    }
    return g_sw_fade_pos >= SW_DROP_SAMPLES;
}

/* After the commit: one block's step of the carried blocks towards their new settings. The rest of
 * g_aud_fx follows g_dsp; while one NAM takes over from another it waits, as the old one would play
 * through the new preset's effects. The new NAM has its settings from the start. */
__attribute__((noinline, optimize("Os"))) static void sw_glide_step(void) {
    const int n = g_sw_glide--;
    const int nam = nam_blending() ? (g_blend.unit ? FX_NAM2 : FX_NAM1) : -1;
    for (uint8_t b = 0; b < FX_NUM_BLOCKS; b++) {
        fx_block_t to = g_dsp.fx[b];
        const fx_block_t *from = &g_aud_fx[b];
        if (nam >= 0 && !sw_carried(b)) to.enabled = 0u;
        for (int k = 0; k < 4 && b != nam && sw_carried(b) && from->model == to.model; k++) {
            to.p[k] = (uint8_t)(from->p[k] + ((int)to.p[k] - (int)from->p[k]) / n);
        }
        g_aud_fx[b] = to;
    }
}

COLD_TEXT static void snapshot_old_audio_chain(void) {
    /* Only snapshot if not already holding an active fade-out/prewarm snapshot! */
    if (sw_old_plays()) return;
    for (int i = 0; i < FX_NUM_BLOCKS; i++) {
        if (!g_sw_glide) g_aud_fx[i] = g_dsp.fx[i]; /* else it is what plays, on its way to g_dsp.fx */
        g_aud_order[i] = g_dsp.chain_order[i];
        g_aud_lanes[i] = g_dsp.block_lane[i];
        g_aud_out_vol[i] = g_dsp.fx_out_vol[i];
        for (int k = 0; k < 4; k++) g_aud_ext_p[i][k] = g_dsp.fx_ext_p[i][k];
    }
    g_sw_glide = 0u;
    chain_describe_was();
    g_aud_split      = g_dsp.split;
    g_aud_env_trig   = g_dsp.env_trig;
    g_aud_nam1_ready = g_dsp.nam1_ready;
    g_aud_nam2_ready = g_dsp.nam2_ready;
    g_aud_out_gain   = master_vol_curve(g_dsp.volume);
    g_aud_preset_flags = g_dsp.preset_flags;
    g_aud_bypass       = g_dsp.bypass;
}

static int load_nam_unit_fast_nowarm(uint8_t eng, uint8_t cap_idx, cap_id_t id) {
    if (eng > 1u || cap_idx >= DSP_CAP_POOL_SIZE) return 0;
    capture_pool_slot_t *cap = &CAP_POOL[cap_idx];
    if (cap->valid != CAP_VALID_MAGIC) return 0;
    if (nam_loader_load(&g_w[eng], cap->weights, DSP_A2LITE_WEIGHTS) != 0) return 0;
    /* State clear + prewarm run incrementally via late_arm() -> nam_warm_step() before playback.
     * Keep g_eng_valid[eng] == 0 until warm-up completes so interrupted switches cannot reuse it. */
    g_inst[eng].state = &g_st[eng];
    nam_a2lite_set_weights(&g_inst[eng], &g_w[eng]);
    g_eng_valid[eng] = 0u;
    g_eng_cap[eng]   = cap_idx;
    g_eng_id[eng]    = id;
    return 1;
}

/* GitHub #24: a preset switch resets every effect, so the gate reopened and was heard closing on
 * the noise again. The outgoing preset's first gate hands its state to the incoming preset's first
 * gate instead. Taken once, when the old chain reaches 0.0 (a switch during the commit restarts
 * the commit, not this); given after the commit's last reset. */
COLD_TEXT static void gate_handover_take(void) {
    int og = fx_first_gate_slot(g_aud_fx, g_aud_order);
    g_cs_gate_ok = (int8_t)(og >= 0);
    if (og >= 0) fx_gate_save(og, &g_cs_gate);
}

COLD_TEXT static void gate_handover_give(void) {
    if (!g_cs_gate_ok) return;
    int ng = fx_first_gate_slot(g_dsp.fx, g_dsp.chain_order);
    if (ng >= 0) fx_gate_restore(ng, &g_cs_gate);
    g_cs_gate_ok = 0;
}

COLD_TEXT static int late_arm(void);

/* One step of putting the new preset in place at 0.0 (SW_COMMIT). Returns 1 when done, having set
 * the next state. Each step stays under ~0.3 ms; nothing runs the effects until the last one.
 * Steps that take several slices (cab builds, clearing the effect memory) repeat until done. */
enum { CS_NAM1, CS_NAM2, CS_TONE, CS_CUSTOM_IRS, CS_CAB_BEGIN, CS_CAB_BUILD, CS_RESET, CS_RESET_CAB1, CS_RESET_SLOTS, CS_RINGS, CS_FX_CLEAR };

/* The Delay / Reverb instances the preset in g_dsp gets */
COLD_TEXT static void switch_pick_lines(uint8_t *dly, uint8_t *rev) {
    spillover_update_prefs(g_dsp.fx, g_dsp.fx_ext_p, g_dsp.trails_en, g_last_dly_cfg, g_last_rev_cfg, dly, rev);
}

/* Ends the tails that ring where the preset in g_dsp needs its own Delay / Reverb. Returns 1 while there
 * are any. */
COLD_TEXT static int switch_make_room(void) {
    g_tails.ends = 0u;
    if (!g_dsp.trails_en) return 0;
    uint8_t dly = g_dly_pref_inst, rev = g_rev_pref_inst;
    switch_pick_lines(&dly, &rev);
    const uint8_t m = spillover_in_the_way(g_dsp.fx, g_dsp.fx_ext_p, dly, rev, g_last_dly_cfg, g_last_rev_cfg);
    spill_make_room(&g_tails, m, SPILL_OUT_MAX);
    return m != 0u;
}

/* What the commit leaves alone, from the new chain (sw_keep.h) and its instances */
COLD_TEXT static sw_keep_t switch_keep(void) {
    sw_keep_in_t in;
    for (uint8_t b = 0; b < FX_NUM_BLOCKS; b++) {
        const fx_block_t *f = &g_dsp.fx[b];
        uint8_t cat = fx_effective_cat(b, f->model);
        int sidx = fx_slot_index(b);
        in.order[b]   = g_dsp.chain_order[b];
        in.lane[b]    = g_dsp.block_lane[b];
        in.plays_on[b] = (uint8_t)sw_carried(b);
        in.slot[b]    = (sidx >= 0) ? (uint8_t)sidx : SW_NO_SLOT;
        in.inst[b]    = SW_NO_INST;
        in.kind[b]    = SW_KIND_PLAIN;
        if (cat == FXCAT_DELAY || cat == FXCAT_REVERB) { /* cat_is_time_fx */
            in.slot[b] = SW_NO_SLOT;
        } else if (cat == FXCAT_MOD && fx_sub_model(f->model) < FXMOD_MODERN_STEREO) {
            in.kind[b] = SW_KIND_MOD1;
        } else if (cat == FXCAT_MOD2 && fx_sub_model(f->model) >= 5u) {
            in.kind[b] = SW_KIND_ROT;
        } else if (cat == FXCAT_PITCH) {
            in.kind[b] = SW_KIND_PITCH;
            in.inst[b] = g_time_inst[b];
        }
    }
    in.split = g_dsp.split.enabled ? 1u : 0u;
    return sw_keep(&in);
}
COLD_TEXT static uint8_t tempo_kind(uint8_t cat, uint8_t sub);

COLD_TEXT __attribute__((noinline)) static void dsp_tempo_sync_beat_cycles(void) {
    for (uint8_t b = 0; b < FX_NUM_BLOCKS; b++) {
        int sidx = fx_slot_index(b);
        if (sidx < 0) continue;
        uint8_t div = g_dsp.tempo.div[b];
        uint8_t model = g_dsp.fx[b].model;
        uint8_t sub = fx_sub_model(model);
        uint8_t kind = tempo_kind(fx_effective_cat(b, model), sub);
        g_fx_beat_cycles[sidx] = (kind == TEMPO_KIND_MOD || kind == TEMPO_KIND_MOD2 || kind == TEMPO_KIND_FILTER)
            ? beat_clock_cycles(div) : 0u;
    }
}

/* Amp model, cab and NAM align delay of unit `u` start from 0.0, unless their block plays on */
COLD_TEXT static void commit_reset_unit(int u) {
    if (!sw_carried(u ? FX_NAM2 : FX_NAM1)) amp_sim_reset(u);
    if (!sw_carried(u ? FX_CAB2 : FX_CAB1)) cab_ir_reset(u);
    if (!sw_carried(g_nam1_eng == u ? FX_NAM1 : FX_NAM2)) nam_align_reset_unit(u);
}

COLD_TEXT static void dsp_apply_fx_ext_p(void) {
    for (uint8_t b = 0; b < FX_NUM_BLOCKS; b++) {
        int sidx = fx_slot_index(b);
        if (sidx >= 0) fx_set_ext_p(sidx, g_dsp.fx_ext_p[b]);
    }
}

COLD_TEXT static void commit_set_roles(void) {
    if (!g_sw_set_roles) return;
    g_nam1_eng = g_sw_eng_of[0];
    g_nam2_eng = g_sw_eng_of[1];
    g_sw_set_roles = 0u;
}

COLD_TEXT static int commit_step(void) {
    switch (g_cs_step++) {
    case CS_NAM1:
        g_cs_hold = 0u;
        g_cs_fx.region = 0u;
        g_cs_fx.off = 0u;
        g_cs_fx.v16_reg = 0u;
        g_cs_fx.v16_off = 0u;
        if (!g_sw_seamless) g_blend.on = 0u;
        if (g_sw_blend && g_sw_seamless) { /* the old NAM plays on: engines and late loads wait */
            g_dsp.nam1_ready = g_sw_pending_nam1_ready;
            g_dsp.nam2_ready = g_sw_pending_nam2_ready;
            g_cs_step = CS_TONE;
            return 0;
        }
        commit_set_roles();
        if (g_sw_reload_n1) {
            g_sw_pending_nam1_ready = (uint8_t)load_nam_unit_fast_nowarm(g_nam1_eng, g_sw_reload_n1_cap, g_sw_reload_n1_id);
            g_sw_reload_n1 = 0u;
            /* Always warm + seed DC blocker via late_arm() (holds output at 0.0 if active):
             * fixes #58 pop when switching away from a Dual-NAM Y-Split preset! */
            g_sw_late[0] = 1u;
        }
        return 0;
    case CS_NAM2:
        if (g_sw_reload_n2) {
            g_nam2_eng = g_nam1_eng ^ 1u;
            g_sw_pending_nam2_ready = (uint8_t)load_nam_unit_fast_nowarm(g_nam2_eng, g_sw_reload_n2_cap, g_sw_reload_n2_id);
            g_sw_reload_n2 = 0u;
            g_sw_late[1] = 1u;
        }
        g_dsp.nam1_ready = g_sw_pending_nam1_ready;
        g_dsp.nam2_ready = g_sw_pending_nam2_ready;
        return 0;
    case CS_TONE:
        if (g_sw_reload_irs) {
            if (cold_code_ready()) {
                dsp_apply_eq_ext();
                fx_set_eq_cut(g_dsp.eq_cut.lo_cc, g_dsp.eq_cut.hi_cc);
                fx_set_tone_cfg(&g_dsp.fx_tone);
                dsp_apply_nam_cal(&g_dsp.nam_cal);
                dsp_apply_eq_cut_ext(&g_dsp.eq_cut_ext);
                dsp_apply_dyneq();
            } else {
                fx_set_eq_ext(&g_dsp.eq_ext);
            }
            dsp_apply_fx_ext_p();
        } else if (g_sw_nam_cal) {
            dsp_apply_nam_cal(&g_dsp.nam_cal);
        }
        g_sw_nam_cal = 0u;
        return 0;
    case CS_CUSTOM_IRS:
        if (g_sw_reload_irs) apply_slot_irs_switch_begin(g_sw_pending_cab1_ir, g_sw_pending_cab2_ir, g_dsp.fx);
        return 0;
    case CS_CAB_BEGIN:
        /* The built-in cabs (model + mics) the new preset runs, so cab_ir_process never builds one
         * inside an audio block */
        if (g_sw_reload_irs) {
            if (cold_code_ready()) {
                if (!sw_carried(FX_CAB1)) cab_ir_switch_begin(0, &g_dsp.cab_mic[0], g_dsp.fx[FX_CAB1].model);
                if (!sw_carried(FX_CAB2)) cab_ir_switch_begin(1, &g_dsp.cab_mic[1], g_dsp.fx[FX_CAB2].model);
            }
            g_sw_reload_irs = 0u;
        }
        cab_change_switched(&g_cab_change);
        return 0;
    case CS_CAB_BUILD:
        if (!cab_ir_switch_step()) g_cs_step = CS_CAB_BUILD;
        return 0;
    case CS_RESET:
        /* Pre-time-FX filter states, cleared at 0.0 in bounded slices */
        g_time_fx_sig_ok = 0u;
        commit_reset_unit(0);
        return 0;
    case CS_RESET_CAB1:
        commit_reset_unit(1);
        if (!g_sw_seamless) g_xo_lp1_l = g_xo_lp2_l = g_xo_lp1_r = g_xo_lp2_r = 0.0f; /* else the split plays on */
        if (cold_code_ready()) env_trig_reset();
        return 0;
    case CS_RESET_SLOTS:
        if (switch_make_room()) {
            g_cs_step = CS_RESET_SLOTS;
            return 0;
        }
        if (!g_dsp.trails_en) freeze_reset();
        if (g_dsp.trails_en || g_sw_seamless) {
            /* Delay / Reverb keep their tails */
            switch_pick_lines(&g_dly_pref_inst, &g_rev_pref_inst);
            assign_time_fx_instances(g_dsp.fx, &g_dsp.mtap); /* the instances of the new chain */
            sw_keep_t k = switch_keep();
            fx_reset_pre_time_keep(k.slots, (uint8_t)(k.rings >> 4));
            g_cs_keep_rings = k.rings;
            g_cs_ring.ring = 0u;
            g_cs_ring.off  = 0u;
            g_cs_ring.v16_reg = 0u;
            g_cs_ring.v16_off = 0u;
            return 0;
        }
        g_dly_pref_inst = 0u;
        g_rev_pref_inst = 0u;
        g_cs_step = CS_FX_CLEAR;
        return 0;
    case CS_RINGS:
        g_cs_step = CS_RINGS;
        if (!fx_ring_clear_step(&g_cs_ring, g_cs_keep_rings, SW_COMMIT_CLEAR_BYTES)) return 0;
        break;
    default:
        /* Trails off: clear Delay / Reverb memory a chunk per step (their output is at 0.0) */
        g_cs_step = CS_FX_CLEAR;
        if (!fx_reset_state_step(&g_cs_fx, SW_COMMIT_CLEAR_BYTES)) return 0;
        break;
    }
    gate_handover_give();
    blk_changes_snap(g_dsp.fx);
    if (g_sw_blend && g_sw_seamless) {
        commit_set_roles(); /* the blend starts */
        g_late_due = 1u;
    } else if (late_arm() && !g_sw_seamless) {
        g_cs_hold = 1u;
    }
    if (g_sw_seamless) g_sw_glide = SW_GLIDE_BLOCKS;
    if (cold_code_ready()) dsp_tempo_sync_beat_cycles();
    g_sw_state    = g_cs_hold ? SW_HOLDZERO : SW_FADEIN;
    g_sw_fade_pos = 0u;
    return 1;
}

static void commit_run(uint32_t t0) {
    while (!commit_step()) {
        if ((uint32_t)(board_cycles() - t0) >= SW_SLICE_CYC) return;
    }
}

/* One slice of getting engine j->eng ready to be heard: loads its capture if it has to, then brings it
 * to rest. Returns 1 when done, -1 when the capture would not load, else 0. */
static int nam_warm_step(nam_warm_t *j, uint32_t t0) {
    const uint8_t e = j->eng;
    if (j->start) {
        j->start = 0u;
        g_eng_valid[e] = 0u;
        if (j->load) {
            if (nam_loader_load(&g_w[e], CAP_POOL[j->cap].weights, DSP_A2LITE_WEIGHTS) != 0) return -1;
            g_eng_cap[e] = j->cap;
            g_eng_id[e]  = j->id;
        }
        nam_align_reset_unit(e);
        g_inst[e].state = &g_st[e];
        nam_a2lite_set_weights(&g_inst[e], &g_w[e]);
        nam_rest_begin(&j->rest);
        return 0;
    }
    while (!nam_rest_step(&g_inst[e], &j->rest, SW_REST_COLS)) {
        if ((uint32_t)(board_cycles() - t0) >= SW_SLICE_CYC) return 0;
    }
    nam_engine_settled(e);
    return 1;
}

static void nam_warm_begin(nam_warm_t *j, uint8_t eng, uint8_t cap, cap_id_t id, uint8_t load) {
    j->cap     = cap;
    j->id      = id;
    j->load    = load;
    j->start   = 1u;
    j->hold    = 0u;
    j->eng     = eng;
}

/* SW_PREWARM: the NAM the incoming preset plays, in an engine the old preset isn't playing, while
 * the old preset plays on; when warm, the fade-out starts. */
static void prewarm_run(uint32_t t0) {
    if (nam_blending()) return; /* the last switch's old NAM may still play on the engine to warm */
    int r = nam_warm_step(&g_sw_warm, t0);
    if (r == 0) return;
    if (r < 0) {
        /* cannot happen (fixed weight count): the old engines stay as they are, this NAM stays silent */
        g_sw_set_roles = 0u;
        if (g_sw_warm_unit == 0u) g_sw_pending_nam1_ready = 0u;
        else                      g_sw_pending_nam2_ready = 0u;
        g_sw_can_carry = 0u;
    }
    g_sw_warm.eng = NAM_PLAN_NO_ENG;
    g_sw_state = SW_FADEOUT;
    switch_drop();
}

static int nam_block_plays(const fx_block_t *fx, uint8_t blk);

/* After the commit: the NAMs the new preset holds but has off warm in the background (their
 * capture was loaded at the commit, or is loaded here after a blend). One switched on during the switch
 * itself (between the plan and the commit) would be heard from the fade-in: the output stays at 0.0
 * until it is warm (`hold`). Returns 1 when one of them holds the output. */
COLD_TEXT static int late_arm(void) {
    int hold = 0;
    for (int u = 0; u < 2; u++) {
        g_late[u].eng = NAM_PLAN_NO_ENG;
        if (!g_sw_late[u]) continue;
        g_sw_late[u] = 0u;
        if (!(u ? g_sw_pending_nam2_ready : g_sw_pending_nam1_ready)) continue;
        uint8_t e = u ? g_nam2_eng : g_nam1_eng;
        if (u ? g_sw_reload_n2 : g_sw_reload_n1) {
            nam_warm_begin(&g_late[u], e, u ? g_sw_reload_n2_cap : g_sw_reload_n1_cap,
                           u ? g_sw_reload_n2_id : g_sw_reload_n1_id, 1u);
        } else {
            nam_warm_begin(&g_late[u], e, g_eng_cap[e], g_eng_id[e], 0u);
        }
        g_late[u].hold = (uint8_t)nam_block_plays(g_dsp.fx, u ? FX_NAM2 : FX_NAM1);
        hold |= g_late[u].hold;
    }
    g_sw_reload_n1 = g_sw_reload_n2 = 0u;
    return hold;
}

static int late_holding(void) {
    return (g_late[0].eng != NAM_PLAN_NO_ENG && g_late[0].hold) ||
           (g_late[1].eng != NAM_PLAN_NO_ENG && g_late[1].hold);
}

static void late_cancel(void) {
    g_late_due = 0u;
    g_late[0].eng = g_late[1].eng = NAM_PLAN_NO_ENG;
}

/* A NAM block has faded out (off, or to an amp sim) and its capture stops here. Warms the engine again
 * in the background, so it comes back from silence: left holding old audio, it meets the new audio on
 * the way back, and that seam clicks through any fade. */
static void nam_block_rest(uint8_t blk) {
    if (g_sw_state != SW_IDLE && g_sw_state != SW_FADEIN) return; /* the switch plans the engines itself */
    uint8_t u = (blk == FX_NAM2) ? 1u : 0u, e = u ? g_nam2_eng : g_nam1_eng;
    if (g_eng_valid[e]) nam_warm_begin(&g_late[u], e, g_eng_cap[e], g_eng_id[e], 0u);
}

static int late_run(uint32_t t0) {
    for (int u = 0; u < 2; u++) {
        if (g_late[u].eng == NAM_PLAN_NO_ENG) continue;
        if (nam_warm_step(&g_late[u], t0) != 0) g_late[u].eng = NAM_PLAN_NO_ENG;
        return 1; /* one job per slice */
    }
    return 0;
}

/* An engine being warmed in the background isn't played, so no NAM is ever heard cold. During
 * SW_PREWARM the one warming belongs to the incoming preset. A NAM switched on while its engine
 * warms after a switch comes in once warm (at most ~0.1 s later): until then the block passes the
 * signal on as if it were off. */
static int nam_engine_playable(uint8_t eng) {
    if (g_sw_state == SW_PREWARM && g_sw_warm.eng == eng) return 0;
    if (g_blend.from == eng && (nam_blending() || g_late_due)) return 0; /* the other block's old NAM has it */
    return g_late[0].eng != eng && g_late[1].eng != eng;
}

int dsp_background_step(void) {
    uint32_t t0 = board_cycles();
    if (g_sw_state == SW_COMMIT) {
        commit_run(t0);
        return 1;
    } else if (g_sw_state == SW_PREWARM) {
        prewarm_run(t0);
        return 1;
    } else if (g_late_due && !nam_blending()) {
        g_late_due = 0u;
        (void)late_arm();
        return 1;
    } else if (late_run(t0)) {
        return 1;
    } else if (g_cab_change.units && !sw_old_plays() && cab_change_step()) {
        return 1;
    } else {
        return fx_background_step() || (g_cap_ids && cap_ids_learn_step());
    }
}

COLD_TEXT static int load_nam_unit_sync(uint8_t eng, uint8_t cap_idx, cap_id_t id) {
    if (eng > 1u || cap_idx >= DSP_CAP_POOL_SIZE) return 0;
    capture_pool_slot_t *cap = &CAP_POOL[cap_idx];
    if (cap->valid != CAP_VALID_MAGIC) return 0;
    if (nam_loader_load(&g_w[eng], cap->weights, DSP_A2LITE_WEIGHTS) != 0) return 0;
    nam_a2lite_init(&g_inst[eng], &g_w[eng], &g_st[eng]);
    nam_a2lite_prewarm(&g_inst[eng]);
    nam_engine_settled(eng);
    g_eng_cap[eng]   = cap_idx;
    g_eng_id[eng]    = id;
    return 1;
}

void dsp_sync_legacy_knobs_to_fx(void) {
    g_dsp.fx[FX_NAM1].p[0] = f_to_u7(g_dsp.gain);
    g_dsp.fx[FX_EQ].p[0]   = f_to_u7(g_dsp.bass);
    g_dsp.fx[FX_EQ].p[1]   = f_to_u7(g_dsp.mid);
    g_dsp.fx[FX_EQ].p[2]   = f_to_u7(g_dsp.treble);
}

static float db_to_lin_fast(float db) {
    float x = db * 0.166096405f; /* db / 6.0205999 = log2(10^(db/20)) */
    int xi = (int)x;
    if ((float)xi > x) xi--;
    float f = x - (float)xi; /* [0, 1) */
    float p = 1.0f + f * (0.6931472f + f * (0.2402265f + f * 0.0666263f));
    union { uint32_t u; float f; } s;
    s.u = (uint32_t)(xi + 127) << 23;
    return p * s.f;
}

void dsp_set_input_trim_cc(uint8_t cc_val) {
    cc_val &= 0x7Fu;
    g_dsp.input_trim_cc = cc_val;
    float db = (cc_val <= 64u)
        ? ((float)((int)cc_val - 64) * (15.0f / 64.0f))
        : ((float)((int)cc_val - 64) * (15.0f / 63.0f));
    /* Keep AK4619VN analog PGA (Reg 0x04/0x05) locked at 0 dB (step 2 = 0x22) in dual-ADC HDR
     * mode: ADC2 already provides +21.54 dB low-noise analog gain and ADC1 provides ~+22 dBu
     * headroom simultaneously (~123 dB float DR). Moving the PGA to +9 dB clips ADC2 early and
     * robs ADC1 of headroom. Apply Input Trim + HDR_ADC_REF_DB (+10 dB -> ~+12 dBu 0 dBFS) in
     * lossless 32-bit float after hdr_adc_step()! */
    g_dsp.in_trim_lin = db_to_lin_fast(db + HDR_ADC_REF_DB);
}

int dsp_set_input_pad(uint8_t pad) {
    g_dsp.input_pad = pad ? 1u : 0u;
#ifdef TONEX_PEDAL_IK129
    return codec_set_input_pad(g_dsp.input_pad); /* joins its own two channels, ik129_dualgain.h */
#else
    /* Until the pad is known to be off, as if it is on: that only leaves the hot path sooner. */
    if (g_dsp.input_pad) g_hdr_adc.pre_pad = HDR_ADC_PAD_PRE;
    int ok = codec_set_input_pad(g_dsp.input_pad);
    if (ok && !g_dsp.input_pad) g_hdr_adc.pre_pad = 1.0f;
    return ok;
#endif
}

/* A NAM block set to its capture (not to an amp sim). */
static inline int nam_model(uint8_t blk, uint8_t model) {
    return (blk == FX_NAM1 || blk == FX_NAM2) && model == 0u;
}

/* The NAM block `blk` plays in a chain: on, and on its capture. */
static int nam_block_plays(const fx_block_t *fx, uint8_t blk) {
    return fx[blk].enabled && nam_model(blk, fx[blk].model);
}

/* nam_plan.h's inputs for a switch or live NAM reload, from what the engines hold and what is heard now. */
COLD_TEXT static nam_plan_t nam_plan_for(const fx_block_t *fx_new, int respect_stomp_lock,
                                         int want1, int want2, const uint8_t holds[2][2]) {
    nam_plan_in_t in;
    memset(&in, 0, sizeof(in));
    int snap = sw_old_plays();
    const fx_block_t *heard_fx = snap ? g_aud_fx : g_dsp.fx;
    uint8_t ready1 = snap ? g_aud_nam1_ready : g_dsp.nam1_ready;
    uint8_t ready2 = snap ? g_aud_nam2_ready : g_dsp.nam2_ready;
    if (ready1 && nam_block_plays(heard_fx, FX_NAM1)) in.heard[g_nam1_eng & 1u] = 1u;
    if (ready2 && nam_block_plays(heard_fx, FX_NAM2)) in.heard[g_nam2_eng & 1u] = 1u;
    in.cur_eng_of[0] = g_nam1_eng;
    in.cur_eng_of[1] = g_nam2_eng;
    in.committing    = (g_sw_state == SW_COMMIT);
    const uint8_t blk[2] = { FX_NAM1, FX_NAM2 };
    in.want[0] = (uint8_t)want1;
    in.want[1] = (uint8_t)want2;
    for (int u = 0; u < 2; u++) {
        if (!in.want[u]) continue;
        /* a stomp-locked block keeps its live on/off across the switch (dsp_select_slot) */
        fx_block_t b = fx_new[blk[u]];
        if (respect_stomp_lock && (g_dsp.stomp_lock_mask & (uint16_t)(1u << blk[u])) != 0u) {
            b.enabled = g_dsp.fx[blk[u]].enabled;
        }
        in.audible[u] = (uint8_t)(b.enabled && b.model == 0u);
        for (uint8_t e = 0; e < 2u; e++) in.holds[e][u] = holds[e][u];
    }
    g_blend.keep = 0u;
    if (!nam_blending()) return nam_plan(&in);
    /* Mid-blend the old NAM's engine is free as soon as the blend is done, or the new preset wants it */
    const uint8_t from = g_blend.from & 1u;
    for (int u = 0; u < 2; u++) in.heard[from] |= (uint8_t)(in.audible[u] && in.holds[from][u]);
    nam_plan_t p = nam_plan(&in);
    g_blend.keep = (uint8_t)(in.heard[from] && p.path == NAM_PLAN_FADE);
    return p;
}

COLD_TEXT static void nam_switch_plan_apply(const preset_slot_t *s, const fx_block_t *fx_new, int respect_stomp_lock) {
    const cap_id_t id[2] = { cap_id_of(s->nam1_cap_idx), cap_id_of(s->nam2_cap_idx) };
    const int want_nam1 = id[0] != CAP_ID_NONE, want_nam2 = id[1] != CAP_ID_NONE;
    uint8_t holds[2][2];
    engines_holding(id, holds);
    int same_nam1 = holds[g_nam1_eng & 1u][0];
    int same_nam2 = holds[g_nam2_eng & 1u][1];

    /* A switch that lands while the last one is put in place without the fade: its old chain plays on */
    if (g_sw_state == SW_COMMIT && g_sw_seamless) g_sw_state = SW_FADEOUT;
    if (g_sw_state != SW_COMMIT) snapshot_old_audio_chain();
    g_sw_seamless = g_sw_can_carry = g_sw_blend = 0u; /* until switch_plan_carry() */

    nam_plan_t p = nam_plan_for(fx_new, respect_stomp_lock, want_nam1, want_nam2, (const uint8_t (*)[2])holds);
    g_sw_warm.eng = NAM_PLAN_NO_ENG;
    g_sw_pending_nam1_ready = want_nam1 ? 1u : 0u;
    g_sw_pending_nam2_ready = want_nam2 ? 1u : 0u;
    g_sw_reload_n1_cap = s->nam1_cap_idx;
    g_sw_reload_n1_id  = id[0];
    g_sw_reload_n2_cap = s->nam2_cap_idx;
    g_sw_reload_n2_id  = id[1];
    if (p.path != NAM_PLAN_RELOAD) {
        g_sw_set_roles = 1u;
        g_sw_eng_of[0] = p.eng_of[0];
        g_sw_eng_of[1] = p.eng_of[1];
        g_sw_late[0]   = p.late[0];
        g_sw_late[1]   = p.late[1];
        g_sw_reload_n1 = (uint8_t)(p.late[0] && p.late_load[0]);
        g_sw_reload_n2 = (uint8_t)(p.late[1] && p.late_load[1]);
        if (p.path == NAM_PLAN_PREWARM) {
            g_sw_warm_unit = p.eng_of[0] == p.warm_eng ? 0u : 1u;
            nam_warm_begin(&g_sw_warm, p.warm_eng,
                           g_sw_warm_unit ? s->nam2_cap_idx : s->nam1_cap_idx,
                           id[g_sw_warm_unit], p.warm_load);
            g_sw_state = SW_PREWARM;
        } else if (g_sw_state != SW_FADEOUT) {
            g_sw_state = SW_FADEOUT;
        }
    } else {
        g_sw_set_roles = 0u;
        g_sw_reload_n1 = (want_nam1 && !same_nam1) ? 1u : 0u;
        g_sw_reload_n2 = (want_nam2 && !same_nam2) ? 1u : 0u;
        if (g_sw_state == SW_COMMIT) {
            g_cs_step = 0u;
        } else if (g_sw_state != SW_FADEOUT) {
            g_sw_state = SW_FADEOUT;
        }
    }

    /* For switch_plan_carry(): which NAM block plays the same capture on, on the engine it is on. One that
     * goes from one capture to another counts as well: they blend. */
    const uint8_t want[2] = { (uint8_t)want_nam1, (uint8_t)want_nam2 }, now[2] = { g_nam1_eng, g_nam2_eng };
    const uint8_t reload[2] = { g_sw_reload_n1, g_sw_reload_n2 };
    for (int u = 0; u < 2; u++) {
        const uint8_t eng = g_sw_set_roles ? g_sw_eng_of[u] : now[u];
        g_sw_nam_tag[u] = !want[u] ? (uint8_t)SW_NAM_NONE
                        : (eng == now[u] && !reload[u] && !g_sw_late[u] && holds[eng & 1u][u]) ? eng
                        : (uint8_t)SW_NAM_NOT_PLAYED;
    }
    if (p.path == NAM_PLAN_PREWARM && g_sw_was.on[g_sw_warm_unit ? FX_NAM2 : FX_NAM1] &&
        (g_sw_warm_unit ? g_aud_nam2_ready : g_aud_nam1_ready)) {
        g_sw_blend = g_sw_warm_unit + 1u;
        g_sw_nam_tag[g_sw_warm_unit] = now[g_sw_warm_unit];
    }
}

int dsp_reload_live_nam_unit(int nam_unit) {
    if (!g_ps_slots || (nam_unit != 0 && nam_unit != 1)) return 0;
    preset_slot_t *s = &g_ps_slots[g_dsp.active_slot].base;
    if (s->valid != SLOT_VALID_MAGIC) return 0;

    late_cancel();
    g_sw_late[0] = g_sw_late[1] = 0u;
    if (!g_hw_clock_seen) {
        uint8_t cap = (nam_unit == 0) ? s->nam1_cap_idx : s->nam2_cap_idx;
        cap_id_t id = CAP_POOL ? cap_id_of(cap) : CAP_ID_NONE;
        int want = id != CAP_ID_NONE;
        g_sw_state = SW_IDLE;
        g_sw_warm.eng = NAM_PLAN_NO_ENG;
        g_sw_set_roles = 0u;
        if (nam_unit == 0) {
            g_dsp.nam1_ready = want ? (uint8_t)load_nam_unit_sync(g_nam1_eng & 1u, cap, id) : 0u;
        } else {
            g_dsp.nam2_ready = want ? (uint8_t)load_nam_unit_sync(g_nam2_eng & 1u, cap, id) : 0u;
        }
    } else {
        nam_switch_plan_apply(s, g_dsp.fx, 0);
        switch_plan_carry(s);
    }
    return 1;
}

static uint8_t knob_pack_target(uint8_t blk, uint8_t pid);
static knob_target_t knob_unpack_target(uint8_t packed);
static int8_t g_select_scene_override = -1;

int dsp_select_slot(int slot) {
    if (!g_ps_slots || slot < 0 || slot >= DSP_NUM_SLOTS) return 0;
    preset_slot_t *s = &g_ps_slots[slot].base;
    if (s->valid != SLOT_VALID_MAGIC) return 0;

    late_cancel(); /* this switch plans the engines again */
    g_sw_late[0] = g_sw_late[1] = 0u;
    if (!g_hw_clock_seen) {
        const cap_id_t id1 = cap_id_of(s->nam1_cap_idx), id2 = cap_id_of(s->nam2_cap_idx);
        /* Boot-time initial load before codec IRQ starts: full synchronous prewarm */
        g_sw_state = SW_IDLE;
        g_sw_warm.eng = NAM_PLAN_NO_ENG;
        g_sw_set_roles = 0u;
        g_nam1_eng = 0u;
        g_nam2_eng = 1u;
        g_dsp.nam1_ready = (id1 != CAP_ID_NONE) ? (uint8_t)load_nam_unit_sync(0u, s->nam1_cap_idx, id1) : 0u;
        g_dsp.nam2_ready = (id2 != CAP_ID_NONE) ? (uint8_t)load_nam_unit_sync(1u, s->nam2_cap_idx, id2) : 0u;
    } else {
        const fx_block_t *plan_fx = s->fx;
        if (cold_code_ready() && g_ps_slots[slot].scene_magic == SCENE_MAGIC) {
            uint8_t scnt = scene_count_sanitize(g_ps_slots[slot].scene_count);
            uint8_t sact = (g_select_scene_override >= 0)
                ? (((uint8_t)g_select_scene_override < scnt) ? (uint8_t)g_select_scene_override : (uint8_t)(scnt - 1u))
                : scene_idx_sanitize(g_ps_slots[slot].active_scene, scnt);
            if (sact != 0u) plan_fx = g_ps_slots[slot].scenes[sact - 1u].fx;
        }
        nam_switch_plan_apply(s, plan_fx, 1);
    }

    g_dsp.active_slot = (uint8_t)slot;
    /* Preserve ext_step if caller already positioned it on a step pointing to this slot! */
    if (g_dsp.ext_step >= g_dsp.ext_count || g_dsp.ext_slots[g_dsp.ext_step] != (uint8_t)slot) {
        for (uint8_t i = 0; i < g_dsp.ext_count && i < 16u; i++) {
            if (g_dsp.ext_slots[i] == (uint8_t)slot) {
                g_dsp.ext_step = i;
                break;
            }
        }
    }
    g_dsp.gain        = s->gain;
    g_dsp.bass        = s->bass;
    g_dsp.mid         = s->mid;
    g_dsp.treble      = s->treble;
    if (!g_dsp.vol_follow_knob) {
        g_dsp.volume  = s->volume;
    }
    g_dsp.color_idx   = s->color_idx;
    g_dsp.bypass      = s->bypass;
    g_dsp.split       = s->split;
    g_dsp.cab_mic[0]  = s->cab_mic[0];
    g_dsp.cab_mic[1]  = s->cab_mic[1];
    if (g_ps_slots[slot].eq_cut.magic == EQ_CUT_MAGIC) {
        g_dsp.eq_cut = g_ps_slots[slot].eq_cut;
    } else {
        eq_cut_default(&g_dsp.eq_cut); /* flash saved by older firmware: no cuts */
        g_ps_slots[slot].eq_cut = g_dsp.eq_cut;
    }
    if (g_ps_slots[slot].fx_tone.magic == FX_TONE_MAGIC) {
        g_dsp.fx_tone = g_ps_slots[slot].fx_tone;
    } else {
        fx_tone_default(&g_dsp.fx_tone);
        g_ps_slots[slot].fx_tone = g_dsp.fx_tone;
    }
    if (g_ps_slots[slot].mtap.magic == MTAP_MAGIC) {
        g_dsp.mtap = g_ps_slots[slot].mtap;
    } else {
        mtap_cfg_default(&g_dsp.mtap); /* flash saved by older firmware: original taps */
        g_ps_slots[slot].mtap = g_dsp.mtap;
    }
    if (g_ps_slots[slot].dyneq.magic == DYNEQ_MAGIC) {
        g_dsp.dyneq = g_ps_slots[slot].dyneq;
    } else {
        dyneq_cfg_default(&g_dsp.dyneq); /* flash saved by older firmware: built-in defaults */
        g_ps_slots[slot].dyneq = g_dsp.dyneq;
    }
    if (cold_code_ready()) dqs_slot_load(slot, &g_dsp.dyneq); /* each block's own (v1.3.73, #79) */
    const nam_cal_cfg_t *unsaved = unsaved_cal_get(&g_unsaved_cal, slot);
    if (unsaved) {
        g_dsp.nam_cal = *unsaved;
    } else if (g_ps_slots[slot].nam_cal.magic == NAM_CAL_MAGIC) {
        g_dsp.nam_cal = g_ps_slots[slot].nam_cal;
    } else {
        nam_cal_default(&g_dsp.nam_cal);
        g_ps_slots[slot].nam_cal = g_dsp.nam_cal;
    }
    if (g_ps_slots[slot].eq_cut_ext.magic == EQ_CUT_EXT_MAGIC) {
        g_dsp.eq_cut_ext = g_ps_slots[slot].eq_cut_ext;
    } else {
        eq_cut_ext_default(&g_dsp.eq_cut_ext);
        g_ps_slots[slot].eq_cut_ext = g_dsp.eq_cut_ext;
    }
    g_dsp.rev_ext = rev_ext_valid(g_ps_slots[slot].rev_ext);
    g_ps_slots[slot].rev_ext = g_dsp.rev_ext;
    fx_set_rev_ext(g_dsp.rev_ext); /* one byte: safe mid-crossfade */
    g_dsp.preset_flags = g_ps_slots[slot].flags;
    if (!sw_old_plays()) {
        fx_set_preset_flags(g_dsp.preset_flags);
    }
    g_dsp.looper_pos = g_ps_slots[slot].looper_pos ? 1u : 0u;
    g_dsp.env_trig = g_ps_slots[slot].env_trig;
    if (cold_code_ready()) {
        env_trig_sanitize(&g_dsp.env_trig);
        if (!g_hw_clock_seen) env_trig_reset();
    }
    for (int i = 0; i < FX_NUM_BLOCKS; i++) {
        g_dsp.fx_out_vol[i] = g_ps_slots[slot].fx_out_vol[i] & 0x7Fu;
        int sidx = fx_slot_index((uint8_t)i);
        for (int k = 0; k < 4; k++) {
            g_dsp.fx_ext_p[i][k] = g_ps_slots[slot].fx_ext_p[i][k] & 0x7Fu;
        }
        if (sidx >= 0 && !g_hw_clock_seen) fx_set_ext_p(sidx, g_dsp.fx_ext_p[i]); /* else at the commit */
    }
    tempo_slot_load(slot);
    if (cold_code_ready()) pt_slot_load(slot); /* the types its blocks played before (v1.3.55) */
    if (g_ps_slots[slot].knobs.magic == KNOB_MAP_MAGIC) {
        knob_map_validate(&g_dsp.knobs, &g_ps_slots[slot].knobs); /* re-validates all 4 knobs x 2 layers */
    } else {
        knob_map_default(&g_dsp.knobs); /* flash saved by older firmware: built-in jobs */
        g_ps_slots[slot].knobs = g_dsp.knobs;
    }
    if (g_ps_slots[slot].ext_ctrl_magic == KNOB_EXT_CTRL_MAGIC) {
        knob_target_t et = knob_unpack_target(g_ps_slots[slot].ext_ctrl_packed);
        g_dsp.ext_ctrl_magic = KNOB_EXT_CTRL_MAGIC;
        g_dsp.ext_ctrl_packed = knob_pack_target(et.block, et.pidx);
    } else {
        g_dsp.ext_ctrl_magic = KNOB_EXT_CTRL_MAGIC;
        g_dsp.ext_ctrl_packed = KNOB_PACK_BUILTIN;
    }
    g_dsp.pedal_fs_magic = PEDAL_FS_MAGIC;
    if (g_ps_slots[slot].pedal_fs_magic == PEDAL_FS_MAGIC) {
        pedal_fs_sanitize(&g_dsp.pedal_fs, &g_ps_slots[slot].pedal_fs);
    } else {
        pedal_fs_default(&g_dsp.pedal_fs);
    }
    if (cold_code_ready()) dsp_ext_fs_load_slot(slot, &g_dsp.ext_fs, &g_dsp.ext_fs_magic);
    if ((g_ps_slots[slot].eq_ext.flags & EQ_FLAG_VALID) != 0u) {
        g_dsp.eq_ext = g_ps_slots[slot].eq_ext;
    } else {
        fx_eq_ext_default(&g_dsp.eq_ext);
        g_ps_slots[slot].eq_ext = g_dsp.eq_ext;
    }
    if (cold_code_ready()) eqs_slot_load(slot, &g_dsp.eq_ext); /* each block's own (v1.3.77, #92) */
    uint16_t prev_en_mask = 0u;
    for (int i = 0; i < FX_NUM_BLOCKS; i++) {
        if (g_dsp.fx[i].enabled) prev_en_mask |= (uint16_t)(1u << i);
        g_dsp.chain_order[i] = s->chain_order[i];
        g_dsp.block_lane[i]  = s->block_lane[i];
        g_dsp.fx[i]          = s->fx[i];
    }
    if (cold_code_ready() && g_live_scenes) {
        scene_load_slot_to_live(slot);
    }
    /* Persistent Stomp Lock (#7): keep live ON/OFF state across preset switches when locked */
    if (g_hw_clock_seen && g_dsp.stomp_lock_mask != 0u) {
        for (int i = 0; i < FX_NUM_BLOCKS; i++) {
            if ((g_dsp.stomp_lock_mask & (uint16_t)(1u << i)) != 0u) {
                g_dsp.fx[i].enabled = (prev_en_mask & (uint16_t)(1u << i)) ? 1u : 0u;
            }
        }
    }
    if (unsaved_edits(&g_unsaved_cal, slot)) { /* its IR can be cleared, and not saved */
        if (!ir_entry_usable(s->cab1_ir_idx)) cab_without_ir(g_dsp.fx, 0);
        if (!ir_entry_usable(s->cab2_ir_idx)) cab_without_ir(g_dsp.fx, 1);
    }
    (void)dsp_tempo_apply(); /* synced blocks come in on the beat, not at their stored time */
    if (!g_hw_clock_seen) {
        fx_set_rev_ext(g_dsp.rev_ext);
        fx_set_preset_flags(g_dsp.preset_flags);
        if (cold_code_ready()) dsp_apply_fx_ext_p();
        cab_ir_set_mic_cfg(0, &g_dsp.cab_mic[0]);
        cab_ir_set_mic_cfg(1, &g_dsp.cab_mic[1]);
        if (cold_code_ready()) dsp_apply_eq_ext();
        else fx_set_eq_ext(&g_dsp.eq_ext);
        fx_set_eq_cut(g_dsp.eq_cut.lo_cc, g_dsp.eq_cut.hi_cc);
        fx_set_tone_cfg(&g_dsp.fx_tone);
        if (cold_code_ready()) dsp_apply_dyneq();
        dsp_apply_nam_cal(&g_dsp.nam_cal);
        dsp_apply_eq_cut_ext(&g_dsp.eq_cut_ext);
        apply_slot_irs_to_engines(s->cab1_ir_idx, s->cab2_ir_idx, g_dsp.fx);
    } else {
        fx_set_rev_ext(g_dsp.rev_ext); /* one byte: safe mid-crossfade */
        g_sw_pending_cab1_ir = s->cab1_ir_idx;
        g_sw_pending_cab2_ir = s->cab2_ir_idx;
        g_sw_reload_irs      = 1u;
        g_dsp.cab1_ir_ready  = ir_entry_usable(s->cab1_ir_idx) ? 1u : 0u;
        g_dsp.cab2_ir_ready  = ir_entry_usable(s->cab2_ir_idx) ? 1u : 0u;
        g_dsp.cab1_ir_long   = cab1_long_code_for_fx(s->cab1_ir_idx, g_dsp.fx[FX_CAB1].model);
        cab_change_to_switch(&g_cab_change);
    }
    dsp_sync_legacy_knobs_to_fx();
    if (g_hw_clock_seen) {
        switch_plan_carry(s);
        (void)switch_make_room();
    }
    return 1;
}

void dsp_save_params_to_slot(int slot) {
    if (!g_ps_slots || slot < 0 || slot >= DSP_NUM_SLOTS) return;
    preset_slot_t *s = &g_ps_slots[slot].base;
    s->gain       = g_dsp.gain;
    s->bass       = g_dsp.bass;
    s->mid        = g_dsp.mid;
    s->treble     = g_dsp.treble;
    s->volume     = g_dsp.volume;
    s->color_idx  = g_dsp.color_idx;
    s->bypass     = g_dsp.bypass;
    s->route_mode = g_dsp.route_mode;
    s->split      = g_dsp.split;
    s->cab_mic[0] = g_dsp.cab_mic[0];
    s->cab_mic[1] = g_dsp.cab_mic[1];
    if (cold_code_ready()) dsp_eq_ext_save(slot);
    else g_ps_slots[slot].eq_ext = g_dsp.eq_ext;
    g_ps_slots[slot].knobs = g_dsp.knobs;
    g_ps_slots[slot].ext_ctrl_magic = g_dsp.ext_ctrl_magic;
    g_ps_slots[slot].ext_ctrl_packed = g_dsp.ext_ctrl_packed;
    g_ps_slots[slot].pedal_fs_magic = PEDAL_FS_MAGIC;
    pedal_fs_sanitize(&g_ps_slots[slot].pedal_fs,
                      g_dsp.pedal_fs_magic == PEDAL_FS_MAGIC ? &g_dsp.pedal_fs : NULL);
    if (cold_code_ready()) dsp_ext_fs_save_slot(slot);
    g_ps_slots[slot].eq_cut = g_dsp.eq_cut;
    g_ps_slots[slot].fx_tone = g_dsp.fx_tone;
    g_ps_slots[slot].mtap = g_dsp.mtap;
    if (cold_code_ready()) dsp_dyneq_save(slot);
    else g_ps_slots[slot].dyneq = g_dsp.dyneq;
    g_ps_slots[slot].nam_cal = g_dsp.nam_cal;
    g_ps_slots[slot].eq_cut_ext = g_dsp.eq_cut_ext;
    g_ps_slots[slot].rev_ext = rev_ext_valid(g_dsp.rev_ext);
    g_ps_slots[slot].flags = g_dsp.preset_flags;
    g_ps_slots[slot].looper_pos = g_dsp.looper_pos ? 1u : 0u;
    g_ps_slots[slot].env_trig = g_dsp.env_trig;
    for (int i = 0; i < FX_NUM_BLOCKS; i++) {
        g_ps_slots[slot].fx_out_vol[i] = g_dsp.fx_out_vol[i] & 0x7Fu;
        for (int k = 0; k < 4; k++) g_ps_slots[slot].fx_ext_p[i][k] = g_dsp.fx_ext_p[i][k] & 0x7Fu;
    }
    tempo_slot_save(slot);
    if (cold_code_ready()) pt_slot_save(slot);
    for (int i = 0; i < FX_NUM_BLOCKS; i++) {
        s->chain_order[i] = g_dsp.chain_order[i];
        s->block_lane[i]  = g_dsp.block_lane[i];
        s->fx[i]          = g_dsp.fx[i];
    }
    if (cold_code_ready() && g_live_scenes) {
        scene_save_live_to_slot(slot);
    }
    if (cold_code_ready()) preset_store_mark_slot_dirty(slot);
}

void dsp_save_edits_to_slot(int slot) {
    if (!g_ps_slots || slot < 0 || slot >= DSP_NUM_SLOTS) return;
    uint8_t saved_bypass = g_ps_slots[slot].base.bypass;
    dsp_save_params_to_slot(slot);
    g_ps_slots[slot].base.bypass = saved_bypass;
}

int dsp_slot_view(int slot, dsp_state_t *out) {
    if (!g_ps_slots || slot < 0 || slot >= DSP_NUM_SLOTS) return 0;
    const preset_slot_t *s = &g_ps_slots[slot].base;
    if (s->valid != SLOT_VALID_MAGIC) return 0;
    *out = g_dsp;
    out->active_slot = (uint8_t)slot;
    out->gain        = s->gain;
    out->bass        = s->bass;
    out->mid         = s->mid;
    out->treble      = s->treble;
    out->volume      = s->volume;
    out->color_idx   = s->color_idx;
    out->bypass      = s->bypass;
    out->route_mode  = s->route_mode;
    out->split       = s->split;
    out->cab_mic[0]  = s->cab_mic[0];
    out->cab_mic[1]  = s->cab_mic[1];
    out->cab1_ir_long = cab1_long_code_for_fx(s->cab1_ir_idx, s->fx[FX_CAB1].model);
    if ((g_ps_slots[slot].eq_ext.flags & EQ_FLAG_VALID) != 0u) out->eq_ext = g_ps_slots[slot].eq_ext;
    else fx_eq_ext_default(&out->eq_ext);
    if (g_ps_slots[slot].eq_cut.magic == EQ_CUT_MAGIC)     out->eq_cut = g_ps_slots[slot].eq_cut;
    else eq_cut_default(&out->eq_cut);
    if (g_ps_slots[slot].fx_tone.magic == FX_TONE_MAGIC)   out->fx_tone = g_ps_slots[slot].fx_tone;
    else fx_tone_default(&out->fx_tone);
    if (g_ps_slots[slot].mtap.magic == MTAP_MAGIC)         out->mtap = g_ps_slots[slot].mtap;
    else mtap_cfg_default(&out->mtap);
    if (g_ps_slots[slot].dyneq.magic == DYNEQ_MAGIC)       out->dyneq = g_ps_slots[slot].dyneq;
    else dyneq_cfg_default(&out->dyneq);
    if (g_ps_slots[slot].nam_cal.magic == NAM_CAL_MAGIC)   out->nam_cal = g_ps_slots[slot].nam_cal;
    else nam_cal_default(&out->nam_cal);
    if (g_ps_slots[slot].eq_cut_ext.magic == EQ_CUT_EXT_MAGIC) out->eq_cut_ext = g_ps_slots[slot].eq_cut_ext;
    else eq_cut_ext_default(&out->eq_cut_ext);
    out->rev_ext = rev_ext_valid(g_ps_slots[slot].rev_ext);
    tempo_slot_read(slot, &out->tempo);
    if (g_ps_slots[slot].knobs.magic == KNOB_MAP_MAGIC)     out->knobs  = g_ps_slots[slot].knobs;
    else knob_map_default(&out->knobs);
    if (g_ps_slots[slot].ext_ctrl_magic == KNOB_EXT_CTRL_MAGIC) {
        knob_target_t et = knob_unpack_target(g_ps_slots[slot].ext_ctrl_packed);
        out->ext_ctrl_magic = KNOB_EXT_CTRL_MAGIC;
        out->ext_ctrl_packed = knob_pack_target(et.block, et.pidx);
    } else {
        out->ext_ctrl_magic = KNOB_EXT_CTRL_MAGIC;
        out->ext_ctrl_packed = KNOB_PACK_BUILTIN;
    }
    out->pedal_fs_magic = PEDAL_FS_MAGIC;
    if (g_ps_slots[slot].pedal_fs_magic == PEDAL_FS_MAGIC) {
        pedal_fs_sanitize(&out->pedal_fs, &g_ps_slots[slot].pedal_fs);
    } else {
        pedal_fs_default(&out->pedal_fs);
    }
    if (cold_code_ready()) dsp_ext_fs_load_slot(slot, &out->ext_fs, &out->ext_fs_magic);
    for (int i = 0; i < FX_NUM_BLOCKS; i++) {
        out->chain_order[i] = s->chain_order[i];
        out->block_lane[i]  = s->block_lane[i];
        out->fx[i]          = s->fx[i];
    }
    if (cold_code_ready()) scene_apply_slot_view(slot, out);
    return 1;
}

int dsp_clear_slot(int slot) {
    if (!g_ps_slots || slot <= 0 || slot >= DSP_NUM_SLOTS || slot == (int)g_dsp.active_slot) return 0;
    preset_slot_t *s = &g_ps_slots[slot].base;
    /* Never blindly clear CAP_POOL[slot] / IR_POOL[slot]: pooled indices may be referenced by
     * another preset or committed on flash. Clear the slot refs and let refcounted GC reclaim
     * only genuinely unreferenced entries. */
    memset(s, 0, sizeof(*s));
    s->nam1_cap_idx = DSP_CAP_NONE;
    s->nam2_cap_idx = DSP_CAP_NONE;
    s->cab1_ir_idx  = CAB_IR_NONE;
    s->cab2_ir_idx  = CAB_IR_NONE;
    fx_eq_ext_default(&g_ps_slots[slot].eq_ext);
    knob_map_default(&g_ps_slots[slot].knobs);
    g_ps_slots[slot].ext_ctrl_magic = KNOB_EXT_CTRL_MAGIC;
    g_ps_slots[slot].ext_ctrl_packed = KNOB_PACK_BUILTIN;
    g_ps_slots[slot].pedal_fs_magic = PEDAL_FS_MAGIC;
    pedal_fs_default(&g_ps_slots[slot].pedal_fs);
    g_ps_slots[slot].ext_fs_magic = 0u;
    memset(&g_ps_slots[slot].ext_fs, 0, sizeof(g_ps_slots[slot].ext_fs));
    g_ps_slots[slot].scene_magic = 0u;
    g_ps_slots[slot].scene_count = 1u;
    g_ps_slots[slot].active_scene = 0u;
    g_ps_slots[slot].scene_pad = 0u;
    memset(g_ps_slots[slot].scene_name0, 0, sizeof(g_ps_slots[slot].scene_name0));
    memset(g_ps_slots[slot].scenes, 0, sizeof(g_ps_slots[slot].scenes));
    eq_cut_default(&g_ps_slots[slot].eq_cut);
    fx_tone_default(&g_ps_slots[slot].fx_tone);
    mtap_cfg_default(&g_ps_slots[slot].mtap);
    dyneq_cfg_default(&g_ps_slots[slot].dyneq);
    nam_cal_default(&g_ps_slots[slot].nam_cal);
    eq_cut_ext_default(&g_ps_slots[slot].eq_cut_ext);
    g_ps_slots[slot].rev_ext = REV_EXT_DEFAULT;
    g_ps_slots[slot].flags = 0u;
    g_ps_slots[slot].looper_pos = 0u;
    memset(g_ps_slots[slot].fx_out_vol, 0, sizeof(g_ps_slots[slot].fx_out_vol));
    memset(g_ps_slots[slot].fx_ext_p, 0, sizeof(g_ps_slots[slot].fx_ext_p));
    tempo_slot_clear(slot);
    if (cold_code_ready()) {
        pt_slot_clear(slot);
        dqs_slot_clear(slot);
        eqs_slot_clear(slot);
    }
    preset_store_mark_slot_dirty(slot);
    (void)preset_store_gc();
    return 1;
}

int dsp_clone_slot(int src_slot, int dst_slot) {
    if (!g_ps_slots || !CAP_POOL || !IR_POOL) return 0;
    if (src_slot < 0 || src_slot >= DSP_NUM_SLOTS || dst_slot < 0 || dst_slot >= DSP_NUM_SLOTS) return 0;
    preset_slot_t *src = &g_ps_slots[src_slot].base;
    if (src->valid != SLOT_VALID_MAGIC) return 0;
    if (src_slot == dst_slot) return 1;

    /* Snapshot source pool indices before any alloc. */
    uint8_t src_nam1 = src->nam1_cap_idx;
    uint8_t src_nam2 = src->nam2_cap_idx;
    uint8_t src_cab1 = src->cab1_ir_idx;
    uint8_t src_cab2 = src->cab2_ir_idx;
    const int16_t *src_tail = long_tail_of(src_cab1);
    uint8_t src_tail_idx = CAB_IR_NONE;
    if (src_tail && src_cab1 < CAB_IR_POOL_SIZE) {
        src_tail_idx = (uint8_t)IR_POOL[src_cab1].name[23];
    }

    int need_cap1 = (src_nam1 < DSP_CAP_POOL_SIZE && CAP_POOL[src_nam1].valid == CAP_VALID_MAGIC);
    int need_cap2 = (src_nam2 < DSP_CAP_POOL_SIZE && CAP_POOL[src_nam2].valid == CAP_VALID_MAGIC);
    int src_ac200 = (ac200_slot_of(src_cab1) != NULL);
    int need_ir1  = (!cab_ir_idx_is_ac200(src_cab1) && ir_entry_usable(src_cab1));
    int need_tail = (need_ir1 && src_tail && src_tail_idx < CAB_IR_POOL_SIZE);
    int need_ir2  = (!src_tail && !src_ac200 && src_cab2 < CAB_IR_POOL_SIZE && IR_POOL[src_cab2].valid == IR_VALID_MAGIC);

    /* Allocate all required destination pool entries BEFORE mutating dst_slot so any pool-full
     * failure returns 0 cleanly with zero partial references or OOB indexing. */
    uint8_t cap1 = DSP_CAP_NONE, cap2 = DSP_CAP_NONE;
    uint8_t ir1  = CAB_IR_NONE,  tail = CAB_IR_NONE, ir2 = CAB_IR_NONE;
    if (need_cap1) {
        cap1 = alloc_cap_idx(dst_slot, 0, DSP_CAP_NONE);
        if (cap1 == DSP_CAP_NONE || cap1 >= DSP_CAP_POOL_SIZE) return 0;
    }
    if (need_cap2) {
        cap2 = alloc_cap_idx(dst_slot, 1, cap1);
        if (cap2 == DSP_CAP_NONE || cap2 >= DSP_CAP_POOL_SIZE) return 0;
    }
    if (need_ir1) {
        ir1 = alloc_ir_idx(dst_slot, 0, CAB_IR_NONE);
        if (ir1 == CAB_IR_NONE || ir1 >= CAB_IR_POOL_SIZE) return 0;
    }
    if (need_tail) {
        tail = alloc_ir_idx(dst_slot, 1, ir1);
        if (tail == CAB_IR_NONE || tail >= CAB_IR_POOL_SIZE) return 0;
    } else if (need_ir2) {
        ir2 = alloc_ir_idx(dst_slot, 1, ir1);
        if (ir2 == CAB_IR_NONE || ir2 >= CAB_IR_POOL_SIZE) return 0;
    }

    g_ps_slots[dst_slot] = g_ps_slots[src_slot];
    preset_slot_t *dst = &g_ps_slots[dst_slot].base;
    g_ps_slots[dst_slot].scene_pad = 0u;
    const nam_cal_cfg_t *unsaved = unsaved_cal_get(&g_unsaved_cal, src_slot);
    if (unsaved) g_ps_slots[dst_slot].nam_cal = *unsaved;
    g_ps_slots[dst_slot].rev_ext = rev_ext_valid(g_ps_slots[dst_slot].rev_ext);
    tempo_slot_copy(src_slot, dst_slot);
    if (cold_code_ready()) {
        pt_slot_copy(src_slot, dst_slot);
        dqs_slot_copy(src_slot, dst_slot);
        eqs_slot_copy(src_slot, dst_slot);
    }

    dst->nam1_cap_idx = DSP_CAP_NONE;
    dst->nam2_cap_idx = DSP_CAP_NONE;
    dst->cab1_ir_idx  = CAB_IR_NONE;
    dst->cab2_ir_idx  = CAB_IR_NONE;

    if (need_cap1) {
        CAP_POOL[cap1] = CAP_POOL[src_nam1];
        dst->nam1_cap_idx = cap1;
    }
    if (need_cap2) {
        CAP_POOL[cap2] = CAP_POOL[src_nam2];
        dst->nam2_cap_idx = cap2;
    }
    if (need_ir1) {
        IR_POOL[ir1] = IR_POOL[src_cab1];
        dst->cab1_ir_idx = ir1;
        if (need_tail) {
            IR_POOL[tail] = IR_POOL[src_tail_idx];
            IR_POOL[tail].name[23] = (char)ir1;
            IR_POOL[ir1].name[23]  = (char)tail;
            dst->cab2_ir_idx = tail;
        } else if (IR_POOL[ir1].valid == IR_LONG_MAGIC) {
            IR_POOL[ir1].valid    = IR_VALID_MAGIC;
            IR_POOL[ir1].name[23] = 0;
        }
    } else if (src_ac200) {
        dst->cab1_ir_idx = src_cab1;
    }
    if (need_ir2) {
        IR_POOL[ir2] = IR_POOL[src_cab2];
        dst->cab2_ir_idx = ir2;
    }
    dst->valid = SLOT_VALID_MAGIC;
    preset_store_mark_slot_dirty(dst_slot);
    if (dst->nam1_cap_idx < DSP_CAP_POOL_SIZE) preset_store_mark_cap_dirty(dst->nam1_cap_idx);
    if (dst->nam2_cap_idx < DSP_CAP_POOL_SIZE) preset_store_mark_cap_dirty(dst->nam2_cap_idx);
    if (dst->cab1_ir_idx < CAB_IR_POOL_SIZE)   preset_store_mark_ir_dirty(dst->cab1_ir_idx);
    if (dst->cab2_ir_idx < CAB_IR_POOL_SIZE)   preset_store_mark_ir_dirty(dst->cab2_ir_idx);
    return 1;
}

int dsp_write_slot_state(int slot, float gain, float bass, float mid, float treble, float volume,
                         uint8_t color_idx, uint8_t route_mode,
                         const uint8_t order[FX_NUM_BLOCKS], const fx_block_t fx[FX_NUM_BLOCKS],
                         const uint8_t *lanes_opt, const split_cfg_t *split_opt,
                         const cab_mic_cfg_t *mics_opt, int defer_live) {
    if (!g_ps_slots || slot < 0 || slot >= DSP_NUM_SLOTS) return 0;
    /* Validate exact permutation of 0..FX_NUM_BLOCKS-1 */
    uint16_t seen = 0u;
    for (int i = 0; i < FX_NUM_BLOCKS; i++) {
        if (order[i] >= FX_NUM_BLOCKS) return 0;
        seen |= (uint16_t)(1u << order[i]);
    }
    if (seen != ((1u << FX_NUM_BLOCKS) - 1u)) return 0;

    preset_slot_t *s = &g_ps_slots[slot].base;
    /* An empty slot becomes a real preset here, so selecting it switches the editor onto it. */
    if (s->valid != SLOT_VALID_MAGIC) {
        init_default_slot_params(s, (uint8_t)(slot & 7), "New Rig");
    }
    s->gain       = gain;
    s->bass       = bass;
    s->mid        = mid;
    s->treble     = treble;
    s->volume     = volume;
    s->color_idx  = color_idx & 7u;
    s->route_mode = route_mode;
    for (int i = 0; i < FX_NUM_BLOCKS; i++) {
        s->chain_order[i] = order[i];
        s->fx[i]          = fx[i];
        if (lanes_opt) s->block_lane[i] = lanes_opt[i] & 3u;
    }
    if (split_opt) s->split = *split_opt;
    if (mics_opt) {
        s->cab_mic[0] = mics_opt[0];
        s->cab_mic[1] = mics_opt[1];
    }

    /* If updating the currently active slot (and not deferring to a clickless dsp_select_slot),
     * mirror params live smoothly without interrupting audio! */
    if (!defer_live && g_dsp.active_slot == (uint8_t)slot) {
        g_dsp.gain       = s->gain;
        g_dsp.bass       = s->bass;
        g_dsp.mid        = s->mid;
        g_dsp.treble     = s->treble;
        if (!g_dsp.vol_follow_knob) g_dsp.volume = s->volume;
        g_dsp.color_idx  = s->color_idx;
        g_dsp.route_mode = s->route_mode;
        if (split_opt) g_dsp.split = s->split;
        if (mics_opt) {
            g_dsp.cab_mic[0] = s->cab_mic[0];
            g_dsp.cab_mic[1] = s->cab_mic[1];
            cab_ir_set_mic_cfg(0, &g_dsp.cab_mic[0]);
            cab_ir_set_mic_cfg(1, &g_dsp.cab_mic[1]);
        }
        for (int i = 0; i < FX_NUM_BLOCKS; i++) {
            const uint8_t was = g_dsp.fx[i].model;
            g_dsp.chain_order[i] = s->chain_order[i];
            g_dsp.fx[i]          = s->fx[i];
            if ((i == FX_CAB1 || i == FX_CAB2) && was != g_dsp.fx[i].model) cab_changed(i == FX_CAB2);
            if (lanes_opt) g_dsp.block_lane[i] = s->block_lane[i];
        }
        dsp_sync_legacy_knobs_to_fx();
    }
    s->valid = SLOT_VALID_MAGIC;
    preset_store_mark_slot_dirty(slot);
    return 1;
}

void dsp_set_cab_mic(int unit, const cab_mic_cfg_t *cfg) {
    if (unit < 0 || unit >= (int)CAB_NUM_UNITS || !cfg) return;
    cab_mic_cfg_t prev = g_dsp.cab_mic[unit];
    cab_ir_set_mic_cfg(unit, cfg);
    cab_ir_get_mic_cfg(unit, &g_dsp.cab_mic[unit]);
    if (unit == 0 && g_dsp.fx[FX_CAB1].model == CAB_MODEL_CUSTOM) {
        const cab_mic_cfg_t *cur = &g_dsp.cab_mic[0];
        uint8_t mask = CAB_FLAG_DUAL_IR_MIX | CAB_FLAG_MIC1_MUTE | CAB_FLAG_MIC2_MUTE;
        int was_dual = (prev.reserved & CAB_FLAG_DUAL_IR_MIX) != 0u;
        int now_dual = (cur->reserved & CAB_FLAG_DUAL_IR_MIX) != 0u;
        int mix_changed = (was_dual != now_dual) ||
            (now_dual && (prev.mic_blend != cur->mic_blend ||
                          prev.mic2_phase != cur->mic2_phase ||
                          (prev.reserved & mask) != (cur->reserved & mask)));
        if (mix_changed && g_ps_slots && IR_POOL) {
            preset_slot_t *s = &g_ps_slots[g_dsp.active_slot].base;
            if (ir_entry_usable(s->cab1_ir_idx) && !cab_waits(FX_CAB1)) { /* else it is loaded with this mix */
                load_cab1_ir(s->cab1_ir_idx, s->cab2_ir_idx);
            }
        }
    }
}

COLD_TEXT void dsp_set_split_cfg(const split_cfg_t *cfg, const uint8_t lanes[FX_NUM_BLOCKS]) {
    if (cfg) {
        g_dsp.split = *cfg;
        g_dsp.split.enabled    &= 1u;
        g_dsp.split.split_type &= 1u;
        g_dsp.split.xover_cc   &= 0x7Fu;
        g_dsp.split.level_a    &= 0x7Fu;
        g_dsp.split.level_b    &= 0x7Fu;
        g_dsp.split.pan_a      &= 0x7Fu;
        g_dsp.split.pan_b      &= 0x7Fu;
        g_dsp.split.flags      &= 0x7Fu;
        g_dsp.split.blend_cc   &= 0x7Fu;
    }
    if (lanes) {
        for (int i = 0; i < FX_NUM_BLOCKS; i++) {
            g_dsp.block_lane[i] = lanes[i] & 3u;
        }
    }
}

int dsp_saved_slot_ranges(int slot, uint32_t flash_pool_off, pool_range_t *out) {
    /* Legacy v1 pool_keep helper (unused in v2; preset_store reads committed 2048 B sibling directly). */
    (void)slot;
    (void)flash_pool_off;
    (void)out;
    return 0;
}
typedef char pool_keep_ranges_check[(2 + 10 + 4 <= POOL_KEEP_MAX_RANGES) ? 1 : -1];

const char *dsp_slot_name(int slot) {
    if (!g_ps_slots || slot < 0 || slot >= DSP_NUM_SLOTS || g_ps_slots[slot].base.valid != SLOT_VALID_MAGIC) return NULL;
    return g_ps_slots[slot].base.name;
}

int dsp_set_slot_name(int slot, const char *name) {
    if (!g_ps_slots || slot < 0 || slot >= DSP_NUM_SLOTS || g_ps_slots[slot].base.valid != SLOT_VALID_MAGIC) return 0;
    copy_name(g_ps_slots[slot].base.name, name);
    preset_store_mark_slot_dirty(slot);
    return 1;
}

#ifdef TONEX_PEDAL_IK129
uint8_t dsp_slot_color(int slot) {
    if (!g_ps_slots || slot < 0 || slot >= DSP_NUM_SLOTS || g_ps_slots[slot].base.valid != SLOT_VALID_MAGIC) return 0u;
    return g_ps_slots[slot].base.color_idx;
}
#endif

COLD_TEXT static int bytes_differ(const void *a, const void *b, uint32_t n) {
    const uint8_t *x = (const uint8_t *)a, *y = (const uint8_t *)b;
    while (n--) {
        if (*x++ != *y++) return 1;
    }
    return 0;
}

/* Compares with what dsp_select_slot puts live from the slot (it writes defaults back into the side
 * tables of slots saved by older firmware, and re-validates the knob map). Floats bit for bit:
 * both sides are copies of the same values. */
int dsp_live_differs_from_slot(int slot) {
    if (!g_ps_slots || slot < 0 || slot >= DSP_NUM_SLOTS) return 0;
    const preset_slot_t *s = &g_ps_slots[slot].base;
    if (s->valid != SLOT_VALID_MAGIC) return 0;
    int non_zero_scene = (cold_code_ready() && g_live_scenes && g_live_scenes->active != 0u);
    if (g_dsp.color_idx != s->color_idx || g_dsp.route_mode != s->route_mode) return 1;
    if (!non_zero_scene) {
        if (f_to_u7(g_dsp.gain) != f_to_u7(s->gain) ||
            f_to_u7(g_dsp.bass) != f_to_u7(s->bass) ||
            f_to_u7(g_dsp.mid) != f_to_u7(s->mid) ||
            f_to_u7(g_dsp.treble) != f_to_u7(s->treble))
            return 1;
        if (!g_dsp.vol_follow_knob && f_to_u7(g_dsp.volume) != f_to_u7(s->volume)) return 1;
        if (bytes_differ(g_dsp.chain_order, s->chain_order, sizeof(s->chain_order)) ||
            bytes_differ(g_dsp.block_lane, s->block_lane, sizeof(s->block_lane)) ||
            bytes_differ(&g_dsp.split, &s->split, sizeof(s->split)) ||
            bytes_differ(g_dsp.cab_mic, s->cab_mic, sizeof(s->cab_mic)))
            return 1;
        tempo_cfg_t t;
        tempo_slot_read(slot, &t);
        if (bytes_differ(&g_dsp.tempo, &t, sizeof(t))) return 1;
        for (int i = 0; i < FX_NUM_BLOCKS; i++) {
            fx_block_t b = g_dsp.fx[i];
            if (t.div[i] != TEMPO_FREE) b.p[0] = s->fx[i].p[0]; /* follows the tempo: not an edit (v1.3.52) */
            if (bytes_differ(&b, &s->fx[i], sizeof(b))) return 1;
        }
    }
    knob_map_t k;
    if (g_ps_slots[slot].knobs.magic == KNOB_MAP_MAGIC) knob_map_validate(&k, &g_ps_slots[slot].knobs);
    else knob_map_default(&k);
    dyneq_cfg_t dq;
    if (g_ps_slots[slot].dyneq.magic == DYNEQ_MAGIC) dq = g_ps_slots[slot].dyneq;
    else dyneq_cfg_default(&dq);
    nam_cal_cfg_t nc;
    if (g_ps_slots[slot].nam_cal.magic == NAM_CAL_MAGIC) nc = g_ps_slots[slot].nam_cal;
    else nam_cal_default(&nc);
    eq_ext_cfg_t eq;
    if ((g_ps_slots[slot].eq_ext.flags & EQ_FLAG_VALID) != 0u) eq = g_ps_slots[slot].eq_ext;
    else fx_eq_ext_default(&eq);
    eq_cut_ext_t ec;
    if (g_ps_slots[slot].eq_cut_ext.magic == EQ_CUT_EXT_MAGIC) ec = g_ps_slots[slot].eq_cut_ext;
    else eq_cut_ext_default(&ec);
    knob_target_t live_ext = dsp_ext_ctrl_target(&g_dsp);
    knob_target_t slot_ext = { KNOB_BUILTIN, 0u };
    if (g_ps_slots[slot].ext_ctrl_magic == KNOB_EXT_CTRL_MAGIC) {
        slot_ext = knob_unpack_target(g_ps_slots[slot].ext_ctrl_packed);
    }
    pedal_fs_cfg_t live_pfs, slot_pfs;
    dsp_pedal_fs_cfg(&g_dsp, &live_pfs);
    if (g_ps_slots[slot].pedal_fs_magic == PEDAL_FS_MAGIC) {
        pedal_fs_sanitize(&slot_pfs, &g_ps_slots[slot].pedal_fs);
    } else {
        pedal_fs_default(&slot_pfs);
    }
    return bytes_differ(&g_dsp.knobs, &k, sizeof(k)) ||
           live_ext.block != slot_ext.block ||
           live_ext.pidx != slot_ext.pidx ||
           !pedal_fs_equal(&live_pfs, &slot_pfs) ||
           (cold_code_ready() && dsp_ext_fs_differs_slot(slot)) ||
           (cold_code_ready() && g_live_scenes && scene_live_differs_from_slot(slot)) ||
           (!non_zero_scene && (
               bytes_differ(&g_dsp.eq_ext, &eq, sizeof(eq_ext_cfg_t)) ||
               bytes_differ(&g_dsp.eq_cut, &g_ps_slots[slot].eq_cut, sizeof(eq_cut_cfg_t)) ||
               bytes_differ(&g_dsp.fx_tone, &g_ps_slots[slot].fx_tone, sizeof(fx_tone_cfg_t)) ||
               rev_ext_valid(g_dsp.rev_ext) != rev_ext_valid(g_ps_slots[slot].rev_ext) ||
               (cold_code_ready() && eqs_live_differs(slot, &eq))
           )) ||
           bytes_differ(&g_dsp.mtap, &g_ps_slots[slot].mtap, sizeof(mtap_cfg_t)) ||
           bytes_differ(&g_dsp.dyneq, &dq, sizeof(dyneq_cfg_t)) ||
           (cold_code_ready() && dqs_live_differs(slot, &dq)) ||
           bytes_differ(&g_dsp.nam_cal, &nc, sizeof(nam_cal_cfg_t)) ||
           bytes_differ(&g_dsp.eq_cut_ext, &ec, sizeof(eq_cut_ext_t)) ||
           bytes_differ(&g_dsp.env_trig, &g_ps_slots[slot].env_trig, sizeof(env_trig_cfg_t));
}

static void eq_cut_default(eq_cut_cfg_t *c) {
    c->magic    = EQ_CUT_MAGIC;
    c->lo_cc    = EQ_CUT_LO_OFF;
    c->hi_cc    = EQ_CUT_HI_OFF;
    c->reserved = 0u;
}

COLD_TEXT void dsp_set_eq_cut(int slot_or_live, uint8_t lo_cc, uint8_t hi_cc) {
    eq_cut_cfg_t c;
    eq_cut_default(&c);
    c.lo_cc = lo_cc & 0x7Fu;
    c.hi_cc = hi_cc & 0x7Fu;
    if (g_ps_slots && slot_or_live >= 0 && slot_or_live < DSP_NUM_SLOTS) {
        g_ps_slots[slot_or_live].eq_cut = c;
        preset_store_mark_slot_dirty(slot_or_live);
        if ((uint8_t)slot_or_live == g_dsp.active_slot) {
            g_dsp.eq_cut = c;
            fx_set_eq_cut(c.lo_cc, c.hi_cc);
        }
    } else {
        g_dsp.eq_cut = c;
        fx_set_eq_cut(c.lo_cc, c.hi_cc);
    }
}

COLD_TEXT void dsp_set_fx_tone(int slot_or_live, const fx_tone_cfg_t *cfg) {
    fx_tone_cfg_t c;
    fx_tone_default(&c);
    if (cfg) {
        c.dly_lo_cc   = cfg->dly_lo_cc & 0x7Fu;
        c.dly_hi_cc   = cfg->dly_hi_cc & 0x7Fu;
        c.rev_lo_cc   = cfg->rev_lo_cc & 0x7Fu;
        c.rev_hi_cc   = cfg->rev_hi_cc & 0x7Fu;
        c.flags       = cfg->flags & 0x7Fu;
        c.dly_duck_cc = cfg->dly_duck_cc & 0x7Fu;
        c.frz_motion_cc = cfg->frz_motion_cc & 0x7Fu;
    }
    if (g_ps_slots && slot_or_live >= 0 && slot_or_live < DSP_NUM_SLOTS) {
        g_ps_slots[slot_or_live].fx_tone = c;
        preset_store_mark_slot_dirty(slot_or_live);
        if ((uint8_t)slot_or_live == g_dsp.active_slot) {
            g_dsp.fx_tone = c;
            fx_set_tone_cfg(&c);
        }
    } else {
        g_dsp.fx_tone = c;
        fx_set_tone_cfg(&c);
    }
}

/* 4-Tap per-tap settings of slot 0..15 or the live preset: unit 0 / 1 (one per delay block).
 * A unit whose block is MTAP_BLOCK_NONE removes it (that delay plays the original taps). */
COLD_TEXT void dsp_set_mtap(int slot_or_live, uint8_t unit, const mtap_unit_t *u) {
    if (unit >= FX_TIME_INSTANCES || !u) return;
    mtap_unit_t c = *u;
    c.block &= 0x7Fu;
    c.flags = mtap_sanitize_flags(c.flags);
    for (uint32_t t = 0; t < MTAP_TAPS; t++) {
        c.tap[t].time_hi &= 0x7Fu; c.tap[t].time_lo &= 0x7Fu;
        c.tap[t].fb_cc &= 0x7Fu; c.tap[t].pan_cc &= 0x7Fu; c.tap[t].lvl_cc &= 0x7Fu;
    }
    if (c.block >= FX_NUM_BLOCKS) c.block = MTAP_BLOCK_NONE;
    mtap_cfg_t *dst = (g_ps_slots && slot_or_live >= 0 && slot_or_live < DSP_NUM_SLOTS) ? &g_ps_slots[slot_or_live].mtap : &g_dsp.mtap;
    if (dst->magic != MTAP_MAGIC) mtap_cfg_default(dst);
    /* one unit per block: a block moving to the other unit leaves its old one */
    if (c.block != MTAP_BLOCK_NONE && dst->u[unit ^ 1u].block == c.block) dst->u[unit ^ 1u].block = MTAP_BLOCK_NONE;
    dst->u[unit] = c;
    if (dst != &g_dsp.mtap) {
        preset_store_mark_slot_dirty(slot_or_live);
        if ((uint8_t)slot_or_live == g_dsp.active_slot) {
            g_dsp.mtap = *dst;
            g_time_fx_sig_ok = 0u;
        }
    } else {
        g_time_fx_sig_ok = 0u;
    }
}

COLD_TEXT void dsp_get_mtap(int slot_or_live, mtap_cfg_t *out) {
    const mtap_cfg_t *src = (g_ps_slots && slot_or_live >= 0 && slot_or_live < DSP_NUM_SLOTS) ? &g_ps_slots[slot_or_live].mtap : &g_dsp.mtap;
    if (src->magic == MTAP_MAGIC) *out = *src;
    else mtap_cfg_default(out);
}

/* ---- Dynamic EQ (v1.3.61, #33; a setting per block since v1.3.73, #79: dyneq_store.h) ---- */

COLD_TEXT static int dsp_is_dyneq(const fx_block_t *fb, uint8_t blk) {
    return fx_effective_cat(blk, fb->model) == FXCAT_EXT && fx_sub_model(fb->model) == FXEXT_DYNEQ;
}

/* The engine plays the live preset: each block its own setting. */
COLD_TEXT void dsp_apply_dyneq(void) {
    if (dqs_ready()) dqs_live_apply();
    else dyneq_set_cfg(&g_dsp.dyneq);
}

/* Saving into `slot`: the preset's setting becomes the one of its first Dynamic EQ block in chain
 * order (what firmware before v1.3.73 plays for every block), each block keeps its own. */
COLD_TEXT void dsp_dyneq_save(int slot) {
    for (int i = 0; i < FX_NUM_BLOCKS; i++) {
        uint8_t blk = g_dsp.chain_order[i];
        if (blk >= FX_NUM_BLOCKS || !dsp_is_dyneq(&g_dsp.fx[blk], blk)) continue;
        dyneq_cfg_t first;
        dqs_live_get(fx_slot_index(blk), &g_dsp.dyneq, &first);
        g_dsp.dyneq = first;
        break;
    }
    if (g_ps_slots && slot >= 0 && slot < DSP_NUM_SLOTS) {
        g_ps_slots[slot].dyneq = g_dsp.dyneq;
    }
    dqs_slot_save(slot, &g_dsp.dyneq);
}

COLD_TEXT void dsp_set_dyneq(int slot_or_live, int blk, const dyneq_cfg_t *c) {
    dyneq_cfg_t clean;
    if (!c || c->magic != DYNEQ_MAGIC) {
        dyneq_cfg_default(&clean);
    } else {
        uint8_t w[DYNEQ_WIRE_LEN];
        dyneq_to_wire(c, w);
        dyneq_from_wire(&clean, w);
    }
    const int sidx = (blk >= 0 && blk < FX_NUM_BLOCKS) ? fx_slot_index((uint8_t)blk) : -1;
    if (blk >= 0 && sidx < 0) return; /* not a block that can be a Dynamic EQ */
    const int is_slot = g_ps_slots && slot_or_live >= 0 && slot_or_live < DSP_NUM_SLOTS;
    const int live = !is_slot || (uint8_t)slot_or_live == g_dsp.active_slot;
    if (is_slot) {
        if (sidx >= 0) {
            dqs_slot_set(slot_or_live, sidx, &clean);
        } else {
            g_ps_slots[slot_or_live].dyneq = clean; /* an editor before v1.3.73: one setting for every block */
            dqs_slot_set_all(slot_or_live);
        }
        preset_store_mark_slot_dirty(slot_or_live);
    }
    if (!live) return;
    if (sidx >= 0 && dqs_ready()) {
        dqs_live_set(sidx, &clean);
    } else {
        g_dsp.dyneq = clean;
        if (dqs_ready()) dqs_live_set_all(&clean);
        else dyneq_set_cfg(&clean);
    }
}

COLD_TEXT void dsp_get_dyneq(int slot_or_live, int blk, dyneq_cfg_t *out) {
    const int is_slot = g_ps_slots && slot_or_live >= 0 && slot_or_live < DSP_NUM_SLOTS;
    dyneq_cfg_t legacy;
    const dyneq_cfg_t *src = is_slot ? &g_ps_slots[slot_or_live].dyneq : &g_dsp.dyneq;
    if (src->magic == DYNEQ_MAGIC) legacy = *src;
    else dyneq_cfg_default(&legacy);
    const int sidx = (blk >= 0 && blk < FX_NUM_BLOCKS) ? fx_slot_index((uint8_t)blk) : -1;
    if (sidx < 0) *out = legacy;
    else if (is_slot) dqs_slot_get(slot_or_live, sidx, &legacy, out);
    else dqs_live_get(sidx, &legacy, out);
}

COLD_TEXT int dsp_block_is_dyneq(const dsp_state_t *st, uint8_t blk) {
    return blk < FX_NUM_BLOCKS && fx_slot_index(blk) >= 0 && dsp_is_dyneq(&st->fx[blk], blk);
}

/* ---- Per-block NAM metadata calibration & per-slot extra EQ cuts (v1.3.62) ---- */
COLD_TEXT static void nam_cal_default(nam_cal_cfg_t *c) {
    c->magic       = NAM_CAL_MAGIC;
    c->flags       = 0u; /* Input Cal OFF, Output Raw for NAM 1 & NAM 2 */
    c->in_db10[0]  = 0;
    c->in_db10[1]  = 0;
    c->out_db10[0] = 0;
    c->out_db10[1] = 0;
}

COLD_TEXT static int16_t clamp_db10(int16_t v) {
    if (v < -NAM_CAL_DB10_MAX) return -NAM_CAL_DB10_MAX;
    if (v >  NAM_CAL_DB10_MAX) return  NAM_CAL_DB10_MAX;
    return v;
}

COLD_TEXT static void dsp_apply_nam_cal(const nam_cal_cfg_t *c) {
    for (int u = 0; u < 2; u++) {
        uint8_t in_on    = (c->flags >> (uint8_t)u) & 1u;
        uint8_t out_mode = (c->flags >> (uint8_t)(2 + u * 2)) & 3u;
        int16_t idb      = clamp_db10(c->in_db10[u]);
        int16_t odb      = clamp_db10(c->out_db10[u]);
        g_nam_in_cal[u]  = in_on ? fast_exp2((float)idb * (0.1f / 6.0205999f)) : 1.0f;
        g_nam_out_cal[u] = (out_mode != NAM_OUT_RAW) ? fast_exp2((float)odb * (0.1f / 6.0205999f)) : 1.0f;
    }
}

/* The levels of the preset that's playing. They belong to its captures: while a capture just loaded still
 * gets ready, the one before it plays on, at its own level (the new one's can be far louder). */
COLD_TEXT static void nam_cal_live(const nam_cal_cfg_t *c) {
    g_dsp.nam_cal = *c;
    unsaved_cal_follow(&g_unsaved_cal, g_dsp.active_slot, c);
    g_sw_nam_cal = 1u; /* before the state is looked at: the commit can start in between */
    if (g_sw_state == SW_PREWARM || g_sw_state == SW_FADEOUT) return;
    g_sw_nam_cal = 0u;
    dsp_apply_nam_cal(c);
}

COLD_TEXT void dsp_set_nam_cal(int slot_or_live, const nam_cal_cfg_t *c) {
    nam_cal_cfg_t clean;
    nam_cal_default(&clean);
    if (c && c->magic == NAM_CAL_MAGIC) {
        clean.flags       = c->flags & 0x3Fu;
        clean.in_db10[0]  = clamp_db10(c->in_db10[0]);
        clean.in_db10[1]  = clamp_db10(c->in_db10[1]);
        clean.out_db10[0] = clamp_db10(c->out_db10[0]);
        clean.out_db10[1] = clamp_db10(c->out_db10[1]);
    }
    if (g_ps_slots && slot_or_live >= 0 && slot_or_live < DSP_NUM_SLOTS) {
        g_ps_slots[slot_or_live].nam_cal = clean;
        preset_store_mark_slot_dirty(slot_or_live);
        if ((uint8_t)slot_or_live == g_dsp.active_slot) nam_cal_live(&clean);
    } else {
        nam_cal_live(&clean);
    }
}

COLD_TEXT void dsp_get_nam_cal(int slot_or_live, nam_cal_cfg_t *out) {
    const nam_cal_cfg_t *src = (g_ps_slots && slot_or_live >= 0 && slot_or_live < DSP_NUM_SLOTS) ? &g_ps_slots[slot_or_live].nam_cal : &g_dsp.nam_cal;
    if (src->magic == NAM_CAL_MAGIC) *out = *src;
    else nam_cal_default(out);
}

COLD_TEXT static void eq_cut_ext_default(eq_cut_ext_t *c) {
    c->magic    = EQ_CUT_EXT_MAGIC;
    c->reserved = 0u;
    c->pad      = 0u;
    for (unsigned i = 0; i < EQ_CUT_EXT_MAX; i++) {
        c->e[i].sidx_slopes = EQ_CUT_EXT_EMPTY;
        c->e[i].lo_cc       = EQ_CUT_LO_OFF;
        c->e[i].hi_cc       = EQ_CUT_HI_OFF;
    }
}

COLD_TEXT static void dsp_apply_eq_cut_ext(const eq_cut_ext_t *ext) {
    fx_reset_extra_eq_cuts();
    if (!ext || ext->magic != EQ_CUT_EXT_MAGIC) return;
    int primary = fx_slot_index(FX_EQ);
    for (unsigned i = 0; i < EQ_CUT_EXT_MAX; i++) {
        uint8_t sidx = ext->e[i].sidx_slopes & 0x0Fu;
        if (sidx < (uint8_t)FX_ASSIGNABLE_SLOTS && (int)sidx != primary) {
            uint8_t lo_sl = (ext->e[i].sidx_slopes >> 4) & 3u;
            uint8_t hi_sl = (ext->e[i].sidx_slopes >> 6) & 3u;
            fx_set_eq_cut_slot((int)sidx, ext->e[i].lo_cc, ext->e[i].hi_cc, lo_sl, hi_sl);
        }
    }
}

COLD_TEXT void dsp_set_eq_cut_block(int slot_or_live, uint8_t blk, uint8_t lo_cc, uint8_t hi_cc, uint8_t slopes) {
    lo_cc  &= 0x7Fu;
    hi_cc  &= 0x7Fu;
    uint8_t lo_sl = slopes & 3u;
    uint8_t hi_sl = (slopes >> 2) & 3u;
    if (blk == FX_EQ) {
        fx_tone_cfg_t t = (g_ps_slots && slot_or_live >= 0 && slot_or_live < DSP_NUM_SLOTS && g_ps_slots[slot_or_live].fx_tone.magic == FX_TONE_MAGIC)
            ? g_ps_slots[slot_or_live].fx_tone : g_dsp.fx_tone;
        t.flags = (uint8_t)((t.flags & ~(0x0Fu << FX_TONE_EQ_LO_SLOPE_SH))
                            | (lo_sl << FX_TONE_EQ_LO_SLOPE_SH)
                            | (hi_sl << FX_TONE_EQ_HI_SLOPE_SH));
        dsp_set_fx_tone(slot_or_live, &t);
        dsp_set_eq_cut(slot_or_live, lo_cc, hi_cc);
        return;
    }
    int sidx = fx_slot_index(blk);
    if (sidx < 0 || sidx >= FX_ASSIGNABLE_SLOTS) return;
    eq_cut_ext_t *dst = (g_ps_slots && slot_or_live >= 0 && slot_or_live < DSP_NUM_SLOTS) ? &g_ps_slots[slot_or_live].eq_cut_ext : &g_dsp.eq_cut_ext;
    if (dst->magic != EQ_CUT_EXT_MAGIC) eq_cut_ext_default(dst);
    int idx = -1, free_idx = -1;
    for (int i = 0; i < (int)EQ_CUT_EXT_MAX; i++) {
        uint8_t s = dst->e[i].sidx_slopes & 0x0Fu;
        if ((int)s == sidx) { idx = i; break; }
        if (s == EQ_CUT_EXT_EMPTY && free_idx < 0) free_idx = i;
    }
    int is_off = (lo_cc == EQ_CUT_LO_OFF && hi_cc >= EQ_CUT_HI_OFF && lo_sl == 0u && hi_sl == 0u);
    if (is_off) {
        if (idx >= 0) {
            dst->e[idx].sidx_slopes = EQ_CUT_EXT_EMPTY;
            dst->e[idx].lo_cc       = EQ_CUT_LO_OFF;
            dst->e[idx].hi_cc       = EQ_CUT_HI_OFF;
        }
    } else {
        if (idx < 0) idx = (free_idx >= 0) ? free_idx : ((int)EQ_CUT_EXT_MAX - 1);
        dst->e[idx].sidx_slopes = (uint8_t)(((uint8_t)sidx & 0x0Fu) | (lo_sl << 4) | (hi_sl << 6));
        dst->e[idx].lo_cc       = lo_cc;
        dst->e[idx].hi_cc       = hi_cc;
    }
    if (dst != &g_dsp.eq_cut_ext) {
        preset_store_mark_slot_dirty(slot_or_live);
        if ((uint8_t)slot_or_live == g_dsp.active_slot) {
            g_dsp.eq_cut_ext = *dst;
            dsp_apply_eq_cut_ext(&g_dsp.eq_cut_ext);
        }
    } else {
        dsp_apply_eq_cut_ext(&g_dsp.eq_cut_ext);
    }
}

COLD_TEXT void dsp_set_rev_ext(int slot_or_live, uint8_t bits) {
    const uint8_t v = (uint8_t)(REV_EXT_MAGIC | (bits & REV_EXT_BITS));
    if (g_ps_slots && slot_or_live >= 0 && slot_or_live < DSP_NUM_SLOTS) {
        g_ps_slots[slot_or_live].rev_ext = v;
        preset_store_mark_slot_dirty(slot_or_live);
        if ((uint8_t)slot_or_live != g_dsp.active_slot) return;
    }
    g_dsp.rev_ext = v;
    fx_set_rev_ext(v);
}

COLD_TEXT void dsp_set_preset_flags(int slot_or_live, uint16_t flags) {
    flags &= 0x3FFFu; /* 14-bit 7-bit clean */
    if (g_ps_slots && slot_or_live >= 0 && slot_or_live < DSP_NUM_SLOTS) {
        g_ps_slots[slot_or_live].flags = flags;
        preset_store_mark_slot_dirty(slot_or_live);
        if ((uint8_t)slot_or_live != g_dsp.active_slot) return;
    }
    g_dsp.preset_flags = flags;
    if (!sw_old_plays()) {
        fx_set_preset_flags(flags);
    }
}

COLD_TEXT uint16_t dsp_get_preset_flags(int slot_or_live) {
    if (g_ps_slots && slot_or_live >= 0 && slot_or_live < DSP_NUM_SLOTS) {
        return g_ps_slots[slot_or_live].flags & 0x3FFFu;
    }
    return g_dsp.preset_flags & 0x3FFFu;
}

COLD_TEXT void dsp_set_fx_out_vol(int slot_or_live, int blk, uint8_t vol_cc) {
    vol_cc &= 0x7Fu;
    if (g_ps_slots && slot_or_live >= 0 && slot_or_live < DSP_NUM_SLOTS) {
        if (blk == 0x7F) {
            for (int i = 0; i < FX_NUM_BLOCKS; i++) g_ps_slots[slot_or_live].fx_out_vol[i] = vol_cc;
        } else if (blk >= 0 && blk < FX_NUM_BLOCKS) {
            g_ps_slots[slot_or_live].fx_out_vol[blk] = vol_cc;
        }
        preset_store_mark_slot_dirty(slot_or_live);
        if ((uint8_t)slot_or_live != g_dsp.active_slot) return;
    }
    if (blk == 0x7F) {
        for (int i = 0; i < FX_NUM_BLOCKS; i++) g_dsp.fx_out_vol[i] = vol_cc;
    } else if (blk >= 0 && blk < FX_NUM_BLOCKS) {
        g_dsp.fx_out_vol[blk] = vol_cc;
    }
}

COLD_TEXT void dsp_get_fx_out_vol(int slot_or_live, uint8_t out[FX_NUM_BLOCKS]) {
    if (!out) return;
    const uint8_t *src = (g_ps_slots && slot_or_live >= 0 && slot_or_live < DSP_NUM_SLOTS)
                       ? g_ps_slots[slot_or_live].fx_out_vol : g_dsp.fx_out_vol;
    for (int i = 0; i < FX_NUM_BLOCKS; i++) out[i] = src[i] & 0x7Fu;
}

COLD_TEXT void dsp_set_fx_ext_p(int slot_or_live, uint8_t blk, const uint8_t p[4]) {
    if (blk >= FX_NUM_BLOCKS || !p) return;
    if (g_ps_slots && slot_or_live >= 0 && slot_or_live < DSP_NUM_SLOTS) {
        for (int k = 0; k < 4; k++) g_ps_slots[slot_or_live].fx_ext_p[blk][k] = p[k] & 0x7Fu;
        preset_store_mark_slot_dirty(slot_or_live);
        if ((uint8_t)slot_or_live != g_dsp.active_slot) return;
    }
    for (int k = 0; k < 4; k++) g_dsp.fx_ext_p[blk][k] = p[k] & 0x7Fu;
    int sidx = fx_slot_index(blk);
    if (sidx >= 0) fx_set_ext_p(sidx, g_dsp.fx_ext_p[blk]);
}

COLD_TEXT void dsp_get_fx_ext_p(int slot_or_live, uint8_t blk, uint8_t out[4]) {
    if (!out) return;
    if (blk >= FX_NUM_BLOCKS) { out[0] = out[1] = out[2] = out[3] = 0u; return; }
    const uint8_t *src = (g_ps_slots && slot_or_live >= 0 && slot_or_live < DSP_NUM_SLOTS)
                       ? g_ps_slots[slot_or_live].fx_ext_p[blk] : g_dsp.fx_ext_p[blk];
    for (int k = 0; k < 4; k++) out[k] = src[k] & 0x7Fu;
}

COLD_TEXT void dsp_set_env_trig(int slot_or_live, const env_trig_cfg_t *cfg) {
    if (!cfg) return;
    env_trig_cfg_t c = *cfg;
    if (cold_code_ready()) env_trig_sanitize(&c);
    if (g_ps_slots && slot_or_live >= 0 && slot_or_live < DSP_NUM_SLOTS) {
        g_ps_slots[slot_or_live].env_trig = c;
        preset_store_mark_slot_dirty(slot_or_live);
        if ((uint8_t)slot_or_live != g_dsp.active_slot) return;
    }
    uint8_t prev_en = g_dsp.env_trig.flags & ENV_FLAG_ENABLED;
    uint8_t prev_kind = g_dsp.env_trig.target_kind;
    uint8_t prev_blk = g_dsp.env_trig.target_blk;
    g_dsp.env_trig = c;
    if (cold_code_ready() &&
        ((c.flags & ENV_FLAG_ENABLED) != prev_en || c.target_kind != prev_kind || c.target_blk != prev_blk)) {
        env_trig_reset();
    }
}

COLD_TEXT void dsp_get_env_trig(int slot_or_live, env_trig_cfg_t *out) {
    if (!out) return;
    const env_trig_cfg_t *src = (g_ps_slots && slot_or_live >= 0 && slot_or_live < DSP_NUM_SLOTS)
                              ? &g_ps_slots[slot_or_live].env_trig : &g_dsp.env_trig;
    *out = *src;
    if (cold_code_ready()) env_trig_sanitize(out);
}

COLD_TEXT void dsp_set_looper_pos(int slot_or_live, uint8_t pos) {
    uint8_t v = pos ? 1u : 0u;
    if (g_ps_slots && slot_or_live >= 0 && slot_or_live < DSP_NUM_SLOTS) {
        g_ps_slots[slot_or_live].looper_pos = v;
        preset_store_mark_slot_dirty(slot_or_live);
        if ((uint8_t)slot_or_live != g_dsp.active_slot) return;
    }
    g_dsp.looper_pos = v;
}

COLD_TEXT uint8_t dsp_get_looper_pos(int slot_or_live) {
    if (g_ps_slots && slot_or_live >= 0 && slot_or_live < DSP_NUM_SLOTS) {
        return g_ps_slots[slot_or_live].looper_pos ? 1u : 0u;
    }
    return g_dsp.looper_pos ? 1u : 0u;
}

COLD_TEXT void dsp_set_fs_mode_cfg(uint8_t mask, const uint8_t order[5]) {
    g_dsp.fs_mode_mask = fs_mode_mask_sanitize(mask);
    fs_mode_order_sanitize(g_dsp.fs_mode_order, order);
}

COLD_TEXT void dsp_set_stomp_hold_cfg(uint8_t action, uint8_t arg) {
    g_dsp.stomp_hold_action = (action <= 8u) ? action : 0u;
    g_dsp.stomp_hold_arg = arg & 0x7Fu;
}

COLD_TEXT static void dsp_ext_fs_load_slot(int slot, ext_fs_cfg_t *dst, uint8_t *magic) {
    *magic = EXT_FS_MAGIC;
    if (g_ps_slots[slot].ext_fs_magic == EXT_FS_MAGIC) {
        ext_fs_sanitize(dst, &g_ps_slots[slot].ext_fs);
    } else {
        ext_fs_default(dst);
    }
}

COLD_TEXT static void dsp_ext_fs_save_slot(int slot) {
    g_ps_slots[slot].ext_fs_magic = EXT_FS_MAGIC;
    ext_fs_sanitize(&g_ps_slots[slot].ext_fs,
                    g_dsp.ext_fs_magic == EXT_FS_MAGIC ? &g_dsp.ext_fs : NULL);
}

COLD_TEXT static int dsp_ext_fs_differs_slot(int slot) {
    ext_fs_cfg_t live_efs, slot_efs;
    dsp_ext_fs_cfg(&g_dsp, &live_efs);
    if (g_ps_slots[slot].ext_fs_magic == EXT_FS_MAGIC) {
        ext_fs_sanitize(&slot_efs, &g_ps_slots[slot].ext_fs);
    } else {
        ext_fs_default(&slot_efs);
    }
    return !ext_fs_equal(&live_efs, &slot_efs);
}

COLD_TEXT void dsp_set_fs_opts_cfg(uint8_t trigger_mode, uint8_t active_action, uint8_t ext_cycle_bank) {
    g_dsp.fs_trigger_mode  = fs_trigger_mode_sanitize(trigger_mode);
    g_dsp.fs_active_action = fs_active_action_sanitize(active_action);
    g_dsp.ext_cycle_bank   = fs_cycle_bank_sanitize(ext_cycle_bank);
}

COLD_TEXT void dsp_set_ext_ctrl_mode(uint8_t mode) {
    g_dsp.ext_ctrl_mode = fs_ext_jack_mode_sanitize(mode);
}

COLD_TEXT void dsp_get_eq_cut_ext(int slot_or_live, eq_cut_ext_t *out) {
    const eq_cut_ext_t *src = (g_ps_slots && slot_or_live >= 0 && slot_or_live < DSP_NUM_SLOTS) ? &g_ps_slots[slot_or_live].eq_cut_ext : &g_dsp.eq_cut_ext;
    if (src->magic == EQ_CUT_EXT_MAGIC) *out = *src;
    else eq_cut_ext_default(out);
}

/* Band gain (dB) as a meter byte: 64 + 2 per dB. */
COLD_TEXT static uint8_t dyneq_meter_byte(int sidx, int band) {
    float gdb = dyneq_band_gain_db(sidx, band);
    int v = 64 + (int)(gdb * 2.0f + (gdb >= 0.0f ? 0.5f : -0.5f));
    if (v < 0) v = 0;
    if (v > 127) v = 127;
    return (uint8_t)v;
}

COLD_TEXT void dsp_take_dyneq_block_meters(uint8_t out[FX_ASSIGNABLE_SLOTS * DYNEQ_BANDS]) {
    for (int i = 0; i < FX_ASSIGNABLE_SLOTS * (int)DYNEQ_BANDS; i++) out[i] = 64u;
    for (int blk = 0; blk < FX_NUM_BLOCKS; blk++) {
        if (!g_dsp.fx[blk].enabled || !dsp_block_is_dyneq(&g_dsp, (uint8_t)blk)) continue;
        int sidx = fx_slot_index((uint8_t)blk);
        for (int k = 0; k < (int)DYNEQ_BANDS; k++) out[sidx * (int)DYNEQ_BANDS + k] = dyneq_meter_byte(sidx, k);
    }
}

/* The first enabled Dynamic EQ block's band gains (the meters before v1.3.73). */
COLD_TEXT void dsp_take_dyneq_meters(uint8_t out[DYNEQ_BANDS]) {
    for (unsigned k = 0; k < DYNEQ_BANDS; k++) out[k] = 64u;
    for (int blk = 0; blk < FX_NUM_BLOCKS; blk++) {
        if (!g_dsp.fx[blk].enabled || !dsp_block_is_dyneq(&g_dsp, (uint8_t)blk)) continue;
        for (int k = 0; k < (int)DYNEQ_BANDS; k++) out[k] = dyneq_meter_byte(fx_slot_index((uint8_t)blk), k);
        return;
    }
}

/* ---- Tempo (v1.3.52) ---- */
COLD_TEXT void dsp_set_tempo_div(int slot_or_live, uint8_t block, uint8_t div) {
    if (block >= FX_NUM_BLOCKS) return;
    div = tempo_div_valid(div);
    if (g_ps_slots && slot_or_live >= 0 && slot_or_live < DSP_NUM_SLOTS) {
        tempo_cfg_t t;
        tempo_slot_read(slot_or_live, &t);
        t.div[block] = div;
        g_ps_slots[slot_or_live].tempo = t;
        preset_store_mark_slot_dirty(slot_or_live);
        if ((uint8_t)slot_or_live == g_dsp.active_slot) g_dsp.tempo.div[block] = div;
    } else {
        g_dsp.tempo.div[block] = div;
    }
}

COLD_TEXT void dsp_set_bpm(uint16_t bpm_x10) { g_dsp.bpm_x10 = tempo_clamp_x10(bpm_x10); }

/* What a block of category cat (and sub_model sub) follows: its Delay Time, Mod / Filter LFO Rate or Mod 2 Rate. */
COLD_TEXT static uint8_t tempo_kind(uint8_t cat, uint8_t sub) {
    if (cat == FXCAT_EXT && sub == FXEXT_LOFI_DELAY) return (uint8_t)TEMPO_KIND_LOFI_DELAY;
    if (cat == FXCAT_FILTER) return (sub == FX_FLT_LFO) ? (uint8_t)TEMPO_KIND_FILTER : (uint8_t)TEMPO_KIND_NONE;
    if (cat == FXCAT_MOD) return (sub < FXMOD_MODERN_STEREO) ? (uint8_t)TEMPO_KIND_MOD : (uint8_t)TEMPO_KIND_NONE;
    return (cat == FXCAT_DELAY) ? (uint8_t)TEMPO_KIND_DELAY
         : (cat == FXCAT_MOD2) ? (uint8_t)TEMPO_KIND_MOD2 : (uint8_t)TEMPO_KIND_NONE;
}

/* Recomputed from scratch each time, so a model change, the SDRAM delays or a BPM change are all
 * followed without any of them having to remember tempo sync. */
COLD_TEXT int dsp_tempo_apply(void) {
    int changed = 0;
    const int sdram = fx_delay_sdram_ready();
    const int use_old = sw_old_plays();
    g_beat_inc = beat_clock_inc(g_dsp.bpm_x10);
    if (!use_old) dsp_tempo_sync_beat_cycles();
    for (uint8_t b = 0; b < FX_NUM_BLOCKS; b++) {
        uint8_t div = g_dsp.tempo.div[b];
        if (div == TEMPO_FREE) continue;
        uint8_t model = g_dsp.fx[b].model;
        uint8_t sub = fx_sub_model(model);
        uint8_t kind = tempo_kind(fx_effective_cat(b, model), sub);
        if (kind == TEMPO_KIND_NONE) continue; /* the slot holds another effect now: nothing to follow */
        uint8_t p0 = tempo_block_p0(kind, sub, sdram, div, g_dsp.bpm_x10);
        if (g_dsp.fx[b].p[0] != p0) { g_dsp.fx[b].p[0] = p0; changed = 1; }
    }
    if (changed) g_time_fx_sig_ok = 0u;
    return changed;
}

/* A tap sets each Delay on Free to one beat (a quarter note) of bpm_x10. Its Time stays the player's
 * to turn afterwards; a Mod on Free keeps its own Rate (v1.3.52). 1 = a Time changed. */
COLD_TEXT int dsp_tempo_tap_free(uint16_t bpm_x10) {
    int changed = 0;
    const int sdram = fx_delay_sdram_ready();
    for (uint8_t b = 0; b < FX_NUM_BLOCKS; b++) {
        if (g_dsp.tempo.div[b] != TEMPO_FREE) continue;
        uint8_t model = g_dsp.fx[b].model;
        uint8_t sub = fx_sub_model(model);
        uint8_t kind = tempo_kind(fx_effective_cat(b, model), sub);
        if (kind != TEMPO_KIND_DELAY && kind != TEMPO_KIND_LOFI_DELAY) continue;
        uint8_t p0 = tempo_block_p0(kind, sub, sdram, TEMPO_QUARTER, bpm_x10);
        if (g_dsp.fx[b].p[0] != p0) { g_dsp.fx[b].p[0] = p0; changed = 1; }
    }
    if (changed) g_time_fx_sig_ok = 0u;
    return changed;
}

static inline int knob_target_valid(uint8_t blk, uint8_t pid) {
    if (blk < FX_NUM_BLOCKS && pid < 4u) return 1;
    if (blk == KNOB_BLK_EXT && pid < KNOB_EXT_COUNT) return 1;
    return 0;
}

static uint8_t knob_pack_target(uint8_t blk, uint8_t pid) {
    if (blk < FX_NUM_BLOCKS && pid < 4u) return (uint8_t)((blk << 2) | pid);
    if (blk == KNOB_BLK_EXT && pid < KNOB_EXT_COUNT) return (uint8_t)(0x40u | (pid & 0x3Fu));
    return KNOB_PACK_BUILTIN;
}

static knob_target_t knob_unpack_target(uint8_t packed) {
    knob_target_t t = { KNOB_BUILTIN, 0u };
    if (packed == KNOB_PACK_BUILTIN) return t;
    if ((packed & 0x40u) != 0u) {
        uint8_t pid = (uint8_t)(packed & 0x3Fu);
        if (pid < KNOB_EXT_COUNT) {
            t.block = KNOB_BLK_EXT;
            t.pidx  = pid;
        }
        return t;
    }
    uint8_t blk = (uint8_t)(packed >> 2);
    uint8_t pid = (uint8_t)(packed & 3u);
    if (blk < FX_NUM_BLOCKS) {
        t.block = blk;
        t.pidx  = pid;
    }
    return t;
}

void knob_map_default(knob_map_t *m) {
    memset(m, 0, sizeof(*m));
    m->magic = KNOB_MAP_MAGIC;
    for (uint32_t l = 0; l < KNOB_LAYERS; l++) {
        for (uint32_t k = 0; k < KNOB_COUNT; k++) {
            m->t[l][k].block = KNOB_BUILTIN;
            m->t[l][k].pidx  = 0u;
        }
        m->main_packed[l] = KNOB_PACK_BUILTIN;
    }
    m->main_magic = KNOB_MAIN_MAGIC;
}

knob_target_t knob_map_get(const knob_map_t *m, uint8_t layer, uint8_t knob) {
    knob_target_t out = { KNOB_BUILTIN, 0u };
    if (layer >= KNOB_LAYERS || knob >= KNOB_ALL_COUNT) return out;
    if (knob < KNOB_COUNT) {
        const knob_target_t *t = &m->t[layer][knob];
        if (knob_target_valid(t->block, t->pidx)) return *t;
        return out;
    }
    if (m->main_magic == KNOB_MAIN_MAGIC) {
        return knob_unpack_target(m->main_packed[layer]);
    }
    return out;
}

COLD_TEXT void knob_map_validate(knob_map_t *dst, const knob_map_t *src) {
    knob_map_t clean;
    knob_map_default(&clean);
    for (uint32_t l = 0; l < KNOB_LAYERS; l++) {
        for (uint32_t k = 0; k < KNOB_COUNT; k++) {
            knob_target_t t = knob_map_get(src, (uint8_t)l, (uint8_t)k);
            clean.t[l][k] = t;
        }
        knob_target_t mt = knob_map_get(src, (uint8_t)l, 3u);
        clean.main_packed[l] = knob_pack_target(mt.block, mt.pidx);
    }
    *dst = clean;
}

COLD_TEXT void knob_map_from_wire(knob_map_t *m, const uint8_t *wire, int len) {
    knob_map_default(m);
    if (len < (int)KNOB_MAP_WIRE) return;
    for (uint32_t i = 0; i < KNOB_LAYERS * KNOB_COUNT; i++) {
        uint8_t blk = wire[i * 2u] & 0x7Fu;
        uint8_t pid = wire[i * 2u + 1u] & 0x7Fu;
        if (knob_target_valid(blk, pid)) {
            m->t[i / KNOB_COUNT][i % KNOB_COUNT].block = blk;
            m->t[i / KNOB_COUNT][i % KNOB_COUNT].pidx  = pid;
        }
    }
    if (len >= (int)KNOB_MAP_WIRE_V2) {
        for (uint32_t l = 0; l < KNOB_LAYERS; l++) {
            uint8_t blk = wire[KNOB_MAP_WIRE + l * 2u] & 0x7Fu;
            uint8_t pid = wire[KNOB_MAP_WIRE + l * 2u + 1u] & 0x7Fu;
            m->main_packed[l] = knob_pack_target(blk, pid);
        }
    }
}

COLD_TEXT void knob_map_to_wire(const knob_map_t *m, uint8_t wire[KNOB_MAP_WIRE]) {
    for (uint32_t i = 0; i < KNOB_LAYERS * KNOB_COUNT; i++) {
        knob_target_t t = knob_map_get(m, (uint8_t)(i / KNOB_COUNT), (uint8_t)(i % KNOB_COUNT));
        int ok = knob_target_valid(t.block, t.pidx);
        wire[i * 2u]      = ok ? t.block : KNOB_BUILTIN;
        wire[i * 2u + 1u] = ok ? t.pidx : 0u;
    }
}

COLD_TEXT void knob_map_main_to_wire(const knob_map_t *m, uint8_t wire[4]) {
    for (uint32_t l = 0; l < KNOB_LAYERS; l++) {
        knob_target_t t = knob_map_get(m, (uint8_t)l, 3u);
        int ok = knob_target_valid(t.block, t.pidx);
        wire[l * 2u]      = ok ? t.block : KNOB_BUILTIN;
        wire[l * 2u + 1u] = ok ? t.pidx : 0u;
    }
}

COLD_TEXT void dsp_set_knob_map(int slot_or_live, const knob_map_t *m) {
    if (g_ps_slots && slot_or_live >= 0 && slot_or_live < DSP_NUM_SLOTS) {
        g_ps_slots[slot_or_live].knobs = *m;
        preset_store_mark_slot_dirty(slot_or_live);
        if ((uint8_t)slot_or_live == g_dsp.active_slot) g_dsp.knobs = *m;
    } else {
        g_dsp.knobs = *m; /* live edit of the active preset; kept on Save */
    }
}

knob_target_t dsp_ext_ctrl_target(const dsp_state_t *st) {
    knob_target_t out = { KNOB_BUILTIN, 0u };
    if (!st || st->ext_ctrl_magic != KNOB_EXT_CTRL_MAGIC) return out;
    return knob_unpack_target(st->ext_ctrl_packed);
}

COLD_TEXT void dsp_set_ext_ctrl_target(int slot_or_live, knob_target_t t) {
    uint8_t packed = knob_pack_target(t.block, t.pidx);
    if (g_ps_slots && slot_or_live >= 0 && slot_or_live < DSP_NUM_SLOTS) {
        g_ps_slots[slot_or_live].ext_ctrl_magic = KNOB_EXT_CTRL_MAGIC;
        g_ps_slots[slot_or_live].ext_ctrl_packed = packed;
        preset_store_mark_slot_dirty(slot_or_live);
        if ((uint8_t)slot_or_live == g_dsp.active_slot) {
            g_dsp.ext_ctrl_magic = KNOB_EXT_CTRL_MAGIC;
            g_dsp.ext_ctrl_packed = packed;
        }
    } else {
        g_dsp.ext_ctrl_magic = KNOB_EXT_CTRL_MAGIC;
        g_dsp.ext_ctrl_packed = packed;
    }
}

COLD_TEXT void dsp_get_ext_ctrl(int slot_or_live, uint8_t out[2]) {
    knob_target_t t = { KNOB_BUILTIN, 0u };
    if (g_ps_slots && slot_or_live >= 0 && slot_or_live < DSP_NUM_SLOTS) {
        if (g_ps_slots[slot_or_live].ext_ctrl_magic == KNOB_EXT_CTRL_MAGIC) {
            t = knob_unpack_target(g_ps_slots[slot_or_live].ext_ctrl_packed);
        }
    } else {
        t = dsp_ext_ctrl_target(&g_dsp);
    }
    int ok = knob_target_valid(t.block, t.pidx);
    out[0] = ok ? t.block : KNOB_BUILTIN;
    out[1] = ok ? t.pidx : 0u;
}

COLD_TEXT void dsp_pedal_fs_cfg(const dsp_state_t *st, pedal_fs_cfg_t *out) {
    if (!out) return;
    if (!st || st->pedal_fs_magic != PEDAL_FS_MAGIC) {
        pedal_fs_default(out);
        return;
    }
    pedal_fs_sanitize(out, &st->pedal_fs);
}

COLD_TEXT void dsp_set_pedal_fs(int slot_or_live, const pedal_fs_cfg_t *cfg) {
    pedal_fs_cfg_t clean;
    pedal_fs_sanitize(&clean, cfg);
    if (g_ps_slots && slot_or_live >= 0 && slot_or_live < DSP_NUM_SLOTS) {
        g_ps_slots[slot_or_live].pedal_fs_magic = PEDAL_FS_MAGIC;
        g_ps_slots[slot_or_live].pedal_fs = clean;
        preset_store_mark_slot_dirty(slot_or_live);
        if ((uint8_t)slot_or_live == g_dsp.active_slot) {
            g_dsp.pedal_fs_magic = PEDAL_FS_MAGIC;
            g_dsp.pedal_fs = clean;
        }
    } else {
        g_dsp.pedal_fs_magic = PEDAL_FS_MAGIC;
        g_dsp.pedal_fs = clean;
    }
}

COLD_TEXT void dsp_get_pedal_fs(int slot_or_live, pedal_fs_cfg_t *out) {
    if (!out) return;
    if (g_ps_slots && slot_or_live >= 0 && slot_or_live < DSP_NUM_SLOTS) {
        if (g_ps_slots[slot_or_live].pedal_fs_magic == PEDAL_FS_MAGIC) {
            pedal_fs_sanitize(out, &g_ps_slots[slot_or_live].pedal_fs);
        } else {
            pedal_fs_default(out);
        }
    } else {
        dsp_pedal_fs_cfg(&g_dsp, out);
    }
}

COLD_TEXT void dsp_ext_fs_cfg(const dsp_state_t *st, ext_fs_cfg_t *out) {
    if (!out) return;
    if (!st || st->ext_fs_magic != EXT_FS_MAGIC) {
        ext_fs_default(out);
        return;
    }
    ext_fs_sanitize(out, &st->ext_fs);
}

COLD_TEXT void dsp_set_ext_fs(int slot_or_live, const ext_fs_cfg_t *cfg) {
    ext_fs_cfg_t clean;
    ext_fs_sanitize(&clean, cfg);
    if (g_ps_slots && slot_or_live >= 0 && slot_or_live < DSP_NUM_SLOTS) {
        g_ps_slots[slot_or_live].ext_fs_magic = EXT_FS_MAGIC;
        g_ps_slots[slot_or_live].ext_fs = clean;
        preset_store_mark_slot_dirty(slot_or_live);
        if ((uint8_t)slot_or_live == g_dsp.active_slot) {
            g_dsp.ext_fs_magic = EXT_FS_MAGIC;
            g_dsp.ext_fs = clean;
        }
    } else {
        g_dsp.ext_fs_magic = EXT_FS_MAGIC;
        g_dsp.ext_fs = clean;
    }
}

COLD_TEXT void dsp_get_ext_fs(int slot_or_live, ext_fs_cfg_t *out) {
    if (!out) return;
    if (g_ps_slots && slot_or_live >= 0 && slot_or_live < DSP_NUM_SLOTS) {
        if (g_ps_slots[slot_or_live].ext_fs_magic == EXT_FS_MAGIC) {
            ext_fs_sanitize(out, &g_ps_slots[slot_or_live].ext_fs);
        } else {
            ext_fs_default(out);
        }
    } else {
        dsp_ext_fs_cfg(&g_dsp, out);
    }
}

/* ---- Per-preset gapless Scenes (1..4 scenes, stored inside preset_v2_t, live copy in SDRAM) ---- */

COLD_TEXT static void scene_capture(int slot_or_live, scene_snap_t *out) {
    if (!out) return;
    char keep_name[SCENE_NAME_LEN + 1u];
    int is_slot = (g_ps_slots && slot_or_live >= 0 && slot_or_live < DSP_NUM_SLOTS);
    if (!is_slot) memcpy(keep_name, out->name, sizeof(keep_name));
    memset(out, 0, sizeof(*out));
    if (!is_slot) {
        memcpy(out->name, keep_name, sizeof(keep_name));
    } else if (g_ps_slots[slot_or_live].scene_magic == SCENE_MAGIC) {
        scene_name_sanitize(out->name, g_ps_slots[slot_or_live].scene_name0, SCENE_NAME_LEN);
    }
    tempo_cfg_t tmp;
    dsp_get_eq_ext(is_slot ? slot_or_live : -1, FX_EQ, &out->eq_ext);
    const fx_block_t    *fx;
    const uint8_t       *ov, *ord, *lanes;
    const uint8_t      (*ep)[4];
    const tempo_cfg_t   *tp;
    const cab_mic_cfg_t *cm;
    const split_cfg_t   *sp;
    const fx_tone_cfg_t *ft;
    const eq_cut_cfg_t  *ec;
    float kn[5];
    if (is_slot) {
        const preset_v2_t *ps = &g_ps_slots[slot_or_live];
        const preset_slot_t *s = &ps->base;
        tempo_slot_read(slot_or_live, &tmp);
        fx = s->fx; ov = ps->fx_out_vol; ep = ps->fx_ext_p;
        ord = s->chain_order; lanes = s->block_lane; tp = &tmp;
        cm = s->cab_mic; sp = &s->split; ft = &ps->fx_tone; ec = &ps->eq_cut;
        out->rev_ext = ps->rev_ext;
        scene_snap_set_flags(out, ps->flags);
        kn[0] = s->gain; kn[1] = s->bass; kn[2] = s->mid; kn[3] = s->treble; kn[4] = s->volume;
    } else {
        fx = g_dsp.fx; ov = g_dsp.fx_out_vol; ep = g_dsp.fx_ext_p;
        ord = g_dsp.chain_order; lanes = g_dsp.block_lane; tp = &g_dsp.tempo;
        cm = g_dsp.cab_mic; sp = &g_dsp.split; ft = &g_dsp.fx_tone; ec = &g_dsp.eq_cut;
        out->rev_ext = g_dsp.rev_ext;
        scene_snap_set_flags(out, g_dsp.preset_flags);
        kn[0] = g_dsp.gain; kn[1] = g_dsp.bass; kn[2] = g_dsp.mid; kn[3] = g_dsp.treble; kn[4] = g_dsp.volume;
    }
    memcpy(out->fx, fx, sizeof(out->fx));
    memcpy(out->fx_out_vol, ov, sizeof(out->fx_out_vol));
    memcpy(out->fx_ext_p, ep, sizeof(out->fx_ext_p));
    scene_pack_order(out->order_packed, ord);
    scene_pack_lanes(out->lane_packed, lanes);
    scene_pack_tempo(out->tempo_packed, tp);
    memcpy(out->cab_mic, cm, sizeof(out->cab_mic));
    out->split     = *sp;
    out->fx_tone   = *ft;
    out->eq_cut    = *ec;
    uint8_t kcc[5];
    for (int i = 0; i < 5; i++) kcc[i] = f_to_u7(kn[i]);
    out->gain_cc = kcc[0]; out->bass_cc = kcc[1]; out->mid_cc = kcc[2];
    out->treble_cc = kcc[3]; out->volume_cc = kcc[4];
    scene_snap_sanitize(out);
}

#define scene_capture_live(out)            scene_capture(-1, (out))
#define scene_snap_from_slot_base(sl, out) scene_capture((sl), (out))

COLD_TEXT static void scene_unpack_knobs(float kn[5], const scene_snap_t *s) {
    const uint8_t cc[5] = { s->gain_cc, s->bass_cc, s->mid_cc, s->treble_cc, s->volume_cc };
    for (int i = 0; i < 5; i++) kn[i] = (float)cc[i] * (1.0f / 127.0f);
}

COLD_TEXT static void scene_unpack_eq(eq_ext_cfg_t *dst, const scene_snap_t *s) {
    if ((s->eq_ext.flags & EQ_FLAG_VALID) != 0u) *dst = s->eq_ext;
    else fx_eq_ext_default(dst);
}

COLD_TEXT static void scene_unpack_to_dsp(dsp_state_t *dst, const scene_snap_t *s, int keep_vol_knob) {
    float kn[5];
    scene_unpack_knobs(kn, s);
    dst->gain = kn[0]; dst->bass = kn[1]; dst->mid = kn[2]; dst->treble = kn[3];
    if (!keep_vol_knob) dst->volume = kn[4];
    dst->split = s->split;
    memcpy(dst->cab_mic, s->cab_mic, sizeof(s->cab_mic));
    scene_unpack_order(dst->chain_order, s->order_packed);
    scene_unpack_lanes(dst->block_lane, s->lane_packed);
    memcpy(dst->fx, s->fx, sizeof(s->fx));
    memcpy(dst->fx_out_vol, s->fx_out_vol, sizeof(s->fx_out_vol));
    memcpy(dst->fx_ext_p, s->fx_ext_p, sizeof(s->fx_ext_p));
    dst->eq_cut       = s->eq_cut;
    dst->fx_tone      = s->fx_tone;
    dst->rev_ext      = rev_ext_valid(s->rev_ext);
    dst->preset_flags = scene_snap_flags(s);
    scene_unpack_eq(&dst->eq_ext, s);
    scene_unpack_tempo(&dst->tempo, s->tempo_packed);
}

COLD_TEXT static void scene_snap_write_slot_base(int slot, const scene_snap_t *s) {
    if (!g_ps_slots || !s || slot < 0 || slot >= DSP_NUM_SLOTS) return;
    preset_v2_t *ps = &g_ps_slots[slot];
    preset_slot_t *b = &ps->base;
    float kn[5];
    scene_unpack_knobs(kn, s);
    b->gain = kn[0]; b->bass = kn[1]; b->mid = kn[2]; b->treble = kn[3]; b->volume = kn[4];
    b->split = s->split;
    memcpy(b->cab_mic, s->cab_mic, sizeof(s->cab_mic));
    scene_unpack_order(b->chain_order, s->order_packed);
    scene_unpack_lanes(b->block_lane, s->lane_packed);
    memcpy(b->fx, s->fx, sizeof(s->fx));
    memcpy(ps->fx_out_vol, s->fx_out_vol, sizeof(s->fx_out_vol));
    memcpy(ps->fx_ext_p, s->fx_ext_p, sizeof(s->fx_ext_p));
    ps->eq_cut  = s->eq_cut;
    ps->fx_tone = s->fx_tone;
    ps->rev_ext = rev_ext_valid(s->rev_ext);
    ps->flags   = scene_snap_flags(s);
    scene_unpack_eq(&ps->eq_ext, s);
    scene_unpack_tempo(&ps->tempo, s->tempo_packed);
    if (eqs_ready()) eqs_slot_set(slot, fx_slot_index(FX_EQ), &ps->eq_ext);
    scene_name_sanitize(ps->scene_name0, s->name, SCENE_NAME_LEN);
}

COLD_TEXT static void scene_slot_meta(const preset_v2_t *ps, uint8_t *cnt_out, uint8_t *act_out) {
    uint8_t cnt = (ps->scene_magic == SCENE_MAGIC) ? scene_count_sanitize(ps->scene_count) : 1u;
    uint8_t act = (ps->scene_magic == SCENE_MAGIC) ? scene_idx_sanitize(ps->active_scene, cnt) : 0u;
    if (cnt_out) *cnt_out = cnt;
    if (act_out) *act_out = act;
}

COLD_TEXT static void scene_apply_slot_view(int slot, dsp_state_t *out) {
    const preset_v2_t *ps = &g_ps_slots[slot];
    uint8_t cnt, act;
    scene_slot_meta(ps, &cnt, &act);
    out->scene_count = cnt;
    out->active_scene = act;
    if (act == 0u) return;
    scene_unpack_to_dsp(out, &ps->scenes[act - 1u], 0);
    out->cab1_ir_long = cab1_long_code_for_fx(ps->base.cab1_ir_idx, out->fx[FX_CAB1].model);
}

COLD_TEXT static void scene_apply_live(const scene_snap_t *in, int commit_hw_now) {
    if (!in) return;
    uint8_t prev_m[FX_NUM_BLOCKS];
    for (int i = 0; i < FX_NUM_BLOCKS; i++) prev_m[i] = g_dsp.fx[i].model;
    cab_mic_cfg_t prev_mic[2];
    memcpy(prev_mic, g_dsp.cab_mic, sizeof(prev_mic));
    scene_unpack_to_dsp(&g_dsp, in, g_dsp.vol_follow_knob);
    if (commit_hw_now) {
        if (eqs_ready()) eqs_live_set(fx_slot_index(FX_EQ), &g_dsp.eq_ext);
        else fx_set_eq_ext(&g_dsp.eq_ext);
    } else if (eqs_ready()) {
        eqs_live_stage(fx_slot_index(FX_EQ), &g_dsp.eq_ext);
    }
    (void)dsp_tempo_apply();
    dsp_sync_legacy_knobs_to_fx();
    if (!commit_hw_now) return;
    g_aud_preset_flags = g_dsp.preset_flags;
    fx_set_preset_flags(g_dsp.preset_flags);
    fx_set_eq_cut(g_dsp.eq_cut.lo_cc, g_dsp.eq_cut.hi_cc);
    fx_set_tone_cfg(&g_dsp.fx_tone);
    fx_set_rev_ext(g_dsp.rev_ext);
    dsp_apply_fx_ext_p();
    for (int i = 0; i < FX_NUM_BLOCKS; i++) {
        uint8_t nm = g_dsp.fx[i].model;
        if (prev_m[i] == nm) continue;
        uint8_t pc = fx_effective_cat((uint8_t)i, prev_m[i]);
        uint8_t nc = fx_effective_cat((uint8_t)i, nm);
        if (pc != nc) {
            int sidx = fx_slot_index((uint8_t)i);
            if (sidx >= 0) fx_reset_slot_state(sidx);
        } else if (nc == FXCAT_REVERB && g_time_inst[i] != TIME_INST_NONE) {
            fx_reverb_request_clear((int)g_time_inst[i]);
        }
    }
    for (int u = 0; u < (int)CAB_NUM_UNITS; u++) {
        uint8_t cblk = (u == 0) ? FX_CAB1 : FX_CAB2;
        int model_changed = (prev_m[cblk] != g_dsp.fx[cblk].model);
        int mic_changed   = bytes_differ(&prev_mic[u], &g_dsp.cab_mic[u], sizeof(cab_mic_cfg_t));
        if (g_ps_slots && (model_changed || (mic_changed && g_dsp.fx[cblk].model != CAB_MODEL_CUSTOM))) {
            cab_changed(u);
        } else if (mic_changed) {
            cab_mic_cfg_t target_mic = g_dsp.cab_mic[u];
            g_dsp.cab_mic[u] = prev_mic[u];
            dsp_set_cab_mic(u, &target_mic);
        }
    }
}

COLD_TEXT static void scene_load_slot_to_live(int slot) {
    if (!g_live_scenes || !g_ps_slots || slot < 0 || slot >= DSP_NUM_SLOTS) return;
    memset(g_live_scenes, 0, sizeof(*g_live_scenes));
    const preset_v2_t *ps = &g_ps_slots[slot];
    scene_snap_from_slot_base(slot, &g_live_scenes->snap[0]);
    scene_slot_meta(ps, &g_live_scenes->count, &g_live_scenes->active);
    if (g_select_scene_override >= 0) {
        uint8_t ov = (uint8_t)g_select_scene_override;
        g_live_scenes->active = (ov < g_live_scenes->count) ? ov : (uint8_t)(g_live_scenes->count - 1u);
    }
    if (ps->scene_magic == SCENE_MAGIC) {
        for (uint8_t i = 0u; i < SCENE_EXTRA_COUNT; i++) {
            g_live_scenes->snap[i + 1u] = ps->scenes[i];
            scene_snap_sanitize(&g_live_scenes->snap[i + 1u]);
        }
    }
    g_dsp.scene_count = g_live_scenes->count;
    g_dsp.active_scene = g_live_scenes->active;
    if (g_live_scenes->active != 0u) {
        scene_apply_live(&g_live_scenes->snap[g_live_scenes->active], 0);
    }
}

COLD_TEXT static void scene_save_live_to_slot(int slot) {
    if (!g_live_scenes || !g_ps_slots || slot < 0 || slot >= DSP_NUM_SLOTS) return;
    uint8_t cnt = scene_count_sanitize(g_live_scenes->count);
    uint8_t act = scene_idx_sanitize(g_live_scenes->active, cnt);
    scene_capture_live(&g_live_scenes->snap[act]);
    if (act != 0u) {
        scene_snap_write_slot_base(slot, &g_live_scenes->snap[0]);
    } else {
        scene_name_sanitize(g_ps_slots[slot].scene_name0, g_live_scenes->snap[0].name, SCENE_NAME_LEN);
    }
    uint8_t prev_startup = (g_ps_slots[slot].scene_magic == SCENE_MAGIC)
        ? scene_idx_sanitize(g_ps_slots[slot].active_scene, cnt)
        : 0u;
    g_ps_slots[slot].scene_magic = SCENE_MAGIC;
    g_ps_slots[slot].scene_count = cnt;
    g_ps_slots[slot].active_scene = prev_startup;
    g_ps_slots[slot].scene_pad = 0u;
    for (uint8_t i = 0u; i < SCENE_EXTRA_COUNT; i++) {
        g_ps_slots[slot].scenes[i] = g_live_scenes->snap[i + 1u];
        scene_snap_sanitize(&g_ps_slots[slot].scenes[i]);
    }
}

COLD_TEXT static int scene_snap_differs(const scene_snap_t *live, const scene_snap_t *saved) {
    scene_snap_t a = *live;
    scene_snap_t b = *saved;
    scene_snap_sanitize(&b);
    if (g_dsp.vol_follow_knob) a.volume_cc = b.volume_cc;
    tempo_cfg_t tt;
    scene_unpack_tempo(&tt, b.tempo_packed);
    for (int i = 0; i < FX_NUM_BLOCKS; i++) {
        if (tt.div[i] != TEMPO_FREE) a.fx[i].p[0] = b.fx[i].p[0];
    }
    return bytes_differ(&a, &b, sizeof(scene_snap_t));
}

COLD_TEXT static int scene_live_differs_from_slot(int slot) {
    if (!g_live_scenes || !g_ps_slots || slot < 0 || slot >= DSP_NUM_SLOTS) return 0;
    const preset_v2_t *ps = &g_ps_slots[slot];
    uint8_t slot_cnt;
    scene_slot_meta(ps, &slot_cnt, NULL);
    uint8_t live_cnt = scene_count_sanitize(g_live_scenes->count);
    uint8_t live_act = scene_idx_sanitize(g_live_scenes->active, live_cnt);
    if (live_cnt != slot_cnt) return 1;
    char slot_n0[SCENE_NAME_LEN + 1u];
    memset(slot_n0, 0, sizeof(slot_n0));
    if (ps->scene_magic == SCENE_MAGIC) scene_name_sanitize(slot_n0, ps->scene_name0, SCENE_NAME_LEN);
    char live_n0[SCENE_NAME_LEN + 1u];
    scene_name_sanitize(live_n0, g_live_scenes->snap[0].name, SCENE_NAME_LEN);
    if (bytes_differ(live_n0, slot_n0, sizeof(slot_n0))) return 1;
    scene_capture_live(&g_live_scenes->snap[live_act]);
    if (live_act != 0u) {
        scene_snap_t base0;
        scene_snap_from_slot_base(slot, &base0);
        if (scene_snap_differs(&g_live_scenes->snap[0], &base0)) return 1;
    }
    for (uint8_t i = 1u; i < live_cnt; i++) {
        if (scene_snap_differs(&g_live_scenes->snap[i], &ps->scenes[i - 1u])) return 1;
    }
    return 0;
}

COLD_TEXT int dsp_select_scene(uint8_t idx) {
    if (!g_live_scenes) return 0;
    uint8_t cnt = scene_count_sanitize(g_live_scenes->count);
    if (idx >= cnt) return 0;
    uint8_t prev = scene_idx_sanitize(g_live_scenes->active, cnt);
    if (idx == prev) return 1;
    scene_capture_live(&g_live_scenes->snap[prev]);
    g_live_scenes->active = idx;
    g_dsp.scene_count = cnt;
    g_dsp.active_scene = idx;
    scene_apply_live(&g_live_scenes->snap[idx], 1);
    return 1;
}

COLD_TEXT int dsp_select_slot_scene(int slot, uint8_t scene) {
    if (!g_ps_slots || slot < 0 || slot >= DSP_NUM_SLOTS || scene >= SCENE_MAX_COUNT) return 0;
    if (g_ps_slots[slot].base.valid != SLOT_VALID_MAGIC) return 0;
    if (slot == (int)g_dsp.active_slot) {
        if (!g_live_scenes) return 0;
        uint8_t cnt = scene_count_sanitize(g_live_scenes->count);
        if (scene >= cnt) scene = (uint8_t)(cnt - 1u);
        return dsp_select_scene(scene);
    }
    g_select_scene_override = (int8_t)scene;
    int ok = dsp_select_slot(slot);
    g_select_scene_override = -1;
    return ok;
}

COLD_TEXT int dsp_set_startup_scene(int slot, uint8_t scene) {
    if (!g_ps_slots || slot < 0 || slot >= DSP_NUM_SLOTS) return 0;
    preset_v2_t *ps = &g_ps_slots[slot];
    if (ps->base.valid != SLOT_VALID_MAGIC) return 0;
    uint8_t cnt, act;
    scene_slot_meta(ps, &cnt, &act);
    (void)act;
    if (scene >= cnt) return 0;
    ps->scene_magic = SCENE_MAGIC;
    ps->scene_count = cnt;
    ps->active_scene = scene;
    ps->scene_pad = 0u;
    preset_store_mark_slot_dirty(slot);
    return 1;
}

#ifdef TONEX_PEDAL_IK129
COLD_TEXT const char *dsp_active_scene_name(void) {
    if (!g_live_scenes) return "";
    uint8_t cnt = scene_count_sanitize(g_live_scenes->count);
    uint8_t act = scene_idx_sanitize(g_live_scenes->active, cnt);
    return g_live_scenes->snap[act].name;
}
#endif

COLD_TEXT int dsp_add_scene_duplicate(uint8_t src_idx) {
    if (!g_live_scenes) return 0;
    uint8_t cnt = scene_count_sanitize(g_live_scenes->count);
    if (cnt >= SCENE_MAX_COUNT) return 0;
    uint8_t act = scene_idx_sanitize(g_live_scenes->active, cnt);
    scene_capture_live(&g_live_scenes->snap[act]);
    uint8_t src = (src_idx < cnt) ? src_idx : act;
    g_live_scenes->snap[cnt] = g_live_scenes->snap[src];
    memset(g_live_scenes->snap[cnt].name, 0, sizeof(g_live_scenes->snap[cnt].name));
    g_live_scenes->count = (uint8_t)(cnt + 1u);
    g_live_scenes->active = cnt;
    g_dsp.scene_count = g_live_scenes->count;
    g_dsp.active_scene = cnt;
    if (src != act) scene_apply_live(&g_live_scenes->snap[cnt], 1);
    return 1;
}

COLD_TEXT int dsp_delete_scene(uint8_t idx) {
    if (!g_live_scenes) return 0;
    uint8_t cnt = scene_count_sanitize(g_live_scenes->count);
    if (cnt <= 1u || idx >= cnt) return 0;
    uint8_t act = scene_idx_sanitize(g_live_scenes->active, cnt);
    scene_capture_live(&g_live_scenes->snap[act]);
    for (uint8_t i = idx; i + 1u < cnt; i++) {
        g_live_scenes->snap[i] = g_live_scenes->snap[i + 1u];
    }
    memset(&g_live_scenes->snap[cnt - 1u], 0, sizeof(scene_snap_t));
    cnt--;
    g_live_scenes->count = cnt;
    int need_apply = 0;
    if (act == idx) {
        if (act >= cnt) act = (uint8_t)(cnt - 1u);
        need_apply = 1;
    } else if (act > idx) {
        act--;
    }
    g_live_scenes->active = act;
    g_dsp.scene_count = cnt;
    g_dsp.active_scene = act;
    if (need_apply) scene_apply_live(&g_live_scenes->snap[act], 1);
    return 1;
}

COLD_TEXT int dsp_rename_scene(int slot_or_live, uint8_t idx, const char *name, size_t len) {
    if (idx >= SCENE_MAX_COUNT) return 0;
    char clean[SCENE_NAME_LEN + 1u];
    scene_name_sanitize(clean, name, len);
    if (g_ps_slots && slot_or_live >= 0 && slot_or_live < DSP_NUM_SLOTS) {
        preset_v2_t *ps = &g_ps_slots[slot_or_live];
        if (ps->scene_magic != SCENE_MAGIC) {
            ps->scene_magic = SCENE_MAGIC;
            ps->scene_count = 1u;
            ps->active_scene = 0u;
        }
        if (idx >= scene_count_sanitize(ps->scene_count)) return 0;
        if (idx == 0u) memcpy(ps->scene_name0, clean, sizeof(clean));
        else memcpy(ps->scenes[idx - 1u].name, clean, sizeof(clean));
        preset_store_mark_slot_dirty(slot_or_live);
        if ((uint8_t)slot_or_live == g_dsp.active_slot && g_live_scenes && idx < g_live_scenes->count) {
            memcpy(g_live_scenes->snap[idx].name, clean, sizeof(clean));
        }
        return 1;
    }
    if (!g_live_scenes || idx >= scene_count_sanitize(g_live_scenes->count)) return 0;
    memcpy(g_live_scenes->snap[idx].name, clean, sizeof(clean));
    return 1;
}

COLD_TEXT void dsp_get_scenes_meta(int slot_or_live, uint8_t *count_out, uint8_t *active_out,
                                   char names_out[SCENE_MAX_COUNT][SCENE_NAME_LEN + 1u]) {
    uint8_t cnt = 1u, act = 0u;
    if (names_out) memset(names_out, 0, SCENE_MAX_COUNT * (SCENE_NAME_LEN + 1u));
    if (g_ps_slots && slot_or_live >= 0 && slot_or_live < DSP_NUM_SLOTS) {
        const preset_v2_t *ps = &g_ps_slots[slot_or_live];
        scene_slot_meta(ps, &cnt, &act);
        if (ps->scene_magic == SCENE_MAGIC && names_out) {
            scene_name_sanitize(names_out[0], ps->scene_name0, SCENE_NAME_LEN);
            for (uint8_t i = 1u; i < cnt; i++) {
                scene_name_sanitize(names_out[i], ps->scenes[i - 1u].name, SCENE_NAME_LEN);
            }
        }
    } else if (g_live_scenes) {
        cnt = scene_count_sanitize(g_live_scenes->count);
        act = scene_idx_sanitize(g_live_scenes->active, cnt);
        if (names_out) {
            for (uint8_t i = 0u; i < cnt; i++) {
                scene_name_sanitize(names_out[i], g_live_scenes->snap[i].name, SCENE_NAME_LEN);
            }
        }
    }
    if (count_out) *count_out = cnt;
    if (active_out) *active_out = act;
}

COLD_TEXT int dsp_get_scene_snap(int slot_or_live, uint8_t idx, scene_snap_t *out,
                                 uint8_t *count_out, uint8_t *active_out) {
    if (!out || idx >= SCENE_MAX_COUNT) return 0;
    uint8_t cnt = 1u, act = 0u;
    if (g_ps_slots && slot_or_live >= 0 && slot_or_live < DSP_NUM_SLOTS) {
        const preset_v2_t *ps = &g_ps_slots[slot_or_live];
        scene_slot_meta(ps, &cnt, &act);
        if (count_out) *count_out = cnt;
        if (active_out) *active_out = act;
        if (idx >= cnt) return 0;
        if (idx == 0u) {
            scene_snap_from_slot_base(slot_or_live, out);
        } else {
            *out = ps->scenes[idx - 1u];
            scene_snap_sanitize(out);
        }
        return 1;
    }
    if (!g_live_scenes) return 0;
    cnt = scene_count_sanitize(g_live_scenes->count);
    act = scene_idx_sanitize(g_live_scenes->active, cnt);
    if (count_out) *count_out = cnt;
    if (active_out) *active_out = act;
    if (idx >= cnt) return 0;
    scene_capture_live(&g_live_scenes->snap[act]);
    *out = g_live_scenes->snap[idx];
    return 1;
}

COLD_TEXT int dsp_set_scene_snap(int slot_or_live, uint8_t idx, const scene_snap_t *snap,
                                 uint8_t scene_count, uint8_t active_scene) {
    if (!snap || idx >= SCENE_MAX_COUNT) return 0;
    uint8_t cnt = scene_count_sanitize(scene_count);
    if (idx >= cnt) cnt = (uint8_t)(idx + 1u);
    uint8_t act = scene_idx_sanitize(active_scene, cnt);
    scene_snap_t clean = *snap;
    scene_snap_sanitize(&clean);
    int update_live = 1;
    if (g_ps_slots && slot_or_live >= 0 && slot_or_live < DSP_NUM_SLOTS) {
        preset_v2_t *ps = &g_ps_slots[slot_or_live];
        ps->scene_magic = SCENE_MAGIC;
        ps->scene_count = cnt;
        ps->active_scene = act;
        ps->scene_pad = 0u;
        if (idx == 0u) scene_snap_write_slot_base(slot_or_live, &clean);
        else ps->scenes[idx - 1u] = clean;
        preset_store_mark_slot_dirty(slot_or_live);
        update_live = ((uint8_t)slot_or_live == g_dsp.active_slot);
    } else if (!g_live_scenes) {
        return 0;
    }
    if (update_live && g_live_scenes) {
        g_live_scenes->count = cnt;
        g_live_scenes->active = act;
        g_live_scenes->snap[idx] = clean;
        g_dsp.scene_count = cnt;
        g_dsp.active_scene = act;
        if (idx == act) scene_apply_live(&clean, 1);
    }
    return 1;
}

/* Pedal Bass / Mid / Treble on a multi-band EQ (v1.3.7): the 3-band parametric's knob sets its band's
 * gain (fully left -12 dB, noon 0 dB, fully right +12 dB); on the 10-band graphic / parametric each knob
 * moves its group of bands (lowest 3, middle 4, highest 3 by frequency) together from where they were
 * when the turn started, so the curve keeps its shape. Only while a knob turns: SDRAM code. */
COLD_TEXT float dsp_eq_knob_current(uint8_t knob) {
    uint8_t m = fx_sub_model(g_dsp.fx[FX_EQ].model);
    if (m != 4u || knob > 2u) return -1.0f;
    eq_ext_cfg_t cfg;
    dsp_get_eq_ext(-1, FX_EQ, &cfg);
    uint8_t idx[3] = { 0u, 1u, 2u };
    for (int i = 1; i < 3; i++) {
        uint8_t v = idx[i];
        int j = i - 1;
        while (j >= 0 && cfg.bands[idx[j]].freq_cc > cfg.bands[v].freq_cc) { idx[j + 1] = idx[j]; j--; }
        idx[j + 1] = v;
    }
    return (float)cfg.bands[idx[knob]].gain_cc / 127.0f;
}

COLD_TEXT int dsp_eq_knob(uint8_t knob, float pos, int fresh) {
    uint8_t m = fx_sub_model(g_dsp.fx[FX_EQ].model);
    if (m < 4u || m > 6u || knob > 2u) return 0;
    eq_ext_cfg_t cfg;
    dsp_get_eq_ext(-1, FX_EQ, &cfg);
    int n = (m == 4u) ? 3 : EQ_EXT_MAX_BANDS;

    /* Band indices by frequency (the graphic EQ's bands are fixed and already in order). */
    uint8_t idx[EQ_EXT_MAX_BANDS];
    for (int i = 0; i < n; i++) idx[i] = (uint8_t)i;
    if (m != 5u) {
        for (int i = 1; i < n; i++) {
            uint8_t v = idx[i];
            int j = i - 1;
            while (j >= 0 && cfg.bands[idx[j]].freq_cc > cfg.bands[v].freq_cc) { idx[j + 1] = idx[j]; j--; }
            idx[j + 1] = v;
        }
    }

    if (m == 4u) {
        cfg.bands[idx[knob]].gain_cc = f_to_u7(pos);
    } else {
        static const uint8_t first[3] = { 0u, 3u, 7u }, count[3] = { 3u, 4u, 3u };
        static uint8_t grab_ok[3], grab_mode[3];
        static float   grab_pos[3];
        static uint8_t grab_gain[3][EQ_EXT_MAX_BANDS];
        if (fresh || !grab_ok[knob] || grab_mode[knob] != m) {
            grab_ok[knob] = 1u;
            grab_mode[knob] = m;
            grab_pos[knob] = pos;
            for (int i = 0; i < EQ_EXT_MAX_BANDS; i++) grab_gain[knob][i] = cfg.bands[i].gain_cc;
        }
        float d = (pos - grab_pos[knob]) * 127.0f;
        int delta = (int)(d >= 0.0f ? d + 0.5f : d - 0.5f);
        for (int k = 0; k < count[knob]; k++) {
            uint8_t b = idx[first[knob] + k];
            int g = (int)grab_gain[knob][b] + delta;
            cfg.bands[b].gain_cc = (uint8_t)(g < 0 ? 0 : (g > 127 ? 127 : g));
        }
    }
    dsp_set_eq_ext_block(-1, FX_EQ, &cfg);
    return 1;
}

COLD_TEXT static int dsp_is_multiband_eq(const fx_block_t *fb, uint8_t blk) {
    uint8_t sub = fx_sub_model(fb->model);
    return fx_effective_cat(blk, fb->model) == FXCAT_EQ && sub >= 4u && sub <= 7u;
}

COLD_TEXT void dsp_apply_eq_ext(void) {
    if (eqs_ready()) eqs_live_apply();
    else fx_set_eq_ext(&g_dsp.eq_ext);
}

COLD_TEXT void dsp_eq_ext_save(int slot) {
    for (int i = 0; i < FX_NUM_BLOCKS; i++) {
        uint8_t blk = g_dsp.chain_order[i];
        if (blk >= FX_NUM_BLOCKS || !dsp_is_multiband_eq(&g_dsp.fx[blk], blk)) continue;
        eq_ext_cfg_t first;
        eqs_live_get(fx_slot_index(blk), &g_dsp.eq_ext, &first);
        g_dsp.eq_ext = first;
        break;
    }
    if (g_ps_slots && slot >= 0 && slot < DSP_NUM_SLOTS) {
        g_ps_slots[slot].eq_ext = g_dsp.eq_ext;
    }
    eqs_slot_save(slot, &g_dsp.eq_ext);
}

COLD_TEXT static void eq_ext_clean(eq_ext_cfg_t *clean, const eq_ext_cfg_t *cfg) {
    if (!cfg || (cfg->flags & EQ_FLAG_VALID) == 0u) {
        fx_eq_ext_default(clean);
        return;
    }
    for (int i = 0; i < EQ_EXT_MAX_BANDS; i++) {
        clean->bands[i].freq_cc = cfg->bands[i].freq_cc & 0x7Fu;
        clean->bands[i].gain_cc = cfg->bands[i].gain_cc & 0x7Fu;
        clean->bands[i].q_cc    = cfg->bands[i].q_cc & 0x7Fu;
    }
    clean->level_cc = cfg->level_cc & 0x7Fu;
    clean->flags    = (cfg->flags | EQ_FLAG_VALID) & 0x7Fu;
}

COLD_TEXT void dsp_set_eq_ext_block(int slot_or_live, int blk, const eq_ext_cfg_t *cfg) {
    if (!cfg) return;
    eq_ext_cfg_t clean;
    eq_ext_clean(&clean, cfg);
    const int sidx = (blk >= 0 && blk < FX_NUM_BLOCKS) ? fx_slot_index((uint8_t)blk) : -1;
    if (blk >= 0 && sidx < 0) return;
    const int is_slot = (g_ps_slots && slot_or_live >= 0 && slot_or_live < DSP_NUM_SLOTS);
    const int live = !is_slot || (uint8_t)slot_or_live == g_dsp.active_slot;
    if (is_slot) {
        if (sidx >= 0) {
            eqs_slot_set(slot_or_live, sidx, &clean);
        } else {
            g_ps_slots[slot_or_live].eq_ext = clean;
            eqs_slot_set_all(slot_or_live);
        }
        preset_store_mark_slot_dirty(slot_or_live);
    }
    if (!live) return;
    if (sidx >= 0 && eqs_ready()) {
        eqs_live_set(sidx, &clean);
    } else {
        g_dsp.eq_ext = clean;
        if (eqs_ready()) eqs_live_set_all(&clean);
        else fx_set_eq_ext(&clean);
    }
}

COLD_TEXT void dsp_get_eq_ext(int slot_or_live, int blk, eq_ext_cfg_t *out) {
    const int is_slot = (g_ps_slots && slot_or_live >= 0 && slot_or_live < DSP_NUM_SLOTS);
    eq_ext_cfg_t legacy;
    const eq_ext_cfg_t *src = is_slot ? &g_ps_slots[slot_or_live].eq_ext : &g_dsp.eq_ext;
    if ((src->flags & EQ_FLAG_VALID) != 0u) legacy = *src;
    else fx_eq_ext_default(&legacy);
    const int sidx = (blk >= 0 && blk < FX_NUM_BLOCKS) ? fx_slot_index((uint8_t)blk) : -1;
    if (sidx < 0) *out = legacy;
    else if (is_slot) eqs_slot_get(slot_or_live, sidx, &legacy, out);
    else eqs_live_get(sidx, &legacy, out);
}

COLD_TEXT int dsp_block_is_multiband_eq(const dsp_state_t *st, uint8_t blk) {
    return blk < FX_NUM_BLOCKS && fx_slot_index(blk) >= 0 && dsp_is_multiband_eq(&st->fx[blk], blk);
}

__attribute__((optimize("Os")))
void dsp_set_eq_ext(int slot_or_live, const eq_ext_cfg_t *cfg) {
    if (!cfg) return;
    if (cold_code_ready()) {
        dsp_set_eq_ext_block(slot_or_live, -1, cfg);
        return;
    }
    eq_ext_cfg_t clean;
    if ((cfg->flags & EQ_FLAG_VALID) == 0u) {
        fx_eq_ext_default(&clean);
    } else {
        for (int i = 0; i < EQ_EXT_MAX_BANDS; i++) {
            clean.bands[i].freq_cc = cfg->bands[i].freq_cc & 0x7Fu;
            clean.bands[i].gain_cc = cfg->bands[i].gain_cc & 0x7Fu;
            clean.bands[i].q_cc    = cfg->bands[i].q_cc & 0x7Fu;
        }
        clean.level_cc = cfg->level_cc & 0x7Fu;
        clean.flags    = (cfg->flags | EQ_FLAG_VALID) & 0x7Fu;
    }
    if (g_ps_slots && slot_or_live >= 0 && slot_or_live < DSP_NUM_SLOTS) {
        g_ps_slots[slot_or_live].eq_ext = clean;
        if ((uint8_t)slot_or_live == g_dsp.active_slot) {
            g_dsp.eq_ext = clean;
            fx_set_eq_ext(&g_dsp.eq_ext);
        }
    } else {
        g_dsp.eq_ext = clean;
        fx_set_eq_ext(&g_dsp.eq_ext);
    }
}

void dsp_set_ext_stomp_cfg(uint8_t count, uint8_t led_mode, const uint8_t bank_colors[4], const uint8_t slots[16]) {
    if (count < 2u) count = 2u;
    if (count > 16u) count = 16u;
    g_dsp.ext_count = count;
    g_dsp.ext_led_mode = ext_led_mode_valid(led_mode); /* ext_cfg.h */
    for (int i = 0; i < 4; i++) g_dsp.ext_bank_colors[i] = bank_colors[i] & 7u;
    for (int i = 0; i < 16; i++) g_dsp.ext_slots[i] = (slots[i] < (uint8_t)DSP_NUM_SLOTS) ? slots[i] : 0u;
    if (g_dsp.ext_step >= g_dsp.ext_count) g_dsp.ext_step = 0u;
    for (uint8_t i = 0; i < g_dsp.ext_count; i++) {
        if (g_dsp.ext_slots[i] == g_dsp.active_slot) {
            g_dsp.ext_step = i;
            break;
        }
    }
}

COLD_TEXT void dsp_set_fx_param(uint8_t block, uint8_t pidx, uint8_t val) {
    if (block >= FX_NUM_BLOCKS || pidx >= 4u) return;
    val &= 0x7Fu;
    g_dsp.fx[block].p[pidx] = val;
    if (pidx == 0u) g_dsp.tempo.div[block] = TEMPO_FREE; /* Time / Rate set by hand: off the beat */
    /* Keep legacy CC 14..17 state mirrored when editing NAM1 gain or EQ bands */
    float fn = (float)val * (1.0f / 127.0f);
    if (block == FX_NAM1 && pidx == 0u) g_dsp.gain   = fn;
    if (block == FX_EQ   && pidx == 0u) g_dsp.bass   = fn;
    if (block == FX_EQ   && pidx == 1u) g_dsp.mid    = fn;
    if (block == FX_EQ   && pidx == 2u) g_dsp.treble = fn;
}

void dsp_set_fx_enable(uint8_t block, uint8_t en) {
    if (block >= FX_NUM_BLOCKS) return;
    uint8_t was = g_dsp.fx[block].enabled;
    uint8_t on  = en ? 1u : 0u;
    g_dsp.fx[block].enabled = on;
    /* Time-FX enable rising edge: wipe residual energy so disabled trails cannot burst. */
    if (!was && on) {
        uint8_t cat = fx_effective_cat(block, g_dsp.fx[block].model);
        uint8_t inst = g_time_inst[block];
        /* Trails on and the tail still ringing: that is the present sound, clearing it would cut it off */
        if (g_dsp.trails_en && inst != TIME_INST_NONE &&
            ((cat == FXCAT_REVERB && fx_reverb_has_tail(inst)) || (cat == FXCAT_DELAY && fx_delay_has_tail(inst)))) return;
        if (inst != TIME_INST_NONE) {
            if (cat == FXCAT_REVERB) fx_reverb_request_clear((int)inst);
            else if (cat == FXCAT_DELAY) fx_delay_request_clear((int)inst);
        }
    }
}

COLD_TEXT void dsp_set_fx_model(uint8_t block, uint8_t model) {
    if (block >= FX_NUM_BLOCKS) return;
    uint8_t m = model & 0x7Fu;
    uint8_t prev_cat = fx_effective_cat(block, g_dsp.fx[block].model);
    uint8_t next_cat = fx_effective_cat(block, m);
    uint8_t prev_m = g_dsp.fx[block].model;
    g_dsp.fx[block].model = m;
    if (prev_cat != next_cat) {
        int sidx = fx_slot_index(block);
        if (sidx >= 0) fx_reset_slot_state(sidx);
        memset(g_dsp.fx_ext_p[block], 0, sizeof(g_dsp.fx_ext_p[block]));
        if (sidx >= 0) fx_set_ext_p(sidx, g_dsp.fx_ext_p[block]);
        g_dsp.fx_out_vol[block] = 0u;
    }
    if (next_cat == FXCAT_REVERB && prev_cat == FXCAT_REVERB && prev_m != m) {
        uint8_t inst = g_time_inst[block];
        if (inst != TIME_INST_NONE) fx_reverb_request_clear((int)inst);
    }
    if (g_ps_slots && (block == FX_CAB1 || block == FX_CAB2) && m != prev_m) cab_changed(block == FX_CAB2);
}

COLD_TEXT int dsp_set_chain_order(const uint8_t order[FX_NUM_BLOCKS]) {
    /* Validate exact permutation of 0..FX_NUM_BLOCKS-1 */
    uint16_t seen = 0u;
    for (int i = 0; i < FX_NUM_BLOCKS; i++) {
        if (order[i] >= FX_NUM_BLOCKS) return 0;
        seen |= (uint16_t)(1u << order[i]);
    }
    if (seen != ((1u << FX_NUM_BLOCKS) - 1u)) return 0;
    for (int i = 0; i < FX_NUM_BLOCKS; i++) g_dsp.chain_order[i] = order[i];
    return 1;
}

uint16_t dsp_valid_slot_mask(void) {
    uint16_t mask = 0;
    if (!g_ps_slots) return 0;
    for (int i = 0; i < 16; i++) {
        if (g_ps_slots[i].base.valid == SLOT_VALID_MAGIC) mask |= (uint16_t)(1u << i);
    }
    return mask;
}

int dsp_slot_is_valid(int slot) {
    if (!g_ps_slots || slot < 0 || slot >= DSP_NUM_SLOTS) return 0;
    return g_ps_slots[slot].base.valid == SLOT_VALID_MAGIC;
}

void dsp_valid_slot_bits(uint32_t out[DSP_SLOT_MASK_WORDS]) {
    preset_store_valid_slot_bits(out);
}

dsp_state_t *dsp_state(void) {
    return &g_dsp;
}

void dsp_take_peaks(float *in_peak_out, float *out_peak_out) {
    if (in_peak_out)  *in_peak_out  = g_meter_in_hold;
    if (out_peak_out) *out_peak_out = g_meter_out_hold;
    g_meter_in_hold  = 0.0f;
    g_meter_out_hold = 0.0f;
}

COLD_TEXT void dsp_take_block_peaks(float blk_pk_out[FX_NUM_BLOCKS]) {
    for (int i = 0; i < FX_NUM_BLOCKS; i++) {
        if (blk_pk_out) blk_pk_out[i] = g_meter_blk_hold[i];
        g_meter_blk_hold[i] = 0.0f;
    }
}

COLD_TEXT void dsp_set_out_limiter(uint8_t en, uint8_t ceil_cc) {
    g_dsp.out_lim_en      = en ? 1u : 0u;
    g_dsp.out_lim_ceil_cc = ceil_cc & 0x7Fu;
    float db = -(float)(127u - g_dsp.out_lim_ceil_cc) * 0.1f;
    float lin = db_to_lin_fast(db);
    if (lin < 0.23f) lin = 0.23f;
    if (lin > 0.99f) lin = 0.99f;
    g_out_lim_ceil = lin;
    if (!g_dsp.out_lim_en) {
        out_lim_reset(&g_out_lim_g, &g_out_lim_hold);
        g_meter_lim_min_g = 1.0f;
    }
}

COLD_TEXT float dsp_take_out_lim_min_g(void) {
    float g = g_meter_lim_min_g;
    g_meter_lim_min_g = 1.0f;
    return g;
}

COLD_TEXT int dsp_get_slot_asset_info(int slot, uint8_t kind, uint8_t *flags_out,
                                      uint32_t *len_out, float *scale_out, char name_out[24]) {
    if (flags_out) *flags_out = 0u;
    if (len_out)   *len_out   = 0u;
    if (scale_out) *scale_out = 0.0f;
    if (name_out)  memset(name_out, 0, 24u);
    if (!g_ps_slots || slot < 0 || slot >= DSP_NUM_SLOTS) return 0;
    const preset_slot_t *s = &g_ps_slots[slot].base;
    if (s->valid != SLOT_VALID_MAGIC) return 0;

    if (kind == 0u || kind == 1u) {
        uint8_t idx = (kind == 0u) ? s->nam1_cap_idx : s->nam2_cap_idx;
        if (!CAP_POOL || idx >= DSP_CAP_POOL_SIZE || CAP_POOL[idx].valid != CAP_VALID_MAGIC) return 0;
        if (flags_out) *flags_out = 0x01u;
        if (len_out)   *len_out   = (uint32_t)(DSP_A2LITE_WEIGHTS * sizeof(float));
        if (name_out)  { memcpy(name_out, CAP_POOL[idx].name, 23u); name_out[23] = '\0'; }
        return 1;
    }
    if (kind == 2u) {
        uint8_t idx = s->cab1_ir_idx;
        const cab_ac200_slot_t *ac = ac200_slot_of(idx);
        if (ac) {
            uint8_t ac_s = cab_ir_idx_to_ac200_slot(idx);
            if (flags_out) *flags_out = (uint8_t)(0x05u | ((ac_s & 0x07u) << 3)); /* present | ac200 | slot in bits 3..5 */
            if (len_out)   *len_out   = 0u; /* shared 6-slot AC200 bank (not pulled via 14-bit chunk read) */
            if (scale_out) *scale_out = ac->scale;
            if (name_out)  { memcpy(name_out, ac->name, 23u); name_out[23] = '\0'; }
            return 1;
        }
        if (!IR_POOL || idx >= CAB_IR_POOL_SIZE) return 0;
        if (IR_POOL[idx].valid == IR_LONG_MAGIC) {
            uint8_t tail = (uint8_t)IR_POOL[idx].name[23];
            if (tail < CAB_IR_POOL_SIZE && IR_POOL[tail].valid == IR_TAIL_MAGIC) {
                if (flags_out) *flags_out = 0x03u; /* present | long_ir (2048 samples) */
                if (len_out)   *len_out   = (uint32_t)(CAB_LONG_SAMPLES * sizeof(int16_t));
                if (scale_out) *scale_out = IR_POOL[idx].scale;
                if (name_out)  { memcpy(name_out, IR_POOL[idx].name, 22u); name_out[22] = '\0'; }
                return 1;
            }
        }
        if (IR_POOL[idx].valid == IR_VALID_MAGIC) {
            if (flags_out) *flags_out = 0x01u;
            if (len_out)   *len_out   = (uint32_t)(CAB_IR_SAMPLES * sizeof(int16_t));
            if (scale_out) *scale_out = IR_POOL[idx].scale;
            if (name_out)  { memcpy(name_out, IR_POOL[idx].name, 23u); name_out[23] = '\0'; }
            return 1;
        }
        return 0;
    }
    if (kind == 3u) {
        uint8_t idx = s->cab2_ir_idx;
        if (!IR_POOL || idx >= CAB_IR_POOL_SIZE || IR_POOL[idx].valid != IR_VALID_MAGIC) return 0;
        if (flags_out) *flags_out = 0x01u;
        if (len_out)   *len_out   = (uint32_t)(CAB_IR_SAMPLES * sizeof(int16_t));
        if (scale_out) *scale_out = IR_POOL[idx].scale;
        if (name_out)  { memcpy(name_out, IR_POOL[idx].name, 23u); name_out[23] = '\0'; }
        return 1;
    }
    return 0;
}

COLD_TEXT int dsp_read_slot_asset_chunk(int slot, uint8_t kind, uint32_t off,
                                        uint32_t len, uint8_t *dst) {
    if (!g_ps_slots || !dst || len == 0u || len > 256u || slot < 0 || slot >= DSP_NUM_SLOTS) return 0;
    const preset_slot_t *s = &g_ps_slots[slot].base;
    if (s->valid != SLOT_VALID_MAGIC) return 0;

    if (kind == 0u || kind == 1u) {
        uint8_t idx = (kind == 0u) ? s->nam1_cap_idx : s->nam2_cap_idx;
        uint32_t total = (uint32_t)(DSP_A2LITE_WEIGHTS * sizeof(float));
        if (!CAP_POOL || idx >= DSP_CAP_POOL_SIZE || CAP_POOL[idx].valid != CAP_VALID_MAGIC) return 0;
        if (off >= total || len > total - off) return 0;
        memcpy(dst, ((const uint8_t *)CAP_POOL[idx].weights) + off, len);
        return 1;
    }
    if (kind == 2u) {
        uint8_t idx = s->cab1_ir_idx;
        if (!IR_POOL || idx >= CAB_IR_POOL_SIZE) return 0;
        const uint32_t half = (uint32_t)(CAB_IR_SAMPLES * sizeof(int16_t));
        if (IR_POOL[idx].valid == IR_LONG_MAGIC) {
            uint8_t tail = (uint8_t)IR_POOL[idx].name[23];
            if (tail >= CAB_IR_POOL_SIZE || IR_POOL[tail].valid != IR_TAIL_MAGIC) return 0;
            uint32_t total = half * 2u;
            if (off >= total || len > total - off) return 0;
            uint32_t done = 0u;
            if (off < half) {
                uint32_t n1 = half - off;
                if (n1 > len) n1 = len;
                memcpy(dst, ((const uint8_t *)IR_POOL[idx].pcm) + off, n1);
                done = n1;
            }
            if (done < len) {
                uint32_t toff = (off + done) - half;
                memcpy(dst + done, ((const uint8_t *)IR_POOL[tail].pcm) + toff, len - done);
            }
            return 1;
        }
        if (IR_POOL[idx].valid != IR_VALID_MAGIC) return 0;
        if (off >= half || len > half - off) return 0;
        memcpy(dst, ((const uint8_t *)IR_POOL[idx].pcm) + off, len);
        return 1;
    }
    if (kind == 3u) {
        uint8_t idx = s->cab2_ir_idx;
        const uint32_t half = (uint32_t)(CAB_IR_SAMPLES * sizeof(int16_t));
        if (!IR_POOL || idx >= CAB_IR_POOL_SIZE || IR_POOL[idx].valid != IR_VALID_MAGIC) return 0;
        if (off >= half || len > half - off) return 0;
        memcpy(dst, ((const uint8_t *)IR_POOL[idx].pcm) + off, len);
        return 1;
    }
    return 0;
}

void dsp_sync_store_ptrs(void) {
    if (!cold_code_ready() || !preset_store_ready()) {
        g_ps_slots = 0;
        CAP_POOL   = 0;
        IR_POOL    = 0;
        return;
    }
    g_ps_slots = preset_store_slots_base();
    CAP_POOL   = preset_store_caps_base();
    IR_POOL    = preset_store_irs_base();
    cap_ids_init();
    unsaved_cal_init();
}

__attribute__((optimize("Os"))) /* runs once: small beats fast */
void dsp_init(void) {
    memset(&g_dsp, 0, sizeof(g_dsp));
    g_beat_inc = beat_clock_inc(TEMPO_X10_DEFAULT);
    if (cold_code_ready()) {
        if (!preset_store_ready()) (void)preset_store_init();
        g_ps_slots = preset_store_slots_base();
        CAP_POOL   = preset_store_caps_base();
        IR_POOL    = preset_store_irs_base();
        cap_ids_init();
        unsaved_cal_init();
    }
    if (g_ps_slots) {
        for (int i = 0; i < DSP_NUM_SLOTS; i++) {
            g_ps_slots[i].base.valid = 0;
            fx_eq_ext_default(&g_ps_slots[i].eq_ext);
            knob_map_default(&g_ps_slots[i].knobs);
            g_ps_slots[i].ext_ctrl_magic = KNOB_EXT_CTRL_MAGIC;
            g_ps_slots[i].ext_ctrl_packed = KNOB_PACK_BUILTIN;
            g_ps_slots[i].pedal_fs_magic = PEDAL_FS_MAGIC;
            pedal_fs_default(&g_ps_slots[i].pedal_fs);
            g_ps_slots[i].ext_fs_magic = 0u;
            memset(&g_ps_slots[i].ext_fs, 0, sizeof(g_ps_slots[i].ext_fs));
            g_ps_slots[i].scene_magic = 0u;
            g_ps_slots[i].scene_count = 1u;
            g_ps_slots[i].active_scene = 0u;
            g_ps_slots[i].scene_pad = 0u;
            memset(g_ps_slots[i].scene_name0, 0, sizeof(g_ps_slots[i].scene_name0));
            memset(g_ps_slots[i].scenes, 0, sizeof(g_ps_slots[i].scenes));
            eq_cut_default(&g_ps_slots[i].eq_cut);
            fx_tone_default(&g_ps_slots[i].fx_tone);
            mtap_cfg_default(&g_ps_slots[i].mtap);
            dyneq_cfg_default(&g_ps_slots[i].dyneq);
            g_ps_slots[i].rev_ext = REV_EXT_DEFAULT;
            if (cold_code_ready()) {
                nam_cal_default(&g_ps_slots[i].nam_cal);
                eq_cut_ext_default(&g_ps_slots[i].eq_cut_ext);
            }
        }
    }
    eq_cut_default(&g_dsp.eq_cut);
    fx_tone_default(&g_dsp.fx_tone);
    mtap_cfg_default(&g_dsp.mtap);
    dyneq_cfg_default(&g_dsp.dyneq);
    if (cold_code_ready()) {
        (void)dyneq_init(); /* every block at the defaults (v1.3.73) */
        dqs_init();
        eqs_init();
    }
    g_dsp.rev_ext = REV_EXT_DEFAULT;
    fx_set_rev_ext(g_dsp.rev_ext);
    g_dsp.preset_flags = 0u;
    g_aud_preset_flags = 0u;
    fx_set_preset_flags(0u);
    g_dsp.looper_pos = 0u;
    g_dsp.fs_mode_mask = 0x1Fu;
    for (int i = 0; i < 5; i++) g_dsp.fs_mode_order[i] = (uint8_t)i;
    g_dsp.stomp_hold_arg = 0u;
    g_dsp.fs_trigger_mode = FS_TRIG_RELEASE;
    g_dsp.fs_active_action = FS_ACTIVE_BYPASS;
    g_dsp.ext_cycle_bank = FS_CYCLE_CUSTOM;
    g_dsp.ext_ctrl_mode = EXT_JACK_EXP_PEDAL;
    memset(g_dsp.fx_out_vol, 0, sizeof(g_dsp.fx_out_vol));
    memset(g_dsp.fx_ext_p, 0, sizeof(g_dsp.fx_ext_p));
    memset(&g_dsp.env_trig, 0, sizeof(g_dsp.env_trig));
    if (cold_code_ready()) env_trig_reset();
    for (int i = 0; i < FX_NUM_BLOCKS; i++) {
        g_blk_vol_slew[i] = 1.0f;
        g_blk_vol_lead[i] = 1.0f;
    }
    g_looper_mix     = 1.0f;
    g_looper_run_pos = 0u;
    if (cold_code_ready()) {
        fx_set_eq_cut(g_dsp.eq_cut.lo_cc, g_dsp.eq_cut.hi_cc);
        fx_set_tone_cfg(&g_dsp.fx_tone);
        nam_cal_default(&g_dsp.nam_cal);
        dsp_apply_nam_cal(&g_dsp.nam_cal);
        eq_cut_ext_default(&g_dsp.eq_cut_ext);
        dsp_apply_eq_cut_ext(&g_dsp.eq_cut_ext);
    }
    if (cold_code_ready()) tempo_init_all();
    else { memset(&g_dsp.tempo, 0, sizeof(g_dsp.tempo)); g_dsp.tempo.magic = TEMPO_CFG_MAGIC; g_dsp.bpm_x10 = (uint16_t)TEMPO_X10_DEFAULT; }
    if (cold_code_ready()) pt_init(); /* no per-type memory (v1.3.55) */
    fx_eq_ext_default(&g_dsp.eq_ext);
    knob_map_default(&g_dsp.knobs);
    g_dsp.ext_ctrl_magic = KNOB_EXT_CTRL_MAGIC;
    g_dsp.ext_ctrl_packed = KNOB_PACK_BUILTIN;
    g_dsp.pedal_fs_magic = PEDAL_FS_MAGIC;
    pedal_fs_default(&g_dsp.pedal_fs);
    g_dsp.ext_fs_magic = 0u;
    memset(&g_dsp.ext_fs, 0, sizeof(g_dsp.ext_fs));
    g_dsp.scene_count = 1u;
    g_dsp.active_scene = 0u;
#ifdef __arm__
    if (!g_live_scenes && sdram_ok()) g_live_scenes = (scene_bank_t *)sdram_alloc(sizeof(scene_bank_t));
#else
    g_live_scenes = &g_live_scenes_host;
#endif
    if (g_live_scenes) {
        memset(g_live_scenes, 0, sizeof(*g_live_scenes));
        g_live_scenes->count = 1u;
        g_live_scenes->active = 0u;
    }
    if (CAP_POOL) {
        for (int i = 0; i < DSP_CAP_POOL_SIZE; i++) CAP_POOL[i].valid = 0;
    }
    if (IR_POOL) {
        for (uint32_t i = 0u; i < CAB_IR_POOL_SIZE; i++) IR_POOL[i].valid = 0;
    }
    fx_init();
    amp_sim_init();
    cab_ir_init();
    freeze_init();
    tuner_init();
#ifdef __arm__
    if (!g_ks && sdram_ok()) g_ks = (ks_voice_t *)sdram_alloc(KS_VOICES * sizeof(ks_voice_t));
#endif
    if (cold_code_ready()) spectrum_init();
    for (int u = 0; u < 2; u++) {
        if (!g_nam_dly[u] && sdram_ok()) {
            g_nam_dly[u] = (float *)sdram_alloc(NAM_ALIGN_BUF_LEN * sizeof(float));
        }
        g_nam_dly_wr[u] = 0u;
        g_nam_dly_slew[u] = 0.0f;
    }
    nam_align_reset_all();
#ifndef TONEX_PEDAL_IK129
    hdr_adc_reset(&g_hdr_adc);
#endif
    g_xo_lp1_l = g_xo_lp2_l = g_xo_lp1_r = g_xo_lp2_r = 0.0f;

    g_dsp.gain   = 0.5f;
    g_dsp.bass   = 0.5f;
    g_dsp.mid    = 0.5f;
    g_dsp.treble = 0.5f;
    g_dsp.volume = 0.5f;
    g_dsp.vol_follow_knob = 1u; /* Default: keep live volume knob level across preset changes! */
    g_dsp.hp_boost_cc     = 0u; /* Default: 0.0 dB AK4619VN DAC (adjustable 0..+12 dB via CC 24) */
    g_dsp.input_trim_cc   = 64u; /* Default: 0.0 dB Global Input Trim (-15..+15 dB via CC 25) */
    g_dsp.in_trim_lin     = db_to_lin_fast(HDR_ADC_REF_DB);
    g_in_trim_lead        = g_dsp.in_trim_lin;
    g_in_trim_slew        = g_dsp.in_trim_lin;
    g_dsp.stomp_mode      = 0u; /* Default: A/B Dual (Stock ToneX One behavior; hold ALT to toggle Stomp Bypass) */
    g_dsp.ab_slot_a       = 0u; /* Slot 1 */
    g_dsp.ab_slot_b       = 1u; /* Slot 2 */
    g_dsp.ext_count       = 4u; /* Default Extended Cycle: 4 steps (A/B/C/D) */
    for (int i = 0; i < 16; i++) g_dsp.ext_slots[i] = (uint8_t)i;
    g_dsp.ext_led_mode       = 1u; /* 1-of-4 + Bank Color (4/bank) */
    g_dsp.ext_bank_colors[0] = 0u; /* Bank 1: Green */
    g_dsp.ext_bank_colors[1] = 2u; /* Bank 2: Red */
    g_dsp.ext_bank_colors[2] = 1u; /* Bank 3: Blue */
    g_dsp.ext_bank_colors[3] = 3u; /* Bank 4: Yellow */
    g_dsp.ext_step           = 0u;
    g_dsp.alt_layer          = 0u; /* Main knob layer */
    g_dsp.out_usb_g          = OUT_AMP;
    g_dsp.out_hp_g           = OUT_AMP;
    g_dsp.hp_mix_usb         = 1u;
    g_dsp.out_lim_en         = 0u;
    g_dsp.out_lim_ceil_cc    = 117u; /* -1.0 dBFS */
    g_dsp.out_bal_mono       = 0u;
    g_dsp.out_lr_split       = 0u;
    g_dsp.out_level_l_cc     = PARAM_OUT_LR_UNITY_CC;
    g_dsp.out_level_r_cc     = PARAM_OUT_LR_UNITY_CC;
    g_out_lim_ceil           = 0.89125f;
    g_out_lim_g              = 1.0f;
    g_out_lim_hold           = 0u;
    g_meter_lim_min_g        = 1.0f;
    g_out_phase_g            = 1.0f;
    g_out_bal_g              = 0.0f;
    g_out_lr_gl              = 1.0f;
    g_out_lr_gr              = 1.0f;
    g_dsp.trails_en          = 1u; /* Default ON: true Delay & Reverb spillover + gapless switching! */
    g_dsp.tuner_hold_en      = 1u; /* Default ON: hold Stomp 3.0s runs stomp_hold_action */
    g_dsp.tuner_mute         = 1u; /* Default ON: silent tuning (CC 32 = 0 to hear guitar while tuning) */
    g_dsp.stomp_hold_action  = 0u; /* Default: 0 = Tuner, 1 = Bypass (CC 34) */
    g_dsp.pedal_lock         = 0u; /* Pedal Lock off (CC 44) */
    g_dsp.pb_focus           = FX_DRIVE; /* Default Mode 4 Pedalboard focus: Drive */
    g_dsp.stomp_lock_mask    = 0u; /* No blocks stomp-locked by default */
    g_eng_valid[0] = g_eng_valid[1] = 0u;
    g_eng_cap[0] = g_eng_cap[1] = DSP_CAP_NONE;
    g_sw_state      = SW_IDLE;
    g_sw_warm.eng   = NAM_PLAN_NO_ENG;
    g_sw_set_roles  = 0u;
    nam_dcb_seed(&g_nam_dcb[0], 0.0f);
    nam_dcb_seed(&g_nam_dcb[1], 0.0f);
    g_sw_late[0] = g_sw_late[1] = 0u;
    late_cancel();
    g_sw_fade_pos   = 0u;
    g_sw_t          = 1.0f;
    g_out_gain_slew = 1.0f;
    g_bypass_t      = 0.0f;
    blk_changes_snap(g_dsp.fx);
    for (int k = 0; k < 6; k++) g_out_w[k] = 1.0f;
    for (int k = 0; k < FX_TIME_INSTANCES; k++) {
        fx_run_set(&g_last_dly_cfg[k], &(fx_block_t){ 0, 1, { 46, 46, 36, 72 } });
        fx_run_set(&g_last_rev_cfg[k], &(fx_block_t){ 0, 0, { 62, 54, 34, 96 } });
    }
    g_dly_pref_inst = 0u;
    g_rev_pref_inst = 0u;

    /* Factory captures and slot loads live in SDRAM. With no external memory the
     * pedal still passes audio; it just has no NAM until a later boot. */
    if (cold_code_ready() && g_ps_slots && CAP_POOL &&
        dsp_load_namb_to_slot(0, (const void *)DEFAULT_NAMB_ADDR, DEFAULT_NAMB_SIZE, "Factory A2-Lite")) {
        /* Slot 1 (Lead Boost, Red): Gate + TS808 Overdrive -> NAM A2-Lite -> EQ -> Stereo Delay + Reverb! */
        dsp_load_raw_weights_unit(1, 0, CAP_POOL[0].weights, DSP_A2LITE_WEIGHTS, "Lead Boost");
        g_ps_slots[1].base.gain = 0.72f; g_ps_slots[1].base.bass = 0.55f; g_ps_slots[1].base.mid = 0.65f; g_ps_slots[1].base.treble = 0.62f;
        g_ps_slots[1].base.volume = 0.50f; g_ps_slots[1].base.color_idx = 2; /* Red */
        g_ps_slots[1].base.fx[FX_GATE].enabled   = 1u;
        g_ps_slots[1].base.fx[FX_DRIVE].enabled  = 1u;
        g_ps_slots[1].base.fx[FX_DELAY].enabled  = 1u;
        g_ps_slots[1].base.fx[FX_REVERB].enabled = 1u;

        /* Slot 2 (Ambient Clean, Blue): Comp -> NAM A2-Lite -> EQ -> Stereo Chorus -> Stereo Delay + Reverb! */
        dsp_load_raw_weights_unit(2, 0, CAP_POOL[0].weights, DSP_A2LITE_WEIGHTS, "Ambient Stereo");
        g_ps_slots[2].base.gain = 0.42f; g_ps_slots[2].base.bass = 0.62f; g_ps_slots[2].base.mid = 0.42f; g_ps_slots[2].base.treble = 0.68f;
        g_ps_slots[2].base.volume = 0.55f; g_ps_slots[2].base.color_idx = 1; /* Blue */
        g_ps_slots[2].base.fx[FX_COMP].enabled   = 1u;
        g_ps_slots[2].base.fx[FX_MOD].enabled    = 1u;
        g_ps_slots[2].base.fx[FX_DELAY].enabled  = 1u;
        g_ps_slots[2].base.fx[FX_REVERB].enabled = 1u;

        /* Slot 3 (Crunch Rhythm, Yellow): Gate + Klon Boost -> NAM A2-Lite -> EQ (so 4-step A/B/C/D works out of box!) */
        dsp_load_raw_weights_unit(3, 0, CAP_POOL[0].weights, DSP_A2LITE_WEIGHTS, "Crunch Rhythm");
        g_ps_slots[3].base.gain = 0.60f; g_ps_slots[3].base.bass = 0.58f; g_ps_slots[3].base.mid = 0.60f; g_ps_slots[3].base.treble = 0.60f;
        g_ps_slots[3].base.volume = 0.52f; g_ps_slots[3].base.color_idx = 3; /* Yellow */
        g_ps_slots[3].base.fx[FX_GATE].enabled   = 1u;
        g_ps_slots[3].base.fx[FX_DRIVE].enabled  = 1u;
        g_ps_slots[3].base.fx[FX_DRIVE].model    = 1u; /* Klon Centaur */

        dsp_select_slot(0);
    }
}

/* The gains NAM block `nam_idx` asks for */
static inline nam_gain_t nam_gain_of(int nam_idx, const fx_block_t *b) {
    nam_gain_t g;
    g.in  = input_gain_curve((float)b->p[0] * (1.0f / 127.0f)) * g_nam_in_cal[nam_idx & 1];
    g.mix = (float)b->p[2] * (1.0f / 127.0f);
    g.out = ((float)b->p[1] * (2.0f / 127.0f)) * g_nam_out_cal[nam_idx & 1];
    return g;
}

/* The 2-stage glided gains NAM block `nam_idx` asks for while playing */
static inline nam_gain_t nam_gain_of_k(int nam_idx, const fx_run_t *b) {
    nam_gain_t g;
    g.in  = input_gain_curve(b->k[0] * (1.0f / 127.0f)) * g_nam_in_cal[nam_idx & 1];
    g.mix = b->k[2] * (1.0f / 127.0f);
    g.out = (b->k[1] * (2.0f / 127.0f)) * g_nam_out_cal[nam_idx & 1];
    return g;
}

__attribute__((section(".itcm"), optimize("O2", "fast-math")))
static void run_nam_block(int unit, const nam_gain_t *to, float dly_k, float l[DSP_MAX_BLOCK_SIZE], float r[DSP_MAX_BLOCK_SIZE]) {
    const float per_smp = DSP_BLK_INV;
    nam_gain_t *G = &g_nam_gain[unit & 1];
    if (G->in < 0.0f) *G = *to;
    nam_gain_t g = *G; /* this block's gains, sample by sample; G: where they end */
    G->in  = dsp_gain_step(g.in, to->in);
    G->out = dsp_gain_step(g.out, to->out);
    G->mix = dsp_gain_step(g.mix, to->mix);
    const nam_gain_t d = { (G->in - g.in) * per_smp, (G->out - g.out) * per_smp, (G->mix - g.mix) * per_smp };

    for (int i = 0; i < DSP_BLOCK_SIZE; i++) {
        g.in += d.in;
        g_nam_in[i] = 0.5f * (l[i] + r[i]) * g.in;
    }
    const float *in_ptrs[1] = { g_nam_in };
    float *out_ptrs[1] = { g_nam_out };
    const uint32_t c0 = board_cycles();
    nam_a2lite_process(&g_inst[unit], in_ptrs, out_ptrs, DSP_BLOCK_SIZE);
    g_nam_cyc = board_cycles() - c0;
    nam_dcb_run(&g_nam_dcb[unit & 1], g_nam_out, DSP_BLOCK_SIZE);

    float *dbuf = g_nam_dly[unit & 1];
    float target_d = 0.0f;
    if (dly_k > 0.0f) {
        if (dly_k <= 80.0f) {
            /* 0.00 .. 5.00 ms fine phase align (exact 3.0 samples = 0.0625 ms per step) */
            target_d = dly_k * 3.0f;
        } else {
            /* 5.74 .. 40.00 ms Haas / ADT doubling (up to 1920 samples @ 48 kHz) */
            target_d = 240.0f + ((dly_k - 80.0f) * (1680.0f / 47.0f));
        }
    }

    if (dbuf && (dly_k > 0.0f || g_nam_dly_slew[unit & 1] > 0.05f)) {
        uint32_t wr = g_nam_dly_wr[unit & 1];
        float cur_d = g_nam_dly_slew[unit & 1];
        for (int i = 0; i < DSP_BLOCK_SIZE; i++) {
            float raw = g_nam_out[i];
            dbuf[wr & NAM_ALIGN_BUF_MASK] = raw;
            cur_d += 0.02f * (target_d - cur_d);
            uint32_t di = (uint32_t)cur_d;
            float frac  = cur_d - (float)di;
            float s0    = dbuf[(wr - di) & NAM_ALIGN_BUF_MASK];
            float s1    = dbuf[(wr - di - 1u) & NAM_ALIGN_BUF_MASK];
            g.out += d.out;
            g.mix += d.mix;
            float w     = (s0 + frac * (s1 - s0)) * g.out * g.mix;
            l[i] = l[i] * (1.0f - g.mix) + w;
            r[i] = r[i] * (1.0f - g.mix) + w;
            wr++;
        }
        g_nam_dly_wr[unit & 1]   = wr;
        g_nam_dly_slew[unit & 1] = cur_d;
    } else {
        if (dbuf) {
            /* Keep ring buffer softly primed so turning Align Delay up from 0 has no gap */
            uint32_t wr = g_nam_dly_wr[unit & 1];
            for (int i = 0; i < DSP_BLOCK_SIZE; i++) {
                dbuf[wr & NAM_ALIGN_BUF_MASK] = g_nam_out[i];
                wr++;
            }
            g_nam_dly_wr[unit & 1] = wr;
            g_nam_dly_slew[unit & 1] = 0.0f;
        }
        for (int i = 0; i < DSP_BLOCK_SIZE; i++) {
            g.out += d.out;
            g.mix += d.mix;
            float w = g_nam_out[i] * g.out * g.mix;
            l[i] = l[i] * (1.0f - g.mix) + w;
            r[i] = r[i] * (1.0f - g.mix) + w;
        }
    }
}

static inline float smoothstep_01(float t) {
    if (t <= 0.0f) return 0.0f;
    if (t >= 1.0f) return 1.0f;
    return t * t * (3.0f - 2.0f * t);
}

/* Fixed output gain when the preset volume is applied before Delay/Reverb. master_vol_curve()
 * peaks at ~1.9, so the gain applied before them stays <= 1 and their buffers never see more
 * level than they did with the volume at the output. */
#define VOL_POST_GAIN 2.0f

/* Blocks that sound without an input: a held pad, a howl, loops and textures, tape hiss. */
static int block_sounds_on(uint8_t blk, uint8_t model) {
    uint8_t cat = fx_effective_cat(blk, model), sub = fx_sub_model(model);
    return cat == FXCAT_FREEZE || cat == FXCAT_FEEDBACK || (cat == FXCAT_EXT && sub != FXEXT_DYNEQ && sub != FXEXT_DOUBLER) ||
           (cat == FXCAT_DRIVE2 && sub == FXDRV2_TAPE);
}

/* Where the bypass fade sits. With trails on, before the first Delay / Reverb, as the preset switch
 * fade does: their tails ring on over the dry guitar. At the output when trails are off, or when a
 * block after them would be heard on its own through the bypass. */
static int bypass_before_time_fx(const fx_block_t *fx, const uint8_t *ord, const uint8_t *lanes, const split_cfg_t *sp) {
    if (!g_dsp.trails_en) return 0;
    uint8_t seq[FX_NUM_BLOCKS];
    int n = chain_run_order(seq, ord, lanes, sp->enabled), seen_time = 0;
    for (int i = 0; i < n; i++) {
        uint8_t blk = seq[i];
        if (cat_is_time_fx(fx_effective_cat(blk, fx[blk].model))) seen_time = 1;
        else if (seen_time && fx[blk].enabled && block_sounds_on(blk, fx[blk].model)) return 0;
    }
    return 1;
}

/* The new preset's fade-in, NULL without one. A capture puts out a small offset at rest, and other blocks
 * sound without an input too: the fade goes in right after them, or an effect with a memory (cleared for
 * the switch) takes in a step, to play it one delay time later. */
static const float *g_sw_in_env __attribute__((section(".dtcm")));

static inline void apply_env(float bl[DSP_MAX_BLOCK_SIZE], float br[DSP_MAX_BLOCK_SIZE], const float env[DSP_MAX_BLOCK_SIZE]) {
    for (int i = 0; i < DSP_BLOCK_SIZE; i++) {
        bl[i] *= env[i];
        br[i] *= env[i];
    }
}

__attribute__((section(".itcm"), noinline, optimize("O2", "fast-math")))
static void run_block_body(uint8_t blk, uint8_t cat, uint8_t inst, float bl[DSP_MAX_BLOCK_SIZE],
                           float br[DSP_MAX_BLOCK_SIZE], const fx_run_t *fb, uint8_t nam1_ok, uint8_t nam2_ok);

/* A block's extended settings in the chain that plays */
static inline const uint8_t *blk_ext_p(uint8_t blk) { return sw_old_plays() ? g_aud_ext_p[blk] : g_dsp.fx_ext_p[blk]; }

/* A block's own output volume (#93), 1.0 when it has none. */
static inline float blk_out_vol(uint8_t blk) {
    uint8_t vcc = (sw_old_plays() ? g_aud_out_vol[blk] : g_dsp.fx_out_vol[blk]) & 0x7Fu;
    return (vcc != 0u && vcc != 64u) ? fx_curve_out_vol(vcc) : 1.0f;
}

/* Applies a settled block's output volume using a 2-stage 0.008f slew (no slope-corner clicks).
 * The blocks that fade on their own (blk_change_step) take it up and let it go here, over the same
 * 5 ms and curve as a crossfade: g_blk_on moves with it. */
static void blk_vol_apply(uint8_t blk, float on, float bl[DSP_MAX_BLOCK_SIZE], float br[DSP_MAX_BLOCK_SIZE]) {
    const float tgt = blk_out_vol(blk);
    const float eps = 1e-6f + 3e-5f * tgt;
    float v = g_blk_vol_slew[blk], v1 = g_blk_vol_lead[blk], t = g_blk_on[blk];
    if (t == 0.0f && on == 0.0f) {
        g_blk_vol_slew[blk] = g_blk_vol_lead[blk] = tgt;
        g_blk_on[blk] = 0.0f;
        return;
    }
    if (fast_abs(tgt - v) < eps && fast_abs(tgt - v1) < eps) {
        v = v1 = tgt;
        if (v == 1.0f && t == on) {
            g_blk_vol_slew[blk] = g_blk_vol_lead[blk] = 1.0f;
            return;
        }
    }
    for (int i = 0; i < DSP_BLOCK_SIZE; i++) {
        v1 += 0.008f * (tgt - v1);
        v  += 0.008f * (v1 - v);
        t = fx_onoff_step(t, on);
        const float g = 1.0f + sw_fade_shape(t) * (v - 1.0f);
        bl[i] *= g;
        br[i] *= g;
    }
    if (fast_abs(tgt - v) < eps && fast_abs(tgt - v1) < eps) {
        v = v1 = tgt;
    }
    g_blk_vol_lead[blk] = v1;
    g_blk_vol_slew[blk] = v;
    g_blk_on[blk] = t;
}

/* A block on its way on or off: runs it as if on and mixes dry -> wet, g_blk_on moving towards tgt
 * through the S-curve of sw_fade.h (a straight ramp's corners are still heard). Its output volume comes
 * and goes with the wet side. in_t: where the input ramp of an unheard run is, 1 = past it. */
static __attribute__((noinline)) void run_block_xfade(uint8_t blk, float bl[DSP_MAX_BLOCK_SIZE], float br[DSP_MAX_BLOCK_SIZE],
                                                      uint8_t nam1_ok, uint8_t nam2_ok, float tgt, float in_t) {
    float dl[DSP_MAX_BLOCK_SIZE], dr[DSP_MAX_BLOCK_SIZE];
    memcpy(dl, bl, (size_t)DSP_BLOCK_SIZE * sizeof(float));
    memcpy(dr, br, (size_t)DSP_BLOCK_SIZE * sizeof(float));
    if (in_t < 0.0f) in_t = 0.0f;
    for (int i = 0; i < DSP_BLOCK_SIZE && in_t < 1.0f; i++) {
        in_t = fx_onoff_step(in_t, 1.0f);
        bl[i] *= sw_fade_shape(in_t);
        br[i] *= sw_fade_shape(in_t);
    }
    fx_run_t on = g_blk_run[blk];
    on.enabled = 1u;
    run_block_body(blk, fx_effective_cat(blk, on.model), g_time_inst[blk], bl, br, &on, nam1_ok, nam2_ok);
    const float vol = blk_out_vol(blk);
    const float eps = 1e-6f + 3e-5f * vol;
    float g = g_blk_on[blk];
    float v = (g == 0.0f) ? vol : g_blk_vol_slew[blk];
    float v1 = (g == 0.0f) ? vol : g_blk_vol_lead[blk];
    for (int i = 0; i < DSP_BLOCK_SIZE; i++) {
        g = fx_onoff_step(g, tgt);
        v1 += 0.008f * (vol - v1);
        v  += 0.008f * (v1 - v);
        float m = sw_fade_shape(g);
        bl[i] = dl[i] + m * (bl[i] * v - dl[i]);
        br[i] = dr[i] + m * (br[i] * v - dr[i]);
    }
    if (fast_abs(vol - v) < eps && fast_abs(vol - v1) < eps) {
        v = v1 = vol;
    }
    if (g == 0.0f && g_blk_on[blk] > 0.0f && nam_model(blk, on.model)) nam_block_rest(blk);
    g_blk_vol_lead[blk] = v1;
    g_blk_vol_slew[blk] = v;
    g_blk_on[blk] = g;
}

/* What block `blk` plays with from here: the knobs glide while it is heard, else they are in place */
static inline void blk_follow(uint8_t blk, const fx_block_t *fb) {
    fx_run_t *run = &g_blk_run[blk];
    if (fx_run_there(run, fb)) return;
    if (g_blk_on[blk] > 0.0f && run->model == fb->model) fx_run_follow(run, fb);
    else                                                 fx_run_set(run, fb);
}

/* Runs the block through its crossfade when it is turning on or off or changing type. Returns 0 when it
 * is settled: the caller then runs it (or skips it) as usual. */
#ifdef __arm__
static __attribute__((noinline, optimize("Os"))) int blk_change_step(uint8_t blk, uint8_t cat, float bl[DSP_MAX_BLOCK_SIZE], float br[DSP_MAX_BLOCK_SIZE],
#else
static __attribute__((noinline)) int blk_change_step(uint8_t blk, uint8_t cat, float bl[DSP_MAX_BLOCK_SIZE], float br[DSP_MAX_BLOCK_SIZE],
#endif
                           const fx_block_t *fb, uint8_t nam1_ok, uint8_t nam2_ok) {
    /* These fade on their own: Delay / Reverb with Trails on (input ramp and wet mix), the Feedbacker
     * and Pitch Glide (both also keep running after they are switched off). */
    int own_fade = (cat_is_time_fx(cat) && g_dsp.trails_en) || cat == FXCAT_FEEDBACK ||
                   (cat == FXCAT_PITCH && fx_sub_model(fb->model) == 7u);
    if (own_fade) { /* g_blk_on follows in blk_vol_apply */
        blk_follow(blk, fb);
        g_blk_prime[blk] = 0u;
        return 0;
    }
    uint8_t sub = fx_sub_model(fb->model);
    if (cab_waits(blk)) { /* out on what its engine holds, then its input passes until the new sound is in */
        if (g_blk_on[blk] == 0.0f) g_blk_prime[blk] = blk_prime_blocks(blk, cat, sub);
        else                       run_block_xfade(blk, bl, br, nam1_ok, nam2_ok, 0.0f, 1.0f);
        return 1;
    }
    float tgt = fb->enabled ? 1.0f : 0.0f;
    if (g_blk_run[blk].model != fb->model) {
        uint8_t was = fx_effective_cat(blk, g_blk_run[blk].model);
        if (g_blk_on[blk] > 0.0f && was == cat) {
            tgt = 0.0f; /* out on the old type and its settings first */
        } else {        /* silent (or another effect, whose state is gone): take the new one */
            g_blk_on[blk]    = 0.0f;
            fx_run_set(&g_blk_run[blk], fb);
            g_blk_prime[blk] = blk_prime_blocks(blk, cat, sub);
        }
    } else {
        blk_follow(blk, fb);
    }
    /* A capture still warming up comes in once it is warm: dry until then */
    if (tgt > 0.0f && g_blk_on[blk] == 0.0f && nam_model(blk, fb->model) &&
        !nam_engine_playable(blk == FX_NAM2 ? g_nam2_eng : g_nam1_eng)) {
        return 1;
    }
    float in_t = 1.0f;
    if (tgt > 0.0f && g_blk_prime[blk] > 0u) {
        const uint16_t want_p = blk_prime_blocks(blk, cat, sub);
        if (g_blk_prime[blk] > want_p) g_blk_prime[blk] = want_p;
        in_t = (float)(want_p - g_blk_prime[blk]) * (DSP_BLOCK_SIZE * FX_ONOFF_STEP);
        if (in_t == 0.0f) {
            if (cat == FXCAT_MOD) {
                if (sub < FXMOD_MODERN_STEREO) {
                    fx_mod_line_clear();
                } else if (cold_code_ready()) {
                    int sidx = fx_slot_index(blk);
                    if (sidx >= 0) fx_v16_reset_stereo_slot(sidx, sub);
                }
            } else if (cat == FXCAT_EXT && sub == FXEXT_DOUBLER && cold_code_ready()) {
                int sidx = fx_slot_index(blk);
                if (sidx >= 0) fx_v16_reset_doubler_slot(sidx);
            }
        }
        g_blk_prime[blk]--;
        tgt = 0.0f; /* runs unheard, to fill its memory */
    } else if (g_blk_on[blk] == tgt) {
        if (tgt == 0.0f) g_blk_prime[blk] = blk_prime_blocks(blk, cat, sub);
        return 0;
    } else if (tgt > 0.0f && g_blk_on[blk] == 0.0f && cat == FXCAT_MOD && sub == FXMOD_STEREO_EXPANDER && cold_code_ready()) {
        int sidx = fx_slot_index(blk);
        if (sidx >= 0) fx_v16_reset_stereo_slot(sidx, FXMOD_STEREO_EXPANDER);
    } else if (tgt > 0.0f && g_blk_on[blk] == 0.0f && cat == FXCAT_FILTER && sub == FXFLT_RINGMOD && cold_code_ready()) {
        int sidx = fx_slot_index(blk);
        if (sidx >= 0) ringmod_reset_slot(sidx);
    }
    run_block_xfade(blk, bl, br, nam1_ok, nam2_ok, tgt, in_t);
    return 1;
}

static float g_tail_gl __attribute__((section(".dtcm"))) = 1.0f;
static float g_tail_gr __attribute__((section(".dtcm"))) = 1.0f;

COLD_TEXT __attribute__((optimize("Os")))
static void run_time_fx_going(int t, float l[DSP_MAX_BLOCK_SIZE], float r[DSP_MAX_BLOCK_SIZE],
                              const fx_run_t *b, int on, float gl, float gr) {
    spill_play(&g_tails, t, l, r, b, on, on && g_bypass_t < 1.0f, gl, gr);
}

/* A Delay / Reverb block: `t` is its tail (spillover.h), `b` the settings it plays with */
static void run_time_fx(uint8_t blk, int t, float l[DSP_MAX_BLOCK_SIZE], float r[DSP_MAX_BLOCK_SIZE], const fx_run_t *b, int on) {
    const float bv = (blk < FX_NUM_BLOCKS) ? ((g_blk_on[blk] > 0.0f) ? g_blk_vol_slew[blk] : blk_out_vol(blk)) : 1.0f;
    const float gl = g_tail_gl * bv;
    const float gr = g_tail_gr * bv;
    if (g_dsp.trails_en && cold_code_ready() && !spill_settled(&g_tails, t, on)) {
        run_time_fx_going(t, l, r, b, on, gl, gr);
    } else if (on) {
        spill_set_gain(&g_tails, t, gl, gr);
        g_tails.ran |= (uint8_t)(1u << t);
        spill_run(t, l, r, b, g_bypass_t < 1.0f);
    }
}

/* A block that is off and settled has nothing to do: no fade, no tail, no glide of its own. */
static inline int block_rests(uint8_t blk, const fx_block_t *fb) {
    if (fb->enabled || blk == g_spec_block
        || (g_et_out.enabled && g_et_cfg && blk == g_et_cfg->target_blk)
        || g_blk_on[blk] != 0.0f || g_blk_run[blk].model != fb->model) {
        return 0;
    }
    const uint8_t cat = fx_effective_cat(blk, fb->model);
    if (cat == FXCAT_DELAY || cat == FXCAT_REVERB || cat == FXCAT_FEEDBACK
        || (cat == FXCAT_PITCH && fx_sub_model(fb->model) == 7u)) {
        return 0;
    }
    g_blk_prime[blk] = blk_prime_blocks(blk, cat, fx_sub_model(fb->model));
    return 1;
}

/* Returns 1 when the block's output volume is in already (a block turning on or off). */
__attribute__((section(".itcm"), optimize("O2", "fast-math")))
static int run_block_dsp(uint8_t blk, float bl[DSP_MAX_BLOCK_SIZE], float br[DSP_MAX_BLOCK_SIZE],
                          const fx_block_t *fb, uint8_t nam1_ok, uint8_t nam2_ok,
                          const float pre_env[DSP_MAX_BLOCK_SIZE], int *pre_applied) {
    uint8_t cat = fx_effective_cat(blk, fb->model);

    /* Pre-trails stage RIGHT BEFORE the first Delay / Reverb: the preset-switch fade (so no click
     * ever enters Delay/Reverb and their tails ring on untouched) times the preset volume when it
     * is applied here (volume_before_time_fx). */
    if (!(*pre_applied) && cat_is_time_fx(cat)) {
        apply_env(bl, br, pre_env);
        *pre_applied = 1;
    }

    uint8_t inst = g_time_inst[blk];
    if (cat_is_time_fx(cat) || cat == FXCAT_PITCH) {
        if (inst == TIME_INST_NONE) return 0; /* a third Delay / Reverb / Pitch: no memory for it */
    }

    if (blk_change_step(blk, cat, bl, br, fb, nam1_ok, nam2_ok)) return 1;

    const fx_run_t *run = &g_blk_run[blk];
    if (!run->enabled) {
        /* The tail of a Delay / Reverb rings on behind the chain, so a Noise Gate after the block
         * can't choke it (#100). */
        if (cat == FXCAT_DELAY)  run_time_fx(blk, SPILL_DELAY(inst), bl, br, &g_last_dly_cfg[inst], 0);
        if (cat == FXCAT_REVERB) run_time_fx(blk, SPILL_REVERB(inst), bl, br, &g_last_rev_cfg[inst], 0);
        /* A Feedbacker switched off mid-howl fades out instead of cutting off with a click */
        if (cold_code_ready() && cat == FXCAT_FEEDBACK && feedback_ringing(fx_slot_index(blk))) {
            feedback_process(fx_slot_index(blk), bl, br, run, 0);
        }
        /* A Pitch Glide switched off glides back to unison, then keeps its ring fresh */
        if (cat == FXCAT_PITCH && fx_sub_model(fb->model) == 7u) {
            fx_process_pitch(fx_slot_index(blk), inst, bl, br, run);
        }
        return 0;
    }
    run_block_body(blk, cat, inst, bl, br, run, nam1_ok, nam2_ok);
    return 0;
}

/* Both NAMs of a blend on the same input, each with its own block settings */
EXT_ITCM static void run_nam_blend(uint8_t eng, float l[DSP_MAX_BLOCK_SIZE], float r[DSP_MAX_BLOCK_SIZE]) {
    const int u = g_blend.unit, pos = g_blend.pos;
    const fx_block_t *f = &g_dsp.fx[u ? FX_NAM2 : FX_NAM1];
    const nam_gain_t g = nam_gain_of(u, f);
    float ol[DSP_MAX_BLOCK_SIZE], or[DSP_MAX_BLOCK_SIZE];
    for (int i = 0; i < DSP_BLOCK_SIZE; i++) {
        const float a = nam_blend_ramp(pos + i);
        ol[i] = l[i];
        or[i] = r[i];
        l[i] *= a;
        r[i] *= a;
    }
    run_nam_block(g_blend.from, &g_blend.gain, g_blend.dly_cc, ol, or);
    run_nam_block(eng, &g, f->p[3] & 0x7Fu, l, r);
    for (int i = 0; i < DSP_BLOCK_SIZE; i++) {
        const float m = nam_blend_share(pos + i);
        l[i] = ol[i] + m * (l[i] - ol[i]);
        r[i] = or[i] + m * (r[i] - or[i]);
    }
}

/* NAM block `u` on its engine */
static __attribute__((noinline)) void run_nam(int u, const fx_run_t *fb, float l[DSP_MAX_BLOCK_SIZE], float r[DSP_MAX_BLOCK_SIZE]) {
    const uint8_t eng = u ? g_nam2_eng : g_nam1_eng;
    if (g_blend.on && g_blend.unit == u) {
        if (nam_blending()) run_nam_blend(eng, l, r);
        else                run_nam_block(eng, &g_blend.gain, g_blend.dly_cc, l, r); /* about to start */
        return;
    }
    const nam_gain_t g = nam_gain_of_k(u, fb);
    run_nam_block(eng, &g, fb->k[3], l, r);
}

__attribute__((section(".itcm"), noinline, optimize("O2", "fast-math")))
static void run_block_body(uint8_t blk, uint8_t cat, uint8_t inst, float bl[DSP_MAX_BLOCK_SIZE],
                                                     float br[DSP_MAX_BLOCK_SIZE], const fx_run_t *fb,
                                                     uint8_t nam1_ok, uint8_t nam2_ok) {

    if (blk == FX_NAM1) {
        if (fb->model >= 1u) {
            amp_sim_process(0, bl, br, fb);
        } else if (nam1_ok && nam_engine_playable(g_nam1_eng)) {
            run_nam(0, fb, bl, br);
        }
        return;
    }
    if (blk == FX_NAM2) {
        if (fb->model >= 1u) {
            amp_sim_process(1, bl, br, fb);
        } else if (nam2_ok && nam_engine_playable(g_nam2_eng)) {
            run_nam(1, fb, bl, br);
        }
        return;
    }
    if (blk == FX_CAB1) { cab_ir_process(0, bl, br, fb); return; }
    if (blk == FX_CAB2) { cab_ir_process(1, bl, br, fb); return; }

    int sidx = fx_slot_index(blk);
    switch (cat) {
    case FXCAT_GATE:   fx_process_gate(sidx, bl, br, fb); break;
    case FXCAT_COMP:   fx_process_comp(sidx, bl, br, fb); break;
    case FXCAT_PITCH:  fx_process_pitch(sidx, inst, bl, br, fb); break;
    case FXCAT_FILTER:
        if (fx_sub_model(fb->model) != FXFLT_RINGMOD) fx_process_filter(sidx, bl, br, fb);
        else if (cold_code_ready()) ringmod_process(sidx, bl, br, fb, blk_ext_p(blk));
        break;
    case FXCAT_DRIVE:  fx_process_drive(sidx, bl, br, fb); break;
    case FXCAT_DRIVE2: {
        uint8_t sub = fx_sub_model(fb->model);
        if (cold_code_ready() && sub == FXDRV2_BITCRUSH)  fx_v16_process_bitcrusher(sidx, bl, br, fb);
        else if (cold_code_ready() && sub == FXDRV2_TAPE) fx_v16_process_tape(sidx, bl, br, fb);
        else if (cold_code_ready() && sub == FXDRV2_SAG)  fx_v16_process_sag(sidx, bl, br, fb);
        else fx_process_drive2(sidx, bl, br, fb);
        break;
    }
    case FXCAT_EQ:     fx_process_eq(sidx, bl, br, fb); break;
    case FXCAT_MOD: {
        uint8_t sub = fx_sub_model(fb->model);
        if (sub >= FXMOD_MODERN_STEREO) {
            if (cold_code_ready()) {
                if (sub == FXMOD_MODERN_STEREO)
                    fx_v16_process_modern_stereo(sidx, bl, br, fb);
                else if (sub == FXMOD_CLASSIC_STEREO)
                    fx_v16_process_classic_stereo(sidx, bl, br, fb);
                else if (sub == FXMOD_STEREO_EXPANDER)
                    fx_v16_process_stereo_expander(sidx, bl, br, fb);
            }
        } else {
            fx_process_mod(sidx, bl, br, fb);
        }
        break;
    }
    case FXCAT_MOD2:
        if (cold_code_ready() && fx_sub_model(fb->model) == FXMOD2_SLICER)
            fx_v16_process_slicer(sidx, bl, br, fb);
        else
            fx_process_mod2(sidx, bl, br, fb);
        break;
    case FXCAT_DELAY:
        g_last_dly_cfg[inst] = *fb;
        fx_delay_set_ext_p(inst, blk_ext_p(blk));
        run_time_fx(blk, SPILL_DELAY(inst), bl, br, fb, 1);
        break;
    case FXCAT_REVERB:
        g_last_rev_cfg[inst] = *fb;
        fx_reverb_set_ext_p(inst, blk_ext_p(blk)[0], blk_ext_p(blk)[1]);
        run_time_fx(blk, SPILL_REVERB(inst), bl, br, fb, 1);
        break;
    case FXCAT_ACOUSTIC:
        if (ext_itcm_ready()) acoustic_process(sidx, bl, br, fb); /* its body EQ is worked out in cold code: dry without */
        break;
    case FXCAT_FREEZE: {
        uint8_t sub = fx_sub_model(fb->model);
        if (cold_code_ready() && sub == FXFRZ_AUTO_SWELL) {
            fx_v16_process_auto_swell(sidx, bl, br, fb);
        } else if (cold_code_ready() && sub == FXFRZ_GRABBER) {
            fx_v16_process_grabber(sidx, bl, br, fb, freeze_trigger_held());
        } else if (sub >= 4u) {
            fx_run_t fb_sub0 = *fb;
            fb_sub0.model = (uint8_t)(fb->model & ~7u);
            freeze_process(bl, br, &fb_sub0, g_dsp.fx_tone.frz_motion_cc);
        } else {
            freeze_process(bl, br, fb, g_dsp.fx_tone.frz_motion_cc);
        }
        break;
    }
    case FXCAT_FEEDBACK:
        if (cold_code_ready()) feedback_process(sidx, bl, br, fb, 1);
        break;
    case FXCAT_EXT: {
        uint8_t sub = fx_sub_model(fb->model);
        if (sub == FXEXT_DYNEQ) {
            if (ext_itcm_ready()) dyneq_process(sidx, bl, br, fb);
        } else if (cold_code_ready()) {
            switch (sub) {
            case FXEXT_AW_GALACTIC:  fx_v16_process_aw_galactic(sidx, bl, br, fb); break;
            case FXEXT_AW_CYBERCITY: fx_v16_process_aw_cybercity(sidx, bl, br, fb); break;
            case FXEXT_LOFI_DELAY:   fx_v16_process_lofi_delay(sidx, bl, br, fb); break;
            case FXEXT_LOFI_REVERB:  fx_v16_process_lofi_reverb(sidx, bl, br, fb); break;
            case FXEXT_RESONATOR:    fx_v16_process_resonator(sidx, bl, br, fb); break;
            case FXEXT_FB_LOOPER:    fx_v16_process_fb_looper(sidx, bl, br, fb); break;
            case FXEXT_DOUBLER:      fx_v16_process_doubler(sidx, bl, br, g_dry_sc, fb); break;
            default: break;
            }
        }
        break;
    }
    default: break;
    }
}

static uint32_t tail_clock(void) { return board_cycles(); }

/* The tails behind the chain (spillover.h), running from L1-I-cached SDRAM cold code */
COLD_TEXT __attribute__((optimize("Os")))
static void finish_tails(void) {
    spillover_finish_tails(&g_tails, g_dsp.trails_en, g_buf_l, g_buf_r, g_last_dly_cfg, g_last_rev_cfg, tail_clock);
}

/* After a block that took `cyc`, begun with `buffered` frames left for the DAC: sends old tails out when
 * the preset in use leaves no time for them. */
COLD_TEXT static void tails_fit(uint32_t buffered) {
    if (!spill_behind(&g_tails) || g_sw_state == SW_COMMIT) return;
    uint32_t busy = 0u;
    for (uint32_t k = 0u; k < TAIL_LOAD_BLOCKS; k++) busy += g_cyc_last[k];
    busy /= TAIL_LOAD_BLOCKS;
    /* Blocks that start late: more is going on than the blocks themselves show */
    if (buffered + DSP_BLOCK_SIZE / 2 < TAIL_ON_TIME) busy += TAIL_FITS / 16u;
    const uint8_t out = spill_too_much(busy, TAIL_FITS, g_tails.cost);
    /* To spare is what the DAC holds beyond the block it plays while the next one is worked out */
    const uint32_t spare = buffered > (uint32_t)DSP_BLOCK_SIZE ? buffered - (uint32_t)DSP_BLOCK_SIZE : 0u;
    if (out) spill_send_out(&g_tails, out, spill_out_blocks(busy, TAIL_FITS, spare * CYC_PER_FRAME));
}

/* One block of the chain; the block OpenRig's EQ graph shows (spectrum.h) is captured around it,
 * and active blocks record their post-block output peak for live per-block chain meters (v1.3.59). */
__attribute__((section(".itcm"), noinline, optimize("O2", "fast-math")))
static void run_single_block(uint8_t blk, float bl[DSP_MAX_BLOCK_SIZE], float br[DSP_MAX_BLOCK_SIZE],
                             const fx_block_t *fb, uint8_t nam1_ok, uint8_t nam2_ok,
                             const float pre_env[DSP_MAX_BLOCK_SIZE], int *pre_applied) {
    fx_block_t fb_ov;
    const fx_block_t *fb_use = fb;
    int et_xfade = 0;
    if (g_et_out.enabled && g_et_cfg && blk == g_et_cfg->target_blk && blk < FX_NUM_BLOCKS) {
        if (g_et_cfg->target_kind == ENV_TGT_BLOCK_ENABLE) {
            uint8_t cat = fx_effective_cat(blk, fb->model);
            if (cat == FXCAT_DELAY || cat == FXCAT_REVERB) {
                fb_ov = *fb;
                fb_ov.enabled = (g_et_out.gate_env[DSP_BLOCK_SIZE - 1] >= 0.5f) ? 1u : 0u;
                fb_use = &fb_ov;
            } else if (!g_et_out.active) {
                return;
            } else {
                memcpy(g_et_dry_l, bl, sizeof(g_et_dry_l));
                memcpy(g_et_dry_r, br, sizeof(g_et_dry_r));
                fb_ov = *fb;
                fb_ov.enabled = 1u;
                fb_use = &fb_ov;
                et_xfade = 1;
            }
        } else if (g_et_cfg->target_kind == ENV_TGT_BLOCK_PARAM && fb->enabled) {
            fb_ov = *fb;
            fb_ov.p[g_et_cfg->target_param & 3u] = g_et_out.mod_cc;
            fb_use = &fb_ov;
        }
    }
    int vol_in;
    if (blk != g_spec_block || !ext_itcm_ready()) {
        vol_in = run_block_dsp(blk, bl, br, fb_use, nam1_ok, nam2_ok, pre_env, pre_applied);
    } else {
        spectrum_capture(0, bl, br, DSP_BLOCK_SIZE);
        vol_in = run_block_dsp(blk, bl, br, fb_use, nam1_ok, nam2_ok, pre_env, pre_applied);
        spectrum_capture(1, bl, br, DSP_BLOCK_SIZE);
    }
    /* v1.6 (#93): the block's own output volume, ahead of an envelope trigger's dry / wet mix so that
     * its way out ends at exactly the dry signal. */
    if (!vol_in && blk < FX_NUM_BLOCKS) blk_vol_apply(blk, fb_use->enabled ? 1.0f : 0.0f, bl, br);
    if (g_sw_in_env && fb_use->enabled && (blk == FX_NAM1 || blk == FX_NAM2 || block_sounds_on(blk, fb_use->model))) {
        apply_env(bl, br, g_sw_in_env);
    }
    if (et_xfade) {
        for (int i = 0; i < DSP_BLOCK_SIZE; i++) {
            float g = g_et_out.gate_env[i];
            bl[i] = g_et_dry_l[i] * (1.0f - g) + bl[i] * g;
            br[i] = g_et_dry_r[i] * (1.0f - g) + br[i] * g;
        }
    }
    if (fb_use->enabled && blk < FX_NUM_BLOCKS) {
        float pk = g_meter_blk_hold[blk];
        for (int i = 0; i < DSP_BLOCK_SIZE; i++) {
            float al = __builtin_fabsf(bl[i]);
            float ar = __builtin_fabsf(br[i]);
            if (al > pk) pk = al;
            if (ar > pk) pk = ar;
        }
        g_meter_blk_hold[blk] = pk;
    }
}

/* Output modes (v1.3.51, out_route.h): cached targets so steady-state blocks avoid SDRAM calls. */
static uint32_t g_ow_key = 0xFFFFFFFFu;
static float    g_ow_cache[6];
static inline void out_targets(float t[6]) {
    uint32_t key = ((uint32_t)g_dsp.route_mode << 16) | ((uint32_t)g_dsp.out_hp_g << 8) | (uint32_t)g_dsp.out_usb_g;
    if (key != g_ow_key) {
        uint8_t b = g_dsp.route_mode;
        uint8_t hp = out_route_effective(b, OUT_HP, g_dsp.out_hp_g);
        uint8_t usb = out_route_effective(b, OUT_USB, g_dsp.out_usb_g);
        out_mode_wet(usb, &g_ow_cache[0], &g_ow_cache[1]);
        out_mode_wet(hp, &g_ow_cache[2], &g_ow_cache[3]);
        g_ow_cache[4] = (hp == OUT_OFF) ? 0.0f : 1.0f;
        g_ow_cache[5] = (usb == OUT_OFF) ? 0.0f : 1.0f;
        g_ow_key = key;
    }
    for (int k = 0; k < 6; k++) t[k] = g_ow_cache[k];
}

/* How much of Path A and B goes to the left and the right */
typedef struct { float al, ar, bl, br; } merge_gain_t;
static merge_gain_t g_merge    __attribute__((section(".dtcm")));      /* what they are now */
static uint8_t      g_merge_on __attribute__((section(".dtcm"))) = 0u; /* 0: the paths were not split */

static inline DSP_ALWAYS_INLINE merge_gain_t merge_gain_of(const split_cfg_t *sp, uint8_t blend_cc) {
    float ga = (float)sp->level_a * (1.0f / 96.0f), gb = (float)sp->level_b * (1.0f / 96.0f);
    if (sp->flags & 1u) gb = -gb; /* 180 deg phase invert on Path B */
    if (blend_cc > 64u)      ga *= (float)(127u - blend_cc) * (1.0f / 63.0f);
    else if (blend_cc < 64u) gb *= (float)blend_cc * (1.0f / 64.0f);
    const float pa = (float)sp->pan_a * (1.0f / 127.0f), pb = (float)sp->pan_b * (1.0f / 127.0f); /* 0=L, 0.5=C, 1=R */
    return (merge_gain_t){ ga * ((pa <= 0.5f) ? 1.0f : 2.0f * (1.0f - pa)), ga * ((pa >= 0.5f) ? 1.0f : 2.0f * pa),
                           gb * ((pb <= 0.5f) ? 1.0f : 2.0f * (1.0f - pb)), gb * ((pb >= 0.5f) ? 1.0f : 2.0f * pb) };
}

static inline DSP_ALWAYS_INLINE void split_env_blend(float b_cc, float *ea, float *eb) {
    *ea = (b_cc > 64.0f) ? (127.0f - b_cc) * (1.0f / 63.0f) : 1.0f;
    *eb = (b_cc < 64.0f) ? b_cc * (1.0f / 64.0f) : 1.0f;
}

/* Advances the per-block split merge gains ahead of LANE_PRE/A/B so spillover tails capture
 * the exact lane level/pan/phase that merge_paths() applies (#195). Runs once per block in .text
 * (not .itcm) so it uses zero ITCM space. */
static __attribute__((noinline, optimize("Os")))
void merge_prepare(const split_cfg_t *sp, int by_env, merge_gain_t *g0, merge_gain_t *g1,
                   float tail_g[3][2]) {
    const merge_gain_t to = merge_gain_of(sp, by_env ? 64u : sp->blend_cc);
    merge_gain_t *G = &g_merge;
    if (!g_merge_on) *G = to;
    g_merge_on = 1u;
    merge_gain_t g = *G;
    G->al = dsp_gain_step(g.al, to.al);
    G->ar = dsp_gain_step(g.ar, to.ar);
    G->bl = dsp_gain_step(g.bl, to.bl);
    G->br = dsp_gain_step(g.br, to.br);
    *g0 = g;
    *g1 = *G;
    float ea = 1.0f, eb = 1.0f;
    if (by_env) split_env_blend(g_et_out.mod_env[DSP_BLOCK_SIZE - 1], &ea, &eb);
    const float tal = g.al * ea, tar = g.ar * ea;
    const float tbl = g.bl * eb, tbr = g.br * eb;
    if (sp->split_type == 0u && !(sp->flags & 1u)) {
        tail_g[0][0] = tal + tbl;
        tail_g[0][1] = tar + tbr;
    } else {
        tail_g[0][0] = (fast_abs(tal) >= fast_abs(tbl)) ? tal : tbl;
        tail_g[0][1] = (fast_abs(tar) >= fast_abs(tbr)) ? tar : tbr;
    }
    tail_g[1][0] = tal; tail_g[1][1] = tar;
    tail_g[2][0] = tbl; tail_g[2][1] = tbr;
}

/* MERGE: g_pathb goes into g_buf. A level, a pan or the blend that is turned gets there in small steps. */
__attribute__((section(".itcm"), noinline, optimize("Os")))
static void merge_paths(merge_gain_t g, merge_gain_t g1, int by_env) {
    const float per_smp = DSP_BLK_INV;
    const merge_gain_t d = { (g1.al - g.al) * per_smp, (g1.ar - g.ar) * per_smp,
                             (g1.bl - g.bl) * per_smp, (g1.br - g.br) * per_smp };
    for (int i = 0; i < DSP_BLOCK_SIZE; i++) {
        float ea = 1.0f, eb = 1.0f;
        if (by_env) split_env_blend(g_et_out.mod_env[i], &ea, &eb);
        g.al += d.al; g.ar += d.ar; g.bl += d.bl; g.br += d.br;
        g_buf_l[i] = g_buf_l[i] * g.al * ea + g_pathb_l[i] * g.bl * eb;
        g_buf_r[i] = g_buf_r[i] * g.ar * ea + g_pathb_r[i] * g.br * eb;
    }
}

__attribute__((section(".itcm"), noinline, optimize("O2", "fast-math")))
static void process_48_frames(const float in_mono[DSP_MAX_BLOCK_SIZE], const float dry_mono[DSP_MAX_BLOCK_SIZE],
                              const float *guitar_di, float *dac_l, float *dac_r, const float *hold_env) {
#ifndef TONEX_PEDAL_IK129
    (void)guitar_di;
#endif
    uint32_t t0 = board_cycles();
    const uint32_t buffered = codec_tx_buffered();

    /* During SW_PREWARM / SW_FADEOUT, keep running the OLD preset smoothly until exact 0.0! */
    const int seamless = g_sw_seamless;
    int use_old = sw_old_plays();
    /* While the new preset is put in place its chain is half-set: only the tails run (output at 0.0) */
    int committing = (g_sw_state == SW_COMMIT && !seamless);
    const int gliding = (g_sw_glide != 0u);
    if (gliding) sw_glide_step();
    const fx_block_t  *fx_arr   = (use_old || gliding) ? g_aud_fx : g_dsp.fx;
    const uint8_t     *ord_arr  = use_old ? g_aud_order : g_dsp.chain_order;
    const uint8_t     *lane_arr = use_old ? g_aud_lanes : g_dsp.block_lane;
    const split_cfg_t *sp       = use_old ? &g_aud_split : &g_dsp.split;
    uint8_t nam1_ok             = use_old ? g_aud_nam1_ready : g_dsp.nam1_ready;
    uint8_t nam2_ok             = use_old ? g_aud_nam2_ready : g_dsp.nam2_ready;
    float out_gain_tgt          = use_old ? g_aud_out_gain   : master_vol_curve(g_dsp.volume);
    if (!use_old && nam_blending()) {
        /* The preset volume goes over with the NAMs; ahead by the time its own slew takes */
        out_gain_tgt = g_aud_out_gain + nam_blend_share(g_blend.pos + NAM_BLEND_LEAD) * (out_gain_tgt - g_aud_out_gain);
    }
    fx_set_preset_flags(use_old ? g_aud_preset_flags : g_dsp.preset_flags);

    /* Switch fade (sw_fade.h): down on SW_FADEOUT, held at 0.0 while committing / holding, up
     * otherwise (SW_PREWARM included, so a fade-in cut short by the next switch still finishes, and
     * every state of a switch without the fade). */
    float fade_env[DSP_MAX_BLOCK_SIZE];
    const float sw_t0 = g_sw_t;
    int do_pre_fade = 0;
    g_sw_in_env = NULL;
    int old_done = 0; /* the old preset is silent, or what doesn't play on of it: the commit can start */
    if (g_sw_state != SW_IDLE) {
        uint8_t st = g_sw_state;
        sw_fade_dir_t dir = (st == SW_FADEOUT && !seamless) ? SW_FADE_DOWN
                          : (committing || st == SW_HOLDZERO) ? SW_FADE_ZERO : SW_FADE_UP;
        int at_end = sw_fade_block(&g_sw_t, dir, fade_env, DSP_BLOCK_SIZE);
        do_pre_fade = 1;
        if (dir != SW_FADE_DOWN && sw_t0 < 1.0f) g_sw_in_env = fade_env;
        if (st == SW_FADEOUT) {
            old_done = seamless ? sw_dropped_silent() : at_end;
            g_sw_fade_pos += DSP_BLOCK_SIZE;
        } else if (st == SW_FADEIN && at_end && !gliding) {
            g_sw_state = SW_IDLE;
            g_sw_seamless = 0u;
        } else if (st == SW_HOLDZERO) {
            if (!late_holding()) g_sw_state = SW_FADEIN;
        }
    }

    /* Bypass: byp_env is the dry guitar's share, 1 - byp_env the rig's. */
    const uint8_t bypassed = use_old ? g_aud_bypass : g_dsp.bypass;
    float byp_env[DSP_MAX_BLOCK_SIZE];
    const int byp = bypassed || g_bypass_t > 0.0f;
    if (byp) (void)sw_fade_block(&g_bypass_t, bypassed ? SW_FADE_UP : SW_FADE_DOWN, byp_env, DSP_BLOCK_SIZE);
    const int byp_pre = byp && bypass_before_time_fx(fx_arr, ord_arr, lane_arr, sp);

    /* Preset volume, split between the pre-trails stage and the output (product = volume always):
     *   og[i]   volume, slewed (~5 ms, in two stages: with one, a big move starts with a corner that
     *           clicks);
     *   pre[i]  part applied before Delay/Reverb (1.0 when the volume stays at the output);
     *   pre_env = pre * switch fade, applied at the first Delay/Reverb (or at the end if none). */
    float og_env[DSP_MAX_BLOCK_SIZE], pre_gain[DSP_MAX_BLOCK_SIZE], pre_env[DSP_MAX_BLOCK_SIZE];
    int   vol_const = 0;
    float pre_c = 1.0f, post_c = 1.0f;
    {
        int has_tail = g_dsp.trails_en && (fx_delay_has_tail(0) || fx_delay_has_tail(1) ||
                                           fx_reverb_has_tail(0) || fx_reverb_has_tail(1));
        float split_tgt = volume_before_time_fx(fx_arr, ord_arr, lane_arr, sp->enabled, has_tail) ? 1.0f : 0.0f;
        float og = g_out_gain_slew, og1 = g_out_gain_lead, sp_s = g_vol_split_slew;
        if (!do_pre_fade && fast_abs(out_gain_tgt - og) < 1e-5f && fast_abs(out_gain_tgt - og1) < 1e-5f &&
            fast_abs(split_tgt - sp_s) < 1e-5f) {
            og = og1 = out_gain_tgt;
            sp_s = split_tgt;
            pre_c = 1.0f + sp_s * (og * (1.0f / VOL_POST_GAIN) - 1.0f);
            post_c = (pre_c > 1e-6f) ? (og / pre_c) : VOL_POST_GAIN;
            vol_const = 1;
            for (int i = 0; i < DSP_BLOCK_SIZE; i++) pre_env[i] = pre_c;
            g_out_gain_slew  = og;
            g_vol_split_slew = sp_s;
            fx_set_time_fx_level(pre_c);
        } else {
            for (int i = 0; i < DSP_BLOCK_SIZE; i++) {
                og1 += 0.008f * (out_gain_tgt - og1);
                og += 0.008f * (og1 - og);
                sp_s += 0.002f * (split_tgt - sp_s); /* ~10 ms: only moves when the chain changes */
                float pre = 1.0f + sp_s * (og * (1.0f / VOL_POST_GAIN) - 1.0f);
                og_env[i]   = og;
                pre_gain[i] = pre;
                pre_env[i]  = do_pre_fade ? pre * fade_env[i] : pre;
                /* Trails off: the switch fade covers the whole wet signal, Delay / Reverb included */
                if (do_pre_fade && !g_dsp.trails_en) og_env[i] *= fade_env[i];
            }
            g_out_gain_slew  = og;
            g_vol_split_slew = sp_s;
            fx_set_time_fx_level(pre_gain[DSP_BLOCK_SIZE - 1]);
        }
        g_out_gain_lead = og1;
        if (byp_pre) {
            for (int i = 0; i < DSP_BLOCK_SIZE; i++) pre_env[i] *= 1.0f - byp_env[i];
        }
    }

    float pk_in = g_dsp.in_peak * ((DSP_BLOCK_SIZE <= 12) ? 0.9794f : (DSP_BLOCK_SIZE == 24) ? 0.9592f : 0.92f);
    float blk_in_max = 0.0f;
    for (int i = 0; i < DSP_BLOCK_SIZE; i++) {
        float x = in_mono[i];
        float ax = fast_abs(x);
        if (ax > pk_in) pk_in = ax;
        float adry = fast_abs(dry_mono[i]);
        if (adry > blk_in_max) blk_in_max = adry;
        /* The switch fade at the input too: no effect ever sees the signal stop or start
         * mid-waveform, so none keeps a step in its memory to play one delay later. */
        float xin = do_pre_fade ? x * fade_env[i] : x;
        g_buf_l[i] = xin;
        g_buf_r[i] = xin;
    }
    g_dsp.in_peak = pk_in;
    if (blk_in_max > g_meter_in_hold) g_meter_in_hold = blk_in_max;

    /* If Chromatic Tuner is active, run lightweight YIN on trimmed guitar DI (~5% CPU),
     * and mute guitar output only when tuner_mute (CC 32) is enabled! */
    const tuner_state_t *ts = tuner_state();
    tuner_process_48(dry_mono); /* returns at once unless the tuner is on or a Feedbacker tracks */
    if (ts->active) {
        if (g_dsp.tuner_mute) {
            for (int i = 0; i < DSP_BLOCK_SIZE; i++) {
                if (dac_l) dac_l[i] = 0.0f;
                if (dac_r) dac_r[i] = 0.0f;
                if ((uint32_t)(g_ring_wr - g_ring_rd) < TX_RING_FRAMES) {
                    uint32_t idx = g_ring_wr & TX_RING_MASK;
                    g_ring_l[idx] = 0;
                    g_ring_r[idx] = 0;
#ifdef TONEX_PEDAL_IK129
                    g_ring_di[idx] = 0;
#endif
                    g_ring_wr++;
                }
            }
            g_dsp.out_peak *= (DSP_BLOCK_SIZE <= 12) ? 0.9602f : (DSP_BLOCK_SIZE == 24) ? 0.922f : 0.85f;
            uint32_t cyc = board_cycles() - t0;
            g_dsp.last_block_cycles = cyc;
            g_dsp.cpu_pct_x10 = cyc / (((uint32_t)DSP_BLOCK_SIZE * 125u) / 10u);
            return;
        }
    }

    /* v1.6 Usability #3: Pre-Chain looper runs after input trim / tuner-mute, before chain.
     * Snapshot g_looper_run_pos once per block so only one branch (pre OR post) calls
     * looper_process_block per audio block and the loop cursor always advances exactly
     * DSP_BLOCK_SIZE frames. On live toggle, fade active branch down to 0 first before
     * switching g_looper_run_pos and fading the new branch up to 1. */
    const uint8_t run_pos = g_looper_run_pos;
    float pre_loop_sc[DSP_MAX_BLOCK_SIZE];
    if (run_pos) {
        run_looper_with_crossfade(run_pos);
        for (int i = 0; i < DSP_BLOCK_SIZE; i++) {
            pre_loop_sc[i] = 0.5f * (g_buf_l[i] + g_buf_r[i]);
        }
    }

    float ow_t[6];
    out_targets(ow_t);
    int pre_faded = 0;

    /* Not during the commit: the tails keep their lines as they are until the new chain gets its own
     * (switch_keep), or they would be read at the new preset's delay time for a moment, a click. */
    if (!committing) assign_time_fx_instances(fx_arr, &g_dsp.mtap);
    spill_begin(&g_tails, g_dsp.trails_en ? sw_t0 : 1.0f, g_dsp.trails_en ? g_sw_t : 1.0f);
    fx_set_gate_sidechain(dry_mono);
    g_dry_sc = run_pos ? pre_loop_sc : dry_mono;
    const env_trig_cfg_t *et_cfg = use_old ? &g_aud_env_trig : &g_dsp.env_trig;
    g_et_cfg = et_cfg;
    if ((et_cfg->flags & ENV_FLAG_ENABLED) && cold_code_ready()) {
        const float *et_key = (et_cfg->flags & ENV_FLAG_SRC_POST) ? in_mono : dry_mono;
        env_trig_process_block(et_cfg, et_key, &g_et_out);
    } else {
        g_et_out.enabled = 0u;
    }
    if (!committing) {
        fx_begin_block();
        if (!sp->enabled) {
            g_merge_on = 0u;
            g_tail_gl = 1.0f;
            g_tail_gr = 1.0f;
            /* Serial Mode: execute active modular blocks in chain_order[0..13], fast-skipping settled-off slots */
            for (int step = 0; step < FX_NUM_BLOCKS; step++) {
                uint8_t blk = ord_arr[step];
                if (blk >= FX_NUM_BLOCKS) continue;
                const fx_block_t *fb = &fx_arr[blk];
                if (block_rests(blk, fb)) continue;
                run_single_block(blk, g_buf_l, g_buf_r, fb, nam1_ok, nam2_ok,
                                 pre_env, &pre_faded);
            }
        } else {
            /* 2-Path Parallel Split Mode:
             *   1. LANE_PRE (can be empty -> Split starts right at Guitar IN!)
             *   2. SPLIT (Y-Split or Crossover) -> Path A (g_buf) // Path B (g_pathb)
             *   3. LANE_A on Path A, LANE_B on Path B
             *   4. MERGE (Level A/B, Pan A/B, Phase 180 B, A/B Blend)
             *   5. LANE_POST (can be empty -> Merge rejoins right at OUT!) */
            const int by_env = g_et_out.enabled && g_et_cfg && g_et_cfg->target_kind == ENV_TGT_SPLIT_BLEND;
            merge_gain_t mg0, mg1;
            float tail_g[3][2];
            merge_prepare(sp, by_env, &mg0, &mg1, tail_g);
            g_tail_gl = tail_g[0][0];
            g_tail_gr = tail_g[0][1];

            for (int step = 0; step < FX_NUM_BLOCKS; step++) {
                uint8_t blk = ord_arr[step];
                if (blk < FX_NUM_BLOCKS && lane_arr[blk] == LANE_PRE && !block_rests(blk, &fx_arr[blk])) {
                    run_single_block(blk, g_buf_l, g_buf_r, &fx_arr[blk], nam1_ok, nam2_ok,
                                     pre_env, &pre_faded);
                }
            }

            /* Split node: Y-Split or complementary Crossover (Lows -> Path A, Highs -> Path B) */
            if (sp->split_type == 0u) {
                for (int i = 0; i < DSP_BLOCK_SIZE; i++) {
                    g_pathb_l[i] = g_buf_l[i];
                    g_pathb_r[i] = g_buf_r[i];
                }
            } else {
                /* 80 Hz .. 4000 Hz smooth complementary crossover (x = lp + hp -> flat sum!) */
                float p_xo = (float)sp->xover_cc * (1.0f / 127.0f);
                float fc   = 80.0f * db_to_lin_fast(p_xo * 33.9794f); /* 80 * 50^p_xo = 80..4000 Hz */
                float a    = 1.0f - (1.0f / (1.0f + 6.2831853f * fc * (1.0f / 48000.0f)));
                float lp1_l = g_xo_lp1_l, lp2_l = g_xo_lp2_l;
                float lp1_r = g_xo_lp1_r, lp2_r = g_xo_lp2_r;
                for (int i = 0; i < DSP_BLOCK_SIZE; i++) {
                    float xl = g_buf_l[i], xr = g_buf_r[i];
                    lp1_l += a * (xl - lp1_l);
                    lp2_l += a * (lp1_l - lp2_l);
                    lp1_r += a * (xr - lp1_r);
                    lp2_r += a * (lp1_r - lp2_r);
                    g_buf_l[i]   = lp2_l;        /* Lows -> Path A */
                    g_buf_r[i]   = lp2_r;
                    g_pathb_l[i] = xl - lp2_l;   /* Highs -> Path B */
                    g_pathb_r[i] = xr - lp2_r;
                }
                g_xo_lp1_l = lp1_l; g_xo_lp2_l = lp2_l;
                g_xo_lp1_r = lp1_r; g_xo_lp2_r = lp2_r;
            }

            /* Each path gets the pre-trails stage exactly once: at its own first Delay/Reverb, or at
             * the end of the path when only the other path has one. */
            int pf_split = pre_faded;

            /* Run Path A (top lane) */
            g_tail_gl = tail_g[1][0];
            g_tail_gr = tail_g[1][1];
            for (int step = 0; step < FX_NUM_BLOCKS; step++) {
                uint8_t blk = ord_arr[step];
                if (blk < FX_NUM_BLOCKS && lane_arr[blk] == LANE_A && !block_rests(blk, &fx_arr[blk])) {
                    run_single_block(blk, g_buf_l, g_buf_r, &fx_arr[blk], nam1_ok, nam2_ok,
                                     pre_env, &pre_faded);
                }
            }

            /* Run Path B (bottom lane) */
            g_tail_gl = tail_g[2][0];
            g_tail_gr = tail_g[2][1];
            int pf_b = pf_split;
            for (int step = 0; step < FX_NUM_BLOCKS; step++) {
                uint8_t blk = ord_arr[step];
                if (blk < FX_NUM_BLOCKS && lane_arr[blk] == LANE_B && !block_rests(blk, &fx_arr[blk])) {
                    run_single_block(blk, g_pathb_l, g_pathb_r, &fx_arr[blk], nam1_ok, nam2_ok,
                                     pre_env, &pf_b);
                }
            }
            if (pre_faded && !pf_b) apply_env(g_pathb_l, g_pathb_r, pre_env);
            if (pf_b && !pre_faded) apply_env(g_buf_l, g_buf_r, pre_env);
            pre_faded = pre_faded || pf_b;

            merge_paths(mg0, mg1, by_env);

            /* Run Post-Merge shared chain */
            g_tail_gl = 1.0f;
            g_tail_gr = 1.0f;
            for (int step = 0; step < FX_NUM_BLOCKS; step++) {
                uint8_t blk = ord_arr[step];
                if (blk < FX_NUM_BLOCKS && lane_arr[blk] == LANE_POST && !block_rests(blk, &fx_arr[blk])) {
                    run_single_block(blk, g_buf_l, g_buf_r, &fx_arr[blk], nam1_ok, nam2_ok,
                                     pre_env, &pre_faded);
                }
            }
        }
        if (!pre_faded && !(vol_const && pre_c == 1.0f && !byp_pre)) apply_env(g_buf_l, g_buf_r, pre_env);
        else if (g_tails.fading) apply_env(g_buf_l, g_buf_r, fade_env); /* what comes after a Delay too */
    } else {
        /* Committing: only the tails run. */
        for (int i = 0; i < DSP_BLOCK_SIZE; i++) {
            g_buf_l[i] = 0.0f;
            g_buf_r[i] = 0.0f;
        }
    }
    if (cold_code_ready()) finish_tails();
    g_dry_sc = NULL;

    float pk_out = g_dsp.out_peak * ((DSP_BLOCK_SIZE <= 12) ? 0.9794f : (DSP_BLOCK_SIZE == 24) ? 0.9592f : 0.92f);
    float blk_out_max = 0.0f;
    int   bad_float = 0;
    const uint8_t lim_en   = g_dsp.out_lim_en;
    const float   lim_ceil = g_out_lim_ceil;
    float         lim_g    = g_out_lim_g;
    uint16_t      lim_hold = g_out_lim_hold;
    float         lim_min  = 1.0f;
    const float   ph_tgt   = (((use_old ? g_aud_preset_flags : g_dsp.preset_flags) & PRESET_V2_FLAG_PHASE_INV) != 0u)
                             ? -1.0f : 1.0f;
    float         ph_g     = g_out_phase_g;

    if (vol_const && !byp) {
        if (post_c != 1.0f) {
            for (int i = 0; i < DSP_BLOCK_SIZE; i++) {
                g_buf_l[i] *= post_c;
                g_buf_r[i] *= post_c;
            }
        }
    } else {
        for (int i = 0; i < DSP_BLOCK_SIZE; i++) {
            /* Rest of the volume, applied at the output (pre only reaches 0 at volume 0, where the
             * split is complete and the output gain is exactly VOL_POST_GAIN). */
            float post = vol_const ? post_c : ((pre_gain[i] > 1e-6f) ? og_env[i] / pre_gain[i] : VOL_POST_GAIN);
            float wl = g_buf_l[i] * post;
            float wr = g_buf_r[i] * post;
            if (byp) {
                /* byp_pre: the fade is in pre_env already, and what is left is the tails */
                float wet = byp_pre ? 1.0f : 1.0f - byp_env[i];
                float d   = dry_mono[i] * byp_env[i];
                wl = wl * wet + d;
                wr = wr * wet + d;
            }
            g_buf_l[i] = wl;
            g_buf_r[i] = wr;
        }
    }
    if (!run_pos) {
        run_looper_with_crossfade(run_pos);
    }
    looper_stutter_process_block(g_buf_l, g_buf_r, DSP_BLOCK_SIZE);

    float w0 = g_out_w[0], w1 = g_out_w[1], w2 = g_out_w[2];
    float w3 = g_out_w[3], w4 = g_out_w[4], w5 = g_out_w[5];
    int w_settled = (fast_abs(ow_t[0] - w0) < 1e-4f && fast_abs(ow_t[1] - w1) < 1e-4f &&
                     fast_abs(ow_t[2] - w2) < 1e-4f && fast_abs(ow_t[3] - w3) < 1e-4f &&
                     fast_abs(ow_t[4] - w4) < 1e-4f && fast_abs(ow_t[5] - w5) < 1e-4f);
    if (w_settled) {
        w0 = ow_t[0]; w1 = ow_t[1]; w2 = ow_t[2];
        w3 = ow_t[3]; w4 = ow_t[4]; w5 = ow_t[5];
    }
    int w_unity_amp = (w_settled && w0 == 1.0f && w1 == 1.0f && w2 == 1.0f &&
                       w3 == 1.0f && w4 == 1.0f && w5 == 1.0f && !hold_env);
    uint32_t ring_wr = g_ring_wr;
    uint32_t ring_room = TX_RING_FRAMES - (uint32_t)(ring_wr - g_ring_rd);
    if (ring_room > TX_RING_FRAMES) ring_room = 0u;
    const float usb_scale_const = TX_FULL_SCALE * g_out_hold_gain;

    for (int i = 0; i < DSP_BLOCK_SIZE; i++) {
        float yl = g_buf_l[i];
        float yr = g_buf_r[i];
        if (!is_finite_f32(yl) || !is_finite_f32(yr)) {
            yl = 0.0f;
            yr = 0.0f;
            bad_float = 1;
        }
        if (ph_g != ph_tgt) {
            const float ph_step = 2.0f / 240.0f; /* 5.0 ms smooth zero-crossing polarity flip */
            if (ph_g < ph_tgt) {
                ph_g += ph_step;
                if (ph_g > ph_tgt) ph_g = ph_tgt;
            } else {
                ph_g -= ph_step;
                if (ph_g < ph_tgt) ph_g = ph_tgt;
            }
            yl *= ph_g;
            yr *= ph_g;
        } else if (ph_g < 0.0f) {
            yl = -yl;
            yr = -yr;
        }
        float al = fast_abs(yl);
        float ar = fast_abs(yr);
        float am = (al > ar) ? al : ar;
        if (lim_en) {
#if OUT_LIM_IN_EXT_ITCM
            float lg = ext_itcm_ready()
                ? out_lim_step(am, lim_ceil, &lim_g, &lim_hold)
                : ((am > lim_ceil && am > 0.0f) ? (lim_ceil / am) : 1.0f);
#else
            float lg = out_lim_step(am, lim_ceil, &lim_g, &lim_hold);
#endif
            yl *= lg;
            yr *= lg;
            am *= lg;
            if (lg < lim_min) lim_min = lg;
        }
        if (am > pk_out) pk_out = am;
        if (am > blk_out_max) blk_out_max = am;

        int32_t s_l, s_r;
        if (w_unity_amp) {
            float cl = limit_clean(yl);
            float cr = limit_clean(yr);
            if (dac_l) dac_l[i] = cl;
            if (dac_r) dac_r[i] = cr;
            s_l = (int32_t)(cl * usb_scale_const);
            s_r = (int32_t)(cr * usb_scale_const);
        } else {
            float d = dry_mono[i];
            if (!w_settled) {
                w0 += 0.015f * (ow_t[0] - w0); w1 += 0.015f * (ow_t[1] - w1);
                w2 += 0.015f * (ow_t[2] - w2); w3 += 0.015f * (ow_t[3] - w3);
                w4 += 0.015f * (ow_t[4] - w4); w5 += 0.015f * (ow_t[5] - w5);
            }
            if (dac_l) dac_l[i] = limit_clean((d + w2 * (yl - d)) * w4);
            if (dac_r) dac_r[i] = limit_clean((d + w3 * (yr - d)) * w4);

            float hg = hold_env ? hold_env[i] : g_out_hold_gain;
            float sc = TX_FULL_SCALE * w5 * hg;
            s_l = (int32_t)(limit_clean(d + w0 * (yl - d)) * sc);
            s_r = (int32_t)(limit_clean(d + w1 * (yr - d)) * sc);
        }

        if (ring_room > 0u) {
            uint32_t idx = ring_wr & TX_RING_MASK;
            g_ring_l[idx] = s_l;
            g_ring_r[idx] = s_r;
#ifdef TONEX_PEDAL_IK129
            /* Capture the physical guitar, not the trimmed/re-amp/test input feeding the rig.
             * OutMode::Off mutes USB ch 1-2 only (no w5); tuner mute and flash hold (hg) still mute ch 3. */
            float di = guitar_di ? guitar_di[i] : 0.0f;
            di = (di > 1.0f) ? 1.0f : (di < -1.0f) ? -1.0f : di;
            float hg = hold_env ? hold_env[i] : g_out_hold_gain;
            g_ring_di[idx] = (int32_t)(di * (TX_FULL_SCALE * hg));
#endif
            ring_wr++;
            ring_room--;
        }
    }
    g_ring_wr = ring_wr;
    g_out_w[0] = w0; g_out_w[1] = w1; g_out_w[2] = w2;
    g_out_w[3] = w3; g_out_w[4] = w4; g_out_w[5] = w5;
    if (bad_float) {
        /* Self-heal immediately if any NaN/Inf ever appeared in a filter/FX/amp state! */
        amp_sim_reset_all();
        cab_ir_reset_all();
        fx_reset_state();
        g_time_fx_sig_ok = 0u;
        g_xo_lp1_l = g_xo_lp2_l = g_xo_lp1_r = g_xo_lp2_r = 0.0f;
        out_lim_reset(&lim_g, &lim_hold);
    }
    g_out_lim_g     = lim_g;
    g_out_lim_hold  = lim_hold;
    g_out_phase_g   = ph_g;
    if (lim_min < g_meter_lim_min_g) g_meter_lim_min_g = lim_min;
    g_dsp.out_peak = pk_out;
    if (blk_out_max > g_meter_out_hold) g_meter_out_hold = blk_out_max;

    /* At the end of SW_FADEOUT the new preset is put in place, by dsp_background_step() */
    if (old_done) {
        if (!seamless) gate_handover_take(); /* else a gate in both presets plays on */
        g_sw_state = SW_COMMIT;
        g_cs_step  = 0u;
    }

    if (nam_blending()) {
        if (g_blend.pos < NAM_BLEND_SAMPLES) g_blend.pos += DSP_BLOCK_SIZE;
        else if (!g_blend.keep) g_blend.on = 0u;
    }

    uint32_t cyc = board_cycles() - t0;
    g_dsp.last_block_cycles = cyc;
    g_blk_cyc_peak -= g_blk_cyc_peak >> 10; /* ~0.3 s */
    if (cyc > g_blk_cyc_peak) g_blk_cyc_peak = cyc;
    g_cyc_last[g_cyc_at++ & 3u] = cyc;
    if (cold_code_ready()) tails_fit(buffered);
    /* 1 ms @ 600 MHz = 600,000 cycles (48 smp -> /600, 24 smp -> /300, 12 smp -> /150).
     * Average over the 4-block NUPC cycle in Low Latency so the periodic FFT block does not spike CPU warnings. */
    uint32_t cpu_cyc = (DSP_BLOCK_SIZE <= 12)
        ? ((g_cyc_last[0] + g_cyc_last[1] + g_cyc_last[2] + g_cyc_last[3]) >> 2)
        : cyc;
    g_dsp.cpu_pct_x10 = cpu_cyc / (((uint32_t)DSP_BLOCK_SIZE * 125u) / 10u);
}

/* USB playback ring events since the last clear (usb_uac2_stats_t out_dry / out_drop). */
static uint32_t g_usb_out_dry, g_usb_out_slips, g_usb_out_recentres;

COLD_TEXT void dsp_usb_out_events(uint32_t *dry, uint32_t *drop) {
    *dry = g_usb_out_dry;
    *drop = (g_usb_out_slips & 0xFFFFu) | (g_usb_out_recentres << 16);
}

COLD_TEXT void dsp_usb_out_events_clear(void) {
    g_usb_out_dry = g_usb_out_slips = g_usb_out_recentres = 0u;
}

COLD_TEXT __attribute__((noinline, flatten, optimize("Os")))
static void out_lr_trim_step(float *l, float *r, int n) {
    out_lr_trim_apply(l, r, n, (uint8_t)(g_dsp.out_lr_split && !g_dsp.out_bal_mono),
                      g_dsp.out_level_l_cc, g_dsp.out_level_r_cc, &g_out_lr_gl, &g_out_lr_gr);
}

__attribute__((section(".itcm"), optimize("O2", "fast-math")))
void dsp_process_hw_block(const float hw_l[DSP_MAX_BLOCK_SIZE], const float hw_r[DSP_MAX_BLOCK_SIZE],
                          float out_l[DSP_MAX_BLOCK_SIZE], float out_r[DSP_MAX_BLOCK_SIZE]) {
    g_hw_clock_seen = 1;
    float in_blk[DSP_MAX_BLOCK_SIZE];
    float usb_l_blk[DSP_MAX_BLOCK_SIZE];
    float usb_r_blk[DSP_MAX_BLOCK_SIZE];
    float hold_env[DSP_MAX_BLOCK_SIZE];
    int hold_unity = out_hold_block(&g_out_hold_gain, g_out_hold_req, hold_env, DSP_BLOCK_SIZE);

    /* USB Audio OUT jitter buffer: UAC2 primes half a DSP block above its async feedback target;
     * UAC1 (1 ms Full-Speed packets, no feedback) keeps the 144-frame (3 ms) cushion. */
    uint32_t out_prime = (usb_dev_stats()->link == USB_LINK_UAC2)
        ? (USB_UAC2_OUT_TARGET_FRAMES + ((uint32_t)DSP_BLOCK_SIZE / 2u))
        : 144u;
    uint32_t avail = g_usb_rx_wr - g_usb_rx_rd;
    if (!g_usb_primed) {
        if (avail >= out_prime) g_usb_primed = 1u;
        else avail = 0u;
    }
    if (avail > 384u) {
        g_usb_rx_rd = g_usb_rx_wr - out_prime;
        avail = out_prime;
        g_usb_out_recentres++;
    } else if (avail > 240u) {
        /* Drop 1 single sample gently to absorb clock drift without audible click */
        g_usb_rx_rd++;
        avail--;
        g_usb_out_slips++;
    }
    int usb_active = 1;
    if (!g_usb_primed && avail == 0u && g_usb_last_l == 0.0f && g_usb_last_r == 0.0f) {
        usb_active = 0;
        usb_mono_pause(&g_usb_mono);
    } else {
        if (g_usb_primed && avail < (uint32_t)DSP_BLOCK_SIZE) g_usb_out_dry++;
        for (int i = 0; i < DSP_BLOCK_SIZE; i++) {
            if (avail > 0u) {
                uint32_t idx = g_usb_rx_rd & RING_MASK;
                g_usb_last_l = g_usb_rx_l[idx];
                g_usb_last_r = g_usb_rx_r[idx];
                usb_l_blk[i] = g_usb_last_l;
                usb_r_blk[i] = g_usb_last_r;
                g_usb_rx_rd++;
                avail--;
            } else {
                g_usb_primed = 0u;
                g_usb_last_l *= 0.96f;
                g_usb_last_r *= 0.96f;
                if (fast_abs(g_usb_last_l) < 1e-7f) g_usb_last_l = 0.0f;
                if (fast_abs(g_usb_last_r) < 1e-7f) g_usb_last_r = 0.0f;
                usb_l_blk[i] = g_usb_last_l;
                usb_r_blk[i] = g_usb_last_r;
            }
        }
    }

    if (g_dsp.test_riff) {
        /* Internal Karplus-Strong guitar riff -> NAM A2-Lite -> 1/4" DAC + USB Line IN! */
        if (cold_code_ready()) ks_generate_48(in_blk);
        else memset(in_blk, 0, sizeof(in_blk));
    } else if (g_dsp.usb_reamp && usb_active) {
        /* USB Re-Amp mode (CC 22 >= 64): sum HDR-stitched 1/4" guitar + USB Speakers DI into NAM */
        const float trim_tgt = g_dsp.in_trim_lin;
        const float eps = 1e-6f + 3e-5f * trim_tgt;
        float t1 = g_in_trim_lead, t2 = g_in_trim_slew;
        const int trim_const = (fast_abs(trim_tgt - t1) < eps && fast_abs(trim_tgt - t2) < eps);
        if (trim_const) { t1 = t2 = trim_tgt; }
        float usb_mono[DSP_MAX_BLOCK_SIZE];
        usb_mono_block(&g_usb_mono, usb_l_blk, usb_r_blk, usb_mono, DSP_BLOCK_SIZE);
#ifdef TONEX_PEDAL_IK129
        (void)hw_r;
#endif
        for (int i = 0; i < DSP_BLOCK_SIZE; i++) {
            float trim = trim_tgt;
            if (!trim_const) {
                t1 += 0.008f * (trim_tgt - t1);
                t2 += 0.008f * (t1 - t2);
                trim = t2;
            }
#ifdef TONEX_PEDAL_IK129
            in_blk[i] = hw_l[i] * trim + usb_mono[i];
#else
            in_blk[i] = hdr_adc_step_aligned(&g_hdr_adc, hw_l[i], hw_r[i],
                                             HDR_ADC_GAIN, HDR_ADC_INV_GAIN, HDR_ADC_POLARITY) * trim + usb_mono[i];
#endif
        }
        if (fast_abs(trim_tgt - t1) < eps && fast_abs(trim_tgt - t2) < eps) { t1 = t2 = trim_tgt; }
        g_in_trim_lead = t1;
        g_in_trim_slew = t2;
    } else {
        /* Dual-ADC HDR stitching (v1.3.56, hdr_adc.h): ~123 dB noise floor on quiet passages via
         * normalized ADC1L, seamless crossfade to full-headroom ADC1R on loud transients! */
        const float trim_tgt = g_dsp.in_trim_lin;
        const float eps = 1e-6f + 3e-5f * trim_tgt;
        float t1 = g_in_trim_lead, t2 = g_in_trim_slew;
        const int trim_const = (fast_abs(trim_tgt - t1) < eps && fast_abs(trim_tgt - t2) < eps);
        if (trim_const) { t1 = t2 = trim_tgt; }
#ifdef TONEX_PEDAL_IK129
        (void)hw_r;
#endif
        for (int i = 0; i < DSP_BLOCK_SIZE; i++) {
            float trim = trim_tgt;
            if (!trim_const) {
                t1 += 0.008f * (trim_tgt - t1);
                t2 += 0.008f * (t1 - t2);
                trim = t2;
            }
#ifdef TONEX_PEDAL_IK129
            in_blk[i] = hw_l[i] * trim;
#else
            in_blk[i] = hdr_adc_step_aligned(&g_hdr_adc, hw_l[i], hw_r[i],
                                             HDR_ADC_GAIN, HDR_ADC_INV_GAIN, HDR_ADC_POLARITY) * trim;
#endif
        }
        if (fast_abs(trim_tgt - t1) < eps && fast_abs(trim_tgt - t2) < eps) { t1 = t2 = trim_tgt; }
        g_in_trim_lead = t1;
        g_in_trim_slew = t2;
    }

    process_48_frames(in_blk, in_blk, hw_l, out_l, out_r, hold_unity ? NULL : hold_env);

    /* In normal mode (usb_reamp == 0), mix Windows Speakers cleanly in TRUE STEREO directly
     * into the 1/4" stereo headphones post-amp using transparent top-5% limiting (0 dB loss below 0.95)! */
    if (usb_active && !g_dsp.usb_reamp && g_dsp.hp_mix_usb) {
        for (int i = 0; i < DSP_BLOCK_SIZE; i++) {
            out_l[i] = limit_clean(out_l[i] + usb_l_blk[i]);
            out_r[i] = limit_clean(out_r[i] + usb_r_blk[i]);
        }
    }
    /* Separate global L/R analog output levels (v1.4.45, #197): physical analog out only,
     * auto-bypassed while TRS Balanced Mono is active. */
    if (cold_code_ready() && ((g_dsp.out_lr_split && !g_dsp.out_bal_mono) || g_out_lr_gl != 1.0f || g_out_lr_gr != 1.0f)) {
        out_lr_trim_step(out_l, out_r, DSP_BLOCK_SIZE);
    }
    /* Balanced mono output (v1.4.43, #202): differential L=+S, R=-S on physical 1/4" TRS jack only. */
    out_bal_mono_apply(out_l, out_r, DSP_BLOCK_SIZE, g_dsp.out_bal_mono, &g_out_bal_g);
    if (!hold_unity) {
        for (int i = 0; i < DSP_BLOCK_SIZE; i++) {
            out_l[i] *= hold_env[i];
            out_r[i] *= hold_env[i];
        }
    }
    fx_beat_tick();
}

void dsp_set_output_hold(int hold) { g_out_hold_req = hold ? 1u : 0u; }

int dsp_output_hold_active(void) { return g_out_hold_req != 0u; }

int dsp_output_silent(void) { return g_out_hold_req && g_out_hold_gain == 0.0f; }

void dsp_usb_rings_clear_for_resume(void) {
    /* Called only while UAC2 is held (u2_isr does not touch g_ring / g_usb_rx). */
    g_ring_rd = g_ring_wr;
    g_usb_rx_rd = g_usb_rx_wr;
    g_usb_primed = 0u;
    g_usb_last_l = 0.0f;
    g_usb_last_r = 0.0f;
}

void dsp_on_usb_audio_rx(const int16_t *stereo_in, int num_frames) {
    static const float I16_TO_F = 1.0f / 32768.0f;
    g_dsp.usb_rx_frames += (uint32_t)num_frames;
    uint32_t pk = g_dsp.usb_rx_peak16;
    for (int i = 0; i < num_frames; i++) {
        int32_t il = stereo_in[i * 2];
        int32_t ir = stereo_in[i * 2 + 1];
        uint32_t al = (uint32_t)(il < 0 ? -il : il);
        uint32_t ar = (uint32_t)(ir < 0 ? -ir : ir);
        if (al > pk) pk = al;
        if (ar > pk) pk = ar;
        float l = (float)il * I16_TO_F;
        float r = (float)ir * I16_TO_F;
        if ((uint32_t)(g_usb_rx_wr - g_usb_rx_rd) < RING_FRAMES) {
            uint32_t idx = g_usb_rx_wr & RING_MASK;
            g_usb_rx_l[idx] = l;
            g_usb_rx_r[idx] = r;
            g_usb_rx_wr++;
        }
    }
    g_dsp.usb_rx_peak16 = pk;
    /* Fallback if hardware codec IRQ isn't running yet */
    if (!g_hw_clock_seen && (uint32_t)(g_usb_rx_wr - g_usb_rx_rd) >= (uint32_t)DSP_BLOCK_SIZE) {
        float tmp[DSP_MAX_BLOCK_SIZE];
        for (int i = 0; i < DSP_BLOCK_SIZE; i++) {
            uint32_t idx = g_usb_rx_rd & RING_MASK;
            tmp[i] = 0.5f * (g_usb_rx_l[idx] + g_usb_rx_r[idx]);
            g_usb_rx_rd++;
        }
        if (!g_dsp.test_riff) process_48_frames(tmp, tmp, NULL, NULL, NULL, NULL);
    }
}

void dsp_on_usb_audio_tx(int16_t *stereo_out, int num_frames) {
    if (dsp_output_silent()) {
        for (int i = 0; i < num_frames; i++) {
            stereo_out[i * 2] = 0;
            stereo_out[i * 2 + 1] = 0;
        }
        return;
    }
    if (!g_hw_clock_seen && g_dsp.test_riff && (uint32_t)(g_ring_wr - g_ring_rd) < (uint32_t)num_frames) {
        float test_in[DSP_MAX_BLOCK_SIZE];
        if (cold_code_ready()) ks_generate_48(test_in);
        else memset(test_in, 0, sizeof(test_in));
        process_48_frames(test_in, test_in, NULL, NULL, NULL, NULL);
    }

    uint32_t avail = g_ring_wr - g_ring_rd;
    /* Keep ring buffer bounded to ~3 ms max latency */
    if (avail > 192u) {
        g_ring_rd = g_ring_wr - 96u;
        avail = 96u;
    }

    for (int i = 0; i < num_frames; i++) {
        if (avail > 0u) {
            uint32_t idx = g_ring_rd & TX_RING_MASK;
            stereo_out[i * 2]     = (int16_t)(g_ring_l[idx] >> 8);
            stereo_out[i * 2 + 1] = (int16_t)(g_ring_r[idx] >> 8);
            g_ring_rd++;
            avail--;
        } else {
            stereo_out[i * 2]     = 0;
            stereo_out[i * 2 + 1] = 0;
        }
    }
}

/* ---- UAC2 stream hooks (usb_dev.h usb_uac2_dsp_t), v1.3.53 ----
 * Called from the USB interrupt once per 125 us microframe, so they run from ITCM (cold blob):
 * usb_dev.c offers UAC2 only when that part is loaded. Samples cross as signed 32-bit with the 24
 * valid bits at the top, the USB subslot format, so the interrupt copies them straight into the
 * packet. */
EXT_ITCM static uint32_t usb2_in_fill(void) {
    return g_ring_wr - g_ring_rd;
}

EXT_ITCM __attribute__((optimize("Os"))) static void usb2_in_take(int32_t *samples, int frames) {
    uint32_t rd = g_ring_rd;
    uint32_t avail = g_ring_wr - rd;
    for (int i = 0; i < frames; i++) {
        if (avail > 0u) {
            uint32_t idx = rd & TX_RING_MASK;
            samples[0] = (int32_t)((uint32_t)g_ring_l[idx] << 8);
            samples[1] = (int32_t)((uint32_t)g_ring_r[idx] << 8);
#ifdef TONEX_PEDAL_IK129
            samples[2] = (int32_t)((uint32_t)g_ring_di[idx] << 8);
#endif
            rd++;
            avail--;
        } else {
            for (uint32_t ch = 0u; ch < USB_UAC2_IN_CHANNELS; ch++) samples[ch] = 0;
        }
        samples += USB_UAC2_IN_CHANNELS;
    }
    g_ring_rd = rd;
}

EXT_ITCM static void usb2_in_align(uint32_t keep) {
    uint32_t wr = g_ring_wr;
    if (wr - g_ring_rd > keep) g_ring_rd = wr - keep;
}

EXT_ITCM static uint32_t usb2_out_fill(void) {
    return g_usb_rx_wr - g_usb_rx_rd;
}

EXT_ITCM static void usb2_out_put(const int32_t *lr, int frames) {
    const float S32_TO_F = 1.0f / 2147483648.0f; /* not static: a literal in ITCM, not OCRAM .rodata */
    uint32_t wr = g_usb_rx_wr;
    uint32_t pk = g_dsp.usb_rx_peak16;
    for (int i = 0; i < frames; i++) {
        int32_t il = lr[i * 2];
        int32_t ir = lr[i * 2 + 1];
        uint32_t al = (uint32_t)(il < 0 ? -(il >> 16) : (il >> 16));
        uint32_t ar = (uint32_t)(ir < 0 ? -(ir >> 16) : (ir >> 16));
        if (al > pk) pk = al;
        if (ar > pk) pk = ar;
        if ((uint32_t)(wr - g_usb_rx_rd) < RING_FRAMES) {
            uint32_t idx = wr & RING_MASK;
            g_usb_rx_l[idx] = (float)il * S32_TO_F;
            g_usb_rx_r[idx] = (float)ir * S32_TO_F;
            wr++;
        }
    }
    g_dsp.usb_rx_peak16 = pk;
    g_dsp.usb_rx_frames += (uint32_t)frames;
    g_usb_rx_wr = wr;
}

static const usb_uac2_dsp_t g_usb2_hooks = {
    usb2_in_fill, usb2_in_take, usb2_in_align, usb2_out_fill, usb2_out_put
};

const usb_uac2_dsp_t *dsp_usb2_hooks(void) {
    return &g_usb2_hooks;
}

int dsp_is_switching(void) {
    return g_sw_state != SW_IDLE || g_sw_warm.eng != NAM_PLAN_NO_ENG ||
           g_late[0].eng != NAM_PLAN_NO_ENG || g_late[1].eng != NAM_PLAN_NO_ENG ||
           nam_blending() || cab_ir_switch_busy() || g_cab_change.phase != CAB_AT_REST;
}

COLD_TEXT void dsp_on_audio_mode_change(void) {
    memset(&g_tails, 0, sizeof(g_tails));
    memset(&g_cab_change, 0, sizeof(g_cab_change));
    memset(g_cyc_last, 0, sizeof(g_cyc_last));
    g_cyc_at = 0u;
    g_blk_cyc_peak = 0u;
    g_nam_cyc = 0u;
    g_dsp.last_block_cycles = 0u;
    g_dsp.cpu_pct_x10 = 0u;
    g_time_fx_sig_ok = 0u;
    g_usb_primed = 0u;
    fx_on_audio_mode_change();
    while (fx_background_step()) {}
    (void)dsp_tempo_apply();
    freeze_reset();
    cab_ir_on_audio_mode_change();
    uint16_t saved_carry = g_sw_carry;
    uint8_t  saved_seamless = g_sw_seamless;
    g_sw_carry = 0u;
    g_sw_seamless = 0u;
    blk_changes_snap(g_dsp.fx);
    if (g_ps_slots && g_dsp.active_slot < (uint8_t)DSP_NUM_SLOTS) {
        const preset_slot_t *s = &g_ps_slots[g_dsp.active_slot].base;
        if (s->valid == SLOT_VALID_MAGIC) {
            apply_slot_irs_to_engines(s->cab1_ir_idx, s->cab2_ir_idx, g_dsp.fx);
        }
    }
    g_sw_carry = saved_carry;
    g_sw_seamless = saved_seamless;
    cab_ir_switch_begin(0, &g_dsp.cab_mic[0], g_dsp.fx[FX_CAB1].model);
    cab_ir_switch_begin(1, &g_dsp.cab_mic[1], g_dsp.fx[FX_CAB2].model);
    while (!cab_ir_switch_step()) {}
}
