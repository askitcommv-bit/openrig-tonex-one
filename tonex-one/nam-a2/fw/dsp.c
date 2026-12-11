#include "dsp.h"
#include "ext_cfg.h"
#include "acoustic.h"
#include "freeze.h"
#include "feedback.h"
#include "looper.h"
#include "sdram.h"
#include "qspi_ro.h"
#include "board.h"
#include "codec.h"
#include "tuner.h"
#include "sw_fade.h"
#include "tempo.h"
#include "ptype.h"
#include "nam_plan.h"
#include "nam_dcb.h"
#include "sw_keep.h"
#include "out_route.h"
#include "hdr_adc.h"
#include "out_hold.h"
#include "usb_dev.h"
#include "cold.h"
#include "../deps/tone3000-embedded/engines/cortex-m7/a2lite/nam_a2lite.h"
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

static void nam_align_reset_all(void) {
    for (int u = 0; u < 2; u++) {
        if (g_nam_dly[u]) memset(g_nam_dly[u], 0, NAM_ALIGN_BUF_LEN * sizeof(float));
        g_nam_dly_wr[u] = 0u;
    }
}

static hdr_adc_t        g_hdr_adc;
static volatile uint8_t g_out_hold_req = 0u;
static float            g_out_hold_gain = 1.0f;
static uint8_t          g_usb_primed = 0u;
static float            g_usb_last_l = 0.0f, g_usb_last_r = 0.0f;

#define SLOT_VALID_MAGIC 0x4E414D32u
#define CAP_VALID_MAGIC  0x43415032u
#define IR_VALID_MAGIC   0x49523130u /* "IR10": a 1024-sample IR */
#define IR_LONG_MAGIC    0x49523230u /* "IR20": first half of a long (2048-sample) CAB 1 IR */
#define IR_TAIL_MAGIC    0x49523254u /* "IR2T": second half of a long IR */

/* OCRAM2 Pools:
 *   0x20248000: 16 preset metadata slots (~3.0 KB, <= 0xC40)
 *   0x20248C40: 16 per-slot FX tone/routing (Delay/Reverb cuts + Kill Dry + Gate SC, 16 x 8 B = 128 B)
 *   0x20248CC0: 16 per-slot EQ Low Cut / High Cut (16 x 4 B = 64 B -> 0x20248CFF)
 *   0x20248D00: 16 per-slot knob assignments (16 x 16 B = 256 B -> 0x20248DFF)
 *   0x20248E00: 16 per-slot 10-band Graphic/Parametric EQ configs (16 x 32 B = 512 B -> 0x20248FFF)
 *   0x20249000: 22 shared NAM captures (22 x 7516 B = 165,352 B -> 0x202715E8)
 *   0x20271600: 20 shared 1024-sample Cab IRs (20 x 2080 B = 41,600 B -> 0x2027B880 < 0x2027D000!)
 *   0x2027B880: 16 per-slot 4-Tap per-tap settings (16 x 46 B = 736 B -> 0x2027BB60; v1.3.46). Flash
 *               saved by older firmware holds 0xFF / 0 here: no MTAP_MAGIC, so every delay plays the
 *               original taps.
 *   0x2027BB60: 16 per-slot tempo sync (16 x 16 B = 256 B -> 0x2027BC60; v1.3.52). No TEMPO_CFG_MAGIC
 *               (flash saved by older firmware) = every block Free.
 *   The persisted pool ends at 0x2027BFFF (QSPI_PERSIST_POOL_LEN). */
static preset_slot_t       * const SLOTS         = (preset_slot_t *)0x20248000u;
static fx_tone_cfg_t       * const FX_TONE_SLOTS = (fx_tone_cfg_t *)0x20248C40u;
static eq_cut_cfg_t        * const EQ_CUT_SLOTS  = (eq_cut_cfg_t *)0x20248CC0u;
static knob_map_t          * const KNOB_SLOTS    = (knob_map_t *)0x20248D00u;
static eq_ext_cfg_t        * const EQ_SLOTS      = (eq_ext_cfg_t *)0x20248E00u;
static capture_pool_slot_t * const CAP_POOL      = (capture_pool_slot_t *)0x20249000u;
static cab_ir_pool_slot_t  * const IR_POOL       = (cab_ir_pool_slot_t *)0x20271600u;
static mtap_cfg_t          * const MTAP_SLOTS    = (mtap_cfg_t *)0x2027B880u;
static tempo_cfg_t         * const TEMPO_SLOTS   = (tempo_cfg_t *)0x2027BB60u;

typedef char slots_fx_tone_overlap_check[(DSP_NUM_SLOTS * sizeof(preset_slot_t) <= 0x0C40u) ? 1 : -1];
typedef char fx_tone_size_check[(sizeof(fx_tone_cfg_t) == 8u) ? 1 : -1];
typedef char eq_cut_size_check[(sizeof(eq_cut_cfg_t) == 4u) ? 1 : -1];

static void eq_cut_default(eq_cut_cfg_t *c);
typedef char knob_map_size_check[(sizeof(knob_map_t) == 16u) ? 1 : -1];
typedef char eq_ext_size_check[(sizeof(eq_ext_cfg_t) == 32u) ? 1 : -1];
typedef char mtap_size_check[(sizeof(mtap_cfg_t) == 46u) ? 1 : -1];
typedef char mtap_fits_check[(0x2027B880u + DSP_NUM_SLOTS * sizeof(mtap_cfg_t) <= 0x2027BB60u) ? 1 : -1];
typedef char tempo_size_check[(sizeof(tempo_cfg_t) == 16u) ? 1 : -1];
typedef char tempo_fits_check[(0x2027BB60u + DSP_NUM_SLOTS * sizeof(tempo_cfg_t) <= 0x2027C000u) ? 1 : -1];


/* TWO hot zero-wait DTCM NAM A2-Lite engines (e.g. NAM 2 = Pedal Capture -> NAM 1 = Amp Capture,
 * or in single-NAM rigs the spare engine runs zero-gap background prewarm for instant switching!) */
static nam_a2lite_weights_t g_w[2]     __attribute__((section(".dtcm")));
static nam_a2lite_state_t   g_st[2]    __attribute__((section(".dtcm")));
static nam_a2lite_t         g_inst[2]  __attribute__((section(".dtcm")));
static float g_nam_in[DSP_BLOCK_SIZE]  __attribute__((section(".dtcm")));
static float g_nam_out[DSP_BLOCK_SIZE] __attribute__((section(".dtcm")));
static float g_buf_l[DSP_BLOCK_SIZE]   __attribute__((section(".dtcm")));
static float g_buf_r[DSP_BLOCK_SIZE]   __attribute__((section(".dtcm")));
static float g_pathb_l[DSP_BLOCK_SIZE] __attribute__((section(".dtcm")));
static float g_pathb_r[DSP_BLOCK_SIZE] __attribute__((section(".dtcm")));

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
#define SW_SLICE_CYC 90000u
#define SW_COMMIT_CLEAR_BYTES 12288u /* effect memory cleared per step (OCRAM ~0.2 ms) */
#define SW_PREWARM_MIN_SAMPLES 8u /* per slice, so the warm-up always moves on */
#define SW_PREWARM_MAX_SAMPLES 24u /* per engine call (~0.15 ms) */
#define SW_DLY_TIDY_SAMPLES 4096u /* unused SDRAM delay memory cleared per idle slice (16 KB, ~50 us) */
#define SW_HOLDZERO_SAMPLES 384u /* 8.0 ms @ 48 kHz (fade lengths: sw_fade.h) */

static uint8_t  g_nam1_eng       __attribute__((section(".dtcm"))) = 0u;
static uint8_t  g_nam2_eng       __attribute__((section(".dtcm"))) = 1u;
static uint8_t  g_eng_valid[2]   __attribute__((section(".dtcm")));
static uint8_t  g_eng_cap[2]     __attribute__((section(".dtcm")));
static uint32_t g_eng_hash[2]    __attribute__((section(".dtcm")));

static uint8_t  g_sw_state       __attribute__((section(".dtcm"))) = SW_IDLE;
/* An engine warming up in the background (nam_warm_step, nam_plan.h): before the fade-out, the
 * NAM the incoming preset plays (g_sw_warm, SW_PREWARM); after the fade-in, a NAM it holds but has
 * off (g_late, by unit), where nobody hears it. */
typedef struct {
    uint8_t  eng;   /* NAM_PLAN_NO_ENG when idle */
    uint8_t  cap;
    uint8_t  start; /* the first slice loads the capture (when `load`) and resets the engine */
    uint8_t  load;
    uint8_t  hold;  /* late: the output stays at 0.0 (SW_HOLDZERO) until this engine is warm */
    uint32_t h;
    uint32_t rem;   /* samples of silence still to run */
} nam_warm_t;
static nam_warm_t g_sw_warm  __attribute__((section(".dtcm"))) = { NAM_PLAN_NO_ENG, 0u, 0u, 0u, 0u, 0u, 0u };
static uint8_t g_sw_warm_unit __attribute__((section(".dtcm"))) = 0u; /* unit g_sw_warm serves */
static nam_warm_t g_late[2]  __attribute__((section(".dtcm"))) = { { NAM_PLAN_NO_ENG, 0u, 0u, 0u, 0u, 0u, 0u },
                                                                   { NAM_PLAN_NO_ENG, 0u, 0u, 0u, 0u, 0u, 0u } };
static uint8_t g_sw_late[2]  __attribute__((section(".dtcm"))) = { 0u, 0u }; /* unit warms after the commit */
static uint8_t g_sw_set_roles __attribute__((section(".dtcm"))) = 0u; /* the commit sets g_sw_eng_of */
static uint8_t g_sw_eng_of[2] __attribute__((section(".dtcm"))) = { 0u, 1u };
/* Per-engine DC blocker on the NAM output (nam_dcb.h), indexed like g_inst; seeded settled with
 * the engine's level at silence when its warm-up ends. */
static nam_dcb_t g_nam_dcb[2] __attribute__((section(".dtcm")));
static uint16_t g_sw_fade_pos    __attribute__((section(".dtcm"))) = 0u;   /* samples into SW_HOLDZERO */
static float    g_sw_t           __attribute__((section(".dtcm"))) = 1.0f; /* fade phase (sw_fade.h) */
static uint8_t  g_cs_step        __attribute__((section(".dtcm"))) = 0u; /* next commit_step() */
static uint8_t  g_cs_hold        __attribute__((section(".dtcm"))) = 0u; /* SW_HOLDZERO after the commit */
static fx_reset_job_t g_cs_fx    __attribute__((section(".dtcm")));       /* trails off: effect memory clear */
static fx_ring_job_t  g_cs_ring  __attribute__((section(".dtcm")));       /* trails on: ring memory clear */
static uint8_t        g_cs_keep_rings __attribute__((section(".dtcm")));  /* rings the tails flow through */
static fx_gate_state_t g_cs_gate;     /* the outgoing preset's gate, handed to the incoming one */
static int8_t          g_cs_gate_ok;  /* 1 = g_cs_gate holds a running gate's state */
static uint32_t g_pw_cyc_per_smp __attribute__((section(".dtcm"))) = 4000u; /* prewarm cost, cycles/sample */
static uint8_t  g_sw_pending_nam1_ready __attribute__((section(".dtcm"))) = 1u;
static uint8_t  g_sw_pending_nam2_ready __attribute__((section(".dtcm"))) = 0u;
static uint8_t  g_sw_reload_n1   __attribute__((section(".dtcm"))) = 0u;
static uint8_t  g_sw_reload_n1_cap __attribute__((section(".dtcm"))) = DSP_CAP_NONE;
static uint32_t g_sw_reload_n1_h __attribute__((section(".dtcm"))) = 0u;
static uint8_t  g_sw_reload_n2   __attribute__((section(".dtcm"))) = 0u;
static uint8_t  g_sw_reload_n2_cap __attribute__((section(".dtcm"))) = DSP_CAP_NONE;
static uint32_t g_sw_reload_n2_h __attribute__((section(".dtcm"))) = 0u;

/* Snapshot of OLD preset's audio chain held during SW_PREWARM & SW_FADEOUT so g_dsp updates UI/LEDs
 * immediately at t=0 while audio smoothly fades the OLD preset down to exact 0.0 before swapping! */
static fx_block_t  g_aud_fx[FX_NUM_BLOCKS]    __attribute__((section(".dtcm")));
static uint8_t     g_aud_order[FX_NUM_BLOCKS] __attribute__((section(".dtcm")));
static uint8_t     g_aud_lanes[FX_NUM_BLOCKS] __attribute__((section(".dtcm")));
static split_cfg_t g_aud_split                __attribute__((section(".dtcm")));
static uint8_t     g_aud_nam1_ready           __attribute__((section(".dtcm"))) = 1u;
static uint8_t     g_aud_nam2_ready           __attribute__((section(".dtcm"))) = 0u;
static uint8_t     g_sw_pending_cab1_ir       __attribute__((section(".dtcm"))) = CAB_IR_NONE;
static uint8_t     g_sw_pending_cab2_ir       __attribute__((section(".dtcm"))) = CAB_IR_NONE;
static uint8_t     g_sw_reload_irs            __attribute__((section(".dtcm"))) = 0u;
static float      g_aud_out_gain             __attribute__((section(".dtcm"))) = 1.0f;
static float      g_out_gain_slew            __attribute__((section(".dtcm"))) = 1.0f;
/* Where the preset volume is applied: 0 = all at the output, 1 = before Delay/Reverb (see
 * volume_before_time_fx). Slewed so moving between the two never changes the level heard. */
static float      g_vol_split_slew           __attribute__((section(".dtcm"))) = 0.0f;
static float      g_bypass_slew              __attribute__((section(".dtcm"))) = 0.0f; /* 0=active, 1=bypass */
/* Output modes (v1.3.51): amp share of USB L/R, Headphones L/R, Headphones level, USB level.
 * Set in dsp_init: a .data initialiser isn't loaded on every boot path, and a
 * NaN here never slews back (it played as permanent USB silence). */
static float      g_out_w[6];

/* Last active Delay & Reverb parameters for Spillover / Trails */
static fx_block_t g_last_dly_cfg[FX_TIME_INSTANCES] __attribute__((section(".dtcm")));
static fx_block_t g_last_rev_cfg[FX_TIME_INSTANCES] __attribute__((section(".dtcm")));

/* Which Delay / Reverb / Pitch instance each block runs on in the current block (0, 1, or
 * TIME_INST_NONE for a third one, which is skipped: the app never makes one). By slot order,
 * so a block keeps its instance (and its tail) when the chain is reordered or a preset with its
 * delay in another slot comes in. */
#define TIME_INST_NONE 0xFFu
static uint8_t g_time_inst[FX_NUM_BLOCKS];
static const uint8_t SLOT_BLOCKS[FX_ASSIGNABLE_SLOTS] = {
    FX_GATE, FX_COMP, FX_DRIVE, FX_EQ, FX_MOD, FX_DELAY, FX_REVERB, FX_PITCH, FX_FILTER, FX_MOD2
};

static void assign_time_fx_instances(const fx_block_t *fx, const mtap_cfg_t *mt) {
    uint8_t n_dly = 0u, n_rev = 0u, n_pitch = 0u;
    uint32_t dly_need[FX_TIME_INSTANCES] = { 0u, 0u };
    for (int b = 0; b < FX_NUM_BLOCKS; b++) g_time_inst[b] = TIME_INST_NONE;
    for (int s = 0; s < FX_ASSIGNABLE_SLOTS; s++) {
        uint8_t blk = SLOT_BLOCKS[s];
        uint8_t cat = fx_effective_cat(blk, fx[blk].model);
        uint8_t *n = (cat == FXCAT_DELAY) ? &n_dly : (cat == FXCAT_REVERB) ? &n_rev : (cat == FXCAT_PITCH) ? &n_pitch : NULL;
        if (!n) continue;
        if (*n < FX_TIME_INSTANCES) {
            g_time_inst[blk] = *n;
            if (cat == FXCAT_DELAY) {
                fx_set_mtap(*n, mtap_find(mt, blk));
                if (fx[blk].enabled)              dly_need[*n] = fx_delay_need(&fx[blk], *n);
                else if (fx_delay_has_tail(*n))   dly_need[*n] = fx_delay_need(&g_last_dly_cfg[*n], *n); /* ringing out */
            }
        }
        (*n)++;
    }
    fx_set_delay_needs(dly_need[0], dly_need[1]); /* a delay that is off and silent frees its memory */
}

static dsp_state_t g_dsp __attribute__((section(".dtcm")));

/* ---- Tempo sync, per slot (v1.3.52). Cold: none of it runs at audio rate. ---- */
COLD_TEXT static void tempo_cfg_default(tempo_cfg_t *t) {
    memset(t, 0, sizeof(*t)); /* TEMPO_FREE everywhere */
    t->magic = TEMPO_CFG_MAGIC;
}

/* Slot's tempo sync as dsp_select_slot puts it live (defaults for flash saved by older firmware). */
COLD_TEXT static void tempo_slot_read(int slot, tempo_cfg_t *out) {
    if (TEMPO_SLOTS[slot].magic == TEMPO_CFG_MAGIC) {
        *out = TEMPO_SLOTS[slot];
        for (int i = 0; i < FX_NUM_BLOCKS; i++) out->div[i] = tempo_div_valid(out->div[i]);
        out->rsv = 0u;
    } else {
        tempo_cfg_default(out);
    }
}

COLD_TEXT static void tempo_slot_load(int slot) {
    tempo_slot_read(slot, &g_dsp.tempo);
    TEMPO_SLOTS[slot] = g_dsp.tempo;
}

COLD_TEXT static void tempo_slot_save(int slot) { TEMPO_SLOTS[slot] = g_dsp.tempo; }
COLD_TEXT static void tempo_slot_clear(int slot) { tempo_cfg_default(&TEMPO_SLOTS[slot]); }
COLD_TEXT static void tempo_slot_copy(int src, int dst) { TEMPO_SLOTS[dst] = TEMPO_SLOTS[src]; }

COLD_TEXT static void tempo_init_all(void) {
    for (int i = 0; i < DSP_NUM_SLOTS; i++) tempo_cfg_default(&TEMPO_SLOTS[i]);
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

/* DSP -> USB Audio IN: 24-bit samples (right-justified in int32), 256 stereo frames (5.3 ms; UAC1
 * keeps at most 192, UAC2 about 1 ms). Single producer (the DSP) and single consumer (the UAC1
 * poll or the UAC2 interrupt), hence the volatile indices. */
#define TX_RING_FRAMES 256u
#define TX_RING_MASK   (TX_RING_FRAMES - 1u)
static int32_t  g_ring_l[TX_RING_FRAMES] __attribute__((section(".dtcm")));
static int32_t  g_ring_r[TX_RING_FRAMES] __attribute__((section(".dtcm")));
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

static ks_voice_t g_ks[KS_VOICES] __attribute__((section(".dtcm")));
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

static void ks_trigger_now(ks_voice_t *v, float freq_hz, float vel, float damp, float bright) {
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

static void ks_advance_step(void) {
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

static void ks_generate_48(float out[DSP_BLOCK_SIZE]) {
    if (!g_ks_inited) {
        memset(g_ks, 0, sizeof(g_ks));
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
    s->fx[FX_DELAY]  = (fx_block_t){ 0, 1, { 84, 46, 36, 72 } }; /* Stereo Ping-Pong Delay */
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

/* Allocate a capture pool slot for (slot, nam_unit):
 *   - nam_unit 0 uses pool index `slot` (0..15) so all 16 slots always have a dedicated NAM1 capture!
 *   - nam_unit 1 reuses existing nam2_cap_idx if in 16..23, else finds a free slot in 16..23 (or recycles).
 * `exclude` (a clone source's index) is never chosen as a victim and never cleared. */
COLD_TEXT static uint8_t alloc_cap_idx(int slot, int nam_unit, uint8_t exclude) {
    if (nam_unit == 0) return (uint8_t)slot;
    preset_slot_t *s = &SLOTS[slot];
    if (s->nam2_cap_idx >= 16u && s->nam2_cap_idx < DSP_CAP_POOL_SIZE) {
        return s->nam2_cap_idx;
    }
    /* Find an unused pool entry in 16..DSP_CAP_POOL_SIZE-1 */
    for (uint8_t c = 16u; c < DSP_CAP_POOL_SIZE; c++) {
        int in_use = 0;
        for (int k = 0; k < DSP_NUM_SLOTS; k++) {
            if (SLOTS[k].valid == SLOT_VALID_MAGIC && SLOTS[k].nam2_cap_idx == c) {
                in_use = 1;
                break;
            }
        }
        if (!in_use) return c;
    }
    /* Pool full: evict a non-active slot cleanly without aliasing or disturbing live playback! */
    uint8_t victim = (uint8_t)(16u + (slot % (DSP_CAP_POOL_SIZE - 16)));
    uint8_t act_cap = (g_dsp.active_slot < DSP_NUM_SLOTS) ? SLOTS[g_dsp.active_slot].nam2_cap_idx : DSP_CAP_NONE;
    if (victim == act_cap || victim == exclude) {
        for (uint8_t c = 16u; c < DSP_CAP_POOL_SIZE; c++) {
            if (c != act_cap && c != exclude) { victim = c; break; }
        }
    }
    for (int k = 0; k < DSP_NUM_SLOTS; k++) {
        if (k != slot && SLOTS[k].nam2_cap_idx == victim) {
            SLOTS[k].nam2_cap_idx = DSP_CAP_NONE;
        }
    }
    return victim;
}

COLD_TEXT static uint8_t alloc_ir_idx(int slot, int cab_unit, uint8_t exclude) {
    if (cab_unit == 0) return (uint8_t)slot; /* 0..15 dedicated to each slot's CAB 1 */
    preset_slot_t *s = &SLOTS[slot];
    if (s->cab2_ir_idx >= 16u && s->cab2_ir_idx < CAB_IR_POOL_SIZE) {
        return s->cab2_ir_idx;
    }
    for (uint8_t c = 16u; c < CAB_IR_POOL_SIZE; c++) {
        int in_use = 0;
        for (int k = 0; k < DSP_NUM_SLOTS; k++) {
            if (SLOTS[k].valid == SLOT_VALID_MAGIC && SLOTS[k].cab2_ir_idx == c) {
                in_use = 1;
                break;
            }
        }
        if (!in_use) return c;
    }
    uint8_t victim = (uint8_t)(16u + (slot % (CAB_IR_POOL_SIZE - 16)));
    uint8_t act_ir = (g_dsp.active_slot < DSP_NUM_SLOTS) ? SLOTS[g_dsp.active_slot].cab2_ir_idx : CAB_IR_NONE;
    if (victim == act_ir || victim == exclude) {
        for (uint8_t c = 16u; c < CAB_IR_POOL_SIZE; c++) {
            if (c != act_ir && c != exclude) { victim = c; break; }
        }
    }
    for (int k = 0; k < DSP_NUM_SLOTS; k++) {
        if (k != slot && SLOTS[k].cab2_ir_idx == victim) {
            SLOTS[k].cab2_ir_idx = CAB_IR_NONE;
        }
    }
    return victim;
}

/* Long (2048-sample) IRs live on CAB 1: the first half in the slot's CAB 1 pool entry
 * (IR_LONG_MAGIC, name[23] = index of the second half), the second half in the slot's CAB 2 entry
 * (IR_TAIL_MAGIC, name[23] = index of the first half). The slot's cab2_ir_idx points at the second
 * half, which reserves it; CAB 2 has no IR of its own then. If the second half was taken over by
 * another preset's CAB 2 IR, the first half still plays as a 1024-sample IR. */
static int ir_entry_usable(uint8_t idx) {
    return idx < CAB_IR_POOL_SIZE && (IR_POOL[idx].valid == IR_VALID_MAGIC || IR_POOL[idx].valid == IR_LONG_MAGIC);
}

static const int16_t *long_tail_of(uint8_t head) {
    if (head >= CAB_IR_POOL_SIZE || IR_POOL[head].valid != IR_LONG_MAGIC) return 0;
    uint8_t t = (uint8_t)IR_POOL[head].name[23];
    if (t >= CAB_IR_POOL_SIZE || IR_POOL[t].valid != IR_TAIL_MAGIC || (uint8_t)IR_POOL[t].name[23] != head) return 0;
    return IR_POOL[t].pcm;
}

/* Loads pool entry `idx` into CAB `unit` (whole long IR when it is one and the second half is there,
 * or dual 1024-sample blend into CAB 1 when CAB_FLAG_DUAL_IR_MIX is active and `ir2_idx` is usable). */
static void load_cab1_ir(uint8_t ir1_idx, uint8_t ir2_idx) {
    const int16_t *tail = long_tail_of(ir1_idx);
    if (tail) {
        cab_ir_load_long(IR_POOL[ir1_idx].pcm, tail, IR_POOL[ir1_idx].scale);
        g_dsp.cab1_ir_long = 1u;
    } else if ((g_dsp.cab_mic[0].reserved & CAB_FLAG_DUAL_IR_MIX) != 0u && ir_entry_usable(ir2_idx)) {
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
        load_cab1_ir(idx, SLOTS[g_dsp.active_slot].cab2_ir_idx);
    } else {
        cab_ir_load_i16(1, IR_POOL[idx].pcm, IR_POOL[idx].scale);
    }
}

/* Frees the second half of the slot's long IR, if it has one (the slot's CAB 2 entry). */
COLD_TEXT static void release_long_tail(preset_slot_t *s) {
    uint8_t h = s->cab1_ir_idx;
    if (h < CAB_IR_POOL_SIZE && IR_POOL[h].valid == IR_LONG_MAGIC) {
        uint8_t t = (uint8_t)IR_POOL[h].name[23];
        if (long_tail_of(h)) IR_POOL[t].valid = 0u;
        if (s->cab2_ir_idx == t) s->cab2_ir_idx = CAB_IR_NONE;
        IR_POOL[h].valid = IR_VALID_MAGIC; /* the first half stays a valid 1024-sample IR */
        IR_POOL[h].name[23] = '\0';
    }
}

static void apply_slot_irs_to_engines(uint8_t ir1_idx, uint8_t ir2_idx, const fx_block_t *fx) {
    g_dsp.cab1_ir_long = 0u;
    if (ir_entry_usable(ir1_idx)) {
        if (fx[FX_CAB1].model == CAB_MODEL_CUSTOM) {
            load_cab1_ir(ir1_idx, ir2_idx);
        }
        g_dsp.cab1_ir_ready = 1u;
    } else {
        g_dsp.cab1_ir_ready = 0u;
    }
    if (ir_entry_usable(ir2_idx)) {
        if (fx[FX_CAB2].model == CAB_MODEL_CUSTOM) {
            load_ir_entry(1, ir2_idx);
        }
        g_dsp.cab2_ir_ready = 1u;
    } else {
        g_dsp.cab2_ir_ready = 0u;
    }
}

int dsp_load_ir_unit_ex(int slot, int cab_unit, const int16_t pcm[CAB_IR_SAMPLES], float scale, const char *name, int silent) {
    if (slot < 0 || slot >= DSP_NUM_SLOTS || (cab_unit != 0 && cab_unit != 1) || !is_finite_f32(scale)) return 0;
    preset_slot_t *s = &SLOTS[slot];
    if (s->valid != SLOT_VALID_MAGIC) {
        init_default_slot_params(s, (uint8_t)(slot & 7), "Custom Rig");
        s->valid = SLOT_VALID_MAGIC;
    }
    if (cab_unit == 0) release_long_tail(s);
    uint8_t ir_idx = alloc_ir_idx(slot, cab_unit, CAB_IR_NONE);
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
        if (!silent) {
            s->fx[FX_CAB1].model   = CAB_MODEL_CUSTOM;
            s->fx[FX_CAB1].enabled = 1u;
        }
    } else {
        s->cab2_ir_idx = ir_idx;
        if (!silent && !dual_cab1_mix) {
            s->fx[FX_CAB2].model   = CAB_MODEL_CUSTOM;
            s->fx[FX_CAB2].enabled = 1u;
        }
    }

    if (g_dsp.active_slot == (uint8_t)slot) {
        if (!unchanged || (cab_unit == 0 && cab_ir_long_active()) || dual_cab1_mix) {
            int was_long = cab_ir_long_active();
            if (cab_unit == 1 && (was_long || dual_cab1_mix) && ir_entry_usable(s->cab1_ir_idx) &&
                g_dsp.fx[FX_CAB1].model == CAB_MODEL_CUSTOM) {
                /* This CAB 2 IR either took the long IR's tail or feeds CAB 1's dual custom IR mix. */
                load_cab1_ir(s->cab1_ir_idx, s->cab2_ir_idx);
            }
            if (cab_unit == 0) {
                load_cab1_ir(s->cab1_ir_idx, s->cab2_ir_idx);
            } else if (!dual_cab1_mix || g_dsp.fx[FX_CAB2].model == CAB_MODEL_CUSTOM) {
                load_ir_entry(1, ir_idx);
            }
            /* Leaving a long IR gives CAB 2 its memory back: reload its own IR. */
            if (was_long && cab_unit == 0 && ir_entry_usable(s->cab2_ir_idx) && g_dsp.fx[FX_CAB2].model == CAB_MODEL_CUSTOM) {
                load_ir_entry(1, s->cab2_ir_idx);
            }
        }
        if (cab_unit == 0) {
            g_dsp.cab1_ir_ready = 1u;
            if (!silent) {
                g_dsp.fx[FX_CAB1].model   = CAB_MODEL_CUSTOM;
                g_dsp.fx[FX_CAB1].enabled = 1u;
            }
        } else {
            g_dsp.cab2_ir_ready = 1u;
            if (!silent && !dual_cab1_mix) {
                g_dsp.fx[FX_CAB2].model   = CAB_MODEL_CUSTOM;
                g_dsp.fx[FX_CAB2].enabled = 1u;
            }
        }
    }
    return unchanged ? 2 : 1;
}

int dsp_load_ir_long_ex(int slot, const int16_t pcm[CAB_LONG_SAMPLES], float scale, const char *name, int silent) {
    if (slot < 0 || slot >= DSP_NUM_SLOTS || !is_finite_f32(scale)) return 0;
    preset_slot_t *s = &SLOTS[slot];
    if (s->valid != SLOT_VALID_MAGIC) {
        init_default_slot_params(s, (uint8_t)(slot & 7), "Custom Rig");
        s->valid = SLOT_VALID_MAGIC;
    }
    release_long_tail(s);
    uint8_t head = alloc_ir_idx(slot, 0, CAB_IR_NONE);
    uint8_t tail = alloc_ir_idx(slot, 1, CAB_IR_NONE); /* the slot's CAB 2 entry: CAB 2 can't run beside a long IR */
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
    if (!silent) {
        s->fx[FX_CAB1].model   = CAB_MODEL_CUSTOM;
        s->fx[FX_CAB1].enabled = 1u;
        s->fx[FX_CAB2].enabled = 0u;
    }
    if (g_dsp.active_slot == (uint8_t)slot) {
        load_ir_entry(0, head);
        g_dsp.cab1_ir_ready = 1u;
        g_dsp.cab2_ir_ready = 0u;
        if (!silent) {
            g_dsp.fx[FX_CAB1].model   = CAB_MODEL_CUSTOM;
            g_dsp.fx[FX_CAB1].enabled = 1u;
            g_dsp.fx[FX_CAB2].enabled = 0u;
        }
    }
    return 1;
}

int dsp_load_ir_unit(int slot, int cab_unit, const int16_t pcm[CAB_IR_SAMPLES], float scale, const char *name) {
    return dsp_load_ir_unit_ex(slot, cab_unit, pcm, scale, name, 0) != 0;
}

void dsp_clear_ir_unit(int slot, int cab_unit) {
    if (slot < 0 || slot >= DSP_NUM_SLOTS || (cab_unit != 0 && cab_unit != 1)) return;
    preset_slot_t *s = &SLOTS[slot];
    if (cab_unit == 0) {
        release_long_tail(s);
        s->cab1_ir_idx = CAB_IR_NONE;
        if (s->fx[FX_CAB1].model == CAB_MODEL_CUSTOM) s->fx[FX_CAB1].model = CAB_MODEL_MESA_412_V30;
        if (g_dsp.active_slot == (uint8_t)slot) {
            g_dsp.cab1_ir_ready = 0u;
            if (g_dsp.fx[FX_CAB1].model == CAB_MODEL_CUSTOM) g_dsp.fx[FX_CAB1].model = CAB_MODEL_MESA_412_V30;
        }
    } else {
        s->cab2_ir_idx = CAB_IR_NONE;
        if (s->fx[FX_CAB2].model == CAB_MODEL_CUSTOM) s->fx[FX_CAB2].model = CAB_MODEL_MARSH_412_GB;
        if (g_dsp.active_slot == (uint8_t)slot) {
            g_dsp.cab2_ir_ready = 0u;
            if (g_dsp.fx[FX_CAB2].model == CAB_MODEL_CUSTOM) g_dsp.fx[FX_CAB2].model = CAB_MODEL_MARSH_412_GB;
            if ((g_dsp.cab_mic[0].reserved & CAB_FLAG_DUAL_IR_MIX) != 0u &&
                g_dsp.fx[FX_CAB1].model == CAB_MODEL_CUSTOM && ir_entry_usable(s->cab1_ir_idx)) {
                load_cab1_ir(s->cab1_ir_idx, CAB_IR_NONE);
            }
        }
    }
}

int dsp_load_namb_to_slot(int slot, const void *namb_data, uint32_t namb_len, const char *name) {
    if (slot < 0 || slot >= DSP_NUM_SLOTS) return 0;
    namb_model_t m;
    if (namb_parse(namb_data, namb_len, &m) != NAMB_OK) return 0;
    if (namb_verify_crc(namb_data, namb_len) != NAMB_OK) return 0;
    if (namb_check_a2lite(&m) != NAMB_OK) return 0;
    return dsp_load_raw_weights_unit(slot, 0, m.weights, (int)m.weight_count, name);
}

int dsp_load_raw_weights_unit_ex(int slot, int nam_unit, const float *weights, int count, const char *name, int silent) {
    if (slot < 0 || slot >= DSP_NUM_SLOTS || (nam_unit != 0 && nam_unit != 1) || count != DSP_A2LITE_WEIGHTS) return 0;
    /* Reject corrupted/NaN/Inf weights before they ever enter OCRAM2/DTCM! */
    for (int i = 0; i < count; i++) {
        if (!is_finite_f32(weights[i])) return 0;
    }
    preset_slot_t *s = &SLOTS[slot];
    if (s->valid != SLOT_VALID_MAGIC) {
        init_default_slot_params(s, (uint8_t)(slot & 7), name ? name : "Custom A2-Lite");
    } else if (nam_unit == 0 && name && name[0]) {
        copy_name(s->name, name);
    }

    uint8_t cap_idx = alloc_cap_idx(slot, nam_unit, DSP_CAP_NONE);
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

    if (nam_unit == 0) {
        s->nam1_cap_idx = cap_idx;
        if (!silent) s->fx[FX_NAM1].enabled = 1u;
    } else {
        s->nam2_cap_idx = cap_idx;
        if (!silent) s->fx[FX_NAM2].enabled = 1u;
    }
    /* Only invalidate cached DTCM engine if weights actually changed (zero glitch on re-sync!) */
    if (!unchanged) {
        for (int u = 0; u < 2; u++) {
            if (g_eng_cap[u] == cap_idx) g_eng_valid[u] = 0u;
        }
    }
    s->valid = SLOT_VALID_MAGIC;
    return unchanged ? 2 : 1;
}

int dsp_load_raw_weights_unit(int slot, int nam_unit, const float *weights, int count, const char *name) {
    return dsp_load_raw_weights_unit_ex(slot, nam_unit, weights, count, name, 0) != 0;
}

int dsp_load_raw_weights_to_slot(int slot, const float *weights, int count, const char *name) {
    return dsp_load_raw_weights_unit(slot, 0, weights, count, name);
}

void dsp_clear_nam2(int slot) {
    if (slot < 0 || slot >= DSP_NUM_SLOTS) return;
    preset_slot_t *s = &SLOTS[slot];
    s->nam2_cap_idx = DSP_CAP_NONE;
    s->fx[FX_NAM2].enabled = 0u;
    if (g_dsp.active_slot == (uint8_t)slot) {
        g_dsp.nam2_ready = 0u;
        g_dsp.fx[FX_NAM2].enabled = 0u;
    }
}

/* Not inlined: its caller dsp_select_slot runs from uncached SDRAM, where this loop took 0.84 ms. */
__attribute__((noinline)) static uint32_t weights_hash(const float *w) {
    const uint32_t *u = (const uint32_t *)w;
    uint32_t h = 2166136261u;
    for (int i = 0; i < DSP_A2LITE_WEIGHTS; i++) {
        h ^= u[i];
        h *= 16777619u;
    }
    return h;
}

/* Word by word and not inlined, like weights_hash: memcmp goes byte by byte and took 0.45 ms here,
 * on every switch to a preset whose capture is a copy of the one playing. */
__attribute__((noinline)) static int weights_equal(const float *a, const float *b) {
    const uint32_t *x = (const uint32_t *)a, *y = (const uint32_t *)b;
    for (int i = 0; i < DSP_A2LITE_WEIGHTS; i++) {
        if (x[i] != y[i]) return 0;
    }
    return 1;
}

/* Whether each engine holds each wanted capture: holds[eng][unit]. An engine holds a capture when
 * it loaded that pool slot, or another slot with the same weights. Comparing weights reads 1871
 * words of SDRAM (~57 us), so each distinct pair is compared once: two presets often keep the same
 * capture in different slots, and a switch between them asks about it up to six times. */
static void engines_holding(const uint8_t want[2], const uint8_t cap[2], const uint32_t h[2],
                            uint8_t holds[2][2]) {
    uint8_t cmp_a[2] = { 0xFFu, 0xFFu }, cmp_b[2] = { 0xFFu, 0xFFu }, cmp_eq[2] = { 0u, 0u };
    int n_cmp = 0;
    for (int u = 0; u < 2; u++) {
        for (uint8_t e = 0; e < 2u; e++) {
            uint8_t r = 0u;
            uint8_t lc = g_eng_cap[e];
            if (want[u] && g_eng_valid[e] && cap[u] < DSP_CAP_POOL_SIZE && g_eng_hash[e] == h[u] &&
                lc < DSP_CAP_POOL_SIZE && CAP_POOL[lc].valid == CAP_VALID_MAGIC) {
                if (lc == cap[u]) {
                    r = 1u;
                } else {
                    int k = 0;
                    while (k < n_cmp && !(cmp_a[k] == lc && cmp_b[k] == cap[u])) k++;
                    if (k == n_cmp && n_cmp < 2) {
                        cmp_a[k] = lc;
                        cmp_b[k] = cap[u];
                        cmp_eq[k] = (uint8_t)weights_equal(CAP_POOL[lc].weights, CAP_POOL[cap[u]].weights);
                        n_cmp++;
                    }
                    r = (k < n_cmp) ? cmp_eq[k]
                                    : (uint8_t)weights_equal(CAP_POOL[lc].weights, CAP_POOL[cap[u]].weights);
                }
            }
            holds[e][u] = r;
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

COLD_TEXT static void snapshot_old_audio_chain(void) {
    /* Only snapshot if not already holding an active fade-out/prewarm snapshot! */
    if (g_sw_state == SW_PREWARM || g_sw_state == SW_FADEOUT) return;
    for (int i = 0; i < FX_NUM_BLOCKS; i++) {
        g_aud_fx[i]    = g_dsp.fx[i];
        g_aud_order[i] = g_dsp.chain_order[i];
        g_aud_lanes[i] = g_dsp.block_lane[i];
    }
    g_aud_split      = g_dsp.split;
    g_aud_nam1_ready = g_dsp.nam1_ready;
    g_aud_nam2_ready = g_dsp.nam2_ready;
    g_aud_out_gain   = master_vol_curve(g_dsp.volume);
}

static int load_nam_unit_fast_nowarm(uint8_t eng, uint8_t cap_idx, uint32_t h) {
    if (eng > 1u || cap_idx >= DSP_CAP_POOL_SIZE) return 0;
    capture_pool_slot_t *cap = &CAP_POOL[cap_idx];
    if (cap->valid != CAP_VALID_MAGIC) return 0;
    if (nam_loader_load(&g_w[eng], cap->weights, DSP_A2LITE_WEIGHTS) != 0) return 0;
    nam_a2lite_init(&g_inst[eng], &g_w[eng], &g_st[eng]);
    g_eng_valid[eng] = 1u;
    g_eng_cap[eng]   = cap_idx;
    g_eng_hash[eng]  = h;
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

static int late_arm(void);

/* One step of putting the new preset in place at 0.0 (SW_COMMIT). Returns 1 when done, having set
 * the next state. Each step stays under ~0.3 ms; nothing runs the effects until the last one.
 * Steps that take several slices (cab builds, clearing the effect memory) repeat until done. */
enum { CS_NAM1, CS_NAM2, CS_TONE, CS_CUSTOM_IRS, CS_CAB_BEGIN, CS_CAB_BUILD, CS_RESET, CS_RINGS, CS_FX_CLEAR };

/* Trails on: what the commit leaves alone, from the new chain (sw_keep.h). */
COLD_TEXT static sw_keep_t switch_keep(void) {
    sw_keep_in_t in;
    assign_time_fx_instances(g_dsp.fx, &g_dsp.mtap); /* the pitch instances of the new chain */
    for (uint8_t b = 0; b < FX_NUM_BLOCKS; b++) {
        const fx_block_t *f = &g_dsp.fx[b];
        uint8_t cat = fx_effective_cat(b, f->model);
        int sidx = fx_slot_index(b);
        in.order[b]   = g_dsp.chain_order[b];
        in.lane[b]    = g_dsp.block_lane[b];
        in.enabled[b] = f->enabled;
        in.slot[b]    = (sidx >= 0) ? (uint8_t)sidx : SW_NO_SLOT;
        in.inst[b]    = SW_NO_INST;
        in.kind[b]    = SW_KIND_PLAIN;
        if (cat == FXCAT_DELAY || cat == FXCAT_REVERB) { /* cat_is_time_fx */
            in.kind[b] = SW_KIND_TIME;
        } else if (cat == FXCAT_MOD) {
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
COLD_TEXT static int commit_step(void) {
    switch (g_cs_step++) {
    case CS_NAM1:
        g_cs_hold = 0u;
        g_cs_fx.region = 0u;
        g_cs_fx.off = 0u;
        if (g_sw_set_roles) {
            g_nam1_eng = g_sw_eng_of[0];
            g_nam2_eng = g_sw_eng_of[1];
            g_sw_set_roles = 0u;
        }
        if (g_sw_reload_n1) {
            g_sw_pending_nam1_ready = (uint8_t)load_nam_unit_fast_nowarm(g_nam1_eng, g_sw_reload_n1_cap, g_sw_reload_n1_h);
            g_sw_reload_n1 = 0u;
            if (!g_sw_late[0]) g_cs_hold = 1u; /* a NAM that is off warms after the fade-in */
        }
        return 0;
    case CS_NAM2:
        if (g_sw_reload_n2) {
            g_nam2_eng = g_nam1_eng ^ 1u;
            g_sw_pending_nam2_ready = (uint8_t)load_nam_unit_fast_nowarm(g_nam2_eng, g_sw_reload_n2_cap, g_sw_reload_n2_h);
            g_sw_reload_n2 = 0u;
            if (!g_sw_late[1]) g_cs_hold = 1u;
        }
        g_dsp.nam1_ready = g_sw_pending_nam1_ready;
        g_dsp.nam2_ready = g_sw_pending_nam2_ready;
        return 0;
    case CS_TONE:
        if (g_sw_reload_irs) {
            fx_set_eq_ext(&g_dsp.eq_ext);
            fx_set_eq_cut(g_dsp.eq_cut.lo_cc, g_dsp.eq_cut.hi_cc);
            fx_set_tone_cfg(&g_dsp.fx_tone);
        }
        return 0;
    case CS_CUSTOM_IRS:
        if (g_sw_reload_irs) apply_slot_irs_to_engines(g_sw_pending_cab1_ir, g_sw_pending_cab2_ir, g_dsp.fx);
        return 0;
    case CS_CAB_BEGIN:
        /* The built-in cabs (model + mics) the new preset runs, so cab_ir_process never builds one
         * inside an audio block */
        if (g_sw_reload_irs) {
            cab_ir_switch_begin(0, &g_dsp.cab_mic[0], g_dsp.fx[FX_CAB1].model);
            cab_ir_switch_begin(1, &g_dsp.cab_mic[1], g_dsp.fx[FX_CAB2].model);
            g_sw_reload_irs = 0u;
        }
        return 0;
    case CS_CAB_BUILD:
        if (!cab_ir_switch_step()) g_cs_step = CS_CAB_BUILD;
        return 0;
    case CS_RESET:
        /* Pre-time-FX filter states, cleared at 0.0 */
        amp_sim_reset_all();
        cab_ir_reset_all();
        nam_align_reset_all();
        g_xo_lp1_l = g_xo_lp2_l = g_xo_lp1_r = g_xo_lp2_r = 0.0f;
        if (g_dsp.trails_en) {
            /* Delay / Reverb keep their tails, and so does whatever runs after them. The effects
             * ahead of them start from 0.0, memory included (sw_keep.h). */
            sw_keep_t k = switch_keep();
            fx_reset_pre_time_keep(k.slots, (uint8_t)(k.rings >> 4));
            g_cs_keep_rings = k.rings;
            g_cs_ring.ring = 0u;
            g_cs_ring.off  = 0u;
            return 0;
        }
        freeze_reset();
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
    if (late_arm()) g_cs_hold = 1u;
    g_sw_state    = g_cs_hold ? SW_HOLDZERO : SW_FADEIN;
    g_sw_fade_pos = 0u;
    return 1;
}

static void commit_run(uint32_t t0) {
    while (!commit_step()) {
        if ((uint32_t)(board_cycles() - t0) >= SW_SLICE_CYC) return;
    }
}

/* One slice of warming an engine: as many samples of silence as fit the slice, sized from the cost
 * per sample measured last time. Returns 1 when warm, -1 when the capture would not load, else 0. */
static int nam_warm_step(nam_warm_t *j, uint32_t t0) {
    uint8_t e = j->eng;
    if (j->start) {
        j->start = 0u;
        if (j->load) {
            g_eng_valid[e] = 0u;
            if (nam_loader_load(&g_w[e], CAP_POOL[j->cap].weights, DSP_A2LITE_WEIGHTS) != 0) return -1;
            g_eng_valid[e] = 1u;
            g_eng_cap[e]   = j->cap;
            g_eng_hash[e]  = j->h;
        }
        nam_a2lite_init(&g_inst[e], &g_w[e], &g_st[e]);
        return 0;
    }
    float zero[SW_PREWARM_MAX_SAMPLES], out[SW_PREWARM_MAX_SAMPLES];
    memset(zero, 0, sizeof(zero));
    const float *in_p[1] = { zero };
    float *out_p[1] = { out };
    uint32_t want = SW_SLICE_CYC / g_pw_cyc_per_smp;
    if (want < SW_PREWARM_MIN_SAMPLES) want = SW_PREWARM_MIN_SAMPLES;
    while (want > 0u && j->rem > 0u) {
        uint32_t n = SW_PREWARM_MAX_SAMPLES;
        if (n > want) n = want;
        if (n > j->rem) n = j->rem;
        uint32_t c0 = board_cycles();
        nam_a2lite_process(&g_inst[e], in_p, out_p, (int)n);
        g_pw_cyc_per_smp = (board_cycles() - c0) / n + 1u;
        j->rem -= n;
        want -= n;
        if (j->rem == 0u) nam_dcb_seed(&g_nam_dcb[e & 1u], out[n - 1u]);
        if ((uint32_t)(board_cycles() - t0) >= SW_SLICE_CYC) break;
    }
    return j->rem == 0u;
}

static void nam_warm_begin(nam_warm_t *j, uint8_t eng, uint8_t cap, uint32_t h, uint8_t load) {
    j->cap   = cap;
    j->h     = h;
    j->load  = load;
    j->start = 1u;
    j->hold  = 0u;
    j->rem   = NAM_A2LITE_PREWARM_SAMPLES;
    j->eng   = eng;
}

/* SW_PREWARM: the NAM the incoming preset plays, in an engine the old preset isn't playing, while
 * the old preset plays on; when warm, the fade-out starts. */
static void prewarm_run(uint32_t t0) {
    int r = nam_warm_step(&g_sw_warm, t0);
    if (r == 0) return;
    if (r < 0) {
        /* cannot happen (fixed weight count): the old engines stay as they are, this NAM stays silent */
        g_sw_set_roles = 0u;
        if (g_sw_warm_unit == 0u) g_sw_pending_nam1_ready = 0u;
        else                      g_sw_pending_nam2_ready = 0u;
    }
    g_sw_warm.eng = NAM_PLAN_NO_ENG;
    g_sw_state = SW_FADEOUT;
}

static int nam_block_plays(const fx_block_t *fx, uint8_t blk);

/* After the commit: the NAMs the new preset holds but has off warm in the background (their
 * capture was loaded at the commit). One switched on during the switch itself (between the plan
 * and the commit) would be heard from the fade-in: the output stays at 0.0 until it is warm
 * (`hold`). Returns 1 when one of them holds the output. */
static int late_arm(void) {
    int hold = 0;
    for (int u = 0; u < 2; u++) {
        g_late[u].eng = NAM_PLAN_NO_ENG;
        if (!g_sw_late[u]) continue;
        g_sw_late[u] = 0u;
        if (!(u ? g_sw_pending_nam2_ready : g_sw_pending_nam1_ready)) continue;
        uint8_t e = u ? g_nam2_eng : g_nam1_eng;
        nam_warm_begin(&g_late[u], e, g_eng_cap[e], g_eng_hash[e], 0u);
        g_late[u].hold = (uint8_t)nam_block_plays(g_dsp.fx, u ? FX_NAM2 : FX_NAM1);
        hold |= g_late[u].hold;
    }
    return hold;
}

static int late_holding(void) {
    return (g_late[0].eng != NAM_PLAN_NO_ENG && g_late[0].hold) ||
           (g_late[1].eng != NAM_PLAN_NO_ENG && g_late[1].hold);
}

static void late_cancel(void) {
    g_late[0].eng = g_late[1].eng = NAM_PLAN_NO_ENG;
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
    return g_late[0].eng != eng && g_late[1].eng != eng;
}

int dsp_background_step(void) {
    uint32_t t0 = board_cycles();
    if (g_sw_state == SW_COMMIT) {
        commit_run(t0);
    } else if (g_sw_state == SW_PREWARM) {
        prewarm_run(t0);
    } else if (late_run(t0)) {
        return 1;
    } else {
        return fx_background_step(SW_DLY_TIDY_SAMPLES);
    }
    return (g_sw_state == SW_COMMIT || g_sw_state == SW_PREWARM);
}

COLD_TEXT static int load_nam_unit_sync(uint8_t eng, uint8_t cap_idx, uint32_t h, int full_prewarm) {
    if (eng > 1u || cap_idx >= DSP_CAP_POOL_SIZE) return 0;
    capture_pool_slot_t *cap = &CAP_POOL[cap_idx];
    if (cap->valid != CAP_VALID_MAGIC) return 0;
    if (nam_loader_load(&g_w[eng], cap->weights, DSP_A2LITE_WEIGHTS) != 0) return 0;
    nam_a2lite_init(&g_inst[eng], &g_w[eng], &g_st[eng]);
    if (full_prewarm) {
        nam_a2lite_prewarm(&g_inst[eng]);
    } else {
        /* Fast 1024-sample (~6 ms) settle for Dual-NAM swaps */
        float zero[DSP_BLOCK_SIZE], out[DSP_BLOCK_SIZE];
        memset(zero, 0, sizeof(zero));
        const float *in_p[1] = { zero };
        float *out_p[1] = { out };
        for (int done = 0; done < 1024; done += DSP_BLOCK_SIZE) {
            nam_a2lite_process(&g_inst[eng], in_p, out_p, DSP_BLOCK_SIZE);
        }
    }
    {   /* the DC blocker, settled at the warm engine's level at silence */
        float z[8] = { 0 }, o[8];
        const float *ip[1] = { z };
        float *op[1] = { o };
        nam_a2lite_process(&g_inst[eng], ip, op, 8);
        nam_dcb_seed(&g_nam_dcb[eng & 1u], o[7]);
    }
    g_eng_valid[eng] = 1u;
    g_eng_cap[eng]   = cap_idx;
    g_eng_hash[eng]  = h;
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
    codec_set_adc_gain_step(2u);
    g_dsp.in_trim_lin = db_to_lin_fast(db + HDR_ADC_REF_DB);
}

/* The NAM block `blk` plays in a chain: on, and the NAM model (not the amp sim). */
static int nam_block_plays(const fx_block_t *fx, uint8_t blk) {
    return fx[blk].enabled && fx[blk].model == 0u;
}

/* nam_plan.h's inputs for a switch to slot `s`, from what the engines hold and what is heard now. */
static nam_plan_t nam_plan_for(const preset_slot_t *s, int want1, int want2, const uint8_t holds[2][2]) {
    nam_plan_in_t in;
    memset(&in, 0, sizeof(in));
    int snap = (g_sw_state == SW_PREWARM || g_sw_state == SW_FADEOUT); /* the old chain still plays */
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
        int locked = (g_dsp.stomp_lock_mask & (uint16_t)(1u << blk[u])) != 0u;
        fx_block_t b = s->fx[blk[u]];
        if (locked) b.enabled = g_dsp.fx[blk[u]].enabled;
        in.audible[u] = (uint8_t)(b.enabled && b.model == 0u);
        for (uint8_t e = 0; e < 2u; e++) in.holds[e][u] = holds[e][u];
    }
    return nam_plan(&in);
}

int dsp_select_slot(int slot) {
    if (slot < 0 || slot >= DSP_NUM_SLOTS) return 0;
    preset_slot_t *s = &SLOTS[slot];
    if (s->valid != SLOT_VALID_MAGIC) return 0;

    int want_nam1 = (s->nam1_cap_idx < DSP_CAP_POOL_SIZE && CAP_POOL[s->nam1_cap_idx].valid == CAP_VALID_MAGIC);
    int want_nam2 = (s->nam2_cap_idx < DSP_CAP_POOL_SIZE && CAP_POOL[s->nam2_cap_idx].valid == CAP_VALID_MAGIC);
    uint32_t h1 = want_nam1 ? weights_hash(CAP_POOL[s->nam1_cap_idx].weights) : 0u;
    uint32_t h2 = want_nam2 ? weights_hash(CAP_POOL[s->nam2_cap_idx].weights) : 0u;

    uint8_t holds[2][2];
    {
        const uint8_t want[2] = { (uint8_t)want_nam1, (uint8_t)want_nam2 };
        const uint8_t cap[2]  = { s->nam1_cap_idx, s->nam2_cap_idx };
        const uint32_t h[2]   = { h1, h2 };
        engines_holding(want, cap, h, holds);
    }
    int same_nam1 = holds[g_nam1_eng & 1u][0];
    int same_nam2 = holds[g_nam2_eng & 1u][1];

    late_cancel(); /* this switch plans the engines again */
    g_sw_late[0] = g_sw_late[1] = 0u;
    if (!g_hw_clock_seen) {
        /* Boot-time initial load before codec IRQ starts: full synchronous prewarm */
        g_sw_state = SW_IDLE;
        g_sw_warm.eng = NAM_PLAN_NO_ENG;
        g_sw_set_roles = 0u;
        g_nam1_eng = 0u;
        g_nam2_eng = 1u;
        g_dsp.nam1_ready = want_nam1 ? (uint8_t)load_nam_unit_sync(0u, s->nam1_cap_idx, h1, 1) : 0u;
        g_dsp.nam2_ready = want_nam2 ? (uint8_t)load_nam_unit_sync(1u, s->nam2_cap_idx, h2, 1) : 0u;
    } else {
        nam_plan_t p = nam_plan_for(s, want_nam1, want_nam2, (const uint8_t (*)[2])holds);
        g_sw_warm.eng = NAM_PLAN_NO_ENG;
        g_sw_pending_nam1_ready = want_nam1 ? 1u : 0u;
        g_sw_pending_nam2_ready = want_nam2 ? 1u : 0u;
        g_sw_reload_n1_cap = s->nam1_cap_idx;
        g_sw_reload_n1_h   = h1;
        g_sw_reload_n2_cap = s->nam2_cap_idx;
        g_sw_reload_n2_h   = h2;
        if (p.path != NAM_PLAN_RELOAD) {
            /* Gapless: fade out, put the preset in place at 0.0, fade in; the NAM it plays warmed
             * first when it isn't playing already (SW_PREWARM), a NAM it has off warms afterwards. */
            snapshot_old_audio_chain();
            g_sw_set_roles = 1u;
            g_sw_eng_of[0] = p.eng_of[0];
            g_sw_eng_of[1] = p.eng_of[1];
            g_sw_late[0]   = p.late[0];
            g_sw_late[1]   = p.late[1];
            g_sw_reload_n1 = (uint8_t)(p.late[0] && p.late_load[0]); /* loaded at the commit, no hold */
            g_sw_reload_n2 = (uint8_t)(p.late[1] && p.late_load[1]);
            if (p.path == NAM_PLAN_PREWARM) {
                g_sw_warm_unit = p.eng_of[0] == p.warm_eng ? 0u : 1u;
                nam_warm_begin(&g_sw_warm, p.warm_eng,
                               g_sw_warm_unit ? s->nam2_cap_idx : s->nam1_cap_idx,
                               g_sw_warm_unit ? h2 : h1, p.warm_load);
                g_sw_state = SW_PREWARM;
            } else if (g_sw_state != SW_FADEOUT) {
                g_sw_state = SW_FADEOUT;
            }
        } else {
            /* Two NAMs playing in the new preset, or no engine free while the old one plays:
             * fade out, reload at 0.0, 8 ms SW_HOLDZERO, fade in. Also a switch while the previous
             * one is still being put in place (SW_COMMIT): the output is at 0.0 already, so the
             * commit starts over for this preset (a pending engine swap is dropped: the NAMs reload
             * straight away, the same way). */
            if (g_sw_state != SW_COMMIT) snapshot_old_audio_chain();
            g_sw_set_roles = 0u;
            g_sw_reload_n1 = (want_nam1 && !same_nam1) ? 1u : 0u;
            g_sw_reload_n2 = (want_nam2 && !same_nam2) ? 1u : 0u;
            if (g_sw_state == SW_COMMIT) {
                g_cs_step = 0u;
            } else if (g_sw_state != SW_FADEOUT) {
                g_sw_state = SW_FADEOUT;
            }
        }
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
    if (EQ_CUT_SLOTS[slot].magic == EQ_CUT_MAGIC) {
        g_dsp.eq_cut = EQ_CUT_SLOTS[slot];
    } else {
        eq_cut_default(&g_dsp.eq_cut); /* flash saved by older firmware: no cuts */
        EQ_CUT_SLOTS[slot] = g_dsp.eq_cut;
    }
    if (FX_TONE_SLOTS[slot].magic == FX_TONE_MAGIC) {
        g_dsp.fx_tone = FX_TONE_SLOTS[slot];
    } else {
        fx_tone_default(&g_dsp.fx_tone);
        FX_TONE_SLOTS[slot] = g_dsp.fx_tone;
    }
    if (MTAP_SLOTS[slot].magic == MTAP_MAGIC) {
        g_dsp.mtap = MTAP_SLOTS[slot];
    } else {
        mtap_cfg_default(&g_dsp.mtap); /* flash saved by older firmware: original taps */
        MTAP_SLOTS[slot] = g_dsp.mtap;
    }
    tempo_slot_load(slot);
    if (cold_code_ready()) pt_slot_load(slot); /* the types its blocks played before (v1.3.55) */
    if (KNOB_SLOTS[slot].magic == KNOB_MAP_MAGIC) {
        knob_map_validate(&g_dsp.knobs, &KNOB_SLOTS[slot]); /* re-validates all 4 knobs x 2 layers */
    } else {
        knob_map_default(&g_dsp.knobs); /* flash saved by older firmware: built-in jobs */
        KNOB_SLOTS[slot] = g_dsp.knobs;
    }
    if ((EQ_SLOTS[slot].flags & EQ_FLAG_VALID) != 0u) {
        g_dsp.eq_ext = EQ_SLOTS[slot];
    } else {
        fx_eq_ext_default(&g_dsp.eq_ext);
        EQ_SLOTS[slot] = g_dsp.eq_ext;
    }
    for (int i = 0; i < FX_NUM_BLOCKS; i++) {
        uint8_t prev_en = g_dsp.fx[i].enabled;
        g_dsp.chain_order[i] = s->chain_order[i];
        g_dsp.block_lane[i]  = s->block_lane[i];
        g_dsp.fx[i]          = s->fx[i];
        /* Persistent Stomp Lock (#7): keep live ON/OFF state across preset switches when locked */
        if (g_hw_clock_seen && (g_dsp.stomp_lock_mask & (uint16_t)(1u << i)) != 0u) {
            g_dsp.fx[i].enabled = prev_en;
        }
    }
    (void)dsp_tempo_apply(); /* synced blocks come in on the beat, not at their stored time */
    if (!g_hw_clock_seen) {
        cab_ir_set_mic_cfg(0, &g_dsp.cab_mic[0]);
        cab_ir_set_mic_cfg(1, &g_dsp.cab_mic[1]);
        fx_set_eq_ext(&g_dsp.eq_ext);
        fx_set_eq_cut(g_dsp.eq_cut.lo_cc, g_dsp.eq_cut.hi_cc);
        fx_set_tone_cfg(&g_dsp.fx_tone);
        apply_slot_irs_to_engines(s->cab1_ir_idx, s->cab2_ir_idx, g_dsp.fx);
    } else {
        g_sw_pending_cab1_ir = s->cab1_ir_idx;
        g_sw_pending_cab2_ir = s->cab2_ir_idx;
        g_sw_reload_irs      = 1u;
    }
    dsp_sync_legacy_knobs_to_fx();
    return 1;
}

void dsp_save_params_to_slot(int slot) {
    if (slot < 0 || slot >= DSP_NUM_SLOTS) return;
    preset_slot_t *s = &SLOTS[slot];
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
    EQ_SLOTS[slot] = g_dsp.eq_ext;
    KNOB_SLOTS[slot] = g_dsp.knobs;
    EQ_CUT_SLOTS[slot] = g_dsp.eq_cut;
    FX_TONE_SLOTS[slot] = g_dsp.fx_tone;
    MTAP_SLOTS[slot] = g_dsp.mtap;
    tempo_slot_save(slot);
    if (cold_code_ready()) pt_slot_save(slot);
    for (int i = 0; i < FX_NUM_BLOCKS; i++) {
        s->chain_order[i] = g_dsp.chain_order[i];
        s->block_lane[i]  = g_dsp.block_lane[i];
        s->fx[i]          = g_dsp.fx[i];
    }
}

void dsp_save_edits_to_slot(int slot) {
    if (slot < 0 || slot >= DSP_NUM_SLOTS) return;
    uint8_t saved_bypass = SLOTS[slot].bypass;
    dsp_save_params_to_slot(slot);
    SLOTS[slot].bypass = saved_bypass;
}

int dsp_slot_view(int slot, dsp_state_t *out) {
    if (slot < 0 || slot >= DSP_NUM_SLOTS) return 0;
    const preset_slot_t *s = &SLOTS[slot];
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
    if ((EQ_SLOTS[slot].flags & EQ_FLAG_VALID) != 0u) out->eq_ext = EQ_SLOTS[slot];
    else fx_eq_ext_default(&out->eq_ext);
    if (EQ_CUT_SLOTS[slot].magic == EQ_CUT_MAGIC)     out->eq_cut = EQ_CUT_SLOTS[slot];
    else eq_cut_default(&out->eq_cut);
    if (FX_TONE_SLOTS[slot].magic == FX_TONE_MAGIC)   out->fx_tone = FX_TONE_SLOTS[slot];
    else fx_tone_default(&out->fx_tone);
    if (MTAP_SLOTS[slot].magic == MTAP_MAGIC)         out->mtap = MTAP_SLOTS[slot];
    else mtap_cfg_default(&out->mtap);
    tempo_slot_read(slot, &out->tempo);
    if (KNOB_SLOTS[slot].magic == KNOB_MAP_MAGIC)     out->knobs  = KNOB_SLOTS[slot];
    else knob_map_default(&out->knobs);
    for (int i = 0; i < FX_NUM_BLOCKS; i++) {
        out->chain_order[i] = s->chain_order[i];
        out->block_lane[i]  = s->block_lane[i];
        out->fx[i]          = s->fx[i];
    }
    return 1;
}

int dsp_clear_slot(int slot) {
    if (slot <= 0 || slot >= DSP_NUM_SLOTS || slot == (int)g_dsp.active_slot) return 0;
    preset_slot_t *s = &SLOTS[slot];
    release_long_tail(s);
    /* Pool entries 0..15 belong to their slot's NAM 1 / CAB 1 only; entries 16+ (NAM 2, CAB 2)
     * count as free once no valid slot points at them. */
    CAP_POOL[slot].valid = 0u;
    IR_POOL[slot].valid  = 0u;
    for (int u = 0; u < 2; u++) {
        if (g_eng_cap[u] == (uint8_t)slot) g_eng_valid[u] = 0u;
    }
    memset(s, 0, sizeof(*s));
    s->nam1_cap_idx = DSP_CAP_NONE;
    s->nam2_cap_idx = DSP_CAP_NONE;
    s->cab1_ir_idx  = CAB_IR_NONE;
    s->cab2_ir_idx  = CAB_IR_NONE;
    fx_eq_ext_default(&EQ_SLOTS[slot]);
    knob_map_default(&KNOB_SLOTS[slot]);
    eq_cut_default(&EQ_CUT_SLOTS[slot]);
    fx_tone_default(&FX_TONE_SLOTS[slot]);
    mtap_cfg_default(&MTAP_SLOTS[slot]);
    tempo_slot_clear(slot);
    if (cold_code_ready()) pt_slot_clear(slot);
    return 1;
}

int dsp_clone_slot(int src_slot, int dst_slot) {
    if (src_slot < 0 || src_slot >= DSP_NUM_SLOTS || dst_slot < 0 || dst_slot >= DSP_NUM_SLOTS) return 0;
    preset_slot_t *src = &SLOTS[src_slot];
    if (src->valid != SLOT_VALID_MAGIC) return 0;
    if (src_slot == dst_slot) return 1;

    /* Snapshot source pool indices before any alloc: eviction can clear the source (#16). */
    uint8_t src_nam1 = src->nam1_cap_idx;
    uint8_t src_nam2 = src->nam2_cap_idx;
    uint8_t src_cab1 = src->cab1_ir_idx;
    uint8_t src_cab2 = src->cab2_ir_idx;
    const int16_t *src_tail = long_tail_of(src_cab1);
    uint8_t src_tail_idx = CAB_IR_NONE;
    if (src_tail && src_cab1 < CAB_IR_POOL_SIZE) {
        src_tail_idx = (uint8_t)IR_POOL[src_cab1].name[23];
    }

    preset_slot_t *dst = &SLOTS[dst_slot];
    uint8_t prev_nam2_cap = dst->nam2_cap_idx;
    uint8_t prev_cab2_ir  = dst->cab2_ir_idx;
    *dst = *src;
    EQ_SLOTS[dst_slot] = EQ_SLOTS[src_slot];
    KNOB_SLOTS[dst_slot] = KNOB_SLOTS[src_slot];
    EQ_CUT_SLOTS[dst_slot] = EQ_CUT_SLOTS[src_slot];
    FX_TONE_SLOTS[dst_slot] = FX_TONE_SLOTS[src_slot];
    MTAP_SLOTS[dst_slot] = MTAP_SLOTS[src_slot];
    tempo_slot_copy(src_slot, dst_slot);
    if (cold_code_ready()) pt_slot_copy(src_slot, dst_slot);
    dst->nam1_cap_idx = DSP_CAP_NONE;
    dst->nam2_cap_idx = prev_nam2_cap;
    dst->cab1_ir_idx  = CAB_IR_NONE;
    dst->cab2_ir_idx  = prev_cab2_ir;

    if (src_nam1 < DSP_CAP_POOL_SIZE && CAP_POOL[src_nam1].valid == CAP_VALID_MAGIC) {
        uint8_t cap1 = alloc_cap_idx(dst_slot, 0, DSP_CAP_NONE);
        CAP_POOL[cap1] = CAP_POOL[src_nam1];
        dst->nam1_cap_idx = cap1;
    }
    if (src_nam2 < DSP_CAP_POOL_SIZE && CAP_POOL[src_nam2].valid == CAP_VALID_MAGIC) {
        uint8_t cap2 = alloc_cap_idx(dst_slot, 1, src_nam2);
        CAP_POOL[cap2] = CAP_POOL[src_nam2];
        dst->nam2_cap_idx = cap2;
    } else {
        dst->nam2_cap_idx = DSP_CAP_NONE;
    }
    if (ir_entry_usable(src_cab1)) {
        uint8_t ir1 = alloc_ir_idx(dst_slot, 0, CAB_IR_NONE);
        IR_POOL[ir1] = IR_POOL[src_cab1];
        dst->cab1_ir_idx = ir1;
        if (src_tail && src_tail_idx < CAB_IR_POOL_SIZE) {
            uint8_t t = alloc_ir_idx(dst_slot, 1, src_tail_idx);
            IR_POOL[t] = IR_POOL[src_tail_idx];
            IR_POOL[t].name[23]   = (char)ir1;
            IR_POOL[ir1].name[23] = (char)t;
            dst->cab2_ir_idx = t;
        } else if (IR_POOL[ir1].valid == IR_LONG_MAGIC) {
            IR_POOL[ir1].valid    = IR_VALID_MAGIC;
            IR_POOL[ir1].name[23] = 0;
        }
    }
    if (src_tail) {
        /* CAB 2 entry already holds the long IR's second half */
    } else if (src_cab2 < CAB_IR_POOL_SIZE && IR_POOL[src_cab2].valid == IR_VALID_MAGIC) {
        uint8_t ir2 = alloc_ir_idx(dst_slot, 1, src_cab2);
        IR_POOL[ir2] = IR_POOL[src_cab2];
        dst->cab2_ir_idx = ir2;
    } else {
        dst->cab2_ir_idx = CAB_IR_NONE;
    }
    dst->valid = SLOT_VALID_MAGIC;
    return 1;
}

int dsp_write_slot_state(int slot, float gain, float bass, float mid, float treble, float volume,
                         uint8_t color_idx, uint8_t route_mode,
                         const uint8_t order[FX_NUM_BLOCKS], const fx_block_t fx[FX_NUM_BLOCKS],
                         const uint8_t *lanes_opt, const split_cfg_t *split_opt,
                         const cab_mic_cfg_t *mics_opt, int defer_live) {
    if (slot < 0 || slot >= DSP_NUM_SLOTS) return 0;
    /* Validate exact permutation of 0..FX_NUM_BLOCKS-1 */
    uint16_t seen = 0u;
    for (int i = 0; i < FX_NUM_BLOCKS; i++) {
        if (order[i] >= FX_NUM_BLOCKS) return 0;
        seen |= (uint16_t)(1u << order[i]);
    }
    if (seen != ((1u << FX_NUM_BLOCKS) - 1u)) return 0;

    preset_slot_t *s = &SLOTS[slot];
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
            g_dsp.chain_order[i] = s->chain_order[i];
            g_dsp.fx[i]          = s->fx[i];
            if (lanes_opt) g_dsp.block_lane[i] = s->block_lane[i];
        }
        dsp_sync_legacy_knobs_to_fx();
    }
    s->valid = SLOT_VALID_MAGIC;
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
        if (mix_changed) {
            preset_slot_t *s = &SLOTS[g_dsp.active_slot];
            if (ir_entry_usable(s->cab1_ir_idx)) {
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

int dsp_restore_saved_slot_records(uint8_t *sector0, uint32_t flash_pool_off, int slot) {
    if (slot < 0 || slot >= DSP_NUM_SLOTS) return 0;
    const struct { const void *addr; uint32_t len; } recs[5] = {
        { &SLOTS[slot],         sizeof(preset_slot_t) },
        { &FX_TONE_SLOTS[slot], sizeof(fx_tone_cfg_t) },
        { &EQ_CUT_SLOTS[slot],  sizeof(eq_cut_cfg_t) },
        { &KNOB_SLOTS[slot],    sizeof(knob_map_t) },
        { &EQ_SLOTS[slot],      sizeof(eq_ext_cfg_t) },
    };
    for (int i = 0; i < 5; i++) {
        uint32_t rel = (uint32_t)((uintptr_t)recs[i].addr - 0x20248000u);
        if (!qspi_ro_read(flash_pool_off + rel, sector0 + rel, recs[i].len)) return 0;
    }
    /* The display name is not an edit: PRESET_SET_NAME stores it at once, draft or not. */
    uint32_t name_rel = (uint32_t)((uintptr_t)SLOTS[slot].name - 0x20248000u);
    memcpy(sector0 + name_rel, SLOTS[slot].name, sizeof(SLOTS[slot].name));
    return 1;
}

const char *dsp_slot_name(int slot) {
    if (slot < 0 || slot >= DSP_NUM_SLOTS || SLOTS[slot].valid != SLOT_VALID_MAGIC) return NULL;
    return SLOTS[slot].name;
}

int dsp_set_slot_name(int slot, const char *name) {
    if (slot < 0 || slot >= DSP_NUM_SLOTS || SLOTS[slot].valid != SLOT_VALID_MAGIC) return 0;
    copy_name(SLOTS[slot].name, name);
    return 1;
}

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
    if (slot < 0 || slot >= DSP_NUM_SLOTS) return 0;
    const preset_slot_t *s = &SLOTS[slot];
    if (s->valid != SLOT_VALID_MAGIC) return 0;
    if (bytes_differ(&g_dsp.gain, &s->gain, sizeof(float)) || bytes_differ(&g_dsp.bass, &s->bass, sizeof(float)) ||
        bytes_differ(&g_dsp.mid, &s->mid, sizeof(float)) || bytes_differ(&g_dsp.treble, &s->treble, sizeof(float)))
        return 1;
    if (!g_dsp.vol_follow_knob && bytes_differ(&g_dsp.volume, &s->volume, sizeof(float))) return 1;
    if (g_dsp.color_idx != s->color_idx || g_dsp.route_mode != s->route_mode) return 1;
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
    knob_map_t k;
    if (KNOB_SLOTS[slot].magic == KNOB_MAP_MAGIC) knob_map_validate(&k, &KNOB_SLOTS[slot]);
    else knob_map_default(&k);
    return bytes_differ(&g_dsp.knobs, &k, sizeof(k)) ||
           bytes_differ(&g_dsp.eq_ext, &EQ_SLOTS[slot], sizeof(eq_ext_cfg_t)) ||
           bytes_differ(&g_dsp.eq_cut, &EQ_CUT_SLOTS[slot], sizeof(eq_cut_cfg_t)) ||
           bytes_differ(&g_dsp.fx_tone, &FX_TONE_SLOTS[slot], sizeof(fx_tone_cfg_t)) ||
           bytes_differ(&g_dsp.mtap, &MTAP_SLOTS[slot], sizeof(mtap_cfg_t));
}

static void eq_cut_default(eq_cut_cfg_t *c) {
    c->magic    = EQ_CUT_MAGIC;
    c->lo_cc    = EQ_CUT_LO_OFF;
    c->hi_cc    = EQ_CUT_HI_OFF;
    c->reserved = 0u;
}

void dsp_set_eq_cut(int slot_or_live, uint8_t lo_cc, uint8_t hi_cc) {
    eq_cut_cfg_t c;
    eq_cut_default(&c);
    c.lo_cc = lo_cc & 0x7Fu;
    c.hi_cc = hi_cc & 0x7Fu;
    if (slot_or_live >= 0 && slot_or_live < DSP_NUM_SLOTS) {
        EQ_CUT_SLOTS[slot_or_live] = c;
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
        c.dly_lo_cc = cfg->dly_lo_cc & 0x7Fu;
        c.dly_hi_cc = cfg->dly_hi_cc & 0x7Fu;
        c.rev_lo_cc = cfg->rev_lo_cc & 0x7Fu;
        c.rev_hi_cc = cfg->rev_hi_cc & 0x7Fu;
        c.flags     = cfg->flags & 0x7Fu;
    }
    if (slot_or_live >= 0 && slot_or_live < DSP_NUM_SLOTS) {
        FX_TONE_SLOTS[slot_or_live] = c;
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
    c.flags &= MTAP_FLAG_FREE;
    for (uint32_t t = 0; t < MTAP_TAPS; t++) {
        c.tap[t].time_hi &= 0x7Fu; c.tap[t].time_lo &= 0x7Fu;
        c.tap[t].fb_cc &= 0x7Fu; c.tap[t].pan_cc &= 0x7Fu; c.tap[t].lvl_cc &= 0x7Fu;
    }
    if (c.block >= FX_NUM_BLOCKS) c.block = MTAP_BLOCK_NONE;
    mtap_cfg_t *dst = (slot_or_live >= 0 && slot_or_live < DSP_NUM_SLOTS) ? &MTAP_SLOTS[slot_or_live] : &g_dsp.mtap;
    if (dst->magic != MTAP_MAGIC) mtap_cfg_default(dst);
    /* one unit per block: a block moving to the other unit leaves its old one */
    if (c.block != MTAP_BLOCK_NONE && dst->u[unit ^ 1u].block == c.block) dst->u[unit ^ 1u].block = MTAP_BLOCK_NONE;
    dst->u[unit] = c;
    if (dst != &g_dsp.mtap && (uint8_t)slot_or_live == g_dsp.active_slot) g_dsp.mtap = *dst;
}

COLD_TEXT void dsp_get_mtap(int slot_or_live, mtap_cfg_t *out) {
    const mtap_cfg_t *src = (slot_or_live >= 0 && slot_or_live < DSP_NUM_SLOTS) ? &MTAP_SLOTS[slot_or_live] : &g_dsp.mtap;
    if (src->magic == MTAP_MAGIC) *out = *src;
    else mtap_cfg_default(out);
}

/* ---- Tempo (v1.3.52) ---- */
COLD_TEXT void dsp_set_tempo_div(int slot_or_live, uint8_t block, uint8_t div) {
    if (block >= FX_NUM_BLOCKS) return;
    div = tempo_div_valid(div);
    if (slot_or_live >= 0 && slot_or_live < DSP_NUM_SLOTS) {
        tempo_cfg_t t;
        tempo_slot_read(slot_or_live, &t);
        t.div[block] = div;
        TEMPO_SLOTS[slot_or_live] = t;
        if ((uint8_t)slot_or_live == g_dsp.active_slot) g_dsp.tempo.div[block] = div;
    } else {
        g_dsp.tempo.div[block] = div;
    }
}

COLD_TEXT void dsp_set_bpm(uint16_t bpm_x10) { g_dsp.bpm_x10 = tempo_clamp_x10(bpm_x10); }

/* What a block of category cat follows: its Delay Time, Mod Rate or Mod 2 Rate. */
COLD_TEXT static uint8_t tempo_kind(uint8_t cat) {
    return (cat == FXCAT_DELAY) ? (uint8_t)TEMPO_KIND_DELAY : (cat == FXCAT_MOD) ? (uint8_t)TEMPO_KIND_MOD
         : (cat == FXCAT_MOD2) ? (uint8_t)TEMPO_KIND_MOD2 : (uint8_t)TEMPO_KIND_NONE;
}

/* Recomputed from scratch each time, so a model change, the SDRAM delays or a BPM change are all
 * followed without any of them having to remember tempo sync. */
COLD_TEXT int dsp_tempo_apply(void) {
    int changed = 0;
    const int sdram = fx_delay_sdram_ready();
    for (uint8_t b = 0; b < FX_NUM_BLOCKS; b++) {
        uint8_t div = g_dsp.tempo.div[b];
        if (div == TEMPO_FREE) continue;
        uint8_t model = g_dsp.fx[b].model;
        uint8_t kind = tempo_kind(fx_effective_cat(b, model));
        if (kind == TEMPO_KIND_NONE) continue; /* the slot holds another effect now: nothing to follow */
        uint8_t p0 = tempo_block_p0(kind, fx_sub_model(model), sdram, div, g_dsp.bpm_x10);
        if (g_dsp.fx[b].p[0] != p0) { g_dsp.fx[b].p[0] = p0; changed = 1; }
    }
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
        if (tempo_kind(fx_effective_cat(b, model)) != TEMPO_KIND_DELAY) continue;
        uint8_t p0 = tempo_block_p0(TEMPO_KIND_DELAY, fx_sub_model(model), sdram, TEMPO_QUARTER, bpm_x10);
        if (g_dsp.fx[b].p[0] != p0) { g_dsp.fx[b].p[0] = p0; changed = 1; }
    }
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

void knob_map_to_wire(const knob_map_t *m, uint8_t wire[KNOB_MAP_WIRE]) {
    for (uint32_t i = 0; i < KNOB_LAYERS * KNOB_COUNT; i++) {
        knob_target_t t = knob_map_get(m, (uint8_t)(i / KNOB_COUNT), (uint8_t)(i % KNOB_COUNT));
        int ok = knob_target_valid(t.block, t.pidx);
        wire[i * 2u]      = ok ? t.block : KNOB_BUILTIN;
        wire[i * 2u + 1u] = ok ? t.pidx : 0u;
    }
}

void knob_map_main_to_wire(const knob_map_t *m, uint8_t wire[4]) {
    for (uint32_t l = 0; l < KNOB_LAYERS; l++) {
        knob_target_t t = knob_map_get(m, (uint8_t)l, 3u);
        int ok = knob_target_valid(t.block, t.pidx);
        wire[l * 2u]      = ok ? t.block : KNOB_BUILTIN;
        wire[l * 2u + 1u] = ok ? t.pidx : 0u;
    }
}

COLD_TEXT void dsp_set_knob_map(int slot_or_live, const knob_map_t *m) {
    if (slot_or_live >= 0 && slot_or_live < DSP_NUM_SLOTS) {
        KNOB_SLOTS[slot_or_live] = *m;
        if ((uint8_t)slot_or_live == g_dsp.active_slot) g_dsp.knobs = *m;
    } else {
        g_dsp.knobs = *m; /* live edit of the active preset; kept on Save */
    }
}

/* Pedal Bass / Mid / Treble on a multi-band EQ (v1.3.7): the 3-band parametric's knob sets its band's
 * gain (fully left -12 dB, noon 0 dB, fully right +12 dB); on the 10-band graphic / parametric each knob
 * moves its group of bands (lowest 3, middle 4, highest 3 by frequency) together from where they were
 * when the turn started, so the curve keeps its shape. Only while a knob turns: SDRAM code. */
COLD_TEXT int dsp_eq_knob(uint8_t knob, float pos, int fresh) {
    uint8_t m = fx_sub_model(g_dsp.fx[FX_EQ].model);
    if (m < 4u || m > 6u || knob > 2u) return 0;
    eq_ext_cfg_t cfg = g_dsp.eq_ext;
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
    dsp_set_eq_ext(0x7F, &cfg);
    return 1;
}

void dsp_set_eq_ext(int slot_or_live, const eq_ext_cfg_t *cfg) {
    if (!cfg) return;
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
    if (slot_or_live >= 0 && slot_or_live < DSP_NUM_SLOTS) {
        EQ_SLOTS[slot_or_live] = clean;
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
    for (int i = 0; i < 16; i++) g_dsp.ext_slots[i] = slots[i] & 0x0Fu;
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
    }
    if (next_cat == FXCAT_REVERB && prev_cat == FXCAT_REVERB && prev_m != m) {
        uint8_t inst = g_time_inst[block];
        if (inst != TIME_INST_NONE) fx_reverb_request_clear((int)inst);
    }
    /* If switching CAB 1 / CAB 2 back to Custom (0), reload this slot's custom IR if present! */
    if ((block == FX_CAB1 || block == FX_CAB2) && m == CAB_MODEL_CUSTOM) {
        preset_slot_t *s = &SLOTS[g_dsp.active_slot];
        int unit = (block == FX_CAB1) ? 0 : 1;
        uint8_t ir_idx = (unit == 0) ? s->cab1_ir_idx : s->cab2_ir_idx;
        if (ir_entry_usable(ir_idx)) {
            load_ir_entry(unit, ir_idx);
        }
    }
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
    for (int i = 0; i < DSP_NUM_SLOTS; i++) {
        if (SLOTS[i].valid == SLOT_VALID_MAGIC) mask |= (uint16_t)(1u << i);
    }
    return mask;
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
        g_out_lim_g = 1.0f;
        g_out_lim_hold = 0u;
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
    if (slot < 0 || slot >= DSP_NUM_SLOTS) return 0;
    const preset_slot_t *s = &SLOTS[slot];
    if (s->valid != SLOT_VALID_MAGIC) return 0;

    if (kind == 0u || kind == 1u) {
        uint8_t idx = (kind == 0u) ? s->nam1_cap_idx : s->nam2_cap_idx;
        if (idx >= DSP_CAP_POOL_SIZE || CAP_POOL[idx].valid != CAP_VALID_MAGIC) return 0;
        if (flags_out) *flags_out = 0x01u;
        if (len_out)   *len_out   = (uint32_t)(DSP_A2LITE_WEIGHTS * sizeof(float));
        if (name_out)  { memcpy(name_out, CAP_POOL[idx].name, 23u); name_out[23] = '\0'; }
        return 1;
    }
    if (kind == 2u) {
        uint8_t idx = s->cab1_ir_idx;
        if (idx >= CAB_IR_POOL_SIZE) return 0;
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
        if (idx >= CAB_IR_POOL_SIZE || IR_POOL[idx].valid != IR_VALID_MAGIC) return 0;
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
    if (!dst || len == 0u || len > 256u || slot < 0 || slot >= DSP_NUM_SLOTS) return 0;
    const preset_slot_t *s = &SLOTS[slot];
    if (s->valid != SLOT_VALID_MAGIC) return 0;

    if (kind == 0u || kind == 1u) {
        uint8_t idx = (kind == 0u) ? s->nam1_cap_idx : s->nam2_cap_idx;
        uint32_t total = (uint32_t)(DSP_A2LITE_WEIGHTS * sizeof(float));
        if (idx >= DSP_CAP_POOL_SIZE || CAP_POOL[idx].valid != CAP_VALID_MAGIC) return 0;
        if (off >= total || len > total - off) return 0;
        memcpy(dst, ((const uint8_t *)CAP_POOL[idx].weights) + off, len);
        return 1;
    }
    if (kind == 2u) {
        uint8_t idx = s->cab1_ir_idx;
        if (idx >= CAB_IR_POOL_SIZE) return 0;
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
        if (idx >= CAB_IR_POOL_SIZE || IR_POOL[idx].valid != IR_VALID_MAGIC) return 0;
        if (off >= half || len > half - off) return 0;
        memcpy(dst, ((const uint8_t *)IR_POOL[idx].pcm) + off, len);
        return 1;
    }
    return 0;
}

void dsp_init(void) {
    memset(&g_dsp, 0, sizeof(g_dsp));
    for (int i = 0; i < DSP_NUM_SLOTS; i++) {
        SLOTS[i].valid = 0;
        fx_eq_ext_default(&EQ_SLOTS[i]);
        knob_map_default(&KNOB_SLOTS[i]);
        eq_cut_default(&EQ_CUT_SLOTS[i]);
        fx_tone_default(&FX_TONE_SLOTS[i]);
        mtap_cfg_default(&MTAP_SLOTS[i]);
    }
    eq_cut_default(&g_dsp.eq_cut);
    fx_set_eq_cut(g_dsp.eq_cut.lo_cc, g_dsp.eq_cut.hi_cc);
    fx_tone_default(&g_dsp.fx_tone);
    fx_set_tone_cfg(&g_dsp.fx_tone);
    mtap_cfg_default(&g_dsp.mtap);
    tempo_init_all();
    if (cold_code_ready()) pt_init(); /* no per-type memory (v1.3.55) */
    fx_eq_ext_default(&g_dsp.eq_ext);
    knob_map_default(&g_dsp.knobs);
    for (int i = 0; i < DSP_CAP_POOL_SIZE; i++) CAP_POOL[i].valid = 0;
    for (uint32_t i = 0u; i < CAB_IR_POOL_SIZE; i++) IR_POOL[i].valid = 0;
    fx_init();
    amp_sim_init();
    cab_ir_init();
    freeze_init();
    tuner_init();
    for (int u = 0; u < 2; u++) {
        if (!g_nam_dly[u] && sdram_ok()) {
            g_nam_dly[u] = (float *)sdram_alloc(NAM_ALIGN_BUF_LEN * sizeof(float));
        }
        g_nam_dly_wr[u] = 0u;
        g_nam_dly_slew[u] = 0.0f;
    }
    nam_align_reset_all();
    hdr_adc_reset(&g_hdr_adc);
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
    g_out_lim_ceil           = 0.89125f;
    g_out_lim_g              = 1.0f;
    g_out_lim_hold           = 0u;
    g_meter_lim_min_g        = 1.0f;
    g_dsp.trails_en          = 1u; /* Default ON: true Delay & Reverb spillover + gapless switching! */
    g_dsp.tuner_hold_en      = 1u; /* Default ON: hold Stomp 3.0s runs stomp_hold_action */
    g_dsp.tuner_mute         = 1u; /* Default ON: silent tuning (CC 32 = 0 to hear guitar while tuning) */
    g_dsp.stomp_hold_action  = 0u; /* Default: 0 = Tuner, 1 = Bypass (CC 34) */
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
    g_bypass_slew   = 0.0f;
    for (int k = 0; k < 6; k++) g_out_w[k] = 1.0f;
    for (int k = 0; k < FX_TIME_INSTANCES; k++) {
        g_last_dly_cfg[k] = (fx_block_t){ 0, 1, { 84, 46, 36, 72 } };
        g_last_rev_cfg[k] = (fx_block_t){ 0, 0, { 62, 54, 34, 96 } };
    }

    /* Factory captures and slot loads live in SDRAM. With no external memory the
     * pedal still passes audio; it just has no NAM until a later boot. */
    if (cold_code_ready() && dsp_load_namb_to_slot(0, (const void *)DEFAULT_NAMB_ADDR, DEFAULT_NAMB_SIZE, "Factory A2-Lite")) {
        /* Slot 1 (Lead Boost, Red): Gate + TS808 Overdrive -> NAM A2-Lite -> EQ -> Stereo Delay + Reverb! */
        dsp_load_raw_weights_unit(1, 0, CAP_POOL[0].weights, DSP_A2LITE_WEIGHTS, "Lead Boost");
        SLOTS[1].gain = 0.72f; SLOTS[1].bass = 0.55f; SLOTS[1].mid = 0.65f; SLOTS[1].treble = 0.62f;
        SLOTS[1].volume = 0.50f; SLOTS[1].color_idx = 2; /* Red */
        SLOTS[1].fx[FX_GATE].enabled   = 1u;
        SLOTS[1].fx[FX_DRIVE].enabled  = 1u;
        SLOTS[1].fx[FX_DELAY].enabled  = 1u;
        SLOTS[1].fx[FX_REVERB].enabled = 1u;

        /* Slot 2 (Ambient Clean, Blue): Comp -> NAM A2-Lite -> EQ -> Stereo Chorus -> Stereo Delay + Reverb! */
        dsp_load_raw_weights_unit(2, 0, CAP_POOL[0].weights, DSP_A2LITE_WEIGHTS, "Ambient Stereo");
        SLOTS[2].gain = 0.42f; SLOTS[2].bass = 0.62f; SLOTS[2].mid = 0.42f; SLOTS[2].treble = 0.68f;
        SLOTS[2].volume = 0.55f; SLOTS[2].color_idx = 1; /* Blue */
        SLOTS[2].fx[FX_COMP].enabled   = 1u;
        SLOTS[2].fx[FX_MOD].enabled    = 1u;
        SLOTS[2].fx[FX_DELAY].enabled  = 1u;
        SLOTS[2].fx[FX_REVERB].enabled = 1u;

        /* Slot 3 (Crunch Rhythm, Yellow): Gate + Klon Boost -> NAM A2-Lite -> EQ (so 4-step A/B/C/D works out of box!) */
        dsp_load_raw_weights_unit(3, 0, CAP_POOL[0].weights, DSP_A2LITE_WEIGHTS, "Crunch Rhythm");
        SLOTS[3].gain = 0.60f; SLOTS[3].bass = 0.58f; SLOTS[3].mid = 0.60f; SLOTS[3].treble = 0.60f;
        SLOTS[3].volume = 0.52f; SLOTS[3].color_idx = 3; /* Yellow */
        SLOTS[3].fx[FX_GATE].enabled   = 1u;
        SLOTS[3].fx[FX_DRIVE].enabled  = 1u;
        SLOTS[3].fx[FX_DRIVE].model    = 1u; /* Klon Centaur */

        dsp_select_slot(0);
    }
}

static void run_nam_block(int unit, float l[DSP_BLOCK_SIZE], float r[DSP_BLOCK_SIZE], const fx_block_t *b) {
    float in_g  = input_gain_curve((float)b->p[0] * (1.0f / 127.0f));
    float out_g = (float)b->p[1] * (2.0f / 127.0f);
    float mix   = (float)b->p[2] * (1.0f / 127.0f);
    float dry_m = 1.0f - mix;
    uint8_t dly_cc = b->p[3] & 0x7Fu;

    for (int i = 0; i < DSP_BLOCK_SIZE; i++) {
        g_nam_in[i] = 0.5f * (l[i] + r[i]) * in_g;
    }
    const float *in_ptrs[1] = { g_nam_in };
    float *out_ptrs[1] = { g_nam_out };
    nam_a2lite_process(&g_inst[unit], in_ptrs, out_ptrs, DSP_BLOCK_SIZE);
    nam_dcb_run(&g_nam_dcb[unit & 1], g_nam_out, DSP_BLOCK_SIZE);

    float *dbuf = g_nam_dly[unit & 1];
    float target_d = 0.0f;
    if (dly_cc > 0u) {
        if (dly_cc <= 80u) {
            /* 0.00 .. 5.00 ms fine phase align (exact 3.0 samples = 0.0625 ms per step) */
            target_d = (float)dly_cc * 3.0f;
        } else {
            /* 5.74 .. 40.00 ms Haas / ADT doubling (up to 1920 samples @ 48 kHz) */
            target_d = 240.0f + ((float)(dly_cc - 80u) * (1680.0f / 47.0f));
        }
    }

    if (dbuf && (dly_cc > 0u || g_nam_dly_slew[unit & 1] > 0.05f)) {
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
            float w     = (s0 + frac * (s1 - s0)) * out_g * mix;
            l[i] = l[i] * dry_m + w;
            r[i] = r[i] * dry_m + w;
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
            float w = g_nam_out[i] * out_g * mix;
            l[i] = l[i] * dry_m + w;
            r[i] = r[i] * dry_m + w;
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

static inline int cat_is_time_fx(uint8_t cat) {
    return cat == FXCAT_DELAY || cat == FXCAT_REVERB;
}

/* Blocks whose sound doesn't depend on input level, so a gain can move across them. */
static inline int block_is_linear(uint8_t blk, uint8_t cat) {
    return blk == FX_CAB1 || blk == FX_CAB2 || cat == FXCAT_EQ || cat == FXCAT_MOD || cat == FXCAT_MOD2
        || cat_is_time_fx(cat);
}

static void append_lane(uint8_t *seq, int *n, const uint8_t *ord, const uint8_t *lanes, int lane) {
    for (int step = 0; step < FX_NUM_BLOCKS; step++) {
        uint8_t blk = ord[step];
        if (blk < FX_NUM_BLOCKS && (lane < 0 || lanes[blk] == lane)) seq[(*n)++] = blk;
    }
}

/* Can the preset volume be applied just before the first Delay/Reverb instead of at the output?
 * Yes when every enabled block processed from there on is linear: the steady sound is then the
 * same, and Delay/Reverb tails keep the volume of the preset that made them across a preset
 * switch (with the volume at the output, a tail took the NEW preset's volume: up to +20 dB).
 * Processing order is PRE, A, B, POST in split mode (A before B is conservative). */
static int volume_before_time_fx(const fx_block_t *fx, const uint8_t *ord, const uint8_t *lanes,
                                 const split_cfg_t *sp) {
    uint8_t seq[FX_NUM_BLOCKS];
    int n = 0;
    if (!sp->enabled) {
        append_lane(seq, &n, ord, lanes, -1);
    } else {
        append_lane(seq, &n, ord, lanes, LANE_PRE);
        append_lane(seq, &n, ord, lanes, LANE_A);
        append_lane(seq, &n, ord, lanes, LANE_B);
        append_lane(seq, &n, ord, lanes, LANE_POST);
    }
    int seen_time = 0;
    for (int i = 0; i < n; i++) {
        uint8_t blk = seq[i];
        uint8_t cat = fx_effective_cat(blk, fx[blk].model);
        if (cat_is_time_fx(cat)) {
            seen_time = 1;
        } else if (seen_time && fx[blk].enabled && !block_is_linear(blk, cat)) {
            return 0;
        }
    }
    return seen_time;
}

static inline void apply_env(float bl[DSP_BLOCK_SIZE], float br[DSP_BLOCK_SIZE], const float env[DSP_BLOCK_SIZE]) {
    for (int i = 0; i < DSP_BLOCK_SIZE; i++) {
        bl[i] *= env[i];
        br[i] *= env[i];
    }
}

static void run_block_dsp(uint8_t blk, float bl[DSP_BLOCK_SIZE], float br[DSP_BLOCK_SIZE],
                          const fx_block_t *fb, uint8_t nam1_ok, uint8_t nam2_ok,
                          const float pre_env[DSP_BLOCK_SIZE], int *pre_applied) {
    uint8_t cat = fx_effective_cat(blk, fb->model);

    /* Pre-trails stage RIGHT BEFORE the first Delay / Reverb: the preset-switch fade (so no click
     * ever enters Delay/Reverb and their tails ring on untouched) times the preset volume when it
     * is applied here (volume_before_time_fx). */
    if (!(*pre_applied) && cat_is_time_fx(cat)) {
        apply_env(bl, br, pre_env);
        *pre_applied = 1;
    }

    uint8_t inst = (blk < FX_NUM_BLOCKS) ? g_time_inst[blk] : TIME_INST_NONE;
    if (cat_is_time_fx(cat) || cat == FXCAT_PITCH) {
        if (inst == TIME_INST_NONE) return; /* a third Delay / Reverb / Pitch: no memory for it */
    }

    if (!fb->enabled) {
        /* True Delay & Reverb Spillover / Trails: let previous preset's tails ring out naturally! */
        if (g_dsp.trails_en) {
            if (cat == FXCAT_DELAY && fx_delay_has_tail(inst)) {
                fx_process_delay_trails(inst, bl, br, &g_last_dly_cfg[inst], 0);
            } else if (cat == FXCAT_REVERB && fx_reverb_has_tail(inst)) {
                fx_process_reverb_trails(inst, bl, br, &g_last_rev_cfg[inst], 0);
            }
        }
        /* A Feedbacker switched off mid-howl fades out instead of cutting off with a click */
        if (cat == FXCAT_FEEDBACK && feedback_ringing(fx_slot_index(blk))) {
            feedback_process(fx_slot_index(blk), bl, br, fb, 0);
        }
        /* A Pitch Glide switched off glides back to unison, then keeps its ring fresh */
        if (cat == FXCAT_PITCH && fx_sub_model(fb->model) == 7u) {
            fx_process_pitch(fx_slot_index(blk), inst, bl, br, fb);
        }
        return;
    }

    if (blk == FX_NAM1) {
        if (fb->model >= 1u) {
            amp_sim_process(0, bl, br, fb);
        } else if (nam1_ok && nam_engine_playable(g_nam1_eng)) {
            run_nam_block((int)g_nam1_eng, bl, br, fb);
        }
        return;
    }
    if (blk == FX_NAM2) {
        if (fb->model >= 1u) {
            amp_sim_process(1, bl, br, fb);
        } else if (nam2_ok && nam_engine_playable(g_nam2_eng)) {
            run_nam_block((int)g_nam2_eng, bl, br, fb);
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
    case FXCAT_FILTER: fx_process_filter(sidx, bl, br, fb); break;
    case FXCAT_DRIVE:  fx_process_drive(sidx, bl, br, fb); break;
    case FXCAT_DRIVE2: fx_process_drive2(sidx, bl, br, fb); break;
    case FXCAT_EQ:     fx_process_eq(sidx, bl, br, fb); break;
    case FXCAT_MOD:    fx_process_mod(sidx, bl, br, fb); break;
    case FXCAT_MOD2:   fx_process_mod2(sidx, bl, br, fb); break;
    case FXCAT_DELAY:
        g_last_dly_cfg[inst] = *fb;
        fx_process_delay_trails(inst, bl, br, fb, g_dsp.bypass ? 0 : 1);
        break;
    case FXCAT_REVERB:
        g_last_rev_cfg[inst] = *fb;
        fx_process_reverb_trails(inst, bl, br, fb, g_dsp.bypass ? 0 : 1);
        break;
    case FXCAT_ACOUSTIC:
        acoustic_process(sidx, bl, br, fb);
        break;
    case FXCAT_FREEZE:
        freeze_process(bl, br, fb);
        break;
    case FXCAT_FEEDBACK:
        feedback_process(sidx, bl, br, fb, 1);
        break;
    default: break;
    }
}

/* One block of the chain; the block OpenRig's EQ graph shows (spectrum.h) is captured around it,
 * and active blocks record their post-block output peak for live per-block chain meters (v1.3.59). */
static __attribute__((noinline)) void run_single_block(uint8_t blk, float bl[DSP_BLOCK_SIZE], float br[DSP_BLOCK_SIZE],
                             const fx_block_t *fb, uint8_t nam1_ok, uint8_t nam2_ok,
                             const float pre_env[DSP_BLOCK_SIZE], int *pre_applied) {
    if (blk != g_spec_block || !ext_itcm_ready()) {
        run_block_dsp(blk, bl, br, fb, nam1_ok, nam2_ok, pre_env, pre_applied);
    } else {
        spectrum_capture(0, bl, br, DSP_BLOCK_SIZE);
        run_block_dsp(blk, bl, br, fb, nam1_ok, nam2_ok, pre_env, pre_applied);
        spectrum_capture(1, bl, br, DSP_BLOCK_SIZE);
    }
    if (fb->enabled && blk < FX_NUM_BLOCKS) {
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

/* Output modes (v1.3.51, out_route.h): amp share of USB L/R and Headphones L/R, and the
 * Headphones level (0 = Off), for the live preset. Slewed per sample in process_48_frames. */
COLD_TEXT static void out_targets(float t[6]) {
    uint8_t b = g_dsp.route_mode;
    uint8_t hp = out_route_effective(b, OUT_HP, g_dsp.out_hp_g);
    uint8_t usb = out_route_effective(b, OUT_USB, g_dsp.out_usb_g);
    out_mode_wet(usb, &t[0], &t[1]);
    out_mode_wet(hp, &t[2], &t[3]);
    t[4] = (hp == OUT_OFF) ? 0.0f : 1.0f;
    t[5] = (usb == OUT_OFF) ? 0.0f : 1.0f;
}

static void process_48_frames(const float in_mono[DSP_BLOCK_SIZE], const float dry_mono[DSP_BLOCK_SIZE],
                              float *dac_l, float *dac_r, const float *hold_env) {
    uint32_t t0 = board_cycles();

    /* During SW_PREWARM / SW_FADEOUT, keep running the OLD preset smoothly until exact 0.0! */
    int use_old = (g_sw_state == SW_PREWARM || g_sw_state == SW_FADEOUT);
    /* While the new preset is put in place its chain is half-set: only the tails run (output at 0.0) */
    int committing = (g_sw_state == SW_COMMIT);
    const fx_block_t  *fx_arr   = use_old ? g_aud_fx    : g_dsp.fx;
    const uint8_t     *ord_arr  = use_old ? g_aud_order : g_dsp.chain_order;
    const uint8_t     *lane_arr = use_old ? g_aud_lanes : g_dsp.block_lane;
    const split_cfg_t *sp       = use_old ? &g_aud_split : &g_dsp.split;
    uint8_t nam1_ok             = use_old ? g_aud_nam1_ready : g_dsp.nam1_ready;
    uint8_t nam2_ok             = use_old ? g_aud_nam2_ready : g_dsp.nam2_ready;
    float out_gain_tgt          = use_old ? g_aud_out_gain   : master_vol_curve(g_dsp.volume);

    /* Switch fade (sw_fade.h): down on SW_FADEOUT, held at 0.0 while committing / holding, up
     * otherwise (SW_PREWARM included, so a fade-in cut short by the next switch still finishes). */
    float fade_env[DSP_BLOCK_SIZE];
    int do_pre_fade = 0;
    int hit_zero_end = 0;
    if (g_sw_state != SW_IDLE) {
        uint8_t st = g_sw_state;
        sw_fade_dir_t dir = (st == SW_FADEOUT) ? SW_FADE_DOWN
                          : (st == SW_COMMIT || st == SW_HOLDZERO) ? SW_FADE_ZERO : SW_FADE_UP;
        int at_end = sw_fade_block(&g_sw_t, dir, fade_env, DSP_BLOCK_SIZE);
        do_pre_fade = 1;
        if (st == SW_FADEOUT) {
            hit_zero_end = at_end;
        } else if (st == SW_FADEIN && at_end) {
            g_sw_state = SW_IDLE;
        } else if (st == SW_HOLDZERO) {
            g_sw_fade_pos += DSP_BLOCK_SIZE;
            if (g_sw_fade_pos >= SW_HOLDZERO_SAMPLES && !late_holding()) g_sw_state = SW_FADEIN;
        }
    }

    /* Preset volume, split between the pre-trails stage and the output (product = volume always):
     *   og[i]   volume, slewed (~2.6 ms);
     *   pre[i]  part applied before Delay/Reverb (1.0 when the volume stays at the output);
     *   pre_env = pre * switch fade, applied at the first Delay/Reverb (or at the end if none). */
    float og_env[DSP_BLOCK_SIZE], pre_gain[DSP_BLOCK_SIZE], pre_env[DSP_BLOCK_SIZE];
    {
        float split_tgt = volume_before_time_fx(fx_arr, ord_arr, lane_arr, sp) ? 1.0f : 0.0f;
        float og = g_out_gain_slew, sp_s = g_vol_split_slew;
        for (int i = 0; i < DSP_BLOCK_SIZE; i++) {
            og += 0.008f * (out_gain_tgt - og);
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

    float pk_in = g_dsp.in_peak * 0.92f;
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
                    g_ring_wr++;
                }
            }
            g_dsp.out_peak *= 0.85f;
            uint32_t cyc = board_cycles() - t0;
            g_dsp.last_block_cycles = cyc;
            g_dsp.cpu_pct_x10 = cyc / 600u;
            return;
        }
    }

    /* Smooth clickless bypass slew (0.0 = active rig, 1.0 = clean bypass over ~5 ms) */
    float byp_tgt = g_dsp.bypass ? 1.0f : 0.0f;
    float ow_t[6];
    out_targets(ow_t);
    float byp_s   = g_bypass_slew;
    int run_rig   = (!g_dsp.bypass || byp_s < 0.999f);
    int pre_faded = 0;

    /* Trails off: the commit is clearing the delay memory, sized from the delays as they stand */
    if (!committing || g_dsp.trails_en) assign_time_fx_instances(fx_arr, &g_dsp.mtap);
    fx_set_gate_sidechain(dry_mono);
    if (run_rig && !committing) {
        fx_begin_block();
        if (!sp->enabled) {
            /* Serial Mode: execute all 14 modular blocks in chain_order[0..13] */
            for (int step = 0; step < FX_NUM_BLOCKS; step++) {
                uint8_t blk = ord_arr[step];
                if (blk >= FX_NUM_BLOCKS) continue;
                run_single_block(blk, g_buf_l, g_buf_r, &fx_arr[blk], nam1_ok, nam2_ok,
                                 pre_env, &pre_faded);
            }
        } else {
            /* 2-Path Parallel Split Mode:
             *   1. LANE_PRE (can be empty -> Split starts right at Guitar IN!)
             *   2. SPLIT (Y-Split or Crossover) -> Path A (g_buf) // Path B (g_pathb)
             *   3. LANE_A on Path A, LANE_B on Path B
             *   4. MERGE (Level A/B, Pan A/B, Phase 180 B, A/B Blend)
             *   5. LANE_POST (can be empty -> Merge rejoins right at OUT!) */
            for (int step = 0; step < FX_NUM_BLOCKS; step++) {
                uint8_t blk = ord_arr[step];
                if (blk < FX_NUM_BLOCKS && lane_arr[blk] == LANE_PRE) {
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
            for (int step = 0; step < FX_NUM_BLOCKS; step++) {
                uint8_t blk = ord_arr[step];
                if (blk < FX_NUM_BLOCKS && lane_arr[blk] == LANE_A) {
                    run_single_block(blk, g_buf_l, g_buf_r, &fx_arr[blk], nam1_ok, nam2_ok,
                                     pre_env, &pre_faded);
                }
            }

            /* Run Path B (bottom lane) */
            int pf_b = pf_split;
            for (int step = 0; step < FX_NUM_BLOCKS; step++) {
                uint8_t blk = ord_arr[step];
                if (blk < FX_NUM_BLOCKS && lane_arr[blk] == LANE_B) {
                    run_single_block(blk, g_pathb_l, g_pathb_r, &fx_arr[blk], nam1_ok, nam2_ok,
                                     pre_env, &pf_b);
                }
            }
            if (pre_faded && !pf_b) apply_env(g_pathb_l, g_pathb_r, pre_env);
            if (pf_b && !pre_faded) apply_env(g_buf_l, g_buf_r, pre_env);
            pre_faded = pre_faded || pf_b;

            /* Merge node: Level A/B, Stereo Pan A/B, Phase 180 B, and A/B Blend (64 = full A + full B) */
            float ga = (sp->level_a == 0u) ? 0.0f : ((float)sp->level_a * (1.0f / 96.0f));
            float gb = (sp->level_b == 0u) ? 0.0f : ((float)sp->level_b * (1.0f / 96.0f));
            if (sp->blend_cc > 64u) {
                ga *= (float)(127u - sp->blend_cc) * (1.0f / 63.0f);
            } else if (sp->blend_cc < 64u) {
                gb *= (float)sp->blend_cc * (1.0f / 64.0f);
            }
            if (sp->flags & 1u) gb = -gb; /* 180 deg phase invert on Path B */

            float pa = (float)sp->pan_a * (1.0f / 127.0f); /* 0=L, 0.5=C, 1=R */
            float pb = (float)sp->pan_b * (1.0f / 127.0f);
            float al_g = ga * ((pa <= 0.5f) ? 1.0f : (2.0f * (1.0f - pa)));
            float ar_g = ga * ((pa >= 0.5f) ? 1.0f : (2.0f * pa));
            float bl_g = gb * ((pb <= 0.5f) ? 1.0f : (2.0f * (1.0f - pb)));
            float br_g = gb * ((pb >= 0.5f) ? 1.0f : (2.0f * pb));

            for (int i = 0; i < DSP_BLOCK_SIZE; i++) {
                float al = g_buf_l[i],   ar = g_buf_r[i];
                float bl = g_pathb_l[i], br = g_pathb_r[i];
                g_buf_l[i] = al * al_g + bl * bl_g;
                g_buf_r[i] = ar * ar_g + br * br_g;
            }

            /* Run Post-Merge shared chain */
            for (int step = 0; step < FX_NUM_BLOCKS; step++) {
                uint8_t blk = ord_arr[step];
                if (blk < FX_NUM_BLOCKS && lane_arr[blk] == LANE_POST) {
                    run_single_block(blk, g_buf_l, g_buf_r, &fx_arr[blk], nam1_ok, nam2_ok,
                                     pre_env, &pre_faded);
                }
            }
        }
        if (!pre_faded) apply_env(g_buf_l, g_buf_r, pre_env);
    } else {
        /* Fully bypassed (the output adds the dry signal back) or committing: only the tails run. */
        for (int i = 0; i < DSP_BLOCK_SIZE; i++) {
            g_buf_l[i] = 0.0f;
            g_buf_r[i] = 0.0f;
        }
        /* Let existing Delay & Reverb tails ring out even when Bypassed (when Trails ON)! */
        if (g_dsp.trails_en) {
            for (int k = 0; k < FX_TIME_INSTANCES; k++) {
                if (fx_delay_has_tail(k))  fx_process_delay_trails(k, g_buf_l, g_buf_r, &g_last_dly_cfg[k], 0);
                if (fx_reverb_has_tail(k)) fx_process_reverb_trails(k, g_buf_l, g_buf_r, &g_last_rev_cfg[k], 0);
            }
        }
    }

    float pk_out = g_dsp.out_peak * 0.92f;
    float blk_out_max = 0.0f;
    int   bad_float = 0;
    const uint8_t lim_en   = g_dsp.out_lim_en;
    const float   lim_ceil = g_out_lim_ceil;
    float         lim_g    = g_out_lim_g;
    uint16_t      lim_hold = g_out_lim_hold;
    float         lim_min  = 1.0f;

    for (int i = 0; i < DSP_BLOCK_SIZE; i++) {
        /* Rest of the volume, applied at the output (pre only reaches 0 at volume 0, where the
         * split is complete and the output gain is exactly VOL_POST_GAIN). */
        float post = (pre_gain[i] > 1e-6f) ? og_env[i] / pre_gain[i] : VOL_POST_GAIN;
        byp_s += 0.015f * (byp_tgt - byp_s); /* ~5 ms smooth bypass crossfade */
        float yl, yr;
        if (run_rig) {
            float wl = g_buf_l[i] * post;
            float wr = g_buf_r[i] * post;
            yl = wl * (1.0f - byp_s) + dry_mono[i] * byp_s;
            yr = wr * (1.0f - byp_s) + dry_mono[i] * byp_s;
        } else {
            /* Tails keep the level they had while the rig was active. */
            yl = dry_mono[i] + g_buf_l[i] * post;
            yr = dry_mono[i] + g_buf_r[i] * post;
        }
        looper_sample(&yl, &yr);
        if (!is_finite_f32(yl) || !is_finite_f32(yr)) {
            yl = 0.0f;
            yr = 0.0f;
            bad_float = 1;
        }
        float al = fast_abs(yl);
        float ar = fast_abs(yr);
        float am = (al > ar) ? al : ar;
        if (lim_en) {
            float g_tgt = (am > lim_ceil) ? (lim_ceil / am) : 1.0f;
            if (g_tgt < lim_g) {
                lim_g += 0.35f * (g_tgt - lim_g); /* ~0.10 ms fast transparent attack */
                lim_hold = 96u;                   /* 2.0 ms peak hold avoids LF ripple */
            } else if (lim_hold > 0u) {
                lim_hold--;
            } else {
                lim_g += 0.00032f * (g_tgt - lim_g); /* ~65 ms smooth release */
            }
            yl *= lim_g;
            yr *= lim_g;
            am *= lim_g;
            if (lim_g < lim_min) lim_min = lim_g;
        }
        if (am > pk_out) pk_out = am;
        if (am > blk_out_max) blk_out_max = am;

        /* Output modes: each output mixes amp and dry per channel (~5 ms slews, no clicks). */
        float d = dry_mono[i];
        for (int k = 0; k < 6; k++) g_out_w[k] += 0.015f * (ow_t[k] - g_out_w[k]);
        if (dac_l) dac_l[i] = limit_clean((d + g_out_w[2] * (yl - d)) * g_out_w[4]);
        if (dac_r) dac_r[i] = limit_clean((d + g_out_w[3] * (yr - d)) * g_out_w[4]);

        float hg = hold_env ? hold_env[i] : g_out_hold_gain;
        int32_t s_l = (int32_t)(limit_clean(d + g_out_w[0] * (yl - d)) * (TX_FULL_SCALE * g_out_w[5] * hg));
        int32_t s_r = (int32_t)(limit_clean(d + g_out_w[1] * (yr - d)) * (TX_FULL_SCALE * g_out_w[5] * hg));

        if ((uint32_t)(g_ring_wr - g_ring_rd) < TX_RING_FRAMES) {
            uint32_t idx = g_ring_wr & TX_RING_MASK;
            g_ring_l[idx] = s_l;
            g_ring_r[idx] = s_r;
            g_ring_wr++;
        }
    }
    if (bad_float) {
        /* Self-heal immediately if any NaN/Inf ever appeared in a filter/FX/amp state! */
        amp_sim_reset_all();
        cab_ir_reset_all();
        fx_reset_state();
        g_xo_lp1_l = g_xo_lp2_l = g_xo_lp1_r = g_xo_lp2_r = 0.0f;
    }
    g_out_lim_g     = lim_g;
    g_out_lim_hold  = lim_hold;
    if (lim_min < g_meter_lim_min_g) g_meter_lim_min_g = lim_min;
    g_bypass_slew   = byp_s;
    g_dsp.out_peak = pk_out;
    if (blk_out_max > g_meter_out_hold) g_meter_out_hold = blk_out_max;

    /* At 0.0 (end of SW_FADEOUT) the new preset is put in place, by dsp_background_step() */
    if (hit_zero_end) {
        gate_handover_take();
        g_sw_state = SW_COMMIT;
        g_cs_step  = 0u;
    }

    uint32_t cyc = board_cycles() - t0;
    g_dsp.last_block_cycles = cyc;
    /* 1 ms @ 600 MHz = 600,000 cycles -> pct_x10 = cyc / 600 */
    g_dsp.cpu_pct_x10 = cyc / 600u;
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

void dsp_process_hw_block(const float hw_l[DSP_BLOCK_SIZE], const float hw_r[DSP_BLOCK_SIZE],
                          float out_l[DSP_BLOCK_SIZE], float out_r[DSP_BLOCK_SIZE]) {
    g_hw_clock_seen = 1;
    float in_blk[DSP_BLOCK_SIZE];
    float usb_l_blk[DSP_BLOCK_SIZE];
    float usb_r_blk[DSP_BLOCK_SIZE];
    float hold_env[DSP_BLOCK_SIZE];
    int hold_unity = out_hold_block(&g_out_hold_gain, g_out_hold_req, hold_env, DSP_BLOCK_SIZE);

    /* Maintain a smooth ~3 ms (144-frame) USB Audio OUT jitter buffer against USB SOF vs PLL4 drift:
     * only slip gently (1 sample/block if > 240, or recenter if runaway > 384) and decay cleanly on empty. */
    uint32_t avail = g_usb_rx_wr - g_usb_rx_rd;
    if (!g_usb_primed) {
        if (avail >= 144u) g_usb_primed = 1u;
        else avail = 0u; /* wait for 3 ms cushion before starting playback */
    }
    if (avail > 384u) {
        g_usb_rx_rd = g_usb_rx_wr - 144u;
        avail = 144u;
        g_usb_out_recentres++;
    } else if (avail > 240u) {
        /* Drop 1 single sample gently to absorb clock drift without audible click */
        g_usb_rx_rd++;
        avail--;
        g_usb_out_slips++;
    }
    if (g_usb_primed && avail < DSP_BLOCK_SIZE) g_usb_out_dry++;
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
            usb_l_blk[i] = g_usb_last_l;
            usb_r_blk[i] = g_usb_last_r;
        }
    }

    if (g_dsp.test_riff) {
        /* Internal Karplus-Strong guitar riff -> NAM A2-Lite -> 1/4" DAC + USB Line IN! */
        ks_generate_48(in_blk);
    } else if (g_dsp.usb_reamp) {
        /* USB Re-Amp mode (CC 22 >= 64): sum HDR-stitched 1/4" guitar + USB Speakers DI into NAM */
        float trim = g_dsp.in_trim_lin;
        for (int i = 0; i < DSP_BLOCK_SIZE; i++) {
            float ul = usb_l_blk[i], ur = usb_r_blk[i];
            float usb_mono = (fast_abs(ur) > 1e-4f) ? (0.5f * (ul + ur)) : ul;
            in_blk[i] = hdr_adc_step(&g_hdr_adc, hw_l[i], hw_r[i]) * trim + usb_mono;
        }
    } else {
        /* Dual-ADC HDR stitching (v1.3.56, hdr_adc.h): ~123 dB noise floor on quiet passages via
         * normalized ADC1L, seamless crossfade to full-headroom ADC1R on loud transients! */
        float trim = g_dsp.in_trim_lin;
        for (int i = 0; i < DSP_BLOCK_SIZE; i++) {
            in_blk[i] = hdr_adc_step(&g_hdr_adc, hw_l[i], hw_r[i]) * trim;
        }
    }

    process_48_frames(in_blk, in_blk, out_l, out_r, hold_unity ? NULL : hold_env);

    /* In normal mode (usb_reamp == 0), mix Windows Speakers cleanly in TRUE STEREO directly
     * into the 1/4" stereo headphones post-amp using transparent top-5% limiting (0 dB loss below 0.95)! */
    if (!g_dsp.usb_reamp && g_dsp.hp_mix_usb) {
        for (int i = 0; i < DSP_BLOCK_SIZE; i++) {
            out_l[i] = limit_clean(out_l[i] + usb_l_blk[i]);
            out_r[i] = limit_clean(out_r[i] + usb_r_blk[i]);
        }
    }
    if (!hold_unity) {
        for (int i = 0; i < DSP_BLOCK_SIZE; i++) {
            out_l[i] *= hold_env[i];
            out_r[i] *= hold_env[i];
        }
    }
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
    if (!g_hw_clock_seen && (uint32_t)(g_usb_rx_wr - g_usb_rx_rd) >= DSP_BLOCK_SIZE) {
        float tmp[DSP_BLOCK_SIZE];
        for (int i = 0; i < DSP_BLOCK_SIZE; i++) {
            uint32_t idx = g_usb_rx_rd & RING_MASK;
            tmp[i] = 0.5f * (g_usb_rx_l[idx] + g_usb_rx_r[idx]);
            g_usb_rx_rd++;
        }
        if (!g_dsp.test_riff) process_48_frames(tmp, tmp, NULL, NULL, NULL);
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
        float test_in[DSP_BLOCK_SIZE];
        ks_generate_48(test_in);
        process_48_frames(test_in, test_in, NULL, NULL, NULL);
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

EXT_ITCM static void usb2_in_take(int32_t *lr, int frames) {
    uint32_t rd = g_ring_rd;
    uint32_t avail = g_ring_wr - rd;
    for (int i = 0; i < frames; i++) {
        if (avail > 0u) {
            uint32_t idx = rd & TX_RING_MASK;
            lr[i * 2]     = (int32_t)((uint32_t)g_ring_l[idx] << 8);
            lr[i * 2 + 1] = (int32_t)((uint32_t)g_ring_r[idx] << 8);
            rd++;
            avail--;
        } else {
            lr[i * 2] = 0;
            lr[i * 2 + 1] = 0;
        }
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
