#include "fx.h"
#include "fx_v16.h"
#include "sw_fade.h"
#include "fx_curves.h"
#include "tempo.h"
#include "acoustic.h"
#include "feedback.h"
#include "dyneq.h"
#include "cold.h"
#include "comp.h"
#include "dsp_math.h"
#include "fx_plate.h"
#include "fx_spring.h"
#include "fx_store.h"
#include "sdram.h"
#include <stddef.h>

extern void *memset(void *dst, int c, size_t n);

/* ============================================================================
 * Free OCRAM2 FX Buffer Pool at 0x20200000 .. 0x2021FFFF (128 KB free post-boot!)
 *   - Stereo Delay:   2 x 21,000 half-float samples = 84,000 bytes (437.5 ms true stereo!)
 *   - Mod 1 Buffer:   2 x  1,024 int16 samples =  4,096 bytes (Chorus/Tri-Chorus/Flanger/Vibrato)
 *   - Mod 2 Buffer:   2 x    512 int16 samples =  2,048 bytes (Rotary Speaker Doppler)
 *   - Pitch Buffer:   1 x  4,096 int16 samples =  8,192 bytes (Polyphonic Dual-Tap Pitch/Octave!)
 *   - Shimmer Buffer: 1 x  2,048 int16 samples =  4,096 bytes (Ambient Shimmer +1 Oct Reverb!)
 *   - Stereo Reverb:  4 combs + 2 allpasses/ear = 24,024 bytes (Hall/Plate/Spring/Room/Shimmer)
 *   Total: 126,456 bytes <= 131,072 bytes (128 KB), ZERO DTCM used!
 * ============================================================================ */
#define DELAY_MAX_SAMPLES 21000u /* 437.5 ms @ 48 kHz */
#define MOD_BUF_LEN       1024u
#define MOD_BUF_MASK      (MOD_BUF_LEN - 1u)
#define MOD2_BUF_LEN      512u
#define MOD2_BUF_MASK     (MOD2_BUF_LEN - 1u)
#define PITCH_BUF_LEN     4096u
#define PITCH_BUF_MASK    (PITCH_BUF_LEN - 1u)
#define SHIM_BUF_LEN      2048u
#define SHIM_BUF_MASK     (SHIM_BUF_LEN - 1u)

/* Freeverb comb/allpass lengths tuned @ 48 kHz (+ stereo spread +23) */
#define RC0_L 1215u
#define RC1_L 1293u
#define RC2_L 1390u
#define RC3_L 1476u
#define RC0_R (RC0_L + 23u)
#define RC1_R (RC1_L + 23u)
#define RC2_R (RC2_L + 23u)
#define RC3_R (RC3_L + 23u)
#define RA0_L 605u
#define RA1_L 480u
#define RA0_R (RA0_L + 23u)
#define RA1_R (RA1_L + 23u)

/* One reverb's memory (~30 KB): shimmer pitch ring + 8 combs + 4 allpasses for the Freeverb
 * types, or the fast zero-wait half of the 32-bit float Studio Plate / Cloud tank (plate_fast,
 * 27.6 KB, v1.3.57). A preset can hold two reverbs (v1.3.3): tank A in DTCM (rev_dtcm_t), tank B
 * in OCRAM (fx_ocram_t). The three long delays (d1..d3, 32.8 KB) sit in SDRAM (g_plate_sdram). */
typedef union {
    struct {
        int16_t shim_buf[SHIM_BUF_LEN];
        fxs_t   rc_l0[RC0_L], rc_l1[RC1_L], rc_l2[RC2_L], rc_l3[RC3_L];
        fxs_t   rc_r0[RC0_R], rc_r1[RC1_R], rc_r2[RC2_R], rc_r3[RC3_R];
        fxs_t   ra_l0[RA0_L], ra_l1[RA1_L];
        fxs_t   ra_r0[RA0_R], ra_r1[RA1_R];
    };
    float plate_fast[PLATE_FAST_SAMPLES];
} rev_tank_t;
typedef char rev_tank_fv_check[(sizeof(rev_tank_t) == 2u * SHIM_BUF_LEN + 2u * (RC0_L + RC1_L + RC2_L + RC3_L
    + RC0_R + RC1_R + RC2_R + RC3_R + RA0_L + RA1_L + RA0_R + RA1_R)) ? 1 : -1]; /* the plate adds nothing */

typedef struct {
    fxs_t   dly_l[DELAY_MAX_SAMPLES];  /* shared by up to two delays (see fx_set_delay_count) */
    fxs_t   dly_r[DELAY_MAX_SAMPLES];
    int16_t mod_l[MOD_BUF_LEN];
    int16_t mod_r[MOD_BUF_LEN];
    int16_t mod2_l[MOD2_BUF_LEN];
    int16_t mod2_r[MOD2_BUF_LEN];
    int16_t pitch_buf[PITCH_BUF_LEN];  /* pitch A */
    rev_tank_t rev_b;                  /* reverb B */
} fx_ocram_t;

typedef char fx_ocram_size_check[(sizeof(fx_ocram_t) <= 0x20000u) ? 1 : -1];

static fx_ocram_t * const FXRAM = (fx_ocram_t *)0x20200000u;

/* Zero-wait-state DTCM: reverb A + second Mod 1 / rotary buffers (~36 KB) */
typedef struct {
    rev_tank_t rev_a;
    int16_t mod_b_l[MOD_BUF_LEN];
    int16_t mod_b_r[MOD_BUF_LEN];
    int16_t mod2_b_l[MOD2_BUF_LEN];
    int16_t mod2_b_r[MOD2_BUF_LEN];
} rev_dtcm_t;

static rev_dtcm_t g_rev_ram __attribute__((section(".dtcm")));
#define REVRAM (&g_rev_ram)

/* Pitch B's ring buffer (8 KB, uninitialised ITCM: fx_reset_state clears it) */
static int16_t g_pitch_buf_b[PITCH_BUF_LEN] __attribute__((section(".noinit_itcm")));

/* Per-slot independent DSP state for all 10 assignable FX slots (~1.8 KB DTCM total!)
 * Allows stacking multiple Drives, EQs, Compressors, Gates, Filters, Phasers/Trems, and 2x Mod! */
typedef struct {
    /* Gate */
    float    gate_env, gate_gain;
    uint32_t gate_hold_cnt;
    /* Comp (comp.c) */
    comp_state_t comp;
    /* Filter / Wah */
    float    flt_env;
    uint32_t flt_lfo_ph;
    float    flt_ic1_l, flt_ic2_l, flt_ic1_r, flt_ic2_r;
    /* Drive */
    float    drv_hp_x1, drv_hp_y1, drv_lp, drv_lp2;
    float    drv_env; /* Drive 2: Fuzz Face bias shift / DC (RC Booster: unused) */
    /* EQ (classic 3-band + 10-band stereo TDF-II biquad state) */
    float    eq_lp_lo_l, eq_lp_hi_l, eq_pres_l;
    float    eq_lp_lo_r, eq_lp_hi_r, eq_pres_r;
    float    eq_z1_l[EQ_EXT_MAX_BANDS], eq_z2_l[EQ_EXT_MAX_BANDS];
    float    eq_z1_r[EQ_EXT_MAX_BANDS], eq_z2_r[EQ_EXT_MAX_BANDS];
    float    eq_cut_z[8][2]; /* Low Cut sec0/sec1 L/R, High Cut sec0/sec1 L/R: TDF-II z1, z2 */
    /* Mod 1 */
    uint32_t mod_wr, mod_phase;
    /* Mod 2 */
    uint32_t mod2_wr, mod2_phase, mod2_phase2;
    float    ph_ap_l[8], ph_ap_r[8];
    float    ph_fb_l, ph_fb_r;
    float    htrem_lp_l, htrem_lp_r;
    float    trem_env_l, trem_env_r; /* v1.6 (#64): 1 ms envelope slew for sweepable tremolo shape */
} fx_slot_state_t;

static fx_slot_state_t g_slot_fx[FX_ASSIGNABLE_SLOTS] __attribute__((section(".dtcm")));
static uint8_t g_mod1_pool_idx;
static uint8_t g_rotary_pool_idx;

/* Phase-locked SOLA dual-tap pitch shifter voice state (definition in fx.h) */
typedef fx_pitch_voice_t pitch_voice_t;

/* Delay, Reverb and Pitch keep their own memory, so each has a fixed number of instances: two
 * (v1.3.3, before: one). dsp.c picks the instance of each block (FX_TIME_INSTANCES). */

/* One Harmonizer voice: the pitch ratio it plays (gliding), the one it goes to, and the interval in
 * semitones that has to come up twice in a row before it is taken. */
typedef struct {
    float    ratio, target;
    int8_t   cand_semi;
    uint8_t  cand_cnt;
    uint16_t last_cfg;
} harm_voice_t;

/* Pitch / Octave: each instance has its own 4096-sample ring buffer */
typedef struct {
    int16_t      *buf;
    uint32_t      wr;
    pitch_voice_t v1, v2;
    float         lp_l, lp_r;
    /* Intelligent Diatonic Harmonizer (FX_PITCH model 6) state */
    harm_voice_t  harm[2];       /* voice 1 (Interval) and voice 2 (fx_ext_p[0]) */
    uint8_t       harm_tick;
    uint8_t       harm_pending;
    /* Pitch Glide (model 7): where the pitch is (semitones), the wet fade, 1 while not at rest */
    float         glide_semi;
    float         glide_env;
    uint8_t       glide_active;
    /* Whammy Pitch Shift (model 4): continuous slewed semitone position for expression sweeps */
    float         whammy_semi;
    uint8_t       whammy_inited;
} pitch_inst_t;
static pitch_inst_t g_pitch[FX_TIME_INSTANCES];
#if DSP_BLOCK_SIZE <= 24
typedef struct {
    pitch_inst_t *owner;
    uint32_t win_start;
    uint16_t win_pos;
    float    win_energy;
    int   tau;
    int   best_tau;
    int   found_thresh;
    float run_sum;
    float best_cmndf;
    float prev_cmndf;
    uint8_t key, scale, iv, iv2;
    uint8_t idle_blks;
} harm_job_t;
static harm_job_t g_harm_job __attribute__((section(".dtcm")));
#endif

/* Delay: when external SDRAM is online, each of the 2 instances owns its own 2000 ms (96,128 smp)
 * stereo ring (zero shared-memory collisions!). Without SDRAM, both fall back to sharing OCRAM2's
 * 21,000-sample (437.5 ms) line from opposite ends. */
#define DELAY_SDRAM_SAMPLES 96128u /* 2000 ms @ 48 kHz + 128-sample modulation margin */
static fxs_t *g_dly_sdram_l[FX_TIME_INSTANCES];
static fxs_t *g_dly_sdram_r[FX_TIME_INSTANCES];
static uint8_t  g_dly_sdram_ok = 0u;

typedef struct {
    fxs_t *buf_l, *buf_r;
    int32_t  anchor, dir;    /* SDRAM: 0, +1 per inst; OCRAM fallback: A 0/+1, B MAX-1/-1 */
    uint32_t max_len;
    uint32_t len;            /* ring length in samples (0 = not playing) */
    uint32_t wr, mod_ph;
    float    lp_l, lp_r;
    float    lo_z[2][2];     /* Wet Low Cut 2nd-order Butterworth HPF state (L/R x z1/z2) */
    float    hi_z[2][2];     /* Wet High Cut 2nd-order Butterworth LPF state (L/R x z1/z2) */
    float    flp_l, flp_r;   /* 4-Tap: feedback path when taps send different shares */
    float    flo_z[2][2], fhi_z[2][2];
    float    mix_slew, fb_slew;
#ifdef FX_CLICKLESS_BLOCKS
    float    in_slew;        /* input into the line, 0..1 */
#endif
    float    duck_env, duck_gain;
    uint32_t drain_blocks;
    uint32_t trails_age;
    uint32_t dirty;          /* ring samples [0, dirty) may hold old echoes; the rest is silent */
    uint8_t  clearing;       /* incremental clear in progress (ARM real-time path) */
    uint32_t clr_off;
    uint32_t clr_len;
    uint8_t  clear_req;
    uint8_t  kill_dry_mode;  /* v1.4.8 (#90): DLY_KILL_DRY_* per-instance override */
    uint8_t  at_unity;       /* 1 when running pre-anchor (before preset volume split) */
    uint8_t  log_mix;        /* latched PRESET_V2_FLAG_LOG_MIX for spillover tails */
} dly_inst_t;
static dly_inst_t g_dly[FX_TIME_INSTANCES];

/* Reverb + Shimmer: each instance has its own Freeverb tank + SDRAM float plate/cloud tank */
static float *g_plate_sdram[FX_TIME_INSTANCES];

typedef struct {
    rev_tank_t   *t;
    float        *plate_mem;   /* 32-bit float SDRAM tank for Studio Plate / Cloud (v1.3.57) */
    uint16_t      rc_i[8];
    float         rc_f[8];
    uint16_t      ra_i[4];
    uint32_t      shim_wr;
    pitch_voice_t shim_v;
    float         shim_lp, shim_dc_x, shim_dc_y;
    float         lo_z[2][2];  /* Wet Low Cut 2nd-order Butterworth HPF state (L/R x z1/z2) */
    float         hi_z[2][2];  /* Wet High Cut 2nd-order Butterworth LPF state (L/R x z1/z2) */
    float         mix_slew;
    float         dry_cut_slew; /* 0.0 = full dry, 1.0 = 100% wet (zero-init BSS safe) */
#ifdef FX_CLICKLESS_BLOCKS
    float         in_slew;     /* input into the tank, 0..1 */
#endif
    uint32_t      drain_blocks;
    uint32_t      trails_age;
    uint8_t       clear_req;
    uint8_t       last_mode;
    uint8_t       mod_cc;      /* v1.6 (#122): Plate/Spring mod depth, preserved across rev_clear_inst */
    uint8_t       drip_cc;     /* v1.4.8 (#76): Spring surf drip, preserved across rev_clear_inst */
    uint8_t       at_unity;    /* 1 when running pre-anchor (before preset volume split) */
    uint8_t       log_mix;     /* latched PRESET_V2_FLAG_LOG_MIX for spillover tails */
    uint8_t       rev_ext;     /* latched REV_EXT_* for spillover tails */
    uint8_t       tank_dirty;  /* R->t holds non-zero audio from prior use */
    uint8_t       plate_dirty; /* R->plate_mem holds non-zero audio from prior plate/cloud/shimmer */
    uint8_t       clearing;    /* incremental clear in progress (ARM real-time path) */
    uint32_t      clr_fast_off;
    uint32_t      clr_slow_off;
    plate_t       pl;          /* Studio Plate / Cloud tank layout and state (pl.mode 0: Freeverb) */
    spring_state_t sp;         /* v1.6 (#76): clean-room MIT Spring Reverb state (uses t->plate_fast) */
} rev_inst_t;
static rev_inst_t g_rev[FX_TIME_INSTANCES];

typedef struct {
    float   b0, b1, b2, a1, a2;
    uint8_t active;
} eq_biquad_t;

COLD_TEXT static void cut_design_2nd(eq_biquad_t *bq, float f0, int highpass, float q);

static inline DSP_ALWAYS_INLINE float wet_bq_step(const eq_biquad_t *bq, float z[2], float x) {
    float y = bq->b0 * x + z[0];
    z[0] = bq->b1 * x - bq->a1 * y + z[1];
    z[1] = bq->b2 * x - bq->a2 * y;
    return y;
}

/* One-pole filter smoothing coefficient: a = 1 - exp(-2*pi*f/48000) ~= w / (1 + w) */
static float one_pole_alpha(float hz) {
    if (hz <= 1.0f) return 0.0f;
    float w = hz * (6.2831853f / 48000.0f);
    if (w > 2.5f) return 0.85f;
    return w / (1.0f + w);
}

/* Per-preset Delay/Reverb 12 dB/oct Butterworth Low & High Cuts + Delay Kill Dry + Gate SC */
static fx_tone_cfg_t g_fx_tone;
static uint8_t g_rev_ext = REV_EXT_DEFAULT; /* the live preset's reverb extras (v1.3.71) */
static uint16_t g_fx_preset_flags = 0u;     /* v1.6: PRESET_V2_FLAG_* */
static uint8_t  g_fx_ext_p[FX_ASSIGNABLE_SLOTS][4]; /* v1.6: per-slot extended params (#64/#77) */

void fx_set_rev_ext(uint8_t v) {
    g_rev_ext = rev_ext_valid(v);
}

__attribute__((section(".itcm"), noinline, optimize("Os")))
static float fx_time_mix_tgt(uint8_t cc, float scale, uint8_t log_mix) {
    return log_mix
         ? (fx_curve_time_mix_log(cc) * scale)
         : ((float)cc * (scale / 127.0f));
}

void fx_set_preset_flags(uint16_t flags) {
    if (g_fx_preset_flags == flags) return;
    g_fx_preset_flags = flags;
#if defined(__arm__)
    if (cold_code_ready()) fx_v16_set_preset_flags(flags);
#endif
}

void fx_set_ext_p(int slot_idx, const uint8_t p[4]) {
    if (slot_idx < 0 || slot_idx >= FX_ASSIGNABLE_SLOTS || !p) return;
    g_fx_ext_p[slot_idx][0] = p[0] & 0x7Fu;
    g_fx_ext_p[slot_idx][1] = p[1] & 0x7Fu;
    g_fx_ext_p[slot_idx][2] = p[2] & 0x7Fu;
    g_fx_ext_p[slot_idx][3] = p[3] & 0x7Fu;
    acoustic_set_ext_p(slot_idx, p[0] & 0x7Fu, p[1] & 0x7Fu);
#if defined(__arm__)
    if (cold_code_ready()) fx_v16_set_ext_p(slot_idx, g_fx_ext_p[slot_idx]);
#endif
}
static eq_biquad_t   g_dly_lo_bq __attribute__((section(".dtcm")));
static eq_biquad_t   g_dly_hi_bq __attribute__((section(".dtcm")));
static eq_biquad_t   g_rev_lo_bq __attribute__((section(".dtcm")));
static eq_biquad_t   g_rev_hi_bq __attribute__((section(".dtcm")));
static const float  *g_gate_sc  = NULL;

void fx_tone_default(fx_tone_cfg_t *cfg) {
    if (!cfg) return;
    cfg->magic       = FX_TONE_MAGIC;
    cfg->dly_lo_cc   = 0u;   /* Off */
    cfg->dly_hi_cc   = 127u; /* Off */
    cfg->rev_lo_cc   = 0u;   /* Off */
    cfg->rev_hi_cc   = 127u; /* Off */
    cfg->flags       = 0u;
    cfg->dly_duck_cc = 0u;   /* Off */
    cfg->frz_motion_cc = 0u; /* default Motion (25 %) */
}

static uint8_t g_eq_cut_lo_cc = EQ_CUT_LO_OFF;
static uint8_t g_eq_cut_hi_cc = EQ_CUT_HI_OFF;

COLD_TEXT void fx_set_tone_cfg(const fx_tone_cfg_t *cfg) {
    uint8_t prev_slopes = (g_fx_tone.flags >> FX_TONE_EQ_LO_SLOPE_SH) & 0x0Fu;
    if (!cfg || cfg->magic != FX_TONE_MAGIC) {
        fx_tone_default(&g_fx_tone);
    } else {
        g_fx_tone.magic       = FX_TONE_MAGIC;
        g_fx_tone.dly_lo_cc   = cfg->dly_lo_cc & 0x7Fu;
        g_fx_tone.dly_hi_cc   = cfg->dly_hi_cc & 0x7Fu;
        g_fx_tone.rev_lo_cc   = cfg->rev_lo_cc & 0x7Fu;
        g_fx_tone.rev_hi_cc   = cfg->rev_hi_cc & 0x7Fu;
        g_fx_tone.flags       = cfg->flags & 0x7Fu;
        g_fx_tone.dly_duck_cc = cfg->dly_duck_cc & 0x7Fu;
        g_fx_tone.frz_motion_cc = cfg->frz_motion_cc & 0x7Fu;
    }
    /* True 12 dB/oct (2nd-order Butterworth, Q=0.7071) Wet Low Cut & High Cut (v1.3.62):
     * Low Cut:  0 = Off, 1..127 -> 20..1000 Hz (log2(50) = 5.64386)
     * High Cut: 127 = Off, 0..126 -> 800..16000 Hz (log2(20) = 4.32193) */
    if (g_fx_tone.dly_lo_cc == 0u) {
        g_dly_lo_bq.active = 0u;
    } else {
        cut_design_2nd(&g_dly_lo_bq, 20.0f * fast_exp2((float)g_fx_tone.dly_lo_cc * (5.643856f / 127.0f)), 1, 0.7071068f);
    }
    if (g_fx_tone.rev_lo_cc == 0u) {
        g_rev_lo_bq.active = 0u;
    } else {
        cut_design_2nd(&g_rev_lo_bq, 20.0f * fast_exp2((float)g_fx_tone.rev_lo_cc * (5.643856f / 127.0f)), 1, 0.7071068f);
    }
    if (g_fx_tone.dly_hi_cc >= 127u) {
        g_dly_hi_bq.active = 0u;
    } else {
        cut_design_2nd(&g_dly_hi_bq, 800.0f * fast_exp2((float)g_fx_tone.dly_hi_cc * (4.321928f / 126.0f)), 0, 0.7071068f);
    }
    if (g_fx_tone.rev_hi_cc >= 127u) {
        g_rev_hi_bq.active = 0u;
    } else {
        cut_design_2nd(&g_rev_hi_bq, 800.0f * fast_exp2((float)g_fx_tone.rev_hi_cc * (4.321928f / 126.0f)), 0, 0.7071068f);
    }
    uint8_t new_slopes = (g_fx_tone.flags >> FX_TONE_EQ_LO_SLOPE_SH) & 0x0Fu;
    if (new_slopes != prev_slopes) {
        fx_set_eq_cut(g_eq_cut_lo_cc, g_eq_cut_hi_cc);
    }
}

void fx_set_gate_sidechain(const float *dry_mono) {
    g_gate_sc = dry_mono;
}

int fx_delay_sdram_ready(void) {
    return (int)g_dly_sdram_ok;
}

static inline fx_slot_state_t *slot_st(int slot_idx) {
    if (slot_idx < 0 || slot_idx >= FX_ASSIGNABLE_SLOTS) slot_idx = 0;
    return &g_slot_fx[slot_idx];
}

/* Gain the signal reaching Delay / Reverb already carries: the part of the preset volume dsp.c
 * applies before them (1.0 when it stays at the output). Their saturating stages and tail
 * detectors work relative to it, so they behave the same at any volume.
 * Rises at once but falls with a ~1.5 s time constant: after a switch to a quieter preset the
 * buffers still hold the louder preset's tail, which must not be measured against the new,
 * lower level (it would be crushed by the saturation). */
static float g_time_lvl     = 1.0f;
static float g_time_lvl_inv = 1.0f;
static float g_spill_wg0    = 1.0f;
static float g_spill_wg1    = 1.0f;
static uint8_t g_evict_dly_mask = 0u;
static uint8_t g_evict_rev_mask = 0u;
static float   g_evict_g0       = 1.0f;
static float   g_evict_g1       = 1.0f;

void fx_set_spill_wet_ramp(float g0, float g1) {
    g_spill_wg0 = g0;
    g_spill_wg1 = g1;
}

void fx_set_evict_fade(uint8_t dly_mask, uint8_t rev_mask, float g0, float g1) {
    g_evict_dly_mask = dly_mask;
    g_evict_rev_mask = rev_mask;
    g_evict_g0 = g0;
    g_evict_g1 = g1;
}

void fx_set_time_fx_level(float g) {
    if (g < 1e-3f) g = 1e-3f;
    if (g == g_time_lvl) return;
    const float tc = (DSP_BLOCK_SIZE <= 12) ? 0.9998325f : (DSP_BLOCK_SIZE == 24) ? 0.999665f : 0.99933f;
    g_time_lvl     = (g >= g_time_lvl) ? g : g + (g_time_lvl - g) * tc; /* ~1.5 s TC */
    g_time_lvl_inv = 1.0f / g_time_lvl;
}

void fx_begin_block(void) {
    g_mod1_pool_idx   = 0u;
    g_rotary_pool_idx = 0u;
#if DSP_BLOCK_SIZE <= 24
    if (g_harm_job.owner && g_harm_job.idle_blks < 255u) g_harm_job.idle_blks++;
#endif
#if defined(__arm__)
    if (g_fx_v16_needs_tick && cold_code_ready()) fx_v16_begin_block();
#endif
}

typedef struct {
    float gain_db, in_pk, out_pk;
    uint8_t has_gain;
} comp_meter_t;
static comp_meter_t g_comp_meter[FX_ASSIGNABLE_SLOTS];

void fx_reset_slot_state(int slot_idx) {
    if (slot_idx < 0 || slot_idx >= FX_ASSIGNABLE_SLOTS) return;
    memset(&g_slot_fx[slot_idx], 0, sizeof(fx_slot_state_t));
    g_slot_fx[slot_idx].gate_gain = 1.0f;
    g_comp_meter[slot_idx] = (comp_meter_t){ 0 };
    comp_reset(&g_slot_fx[slot_idx].comp);
    acoustic_reset_slot(slot_idx);
    feedback_reset_slot(slot_idx);
    dyneq_reset_slot(slot_idx);
#if defined(__arm__)
    if (cold_code_ready()) fx_v16_reset_slot(slot_idx);
#endif
}

/* Once per preset switch: SDRAM code, OCRAM stays for the audio path */
COLD_TEXT int fx_first_gate_slot(const fx_block_t fx[FX_NUM_BLOCKS], const uint8_t order[FX_NUM_BLOCKS]) {
    for (int k = 0; k < FX_NUM_BLOCKS; k++) {
        uint8_t blk = order[k];
        if (blk >= FX_NUM_BLOCKS || !fx[blk].enabled) continue;
        if (fx_effective_cat(blk, fx[blk].model) == FXCAT_GATE) return fx_slot_index(blk);
    }
    return -1;
}

COLD_TEXT void fx_gate_save(int slot_idx, fx_gate_state_t *out) {
    const fx_slot_state_t *st = slot_st(slot_idx);
    out->env  = st->gate_env;
    out->gain = st->gate_gain;
    out->hold = st->gate_hold_cnt;
}

COLD_TEXT void fx_gate_restore(int slot_idx, const fx_gate_state_t *in) {
    fx_slot_state_t *st = slot_st(slot_idx);
    st->gate_env      = in->env;
    st->gate_gain     = in->gain;
    st->gate_hold_cnt = in->hold;
}

static inline DSP_ALWAYS_INLINE int16_t f_to_q15(float x) {
    if (x > 0.999f)  x = 0.999f;
    if (x < -0.999f) x = -0.999f;
    return (int16_t)(x * 32760.0f);
}

static inline DSP_ALWAYS_INLINE float q15_to_f(int16_t s) {
    return (float)s * (1.0f / 32760.0f);
}


/* Smooth parabolic sine approximation in [-1, +1] from 32-bit phase (0 trig calls!) */
static inline DSP_ALWAYS_INLINE float lfo_sin_approx(uint32_t ph) {
    int32_t s = (int32_t)ph;
    float x = (float)s * (1.0f / 2147483648.0f);
    return 4.0f * x * (1.0f - f_abs(x));
}

/* 4-point Catmull-Rom cubic reader from circular Q15 delay ring (bright, low-aliasing 12-string!) */
static inline float read_q15_catmull(const int16_t *buf, uint32_t mask, uint32_t wr, float d) {
    uint32_t i = (uint32_t)d;
    float t = d - (float)i;
    float y0 = q15_to_f(buf[(wr - i + 1u) & mask]);
    float y1 = q15_to_f(buf[(wr - i)      & mask]);
    float y2 = q15_to_f(buf[(wr - i - 1u) & mask]);
    float y3 = q15_to_f(buf[(wr - i - 2u) & mask]);
    float a0 = -0.5f * y0 + 1.5f * y1 - 1.5f * y2 + 0.5f * y3;
    float a1 =  y0 - 2.5f * y1 + 2.0f * y2 - 0.5f * y3;
    float a2 = -0.5f * y0 + 0.5f * y2;
    return ((a0 * t + a1) * t + a2) * t + y1;
}

#if defined(FX_PITCH_SOLA_COPY) || defined(__arm__)
#if defined(FX_PITCH_SOLA_COPY) && !defined(__arm__)
static int g_sola_copy = 1; /* host tests compare both paths */
#endif
/* Copy searched span once (32-bit loads) into zero-wait DTCM stack so inner search never hits OCRAM/wrap. */
#if defined(__arm__)
__attribute__((section(".itcm"), optimize("O3")))
#endif
static void sola_ring_copy(const int16_t *buf, uint32_t mask, uint32_t from, uint32_t n, int16_t *out) {
    uint32_t p = from & mask;
    while (n > 0u) {
        uint32_t run = mask + 1u - p;
        if (run > n) run = n;
        const int16_t *q = buf + p;
        uint32_t i = 0u;
        if (((uintptr_t)q & 2u) != 0u) { out[0] = q[0]; i = 1u; }
        for (; i + 1u < run; i += 2u) {
            uint32_t v;
            __builtin_memcpy(&v, q + i, 4u); /* q + i is 4-byte aligned */
            out[i]      = (int16_t)(v & 0xFFFFu);
            out[i + 1u] = (int16_t)(v >> 16);
        }
        if (i < run) out[i] = q[i];
        out += run; n -= run; p = 0u;
    }
}
#endif

/* Waveform-matched SOLA splice finder: searches +/- 288 samples (~12 ms, covering every guitar
 * fundamental from E2=82 Hz up!) around `target_d` for the exact phase/slope match to `ref_d`. */
#if defined(__arm__)
static inline __attribute__((always_inline)) uint8_t sola_pack_u8(int32_t v, int shift) {
    int32_t s;
    __asm__("ssat %0, #8, %1" : "=r"(s) : "r"(v >> shift));
    return (uint8_t)(s ^ 0x80);
}
static inline __attribute__((always_inline)) uint32_t sola_usada8(uint32_t a, uint32_t b, uint32_t acc) {
    uint32_t r;
    __asm__("usada8 %0, %1, %2, %3" : "=r"(r) : "r"(a), "r"(b), "r"(acc));
    return r;
}
static inline __attribute__((always_inline)) uint32_t sola_load_u32(const uint8_t *p) {
    uint32_t v;
    __builtin_memcpy(&v, p, 4u);
    return v;
}
#endif

#if defined(__arm__)
__attribute__((section(".itcm"), optimize("O3")))
#endif
static float sola_find_best_delay(const int16_t *buf, uint32_t mask, uint32_t wr,
                                  float ref_d, float target_d, float min_d, float max_d) {
    int ref_i = (int)ref_d;
    float frac = ref_d - (float)ref_i;
    int tgt_i = (int)target_d;
    int lo = tgt_i - 288;
    int hi = tgt_i + 288;
    if (lo < (int)min_d) lo = (int)min_d;
    if (hi > (int)max_d) hi = (int)max_d;
    if (lo > hi) return target_d;

    int best_c = tgt_i;
    if (best_c < lo) best_c = lo;
    if (best_c > hi) best_c = hi;

#if defined(__arm__)
    int16_t ref16[24];
    int32_t ref_pk = 0;
    for (int j = 0; j < 24; j++) {
        int32_t rv = buf[(wr - (uint32_t)(ref_i + j * 2)) & mask];
        ref16[j] = (int16_t)rv;
        int32_t av = (rv < 0) ? -rv : rv;
        if (av > ref_pk) ref_pk = av;
    }
    int16_t span[2 * 288 + 1 + 46];
    const int top = hi + 46;
    sola_ring_copy(buf, mask, wr - (uint32_t)top, (uint32_t)(top - lo + 1), span);
    uint32_t best_sad = 0u;
    {
        const int16_t *wt = &span[top - best_c];
        for (int j = 0; j < 24; j++) {
            int32_t diff = (int32_t)wt[-j * 2] - (int32_t)ref16[j];
            best_sad += (uint32_t)(diff < 0 ? -diff : diff);
        }
    }
    if (best_sad == 0u || (ref_pk < 4 && best_sad <= 96u)) {
        return target_d;
    }

    int shift = 8;
    if (ref_pk < 128) shift = 0;
    else if (ref_pk < 256) shift = 1;
    else if (ref_pk < 512) shift = 2;
    else if (ref_pk < 1024) shift = 3;
    else if (ref_pk < 2048) shift = 4;
    else if (ref_pk < 4096) shift = 5;
    else if (ref_pk < 8192) shift = 6;
    else if (ref_pk < 16384) shift = 7;

    uint8_t ref8[24] __attribute__((aligned(4)));
    for (int j = 0; j < 24; j++) ref8[j] = sola_pack_u8(ref16[j], shift);

    int n_lags = (hi - lo) >> 1;
    int n_pack = n_lags + 24;
    if (n_pack > 320) n_pack = 320;
    uint8_t win8[320] __attribute__((aligned(4)));
    const int16_t *sp = &span[top - lo];
    for (int m = 0; m < n_pack; m++) {
        win8[m] = sola_pack_u8(sp[-m * 2], shift);
    }

    uint32_t r0 = sola_load_u32(ref8 + 0u),  r1 = sola_load_u32(ref8 + 4u);
    uint32_t r2 = sola_load_u32(ref8 + 8u),  r3 = sola_load_u32(ref8 + 12u);
    uint32_t r4 = sola_load_u32(ref8 + 16u), r5 = sola_load_u32(ref8 + 20u);
    int m_tgt = (best_c - lo) >> 1;
    uint32_t best_c_sad = 0xFFFFFFFFu;
    int coarse_c = best_c;
    if (m_tgt >= 0 && m_tgt <= n_lags) {
        const uint8_t *tw = win8 + m_tgt;
        uint32_t s0 = sola_usada8(sola_load_u32(tw + 0u), r0, 0u);
        s0 = sola_usada8(sola_load_u32(tw + 4u),  r1, s0);
        s0 = sola_usada8(sola_load_u32(tw + 8u),  r2, s0);
        s0 = sola_usada8(sola_load_u32(tw + 12u), r3, s0);
        s0 = sola_usada8(sola_load_u32(tw + 16u), r4, s0);
        best_c_sad = sola_usada8(sola_load_u32(tw + 20u), r5, s0);
    }
    for (int m = 0; m <= n_lags; m += 2) {
        const uint8_t *cw = win8 + m;
        uint32_t sad = sola_usada8(sola_load_u32(cw + 0u), r0, 0u);
        sad = sola_usada8(sola_load_u32(cw + 4u), r1, sad);
        sad = sola_usada8(sola_load_u32(cw + 8u), r2, sad);
        if (sad >= best_c_sad) continue;
        sad = sola_usada8(sola_load_u32(cw + 12u), r3, sad);
        sad = sola_usada8(sola_load_u32(cw + 16u), r4, sad);
        sad = sola_usada8(sola_load_u32(cw + 20u), r5, sad);
        if (sad < best_c_sad) {
            best_c_sad = sad;
            coarse_c = lo + (m << 1);
        }
    }

    int flo = coarse_c - 3; if (flo < lo) flo = lo;
    int fhi = coarse_c + 3; if (fhi > hi) fhi = hi;
    for (int c = flo; c <= fhi; c++) {
        const int16_t *w = &span[top - c];
        uint32_t sad = 0u;
        for (int j = 0; j < 24; j++) {
            int32_t diff = (int32_t)w[-j * 2] - (int32_t)ref16[j];
            sad += (uint32_t)(diff < 0 ? -diff : diff);
            if (sad >= best_sad) break;
        }
        if (sad < best_sad) {
            best_sad = sad;
            best_c = c;
        }
    }
#else
#ifdef FX_PITCH_SOLA_COPY
    if (g_sola_copy) {
        /* span[k] = buf[wr - (hi + 46) + k]: candidate c, step j reads span[hi + 46 - c - 2j] */
        int16_t span[2 * 288 + 1 + 46], ref[24];
        const int top = hi + 46;
        sola_ring_copy(buf, mask, wr - (uint32_t)top, (uint32_t)(top - lo + 1), span);
        for (int j = 0; j < 24; j++) ref[j] = buf[(wr - (uint32_t)(ref_i + j * 2)) & mask];
        uint32_t best_sad = 0u;
        for (int j = 0; j < 24; j++) {
            int32_t diff = (int32_t)span[top - best_c - j * 2] - (int32_t)ref[j];
            best_sad += (uint32_t)(diff < 0 ? -diff : diff);
        }
        for (int c = lo; c <= hi; c += 4) {
            const int16_t *w = &span[top - c];
            uint32_t sad = 0u;
            for (int j = 0; j < 24; j++) {
                int32_t diff = (int32_t)w[-j * 2] - (int32_t)ref[j];
                sad += (uint32_t)(diff < 0 ? -diff : diff);
                if (sad >= best_sad) break;
            }
            if (sad < best_sad) { best_sad = sad; best_c = c; }
        }
        int flo = best_c - 3; if (flo < lo) flo = lo;
        int fhi = best_c + 3; if (fhi > hi) fhi = hi;
        for (int c = flo; c <= fhi; c++) {
            const int16_t *w = &span[top - c];
            uint32_t sad = 0u;
            for (int j = 0; j < 24; j++) {
                int32_t diff = (int32_t)w[-j * 2] - (int32_t)ref[j];
                sad += (uint32_t)(diff < 0 ? -diff : diff);
                if (sad >= best_sad) break;
            }
            if (sad < best_sad) { best_sad = sad; best_c = c; }
        }
        float res = (float)best_c + frac;
        if (res < min_d) res = min_d;
        if (res > max_d) res = max_d;
        return res;
    }
#endif
    /* Evaluate reference SAD at default target first so silence never drifts */
    uint32_t best_sad = 0u;
    for (int j = 0; j < 24; j++) {
        int32_t diff = (int32_t)buf[(wr - (uint32_t)(best_c + j * 2)) & mask]
                     - (int32_t)buf[(wr - (uint32_t)(ref_i  + j * 2)) & mask];
        best_sad += (uint32_t)(diff < 0 ? -diff : diff);
    }

    /* Coarse stride-4 scan across full +/- 288 sample pitch window */
    for (int c = lo; c <= hi; c += 4) {
        uint32_t sad = 0u;
        for (int j = 0; j < 24; j++) {
            int32_t diff = (int32_t)buf[(wr - (uint32_t)(c     + j * 2)) & mask]
                         - (int32_t)buf[(wr - (uint32_t)(ref_i + j * 2)) & mask];
            sad += (uint32_t)(diff < 0 ? -diff : diff);
            if (sad >= best_sad) break;
        }
        if (sad < best_sad) {
            best_sad = sad;
            best_c = c;
        }
    }

    /* Fine stride-1 refinement around best coarse match for 1-sample phase lock */
    int flo = best_c - 3; if (flo < lo) flo = lo;
    int fhi = best_c + 3; if (fhi > hi) fhi = hi;
    for (int c = flo; c <= fhi; c++) {
        uint32_t sad = 0u;
        for (int j = 0; j < 24; j++) {
            int32_t diff = (int32_t)buf[(wr - (uint32_t)(c     + j * 2)) & mask]
                         - (int32_t)buf[(wr - (uint32_t)(ref_i + j * 2)) & mask];
            sad += (uint32_t)(diff < 0 ? -diff : diff);
            if (sad >= best_sad) break;
        }
        if (sad < best_sad) {
            best_sad = sad;
            best_c = c;
        }
    }
#endif

    float res = (float)best_c + frac;
    if (res < min_d) res = min_d;
    if (res > max_d) res = max_d;
    return res;
}

/* Phase-locked SOLA dual-tap pitch reader from circular Q15 ring buffer.
 * Eliminates out-of-tune +/-35 Hz beating on 12-string (+1 Oct), Octave Down, Organ & Whammy! */
#if defined(__arm__)
__attribute__((section(".itcm"), noinline))
static float pitch_voice_step(const int16_t *buf, uint32_t mask, uint32_t wr,
                              pitch_voice_t *v, float win_len, float ratio) {
#else
static inline float pitch_voice_step(const int16_t *buf, uint32_t mask, uint32_t wr,
                                     pitch_voice_t *v, float win_len, float ratio) {
#endif
    uint32_t buf_len = mask + 1u;
    if (win_len > (float)(buf_len - 720u)) win_len = (float)(buf_len - 720u);
    if (win_len < 384.0f) win_len = 384.0f;

    uint8_t up = (ratio >= 1.0f) ? 1u : 0u;
    if (!v->inited) {
        v->ph     = 0.0f;
        v->dir_up = up;
        v->d1     = up ? (win_len + 320.0f) : 320.0f;
        v->d2     = 0.5f * win_len + 320.0f;
        v->inited = 1u;
    } else if (v->dir_up != up) {
        /* Mirror phase on unison crossing: w1(1-ph) == w1(ph) (zero click) and both taps
         * reverse cleanly toward the opposite boundary before hitting zero weight. */
        v->dir_up = up;
        v->ph     = 1.0f - v->ph;
        if (v->ph >= 1.0f) v->ph = 0.0f;
    }

    float step_d  = 1.0f - ratio;
    float ph_step = f_abs(step_d) / win_len;
    float prev_ph = v->ph;

    v->d1 += step_d;
    v->d2 += step_d;

    if (ph_step >= 1e-6f) {
        v->ph += ph_step;
        float min_d = up ? (win_len + 48.0f) : 48.0f;
        float max_d = up ? (float)(buf_len - 48u) : ((float)(buf_len - 48u) - win_len);
        float tgt_d = up ? (win_len + 320.0f) : 320.0f;

        if (v->ph >= 1.0f) {
            v->ph -= 1.0f;
            /* Tap 1 weight == 0.0: jump d1 cleanly to best phase match with playing Tap 2! */
            v->d1 = sola_find_best_delay(buf, mask, wr, v->d2, tgt_d, min_d, max_d);
        } else if (prev_ph < 0.5f && v->ph >= 0.5f) {
            /* Tap 2 weight == 0.0: jump d2 cleanly to best phase match with playing Tap 1! */
            v->d2 = sola_find_best_delay(buf, mask, wr, v->d1, tgt_d, min_d, max_d);
        }
    }

    float max_safe = (float)(buf_len - 4u);
    if (v->d1 < 4.0f) v->d1 = 4.0f;
    if (v->d1 > max_safe) v->d1 = max_safe;
    if (v->d2 < 4.0f) v->d2 = 4.0f;
    if (v->d2 > max_safe) v->d2 = max_safe;

    /* C1 smoothstep raised-cosine crossfade: w1 + w2 == 1.0, w1(0)=0, w1(0.5)=1, zero kinks! */
    float tri = 1.0f - f_abs(2.0f * v->ph - 1.0f);
    float w1  = tri * tri * (3.0f - 2.0f * tri);
    float w2  = 1.0f - w1;

    float s1 = read_q15_catmull(buf, mask, wr, v->d1);
    float s2 = read_q15_catmull(buf, mask, wr, v->d2);
    return s1 * w1 + s2 * w2;
}

__attribute__((section(".itcm")))
float fx_pitch_voice_step(const int16_t *buf, uint32_t mask, uint32_t wr,
                          fx_pitch_voice_t *v, float win_len, float ratio) {
    return pitch_voice_step(buf, mask, wr, v, win_len, ratio);
}

void fx_reset_pre_time_state(void) {
    fx_reset_pre_time_keep(0u, 0u);
}

COLD_TEXT void fx_reset_pre_time_keep(uint16_t keep_slots, uint8_t keep_pitch) {
    for (int i = 0; i < FX_ASSIGNABLE_SLOTS; i++) {
        if (!((keep_slots >> i) & 1u)) fx_reset_slot_state(i);
    }
    for (int k = 0; k < FX_TIME_INSTANCES; k++) {
        if ((keep_pitch >> k) & 1u) continue;
        g_pitch[k].lp_l = g_pitch[k].lp_r = 0.0f;
        g_pitch[k].v1.inited = 0u;
        g_pitch[k].v2.inited = 0u;
        for (int v = 0; v < 2; v++) g_pitch[k].harm[v] = (harm_voice_t){ 1.0f, 1.0f, 0, 0u, 0xFFFFu };
#if DSP_BLOCK_SIZE <= 24
        g_pitch[k].harm_tick      = (uint8_t)((uint32_t)k * (4u * DSP_BLK_PER_MS));
#else
        g_pitch[k].harm_tick      = 0u;
#endif
        g_pitch[k].harm_pending   = 0u;
#if DSP_BLOCK_SIZE <= 24
        if (g_harm_job.owner == &g_pitch[k]) g_harm_job.owner = 0;
#endif
        g_pitch[k].glide_semi     = 0.0f;
        g_pitch[k].glide_env      = 0.0f;
        g_pitch[k].glide_active   = 0u;
        g_pitch[k].whammy_semi    = 0.0f;
        g_pitch[k].whammy_inited  = 0u;
    }
}

/* The rings: Mod 1 A/B, rotary A/B, pitch A/B, one side each (bit k/2 of the keep mask). */
COLD_TEXT static int fx_ring(uint32_t r, uint8_t **p, uint32_t *n) {
    switch (r) {
    case 0u:  *p = (uint8_t *)FXRAM->mod_l;     *n = sizeof(FXRAM->mod_l);     return 1;
    case 1u:  *p = (uint8_t *)FXRAM->mod_r;     *n = sizeof(FXRAM->mod_r);     return 1;
    case 2u:  *p = (uint8_t *)REVRAM->mod_b_l;  *n = sizeof(REVRAM->mod_b_l);  return 1;
    case 3u:  *p = (uint8_t *)REVRAM->mod_b_r;  *n = sizeof(REVRAM->mod_b_r);  return 1;
    case 4u:  *p = (uint8_t *)FXRAM->mod2_l;    *n = sizeof(FXRAM->mod2_l);    return 1;
    case 5u:  *p = (uint8_t *)FXRAM->mod2_r;    *n = sizeof(FXRAM->mod2_r);    return 1;
    case 6u:  *p = (uint8_t *)REVRAM->mod2_b_l; *n = sizeof(REVRAM->mod2_b_l); return 1;
    case 7u:  *p = (uint8_t *)REVRAM->mod2_b_r; *n = sizeof(REVRAM->mod2_b_r); return 1;
    case 8u:  *p = (uint8_t *)FXRAM->pitch_buf; *n = sizeof(FXRAM->pitch_buf); return 1;
    case 9u:  *p = (uint8_t *)g_pitch_buf_b;    *n = sizeof(g_pitch_buf_b);    return 1;
    default:  return 0;
    }
}

COLD_TEXT int fx_ring_clear_step(fx_ring_job_t *job, uint8_t keep, uint32_t max_bytes) {
    uint8_t *p;
    uint32_t n;
    while (fx_ring(job->ring, &p, &n)) {
        uint32_t bit = (job->ring < 8u) ? (job->ring >> 1) : (job->ring - 4u);
        if ((keep >> bit) & 1u) { job->ring++; job->off = 0u; continue; }
        uint32_t c = n - job->off;
        if (c > max_bytes) c = max_bytes;
        memset(p + job->off, 0, c);
        job->off += c;
        if (job->off >= n) { job->ring++; job->off = 0u; }
        return 0;
    }
#if defined(__arm__)
    if (cold_code_ready() && !fx_v16_clear_dirty_step(&job->v16_reg, &job->v16_off, max_bytes)) return 0;
#endif
    return 1;
}

#define DLY_MARGIN 128u /* ring samples beyond the delay time: modulation swing + interpolation */

static float dly_time_ms(const fx_block_t *b) {
    return fx_curve_delay_ms(fx_sub_model(b->model), b->p[0], g_dly_sdram_ok != 0u); /* fx_curves.h */
}

/* ---- 4-Tap Modulated per-tap settings (v1.3.46) ------------------------------------------ */
/* The original fixed taps: shares of Time and per-side gains (also the defaults of a new unit). */
static const float MTAP_LEGACY_RAT[MTAP_TAPS] = { 0.25f, 0.50f, 0.75f, 1.00f };
static const float MTAP_LEGACY_L[MTAP_TAPS]   = { 0.42f, 0.16f, 0.46f, 0.14f };
static const float MTAP_LEGACY_R[MTAP_TAPS]   = { 0.16f, 0.42f, 0.14f, 0.46f };

typedef struct {
    uint8_t custom;              /* 0: the original fixed taps */
    uint8_t free;                /* times in samples (Free), else shares of Time (Sync) */
    uint8_t uniform_fb;          /* every tap sends the same share back: one filter path */
    float   t[MTAP_TAPS];        /* Sync: share of Time; Free: samples */
    float   gl[MTAP_TAPS], gr[MTAP_TAPS];
    float   fl[MTAP_TAPS];       /* share of the Feedback each tap sends back */
    float   fb_max;              /* Feedback ceiling that keeps the loop gain at or under 0.97 */
    mtap_unit_t src;             /* the settings the fields above were worked out from */
} mtap_rt_t;
static mtap_rt_t g_mtap[FX_TIME_INSTANCES]; /* kept across dly_layout_reset: set by dsp.c per preset */

COLD_TEXT void mtap_unit_default(mtap_unit_t *u, uint8_t block) {
    u->block = block;
    u->flags = 0u;
    for (uint32_t t = 0; t < MTAP_TAPS; t++) {
        uint32_t v = (uint32_t)(MTAP_LEGACY_RAT[t] * (float)MTAP_SYNC_ONE);
        float g = MTAP_LEGACY_L[t] + MTAP_LEGACY_R[t];
        float pan = MTAP_LEGACY_R[t] / g;
        u->tap[t].time_hi = (uint8_t)((v >> 7) & 0x7Fu);
        u->tap[t].time_lo = (uint8_t)(v & 0x7Fu);
        u->tap[t].fb_cc   = 127u;
        u->tap[t].pan_cc  = (uint8_t)(pan * 127.0f + 0.5f);
        u->tap[t].lvl_cc  = (uint8_t)(g / MTAP_LEVEL_MAX * 127.0f + 0.5f);
    }
}

void mtap_cfg_default(mtap_cfg_t *c) { /* not cold: dsp_init runs it at every boot, SDRAM or not */
    memset(c, 0, sizeof(*c));
    c->magic = MTAP_MAGIC;
    for (uint32_t k = 0; k < FX_TIME_INSTANCES; k++) c->u[k].block = MTAP_BLOCK_NONE;
}

int mtap_unit_valid(const mtap_unit_t *u) {
    return u && u->block < FX_NUM_BLOCKS;
}

const mtap_unit_t *mtap_find(const mtap_cfg_t *c, uint8_t block) {
    if (!c || c->magic != MTAP_MAGIC) return NULL;
    for (uint32_t k = 0; k < FX_TIME_INSTANCES; k++) {
        if (c->u[k].block == block && mtap_unit_valid(&c->u[k])) return &c->u[k];
    }
    return NULL;
}

/* Works out the per-tap gains, times and feedback ceiling. Runs only when the settings change. */
COLD_TEXT static void mtap_compute(mtap_rt_t *M, const mtap_unit_t *u) {
    M->src = *u;
    M->free = (u->flags & MTAP_FLAG_FREE) ? 1u : 0u;
    int loud = (u->flags & MTAP_FLAG_LOUD) ? 1 : 0;
    float lvl_max = loud ? MTAP_LEVEL_MAX_LOUD : MTAP_LEVEL_MAX;
    float sl = 0.0f, sr = 0.0f, sum_gl = 0.0f, sum_gr = 0.0f;
    M->uniform_fb = 1u;
    for (uint32_t t = 0; t < MTAP_TAPS; t++) {
        const mtap_tap_t *tp = &u->tap[t];
        float v = (float)((((uint32_t)tp->time_hi & 0x7Fu) << 7) | ((uint32_t)tp->time_lo & 0x7Fu));
        M->t[t] = M->free ? v * (MTAP_FREE_MS_MAX * 48.0f / 16383.0f) : v * (1.0f / (float)MTAP_SYNC_ONE);
        float g = (float)(tp->lvl_cc & 0x7Fu) * (lvl_max / 127.0f);
        float pan = (float)(tp->pan_cc & 0x7Fu) * (1.0f / 127.0f);
        M->gl[t] = g * (1.0f - pan);
        M->gr[t] = g * pan;
        M->fl[t] = (float)(tp->fb_cc & 0x7Fu) * (1.0f / 127.0f);
        if ((tp->fb_cc & 0x7Fu) != (u->tap[0].fb_cc & 0x7Fu)) M->uniform_fb = 0u;
        sum_gl += M->gl[t];
        sum_gr += M->gr[t];
        sl += M->gl[t] * M->fl[t];
        sr += M->gr[t] * M->fl[t];
    }
    if (loud) {
        /* #90: normalize feedback by total tap gain so Feedback alone sets decay (no runaway). */
        float sum_max = (sum_gl > sum_gr) ? sum_gl : sum_gr;
        if (sum_max > 1e-4f) {
            float fb_k = 1.0f / sum_max;
            for (uint32_t t = 0; t < MTAP_TAPS; t++) M->fl[t] *= fb_k;
            sl *= fb_k;
            sr *= fb_k;
        }
        float smax = (sl > sr) ? sl : sr;
        M->fb_max = (smax > 1e-6f) ? (0.97f / smax) : 1.0f;
        if (M->fb_max > 0.98f) M->fb_max = 0.98f;
    } else {
        float smax = (sl > sr) ? sl : sr;
        M->fb_max = (smax > 1e-6f) ? (0.97f / smax) : 1.0f;
    }
    M->custom = 1u;
}

/* Called every audio block by dsp.c: cheap unless the settings changed. */
void fx_set_mtap(int inst, const mtap_unit_t *u) {
    mtap_rt_t *M = &g_mtap[inst & (FX_TIME_INSTANCES - 1)];
    if (!mtap_unit_valid(u)) {
        M->custom = 0u;
        return;
    }
    if (M->custom) {
        const uint8_t *a = (const uint8_t *)&M->src, *b = (const uint8_t *)u;
        uint32_t i = 0;
        while (i < sizeof(mtap_unit_t) && a[i] == b[i]) i++;
        if (i == sizeof(mtap_unit_t)) return;
    }
    if (!cold_code_ready()) { M->custom = 0u; return; } /* no SDRAM: the original taps */
    mtap_compute(M, u);
}

/* The longest tap of instance `inst` playing block `b`, in samples (without modulation). */
static float mtap_longest(const mtap_rt_t *M, const fx_block_t *b) {
    float longest = 0.0f;
    for (uint32_t t = 0; t < MTAP_TAPS; t++) {
        float d = M->free ? M->t[t] : M->t[t] * dly_time_ms(b) * 48.0f;
        if (d > longest) longest = d;
    }
    return longest;
}

uint32_t fx_delay_need(const fx_block_t *b, int inst) {
    const mtap_rt_t *M = &g_mtap[inst & (FX_TIME_INSTANCES - 1)];
    if (fx_sub_model(b->model) == 6u && M->custom) return (uint32_t)mtap_longest(M, b) + DLY_MARGIN;
    /* Reverse (7) plays a whole chunk backwards: it needs twice its Time */
    return ((uint32_t)(dly_time_ms(b) * 48.0f) << (fx_sub_model(b->model) == 7u)) + DLY_MARGIN;
}

/* Clears samples [from, to) of instance k's ring. */
static void dly_clear(const dly_inst_t *D, uint32_t from, uint32_t to) {
    if (to <= from || !D->buf_l || !D->buf_r) return;
    int32_t p0 = D->anchor + D->dir * (int32_t)from, p1 = D->anchor + D->dir * (int32_t)(to - 1u);
    int32_t lo = (p0 < p1) ? p0 : p1;
    memset(&D->buf_l[lo], 0, (to - from) * sizeof(fxs_t));
    memset(&D->buf_r[lo], 0, (to - from) * sizeof(fxs_t));
}

/* Sets instance k's ring length. Growing clears the added samples that may hold old echoes (its
 * own echoes play on); shrinking keeps what still fits; starting from nothing begins clean.
 * Memory past `dirty` is silent already, so a delay that starts after a full reset, or after
 * fx_background_step tidied up, clears nothing here (inside an audio block). */
static void dly_resize(int k, uint32_t len) {
    dly_inst_t *D = &g_dly[k];
    if (len > D->max_len) len = D->max_len;
    if (len == D->len) return;
    if (D->clearing) {
        if (!g_dly_sdram_ok) {
            D->clr_len = len;
        } else {
            uint32_t need_clr = (len < D->dirty) ? len : D->dirty;
            if (need_clr > D->clr_len) D->clr_len = need_clr;
            if (len > D->dirty) D->dirty = len;
        }
        D->len = len;
        return;
    }
    if (len > D->len) {
        if (D->len == 0u) {
            D->wr = 0u; D->mod_ph = 0u; D->lp_l = D->lp_r = 0.0f;
            memset(D->lo_z, 0, sizeof(D->lo_z));
            memset(D->hi_z, 0, sizeof(D->hi_z));
            memset(D->flo_z, 0, sizeof(D->flo_z));
            memset(D->fhi_z, 0, sizeof(D->fhi_z));
            D->drain_blocks = 0u; D->trails_age = 0u;
        }
        dly_clear(D, D->len, (len < D->dirty) ? len : D->dirty);
        if (len > D->dirty) D->dirty = len;
    } else if (len > 0u && D->wr >= len) {
        D->wr %= len;
    }
    D->len = len;
}

/* What each delay instance needs now (fx_delay_need of its settings; 0 = not playing). With SDRAM
 * online, both instances have independent 2000 ms buffers; on OCRAM fallback they share 435 ms. */
void fx_set_delay_needs(uint32_t n0, uint32_t n1) {
    if (g_dly_sdram_ok) {
        if (n0 > DELAY_SDRAM_SAMPLES) n0 = DELAY_SDRAM_SAMPLES;
        if (n1 > DELAY_SDRAM_SAMPLES) n1 = DELAY_SDRAM_SAMPLES;
        dly_resize(0, n0);
        dly_resize(1, n1);
        return;
    }
    const uint32_t L = DELAY_MAX_SAMPLES;
    if (n0 > L) n0 = L;
    if (n1 > L) n1 = L;
    uint32_t l0 = n0, l1 = n1;
    if (n0 && n1 && n0 + n1 > L) {
        const uint32_t half = L / 2u;
        if (n0 <= half)      l1 = L - n0;
        else if (n1 <= half) l0 = L - n1;
        else                 { l0 = half; l1 = L - half; }
    }
    if (l0 < l1) { dly_resize(0, l0); dly_resize(1, l1); } /* shrink before growing: never overlap */
    else         { dly_resize(1, l1); dly_resize(0, l0); }
}

/* Buffers are cleared by fx_reset_state_step (fx_reset_region), not here: on SDRAM every line is
 * silent afterwards (dirty 0). The OCRAM fallback's two instances share one line, so neither can
 * tell what the other wrote: they stay all dirty (each grow clears what it adds). */
static void dly_layout_reset(void) {
    memset(g_dly, 0, sizeof(g_dly));
    if (g_dly_sdram_ok) {
        for (int k = 0; k < FX_TIME_INSTANCES; k++) {
            g_dly[k].buf_l   = g_dly_sdram_l[k];
            g_dly[k].buf_r   = g_dly_sdram_r[k];
            g_dly[k].anchor  = 0;
            g_dly[k].dir     = 1;
            g_dly[k].max_len = DELAY_SDRAM_SAMPLES;
        }
    } else {
        g_dly[0].buf_l = FXRAM->dly_l; g_dly[0].buf_r = FXRAM->dly_r;
        g_dly[0].anchor = 0;                              g_dly[0].dir = 1;  g_dly[0].max_len = DELAY_MAX_SAMPLES;
        g_dly[1].buf_l = FXRAM->dly_l; g_dly[1].buf_r = FXRAM->dly_r;
        g_dly[1].anchor = (int32_t)DELAY_MAX_SAMPLES - 1; g_dly[1].dir = -1; g_dly[1].max_len = DELAY_MAX_SAMPLES;
        g_dly[0].dirty = g_dly[1].dirty = DELAY_MAX_SAMPLES;
    }
}

static int dly_clear_step(dly_inst_t *D, uint32_t max_smp);
static void rev_begin_clear(rev_inst_t *R, int need_slow);
static int rev_clear_step(rev_inst_t *R);

int fx_background_step(uint32_t max_samples) {
    for (int k = 0; k < FX_TIME_INSTANCES; k++) {
        if (rev_clear_step(&g_rev[k])) return 1;
        if (dly_clear_step(&g_dly[k], max_samples)) return 1;
    }
    if (!g_dly_sdram_ok) return 0;
    for (int k = 0; k < FX_TIME_INSTANCES; k++) {
        dly_inst_t *D = &g_dly[k];
        if (D->dirty <= D->len || !D->buf_l || !D->buf_r) continue;
        uint32_t lo = (D->dirty - D->len > max_samples) ? D->dirty - max_samples : D->len;
        memset(&D->buf_l[lo], 0, (D->dirty - lo) * sizeof(fxs_t));
        memset(&D->buf_r[lo], 0, (D->dirty - lo) * sizeof(fxs_t));
        D->dirty = lo;
        return 1;
    }
    return 0;
}

/* Region `r` of the memory fx_reset_state clears: the OCRAM FX block (OCRAM delay lines, Mod,
 * pitch A, reverb B), reverb A, pitch B, the part of each SDRAM delay line that may hold echoes
 * (a line never used costs nothing), and any active SDRAM float plate/cloud tanks. 0 past the last. */
static int fx_reset_region(uint32_t r, uint8_t **p, uint32_t *n) {
    if (r == 0u) { *p = (uint8_t *)FXRAM;         *n = sizeof(fx_ocram_t);    return 1; }
    if (r == 1u) { *p = (uint8_t *)REVRAM;        *n = sizeof(rev_dtcm_t);    return 1; }
    if (r == 2u) { *p = (uint8_t *)g_pitch_buf_b; *n = sizeof(g_pitch_buf_b); return 1; }
    r -= 3u;
    if (r < 2u * FX_TIME_INSTANCES) {
        if (!g_dly_sdram_ok) { *p = NULL; *n = 0u; return 1; }
        *p = (uint8_t *)((r & 1u) ? g_dly_sdram_r[r >> 1] : g_dly_sdram_l[r >> 1]);
        *n = g_dly[r >> 1].dirty * sizeof(fxs_t);
        return 1;
    }
    r -= 2u * FX_TIME_INSTANCES;
    if (r < FX_TIME_INSTANCES) {
        *p = (uint8_t *)g_plate_sdram[r];
        *n = (g_plate_sdram[r] && (g_rev[r].plate_dirty || g_rev[r].pl.mode != 0u))
             ? (PLATE_SLOW_SAMPLES * sizeof(float)) : 0u;
        return 1;
    }
    return 0;
}

/* Advances `job` by clearing up to `max_bytes` of its current memory region.
 * Returns 1 while regions remain (0 once every region has been stepped past). */
static int fx_reset_clear_region_step(fx_reset_job_t *job, uint32_t max_bytes) {
    uint8_t *p;
    uint32_t n;
    if (!fx_reset_region(job->region, &p, &n)) return 0;
    if (n == 0u || !p) { job->region++; job->off = 0u; return 1; }
    uint32_t c = n - job->off;
    if (c > max_bytes) c = max_bytes;
    memset(p + job->off, 0, c);
    job->off += c;
    if (job->off >= n) { job->region++; job->off = 0u; }
    return 1;
}

int fx_reset_state_step(fx_reset_job_t *job, uint32_t max_bytes) {
    if (fx_reset_clear_region_step(job, max_bytes)) return 0;
#if defined(__arm__)
    if (cold_code_ready() && !fx_v16_clear_dirty_step(&job->v16_reg, &job->v16_off, max_bytes)) return 0;
#endif
    /* Everything cleared: the small state and its buffer pointers, in one go. */
    memset(g_pitch, 0, sizeof(g_pitch));
    memset(g_rev, 0, sizeof(g_rev));
    g_pitch[0].buf = FXRAM->pitch_buf;
    g_pitch[1].buf = g_pitch_buf_b;
    g_rev[0].t = &REVRAM->rev_a;
    g_rev[1].t = &FXRAM->rev_b;
    g_rev[0].plate_mem = g_plate_sdram[0];
    g_rev[1].plate_mem = g_plate_sdram[1];
    g_rev[0].rev_ext = REV_EXT_DEFAULT;
    g_rev[1].rev_ext = REV_EXT_DEFAULT;
    fx_reset_pre_time_state();
    dly_layout_reset();
    return 1;
}

void fx_reset_state(void) {
    fx_reset_job_t job = { 0u, 0u, 0u, 0u };
    while (!fx_reset_state_step(&job, 0xFFFFFFFFu)) {}
}

/* Claims the SDRAM delay lines and clears them once. SDRAM holds random data after power-up
 * (or whatever ran before a reset), while the delay bookkeeping treats a line as silent until it
 * is used (dirty 0 after dly_layout_reset). Without this clear, a preset that starts with a delay
 * on played that data at full scale until the feedback let it die away (v1.3.46). 2 x 2 x 192 KB,
 * about 4 ms, once, before any audio. Returns 1 when every line is ready. */
static int dly_sdram_claim(void) {
    int all_ok = 1;
    for (int k = 0; k < FX_TIME_INSTANCES; k++) {
        if (!g_dly_sdram_l[k]) g_dly_sdram_l[k] = (fxs_t *)sdram_alloc(DELAY_SDRAM_SAMPLES * sizeof(fxs_t));
        if (!g_dly_sdram_r[k]) g_dly_sdram_r[k] = (fxs_t *)sdram_alloc(DELAY_SDRAM_SAMPLES * sizeof(fxs_t));
        if (!g_dly_sdram_l[k] || !g_dly_sdram_r[k]) all_ok = 0;
    }
    if (!all_ok) return 0;
    for (int k = 0; k < FX_TIME_INSTANCES; k++) {
        memset(g_dly_sdram_l[k], 0, DELAY_SDRAM_SAMPLES * sizeof(fxs_t));
        memset(g_dly_sdram_r[k], 0, DELAY_SDRAM_SAMPLES * sizeof(fxs_t));
    }
    return 1;
}

/* Claims the SDRAM half (d1..d3 + pre-delay, then the Shimmer Plate's two 8 KB pitch-shifter rings:
 * 2 x 51 KB since v1.3.71) of the 32-bit float Studio Plate / Cloud / Shimmer Plate tanks. */
static void plate_sdram_claim(void) {
    for (int k = 0; k < FX_TIME_INSTANCES; k++) {
        if (!g_plate_sdram[k]) {
            g_plate_sdram[k] = (float *)sdram_alloc(PLATE_SLOW_SAMPLES * sizeof(float));
            if (g_plate_sdram[k]) memset(g_plate_sdram[k], 0, PLATE_SLOW_SAMPLES * sizeof(float));
        }
    }
}

typedef struct {
    eq_ext_cfg_t cfg;
    eq_biquad_t  bq[EQ_EXT_MAX_BANDS];
    float        out_gain;
    uint8_t      cached_mode;
    uint8_t      dirty;
} eq_slot_cache_t;

static eq_slot_cache_t  g_eq_fallback __attribute__((section(".dtcm")));
static eq_slot_cache_t *g_eq_slots;

/* Exact beat clock (v1.4.7, #141) */
volatile uint32_t g_beat_phase __attribute__((section(".dtcm")));
volatile uint32_t g_beat_inc   __attribute__((section(".dtcm")));
volatile uint8_t  g_beat_held  __attribute__((section(".dtcm")));
uint8_t           g_fx_beat_cycles[FX_ASSIGNABLE_SLOTS] __attribute__((section(".dtcm")));

COLD_TEXT void fx_beat_one(void) {
    g_beat_phase = 0u;
    g_beat_held  = 1u;
}

COLD_TEXT void fx_beat_free(void) {
    g_beat_held = 0u;
}

COLD_TEXT static uint32_t beat_lfo(int slot_idx, uint32_t *trem_ph) {
    uint32_t cycles = g_fx_beat_cycles[slot_idx];
    if (trem_ph && g_beat_held) {
        *trem_ph = g_beat_phase * cycles + beat_clock_trem_offset(g_fx_ext_p[slot_idx][0]);
    }
    return beat_u64_div_u32((uint64_t)g_beat_inc * (uint64_t)cycles + (uint64_t)(DSP_BLOCK_SIZE / 2u), (uint32_t)DSP_BLOCK_SIZE);
}

void fx_init(void) {
    g_spill_wg0 = 1.0f;
    g_spill_wg1 = 1.0f;
    g_evict_dly_mask = 0u;
    g_evict_rev_mask = 0u;
    g_evict_g0 = 1.0f;
    g_evict_g1 = 1.0f;
    g_beat_inc = beat_clock_inc(TEMPO_X10_DEFAULT);
    g_beat_phase = 0u;
    g_beat_held = 0u;
    memset(g_fx_beat_cycles, 0, sizeof(g_fx_beat_cycles));
    if (!g_dly_sdram_ok && sdram_ok()) g_dly_sdram_ok = dly_sdram_claim() ? 1u : 0u;
    if (sdram_ok()) plate_sdram_claim();
    if (!g_eq_slots && sdram_ok()) {
        g_eq_slots = (eq_slot_cache_t *)sdram_alloc(FX_ASSIGNABLE_SLOTS * sizeof(eq_slot_cache_t));
    }
#if defined(__arm__)
    if (cold_code_ready()) fx_v16_init();
#endif
    fx_set_eq_ext(NULL);
    fx_set_tone_cfg(NULL);
    fx_reset_state();
}

/* ----------------------------------------------------------------------------
 * 0. NOISE GATE (model: 0=Classic Gate, 1=Hard Metal Gate, 2=Downward Expander)
 *    Classic / Hard: p0=Threshold -80..-20 dB, p1=Release, p2=Hold, p3=Floor
 *    Downward Expander (Sentry / Zuul feel):
 *      p0=Threshold -80..-20 dB, p1=Ratio 1.5:1..inf:1, p2=Soft Knee 0..20 dB,
 *      p3=Release 1.0..120 ms (with fixed ultra-fast 0.2 ms Attack)
 * ---------------------------------------------------------------------------- */
__attribute__((optimize("Os")))
void fx_process_gate(int slot_idx, float l[DSP_BLOCK_SIZE], float r[DSP_BLOCK_SIZE], const fx_block_t *b) {
    fx_slot_state_t *st = slot_st(slot_idx);
    uint8_t sub = fx_sub_model(b->model);
    float thresh_db = fx_curve_gate_thresh_db(b->p[0]);
    float blk_in_pk = 0.0f, blk_out_pk = 0.0f, min_gn = 1.0f;

    if (sub == 2u) {
        /* Downward Expander: smooth soft-knee C1 gain curve in dB domain + 0.2 ms attack */
        float r_norm = (float)b->p[1] * (1.0f / 126.0f);
        float ratio  = (b->p[1] >= 127u) ? 40.0f : (1.2f + r_norm * r_norm * 18.8f);
        float slope  = ratio - 1.0f;
        if (slope > 30.0f) slope = 30.0f;
        float knee_db = (float)b->p[2] * (30.0f / 127.0f);
        float half_k  = 0.5f * knee_db;
        /* Exponential release 1.0 ms .. 500 ms */
        float rel_ms  = fast_exp2((float)b->p[3] * (8.96578f / 127.0f));
        float rel_c   = 1.0f / (rel_ms * 48.0f);
        if (rel_c > 0.35f) rel_c = 0.35f;
        float env_rel = (rel_ms <= 15.0f) ? 0.004f : (0.06f / rel_ms);
        if (env_rel < 0.0004f) env_rel = 0.0004f;
        if (env_rel > 0.004f)  env_rel = 0.004f;
        const float atk_c = 0.10f; /* ~0.2 ms attack @ 48 kHz: opens fast with zero transient chop */
        uint8_t ext0 = (slot_idx >= 0 && slot_idx < FX_ASSIGNABLE_SLOTS) ? (g_fx_ext_p[slot_idx][0] & 0x7Fu) : 0u;
        float max_att = (ext0 == 0u) ? 78.0f : (60.0f - ((float)(ext0 - 1u) * (54.0f / 126.0f)));

        float env = st->gate_env;
        float gn  = st->gate_gain;
        const float *sc = ((g_fx_tone.flags & FX_TONE_FLAG_GATE_SC) != 0u) ? g_gate_sc : NULL;
        for (int i = 0; i < DSP_BLOCK_SIZE; i++) {
            float pk;
            if (sc) {
                pk = f_abs(sc[i]);
            } else {
                float al = f_abs(l[i]);
                float ar = f_abs(r[i]);
                pk = (al > ar) ? al : ar;
            }
            if (pk > blk_in_pk) blk_in_pk = pk;
            /* Ultra-fast peak detector so pick attacks open the expander in <0.2 ms */
            if (pk > env) env += 0.50f * (pk - env);
            else          env += env_rel * (pk - env);

            float env_db = 6.0206f * fast_log2(env + 1e-6f);
            float under  = thresh_db - env_db;
            float att_db;
            if (under <= -half_k) {
                att_db = 0.0f;
            } else if (knee_db > 0.1f && under < half_k) {
                float x = under + half_k;
                att_db = slope * (x * x) / (2.0f * knee_db);
            } else {
                att_db = slope * under;
            }
            if (ext0 != 0u && att_db > max_att) att_db = max_att;

            float tgt_g;
            if (att_db <= 0.01f)      tgt_g = 1.0f;
            else if (att_db >= 78.0f) tgt_g = 0.0f;
            else                      tgt_g = fast_exp2(-att_db * (1.0f / 6.0206f));

            float c = (tgt_g > gn) ? atk_c : rel_c;
            gn += c * (tgt_g - gn);
            if (gn < min_gn) min_gn = gn;
            l[i] *= gn;
            r[i] *= gn;
            float ol = f_abs(l[i]);
            float or_ = f_abs(r[i]);
            float opk = (ol > or_) ? ol : or_;
            if (opk > blk_out_pk) blk_out_pk = opk;
        }
        st->gate_env  = env;
        st->gate_gain = gn;
        st->gate_hold_cnt = 0u;
    } else {
        int hard = (sub == 1u) ? 1 : 0;
        float thresh       = db_to_lin_approx(thresh_db);
        float close_thresh = hard ? thresh : (thresh * 0.708f); /* Classic: 3 dB close hysteresis */
        float rel_ms       = (hard ? 8.0f : 20.0f) + ((float)b->p[1] * ((hard ? 180.0f : 480.0f) / 127.0f));
        float rel_coef     = 1.0f / (rel_ms * 48.0f);
        uint32_t hold_n    = (uint32_t)b->p[2] * (hard ? 24u : 56u);
        float floor_g      = hard ? 0.0f : ((float)b->p[3] * (0.35f / 127.0f));
        float atk_c        = hard ? 0.25f : 0.08f;

        float env = st->gate_env;
        float gn  = st->gate_gain;
        uint32_t hc = st->gate_hold_cnt;
        const float *sc = ((g_fx_tone.flags & FX_TONE_FLAG_GATE_SC) != 0u) ? g_gate_sc : NULL;

        for (int i = 0; i < DSP_BLOCK_SIZE; i++) {
            float pk;
            if (sc) {
                pk = f_abs(sc[i]);
            } else {
                float al = f_abs(l[i]);
                float ar = f_abs(r[i]);
                pk = (al > ar) ? al : ar;
            }
            if (pk > blk_in_pk) blk_in_pk = pk;
            if (pk > env) env += (hard ? 0.45f : 0.25f) * (pk - env);
            else          env += (hard ? 0.008f : 0.002f) * (pk - env);

            float thr = (!hard && (gn >= 0.5f || hc > 0u)) ? close_thresh : thresh;
            if (env >= thr) {
                hc = hold_n;
                gn += atk_c * (1.0f - gn);
            } else if (hc > 0u) {
                hc--;
                gn += 0.06f * (1.0f - gn);
            } else {
                gn += rel_coef * (floor_g - gn);
            }
            if (gn < min_gn) min_gn = gn;
            l[i] *= gn;
            r[i] *= gn;
            float ol = f_abs(l[i]);
            float or_ = f_abs(r[i]);
            float opk = (ol > or_) ? ol : or_;
            if (opk > blk_out_pk) blk_out_pk = opk;
        }
        st->gate_env = env;
        st->gate_gain = gn;
        st->gate_hold_cnt = hc;
    }

    comp_meter_t *m = &g_comp_meter[(slot_idx >= 0 && slot_idx < FX_ASSIGNABLE_SLOTS) ? slot_idx : 0];
    if (blk_in_pk > m->in_pk) m->in_pk = blk_in_pk;
    if (blk_out_pk > m->out_pk) m->out_pk = blk_out_pk;
    float g_db = (min_gn <= 0.025f) ? -32.0f : (6.0206f * fast_log2(min_gn));
    if (g_db < -32.0f) g_db = -32.0f;
    if (g_db > 0.0f)   g_db = 0.0f;
    if (!m->has_gain || g_db < m->gain_db) {
        m->gain_db = g_db;
        m->has_gain = 1u;
    }
}

/* ----------------------------------------------------------------------------
 * 1. COMPRESSOR: eight models voiced after classic compressors, see comp.h
 * ---------------------------------------------------------------------------- */
/* Meter holds per slot since the last fx_take_comp_meters: the block gain (out vs in, dB) with
 * the largest magnitude, and the In / Out peaks. Blocks quieter than -70 dBFS in don't count. */
#define COMP_METER_MIN_E (1e-7f * (float)DSP_BLOCK_SIZE) /* -70 dBFS mean square over a block */

void fx_process_comp(int slot_idx, float l[DSP_BLOCK_SIZE], float r[DSP_BLOCK_SIZE], const fx_block_t *b) {
    fx_slot_state_t *st = slot_st(slot_idx);
    comp_process(&st->comp, fx_sub_model(b->model), b->p,
                 (uint8_t)((g_fx_tone.flags & FX_TONE_FLAG_COMP_NO_HISS) == 0u), l, r);
    comp_meter_t *m = &g_comp_meter[(slot_idx >= 0 && slot_idx < FX_ASSIGNABLE_SLOTS) ? slot_idx : 0];
    const comp_state_t *c = &st->comp;
    if (c->m_in_pk > m->in_pk) m->in_pk = c->m_in_pk;
    if (c->m_out_pk > m->out_pk) m->out_pk = c->m_out_pk;
    if (c->m_in_e > COMP_METER_MIN_E) {
        float g = 3.0103f * fast_log2((c->m_out_e + 1e-12f) / c->m_in_e);
        if (!m->has_gain || f_abs(g) > f_abs(m->gain_db)) m->gain_db = g;
        m->has_gain = 1u;
    }
}

__attribute__((optimize("Os")))  /* 25 times a second: keep it small, not unrolled */
COLD_TEXT void fx_take_comp_meters(uint8_t gain[FX_ASSIGNABLE_SLOTS], float in_pk[FX_ASSIGNABLE_SLOTS],
                         float out_pk[FX_ASSIGNABLE_SLOTS]) {
    for (int i = 0; i < FX_ASSIGNABLE_SLOTS; i++) {
        comp_meter_t *m = &g_comp_meter[i];
        float s = m->has_gain ? 64.0f + 2.0f * m->gain_db : 64.0f;
        s += (s >= 0.0f) ? 0.5f : -0.5f;
        gain[i] = (s >= 127.0f) ? 127u : (s <= 0.0f) ? 0u : (uint8_t)s;
        in_pk[i] = m->in_pk;
        out_pk[i] = m->out_pk;
        *m = (comp_meter_t){ 0 };
    }
}

/* ----------------------------------------------------------------------------
 * Intelligent Diatonic Scale Harmonizer helper (FX_PITCH model 6):
 *   4x decimated (12 kHz) YIN CMNDF monophonic pitch tracker covering E2 (82 Hz) .. E6 (1319 Hz).
 *   Runs once every 8 audio blocks (~32 us on Cortex-M7 -> ~0.4% avg CPU!).
 * ---------------------------------------------------------------------------- */
#define HARM_W       128
#define HARM_MIN_LAG 9    /* 12000 / 9   = 1333 Hz (E6) */
#define HARM_MAX_LAG 150  /* 12000 / 150 =   80 Hz (below E2) */

static float g_harm_win[HARM_W + HARM_MAX_LAG + 2] __attribute__((section(".dtcm")));
static float g_harm_d[HARM_MAX_LAG + 2]            __attribute__((section(".dtcm")));

static const uint8_t k_harm_scales[6][7] = {
    { 0, 2, 4, 5, 7, 9, 11 }, /* 0: Major (Ionian) */
    { 0, 2, 3, 5, 7, 8, 10 }, /* 1: Natural Minor (Aeolian) */
    { 0, 2, 3, 5, 7, 8, 11 }, /* 2: Harmonic Minor */
    { 0, 2, 3, 5, 7, 9, 10 }, /* 3: Dorian */
    { 0, 2, 4, 5, 7, 9, 10 }, /* 4: Mixolydian */
    { 0, 3, 5, 7, 10, 0, 0 }, /* 5: Pentatonic Minor (5 notes) */
};
static const int8_t k_harm_steps7[8] = { -5, -4, -3, -2, 2, 3, 4, 5 };
static const int8_t k_harm_steps5[8] = { -4, -3, -2, -1, 1, 2, 3, 4 };

#ifdef FX_HARM_TAU4
/* Four lags per pass over the window: each lag's sum keeps its own order (the same floats as one lag
 * at a time), but the four chains don't wait for each other. One lag at a time, every add waited for
 * the one before: the tracker took 245 000 cycles (41 % of a block) every 8th block on a TONEX Pedal,
 * about 117 000 this way (both with a note playing). */
static int g_harm_tau4 = 1; /* host tests compare both paths */
#if defined(__arm__)
__attribute__((section(".itcm"), optimize("O2")))
#else
__attribute__((optimize("O2")))
#endif
static void harm_diff_lags(int tau, int n, float *out) {
    const float *w = g_harm_win;
    if (n == 4) {
        float a0 = 0.0f, a1 = 0.0f, a2 = 0.0f, a3 = 0.0f;
        for (int i = 0; i < HARM_W; i++) {
            const float x = w[i];
            const float d0 = x - w[i + tau], d1 = x - w[i + tau + 1], d2 = x - w[i + tau + 2], d3 = x - w[i + tau + 3];
            a0 += d0 * d0; a1 += d1 * d1; a2 += d2 * d2; a3 += d3 * d3;
        }
        out[0] = a0; out[1] = a1; out[2] = a2; out[3] = a3;
        return;
    }
    for (int k = 0; k < n; k++) {
        float a = 0.0f;
        for (int i = 0; i < HARM_W; i++) {
            const float d = w[i] - w[i + tau + k];
            a += d * d;
        }
        out[k] = a;
    }
}
#endif

/* The ratio voice `V` plays for a note `pc` semitones above the key: `iv` steps along the scale. */
__attribute__((optimize("Os")))
static void harm_voice_lock(harm_voice_t *V, int pc, uint8_t key, uint8_t scale, uint8_t iv) {
    int len = (scale == 5u) ? 5 : 7;
    const uint8_t *sc = k_harm_scales[scale];
    int deg = 0;
    int best_dist = 99;
    for (int i = 0; i < len; i++) {
        int dist = pc - (int)sc[i];
        if (dist < 0) dist = -dist;
        if (dist < best_dist) {
            best_dist = dist;
            deg = i;
        }
    }

    int step = (scale == 5u) ? (int)k_harm_steps5[iv] : (int)k_harm_steps7[iv];
    int tgt_deg = deg + step;
    int oct = 0;
    while (tgt_deg < 0)    { tgt_deg += len; oct--; }
    while (tgt_deg >= len) { tgt_deg -= len; oct++; }
    int semi = (int)sc[tgt_deg] + oct * 12 - pc;
    if (semi < -12) semi = -12;
    if (semi >  12) semi =  12;

    uint16_t cfg_sig = (uint16_t)((key & 0x0Fu) | ((scale & 0x0Fu) << 4) | ((iv & 0x0Fu) << 8));
    if (cfg_sig != V->last_cfg) {
        V->last_cfg  = cfg_sig;
        V->cand_semi = (int8_t)semi;
        V->cand_cnt  = 2u;
    } else if (semi == (int)V->cand_semi) {
        if (V->cand_cnt < 4u) V->cand_cnt++;
    } else {
        V->cand_semi = (int8_t)semi;
        V->cand_cnt  = 1u;
    }
    if (V->cand_cnt >= 2u) {
        V->target = fast_exp2((float)semi * (1.0f / 12.0f));
    }
}

__attribute__((optimize("Os")))
static void harm_track_finish(pitch_inst_t *P, int best_tau, int found_thresh, float best_cmndf,
                              uint8_t key, uint8_t scale, uint8_t iv, uint8_t iv2) {
    if (best_tau < HARM_MIN_LAG || (!found_thresh && best_cmndf > 0.30f)) return;

    float tau_f = (float)best_tau;
    float d0 = g_harm_d[best_tau - 1];
    float d1 = g_harm_d[best_tau];
    float d2 = g_harm_d[best_tau + 1];
    float denom = 2.0f * (d0 - 2.0f * d1 + d2);
    if (f_abs(denom) > 1e-9f) {
        float delta = (d0 - d2) / denom;
        if (delta > -0.5f && delta < 0.5f) tau_f += delta;
    }

    float freq = 12000.0f / tau_f;
    if (freq < 75.0f || freq > 1400.0f) return;
    float midi_f = 69.0f + 12.0f * fast_log2(freq * (1.0f / 440.0f));
    int midi = (int)(midi_f + ((midi_f >= 0.0f) ? 0.5f : -0.5f));

    int pc = (midi - (int)key) % 12;
    if (pc < 0) pc += 12;

    harm_voice_lock(&P->harm[0], pc, key, scale, iv);
    if (iv2 > 0u) harm_voice_lock(&P->harm[1], pc, key, scale, (uint8_t)(iv2 - 1u));
}

#if DSP_BLOCK_SIZE <= 24
#if defined(__arm__)
__attribute__((section(".itcm"), optimize("O2")))
#else
__attribute__((optimize("O2")))
#endif
static int harm_win_fill_step(pitch_inst_t *P) {
    const int n_win = HARM_W + HARM_MAX_LAG + 2;
    const int chunk = (DSP_BLOCK_SIZE <= 12) ? 70 : 140;
    int i = (int)g_harm_job.win_pos;
    int end = i + chunk;
    if (end > n_win) end = n_win;
    uint32_t start = g_harm_job.win_start;
    float energy = g_harm_job.win_energy;
    const int16_t *buf = P->buf;
    for (; i < end; i++) {
        uint32_t idx = start + (uint32_t)(i * 4);
        int32_t acc = (int32_t)buf[idx & PITCH_BUF_MASK]
                    + (int32_t)buf[(idx + 1u) & PITCH_BUF_MASK]
                    + (int32_t)buf[(idx + 2u) & PITCH_BUF_MASK]
                    + (int32_t)buf[(idx + 3u) & PITCH_BUF_MASK];
        float v = (float)acc * (0.25f / 32760.0f);
        g_harm_win[i] = v;
        if (i >= HARM_MAX_LAG) energy += v * v;
    }
    g_harm_job.win_pos    = (uint16_t)i;
    g_harm_job.win_energy = energy;
    if (i >= n_win) {
        if (energy < 1.5e-4f) {
            g_harm_job.owner = 0;
            return 0;
        }
        g_harm_d[0] = 0.0f;
        return 1;
    }
    return 0;
}

__attribute__((optimize("Os")))
static int harm_track_start(pitch_inst_t *P, uint32_t wr, uint8_t key, uint8_t scale, uint8_t iv, uint8_t iv2) {
    if (g_harm_job.owner && g_harm_job.owner != P) {
        if (g_harm_job.idle_blks >= 2u) {
            g_harm_job.owner = 0;
        } else {
            if (g_harm_job.idle_blks < 255u) g_harm_job.idle_blks++;
            return 0;
        }
    }
    const int n_win = HARM_W + HARM_MAX_LAG + 2;
    g_harm_job.owner        = P;
    g_harm_job.win_start    = wr - (uint32_t)(n_win * 4);
    g_harm_job.win_pos      = 0u;
    g_harm_job.win_energy   = 0.0f;
    g_harm_job.tau          = 1;
    g_harm_job.best_tau     = -1;
    g_harm_job.found_thresh = 0;
    g_harm_job.run_sum      = 0.0f;
    g_harm_job.best_cmndf   = 1.0f;
    g_harm_job.prev_cmndf   = 1.0f;
    g_harm_job.key          = key;
    g_harm_job.scale        = scale;
    g_harm_job.iv           = iv;
    g_harm_job.iv2          = iv2;
    g_harm_job.idle_blks    = 0u;
    (void)harm_win_fill_step(P);
    return 1;
}

__attribute__((optimize("Os")))
static void harm_track_step(pitch_inst_t *P) {
    if (g_harm_job.owner != P) return;
    g_harm_job.idle_blks = 0u;
    const int n_win = HARM_W + HARM_MAX_LAG + 2;
    if ((int)g_harm_job.win_pos < n_win) {
        (void)harm_win_fill_step(P);
        return;
    }
    int   tau          = g_harm_job.tau;
    int   end          = tau + ((DSP_BLOCK_SIZE <= 12) ? 8 : 16);
    if (end > HARM_MAX_LAG + 2) end = HARM_MAX_LAG + 2;
    float run_sum      = g_harm_job.run_sum;
    int   best_tau     = g_harm_job.best_tau;
    float best_cmndf   = g_harm_job.best_cmndf;
    int   found_thresh = g_harm_job.found_thresh;
    float prev_cmndf   = g_harm_job.prev_cmndf;
    int   done         = 0;
#ifdef FX_HARM_TAU4
    int   lag_done     = tau - 1;
#endif
    for (; tau < end; tau++) {
        float diff_sum;
#ifdef FX_HARM_TAU4
        if (g_harm_tau4) {
            if (tau > lag_done) {
                int n = end - tau;
                if (n > 4) n = 4;
                harm_diff_lags(tau, n, &g_harm_d[tau]);
                lag_done = tau + n - 1;
            }
            diff_sum = g_harm_d[tau];
        } else
#endif
        {
            diff_sum = 0.0f;
            for (int i = 0; i < HARM_W; i++) {
                float d = g_harm_win[i] - g_harm_win[i + tau];
                diff_sum += d * d;
            }
        }
        g_harm_d[tau] = diff_sum;
        run_sum += diff_sum;
        float cmndf = (run_sum > 1e-9f) ? (diff_sum * (float)tau / run_sum) : 1.0f;

        if (tau >= HARM_MIN_LAG && tau <= HARM_MAX_LAG) {
            if (!found_thresh) {
                if (cmndf < best_cmndf) {
                    best_cmndf = cmndf;
                    best_tau = tau;
                }
                if (cmndf < 0.20f) {
                    found_thresh = 1;
                    best_cmndf = cmndf;
                    best_tau = tau;
                }
            } else {
                if (cmndf < best_cmndf) {
                    best_cmndf = cmndf;
                    best_tau = tau;
                } else if (cmndf > prev_cmndf) {
                    done = 1;
                    break;
                }
            }
        }
        prev_cmndf = cmndf;
    }
    if (done || tau > HARM_MAX_LAG + 1) {
        g_harm_job.owner = 0;
        harm_track_finish(P, best_tau, found_thresh, best_cmndf,
                          g_harm_job.key, g_harm_job.scale, g_harm_job.iv, g_harm_job.iv2);
    } else {
        g_harm_job.tau          = tau;
        g_harm_job.run_sum      = run_sum;
        g_harm_job.best_tau     = best_tau;
        g_harm_job.best_cmndf   = best_cmndf;
        g_harm_job.found_thresh = found_thresh;
        g_harm_job.prev_cmndf   = prev_cmndf;
    }
}
#else
__attribute__((optimize("Os")))
static void harm_track_update(pitch_inst_t *P, uint32_t wr, uint8_t key, uint8_t scale, uint8_t iv, uint8_t iv2) {
    const int n_win = HARM_W + HARM_MAX_LAG + 2;
    uint32_t start = wr - (uint32_t)(n_win * 4);
    float energy = 0.0f;
    for (int i = 0; i < n_win; i++) {
        uint32_t idx = start + (uint32_t)(i * 4);
        int32_t acc = (int32_t)P->buf[idx & PITCH_BUF_MASK]
                    + (int32_t)P->buf[(idx + 1u) & PITCH_BUF_MASK]
                    + (int32_t)P->buf[(idx + 2u) & PITCH_BUF_MASK]
                    + (int32_t)P->buf[(idx + 3u) & PITCH_BUF_MASK];
        float v = (float)acc * (0.25f / 32760.0f);
        g_harm_win[i] = v;
        if (i >= HARM_MAX_LAG) energy += v * v;
    }
    if (energy < 1.5e-4f) return; /* silence / quiet tail: keep holding last locked harmony */

    float run_sum = 0.0f;
    int   best_tau = -1;
    float best_cmndf = 1.0f;
    int   found_thresh = 0;
    float prev_cmndf = 1.0f;
    g_harm_d[0] = 0.0f;

#ifdef FX_HARM_TAU4
    int lag_done = 0; /* g_harm_d[1..lag_done] are worked out */
#endif
    for (int tau = 1; tau <= HARM_MAX_LAG + 1; tau++) {
        float diff_sum;
#ifdef FX_HARM_TAU4
        if (g_harm_tau4) {
            if (tau > lag_done) {
                int n = HARM_MAX_LAG + 2 - tau; /* the window holds lags up to HARM_MAX_LAG + 1 */
                if (n > 4) n = 4;
                harm_diff_lags(tau, n, &g_harm_d[tau]);
                lag_done = tau + n - 1;
            }
            diff_sum = g_harm_d[tau];
        } else
#endif
        {
            diff_sum = 0.0f;
            for (int i = 0; i < HARM_W; i++) {
                float d = g_harm_win[i] - g_harm_win[i + tau];
                diff_sum += d * d;
            }
        }
        g_harm_d[tau] = diff_sum;
        run_sum += diff_sum;
        float cmndf = (run_sum > 1e-9f) ? (diff_sum * (float)tau / run_sum) : 1.0f;

        if (tau >= HARM_MIN_LAG && tau <= HARM_MAX_LAG) {
            if (!found_thresh) {
                if (cmndf < best_cmndf) {
                    best_cmndf = cmndf;
                    best_tau = tau;
                }
                if (cmndf < 0.20f) {
                    found_thresh = 1;
                    best_cmndf = cmndf;
                    best_tau = tau;
                }
            } else {
                if (cmndf < best_cmndf) {
                    best_cmndf = cmndf;
                    best_tau = tau;
                } else if (cmndf > prev_cmndf) {
                    break; /* reached first valley bottom */
                }
            }
        }
        prev_cmndf = cmndf;
    }

    harm_track_finish(P, best_tau, found_thresh, best_cmndf, key, scale, iv, iv2);
}
#endif

/* ----------------------------------------------------------------------------
 * 9. PITCH / OCTAVE (model: 0=Octave Down, 1=Octave Up / 12-String, 2=Organ -1/+1,
 *                    3=Detune Doubler, 4=Whammy Pitch Shift -12..+12 st,
 *                    5=Drop Tune 0..-12 st, 6=Intelligent Diatonic Harmonizer,
 *                    7=Pitch Glide)
 * ---------------------------------------------------------------------------- */

/* Pitch Glide: a momentary whammy. Switching the block on glides the pitch to the Interval over
 * the Rise time; switching it off glides back over the Fall time. dsp.c calls it while Off too:
 * at rest it only writes its ring, so switching on starts at once, with no old audio in it. The
 * glide is linear in semitones, interpolated per sample, and stays on one side of unison (the
 * shifter re-locks, with a jump, when the pitch crosses it); the wet signal fades in and out
 * over ~5 ms at unison, where the shifter's small delay would click.
 * p0 Interval -24..+24 st, p1 Rise 5 ms..2 s, p2 Fall 5 ms..2 s, p3 Mix (100 % = only the glide).
 * Runs from ITCM via the cold blob. */
EXT_ITCM static void pitch_glide_block(pitch_inst_t *P, float l[DSP_BLOCK_SIZE], float r[DSP_BLOCK_SIZE], const fx_block_t *b) {
    if (!P->glide_active) {
        if (!b->enabled) { /* at rest: keep the ring fresh, leave the signal dry */
            for (int i = 0; i < DSP_BLOCK_SIZE; i++) P->buf[(P->wr + (uint32_t)i) & PITCH_BUF_MASK] = f_to_q15(0.5f * (l[i] + r[i]));
            P->wr += (uint32_t)DSP_BLOCK_SIZE;
            return;
        }
        P->glide_active = 1u;
        P->glide_semi = 0.0f;
        P->glide_env = 0.0f;
        P->lp_l = P->lp_r = 0.0f;
        P->v1.inited = 0u;
    }
    int semi_i = (int)(((float)b->p[0] * 48.0f + 63.5f) / 127.0f) - 24;
    if (semi_i < -24) semi_i = -24;
    if (semi_i >  24) semi_i =  24;
    const float rise = (float)b->p[1] * (1.0f / 127.0f), fall = (float)b->p[2] * (1.0f / 127.0f);
    const float t_ms = b->enabled ? (5.0f + 1995.0f * rise * rise) : (5.0f + 1995.0f * fall * fall);
    const float target = b->enabled ? (float)semi_i : 0.0f;
    const float mix = (float)b->p[3] * (1.0f / 127.0f);

    /* one block's step: the whole interval over the Rise / Fall time */
    float span = (float)((semi_i < 0) ? -semi_i : semi_i);
    if (span < 1.0f) span = 1.0f;
    const float step = (span / t_ms) * DSP_BLK_MS_SCALE;
    float s0 = P->glide_semi, s1 = s0;
    if (s1 < target) { s1 += step; if (s1 > target) s1 = target; }
    else if (s1 > target) { s1 -= step; if (s1 < target) s1 = target; }
    float r0 = fast_exp2(s0 * (1.0f / 12.0f)), r1 = fast_exp2(s1 * (1.0f / 12.0f));
    if (semi_i < 0) { /* a glide down stays below unison */
        if (r0 > 0.99999f) r0 = 0.99999f;
        if (r1 > 0.99999f) r1 = 0.99999f;
    }
    const float dr = (r1 - r0) * (1.0f / (float)DSP_BLOCK_SIZE);

    /* the wet fade: up while on or away from unison, down only once back at rest */
    const float env_tgt = (b->enabled || s1 != 0.0f) ? 1.0f : 0.0f;
    float env = P->glide_env, lpl = P->lp_l, ratio = r0;
    uint32_t wr = P->wr;
    for (int i = 0; i < DSP_BLOCK_SIZE; i++) {
        float x = 0.5f * (l[i] + r[i]);
        P->buf[wr & PITCH_BUF_MASK] = f_to_q15(x);
        ratio += dr;
        float w = pitch_voice_step(P->buf, PITCH_BUF_MASK, wr, &P->v1, 1024.0f, ratio);
        lpl += 0.80f * (w - lpl);
        env += 0.0042f * (env_tgt - env);
        const float wg = env * mix;
        l[i] = l[i] * (1.0f - wg) + lpl * wg;
        r[i] = r[i] * (1.0f - wg) + lpl * wg;
        wr++;
    }
    if (env_tgt == 0.0f && env < 0.001f) env = 0.0f;
    P->wr = wr;
    P->lp_l = P->lp_r = lpl;
    P->glide_semi = s1;
    P->glide_env = env;
    P->glide_active = (b->enabled || s1 != 0.0f || env > 0.0f) ? 1u : 0u;
}
__attribute__((section(".itcm")))
void fx_process_pitch(int slot_idx, int inst, float l[DSP_BLOCK_SIZE], float r[DSP_BLOCK_SIZE], const fx_block_t *b) {
    pitch_inst_t *P = &g_pitch[inst & (FX_TIME_INSTANCES - 1)];
    uint8_t m = fx_sub_model(b->model);
    uint32_t wr = P->wr;
    float lpl = P->lp_l;
    float lpr = P->lp_r;

    if (m != 4u) P->whammy_inited = 0u;
#if DSP_BLOCK_SIZE <= 24
    if (m != 6u && g_harm_job.owner == P) g_harm_job.owner = 0;
#endif
    if (m == 7u) {
        if (ext_itcm_ready()) pitch_glide_block(P, l, r, b); /* without the cold blob's ITCM part: dry */
        return;
    }
    if (m == 2u) {
        /* Organ (-1 Oct + +1 Oct simultaneously!) p0=Sub, p1=OctUp, p2=Dry, p3=Tone */
        float sub_g = (float)b->p[0] * (1.25f / 127.0f);
        float up_g  = (float)b->p[1] * (1.15f / 127.0f);
        float dry_g = (float)b->p[2] * (1.15f / 127.0f);
        float lp_c  = 0.12f + ((float)b->p[3] * (0.65f / 127.0f));
        for (int i = 0; i < DSP_BLOCK_SIZE; i++) {
            float x = 0.5f * (l[i] + r[i]);
            P->buf[wr & PITCH_BUF_MASK] = f_to_q15(x);
            float sub = pitch_voice_step(P->buf, PITCH_BUF_MASK, wr, &P->v1, 1440.0f, 0.5f);
            float up  = pitch_voice_step(P->buf, PITCH_BUF_MASK, wr, &P->v2, 1152.0f, 2.0f);
            float wet = sub * sub_g + up * up_g;
            lpl += lp_c * (wet - lpl);
            float out_l = l[i] * dry_g + lpl;
            float out_r = r[i] * dry_g + lpl;
            l[i] = out_l;
            r[i] = out_r;
            wr++;
        }
        lpr = lpl;
    } else if (m == 3u) {
        /* Eventide-style Stereo Detune Doubler: p0=Detune (±5..±35c), p1=Mix, p2=Window, p3=Tone */
        float cents = 5.0f + ((float)b->p[0] * (30.0f / 127.0f));
        float r_dn  = fast_exp2(-cents / 1200.0f);
        float r_up  = fast_exp2( cents / 1200.0f);
        float mix   = (float)b->p[1] * (1.0f / 127.0f);
        float win   = 768.0f + ((float)b->p[2] * (1024.0f / 127.0f));
        float lp_c  = 0.18f + ((float)b->p[3] * (0.75f / 127.0f));
        for (int i = 0; i < DSP_BLOCK_SIZE; i++) {
            float x = 0.5f * (l[i] + r[i]);
            P->buf[wr & PITCH_BUF_MASK] = f_to_q15(x);
            float wl  = pitch_voice_step(P->buf, PITCH_BUF_MASK, wr, &P->v1, win, r_dn);
            float wrs = pitch_voice_step(P->buf, PITCH_BUF_MASK, wr, &P->v2, win, r_up);
            lpl += lp_c * (wl - lpl);
            lpr += lp_c * (wrs - lpr);
            l[i] = l[i] * (1.0f - 0.5f * mix) + lpl * mix;
            r[i] = r[i] * (1.0f - 0.5f * mix) + lpr * mix;
            wr++;
        }
    } else if (m == 5u) {
        /* Alternate-Tuning Drop Shifter: p0=Drop (0..-12 st), p1=Tracking (Fast..Smooth),
         * p2=Tone (Dark..Crisp), p3=Mix (default 100% wet for true down-tuning). */
        int drop = (int)(((uint32_t)b->p[0] * 12u + 63u) / 127u);
        if (drop < 0) drop = 0;
        if (drop > 12) drop = 12;
        if (drop == 0) {
            /* Standard tuning (0 st): zero-latency transparent pass-through while keeping ring warm */
            for (int i = 0; i < DSP_BLOCK_SIZE; i++) {
                P->buf[wr & PITCH_BUF_MASK] = f_to_q15(0.5f * (l[i] + r[i]));
                wr++;
            }
        } else {
            float ratio = fast_exp2(-(float)drop * (1.0f / 12.0f));
            float win   = 512.0f + ((float)b->p[1] * (1024.0f / 127.0f)); /* ~10.7..32 ms SOLA window */
            float lp_c  = 0.16f + ((float)b->p[2] * (0.82f / 127.0f));
            float mix   = (float)b->p[3] * (1.0f / 127.0f);
            float dry_g = 1.0f - mix;
            for (int i = 0; i < DSP_BLOCK_SIZE; i++) {
                float x = 0.5f * (l[i] + r[i]);
                P->buf[wr & PITCH_BUF_MASK] = f_to_q15(x);
                float w = pitch_voice_step(P->buf, PITCH_BUF_MASK, wr, &P->v1, win, ratio);
                lpl += lp_c * (w - lpl);
                l[i] = l[i] * dry_g + lpl * mix;
                r[i] = r[i] * dry_g + lpl * mix;
                wr++;
            }
            lpr = lpl;
        }
    } else if (m == 6u) {
        /* Intelligent Diatonic Scale Harmonizer:
         * p0=Key (0..11: C..B), p1=Scale (0..5), p2=Interval (0..7: -6th..-3rd,+3rd..+6th), p3=Mix
         * Second voice, from the same tracked note (both shift the dry guitar, never each other):
         * ext_p[0]=Interval (0=off, 1..8: -6th..-3rd,+3rd..+6th), ext_p[1]=Balance (0/64=both full,
         * 1=voice 1 only, 127=voice 2 only), ext_p[2]=Spread (0=both centred .. 127=voice 1 left, 2 right) */
        uint8_t key   = (uint8_t)(((uint32_t)b->p[0] * 11u + 63u) / 127u);
        uint8_t scale = (uint8_t)(((uint32_t)b->p[1] * 5u  + 63u) / 127u);
        uint8_t iv    = (uint8_t)(((uint32_t)b->p[2] * 7u  + 63u) / 127u);
        if (key > 11u)  key = 11u;
        if (scale > 5u) scale = 5u;
        if (iv > 7u)    iv = 7u;
        const uint8_t *ext = (slot_idx >= 0 && slot_idx < FX_ASSIGNABLE_SLOTS) ? g_fx_ext_p[slot_idx] : 0;
        uint8_t iv2   = ext ? ext[0] : 0u;
        if (iv2 > 8u)   iv2 = 8u;

        float mix   = (float)b->p[3] * (1.0f / 127.0f);
        float dry_g = (mix <= 0.5f) ? 1.0f : (2.0f * (1.0f - mix));
        float wet_g = (mix <= 0.5f) ? (2.0f * mix) : 1.0f;

        for (int v = 0; v < 2; v++) {
            harm_voice_t *V = &P->harm[v];
            if (V->ratio < 0.4f || V->ratio > 2.5f) {
                V->ratio = 1.0f;
                V->target = 1.0f;
            }
            V->ratio += (0.25f * DSP_BLK_MS_SCALE) * (V->target - V->ratio);
        }
        float ratio = P->harm[0].ratio;

        if (iv2 == 0u) {
            for (int i = 0; i < DSP_BLOCK_SIZE; i++) {
                float x = 0.5f * (l[i] + r[i]);
                P->buf[wr & PITCH_BUF_MASK] = f_to_q15(x);
                float w = pitch_voice_step(P->buf, PITCH_BUF_MASK, wr, &P->v1, 1024.0f, ratio);
                lpl += 0.65f * (w - lpl);
                l[i] = l[i] * dry_g + lpl * wet_g;
                r[i] = r[i] * dry_g + lpl * wet_g;
                wr++;
            }
            lpr = lpl;
        } else {
            const float ratio2 = P->harm[1].ratio;
            const uint8_t bal = ext[1] ? ext[1] : 64u;
            const float g1 = wet_g * ((bal <= 64u) ? 1.0f : (float)(127u - bal) * (1.0f / 63.0f));
            const float g2 = wet_g * ((bal >= 64u) ? 1.0f : (float)(bal - 1u) * (1.0f / 63.0f));
            const float far = 1.0f - (float)ext[2] * (1.0f / 127.0f); /* a voice's level on the other side */
            const float g1r = g1 * far, g2l = g2 * far;
            for (int i = 0; i < DSP_BLOCK_SIZE; i++) {
                float x = 0.5f * (l[i] + r[i]);
                P->buf[wr & PITCH_BUF_MASK] = f_to_q15(x);
                float w1 = pitch_voice_step(P->buf, PITCH_BUF_MASK, wr, &P->v1, 1024.0f, ratio);
                float w2 = pitch_voice_step(P->buf, PITCH_BUF_MASK, wr, &P->v2, 1024.0f, ratio2);
                lpl += 0.65f * (w1 - lpl); /* here lpl is voice 1's filter and lpr voice 2's */
                lpr += 0.65f * (w2 - lpr);
                l[i] = l[i] * dry_g + lpl * g1  + lpr * g2l;
                r[i] = r[i] * dry_g + lpl * g1r + lpr * g2;
                wr++;
            }
        }
#if DSP_BLOCK_SIZE <= 24
        uint8_t tick_due = ((P->harm_tick++ & (8u * DSP_BLK_PER_MS - 1u)) == 0u);
        if (g_harm_job.owner == P) {
            harm_track_step(P);
        } else if (tick_due || P->harm_pending) {
            P->harm_pending = harm_track_start(P, wr, key, scale, iv, iv2) ? 0u : 1u;
        }
#else
        if ((P->harm_tick++ & (8u * DSP_BLK_PER_MS - 1u)) == 0u) {
            harm_track_update(P, wr, key, scale, iv, iv2);
        }
#endif
    } else {
        /* m=0: Octave Down (0.5x), m=1: Octave Up / 12-String (2.0x),
         * m=4: Continuous Whammy Pitch Shift (-12.0..0.0..+12.0 st, slewed for expression pedals) */
        float ratio, dr = 0.0f;
        float wet_g, dry_g, lp_c, win;
        if (m == 4u) {
            /* Center-anchored continuous semitone curve: 0 -> -12.0, 64 -> 0.0, 127 -> +12.0 st */
            float tgt = (b->p[0] < 64u)
                ? ((float)((int)b->p[0] - 64) * (12.0f / 64.0f))
                : ((float)((int)b->p[0] - 64) * (12.0f / 63.0f));
            if (!P->whammy_inited) {
                P->whammy_semi   = tgt;
                P->whammy_inited = 1u;
            }
            float semi0 = P->whammy_semi;
            float semi1 = semi0 + (0.06f * DSP_BLK_MS_SCALE) * (tgt - semi0); /* ~16 ms smooth slew */
            if (f_abs(tgt - semi1) < 1e-4f) semi1 = tgt;
            P->whammy_semi = semi1;
            float r0 = fast_exp2(semi0 * (1.0f / 12.0f));
            float r1 = fast_exp2(semi1 * (1.0f / 12.0f));
            ratio = r0;
            dr    = (r1 - r0) * (1.0f / (float)DSP_BLOCK_SIZE);
            float mix = (float)b->p[1] * (1.0f / 127.0f);
            wet_g = mix;
            dry_g = 1.0f - mix;
            lp_c  = 0.15f + ((float)b->p[2] * (0.75f / 127.0f));
            win   = 896.0f + ((float)b->p[3] * (1280.0f / 127.0f));
        } else {
            ratio = (m == 0u) ? 0.5f : 2.0f;
            wet_g = (float)b->p[0] * (1.35f / 127.0f);
            dry_g = (float)b->p[1] * (1.15f / 127.0f);
            lp_c  = 0.10f + ((float)b->p[2] * (0.75f / 127.0f));
            win   = 896.0f + ((float)b->p[3] * (1280.0f / 127.0f));
        }
        for (int i = 0; i < DSP_BLOCK_SIZE; i++) {
            float x = 0.5f * (l[i] + r[i]);
            P->buf[wr & PITCH_BUF_MASK] = f_to_q15(x);
            ratio += dr;
            float w = pitch_voice_step(P->buf, PITCH_BUF_MASK, wr, &P->v1, win, ratio);
            lpl += lp_c * (w - lpl);
            l[i] = l[i] * dry_g + lpl * wet_g;
            r[i] = r[i] * dry_g + lpl * wet_g;
            wr++;
        }
        lpr = lpl;
    }

    P->wr = wr;
    P->lp_l = lpl;
    P->lp_r = lpr;
}

/* ----------------------------------------------------------------------------
 * 10. FILTER / AUTO-WAH (2-pole Chamberlin SVF w/ resonant soft saturation)
 *     model: 0=Auto-Wah (Env Up), 1=Funk Wah (Env Down), 2=CryBaby Manual Wah,
 *            3=Q-Tron Bandpass, 4=LFO Auto-Filter
 *     p0=Sens / Pedal / Rate, p1=Resonance (Q), p2=Range/Base Freq, p3=Mix
 * ---------------------------------------------------------------------------- */
__attribute__((section(".itcm")))
void fx_process_filter(int slot_idx, float l[DSP_BLOCK_SIZE], float r[DSP_BLOCK_SIZE], const fx_block_t *b) {
    fx_slot_state_t *st = slot_st(slot_idx);
    uint8_t m = fx_sub_model(b->model);
    float p0 = (float)b->p[0] * (1.0f / 127.0f);
    float q_n = (float)b->p[1] * (1.0f / 127.0f);
    float rng = (float)b->p[2] * (1.0f / 127.0f);
    float mix = (float)b->p[3] * (1.0f / 127.0f);

    /* Damping k = 1/Q: lower k = sharper vocal wah peak (0.14 .. 0.85) */
    float k = 0.82f - q_n * 0.66f;
    float env = st->flt_env;
    uint32_t lph = st->flt_lfo_ph;
    uint32_t dph = (uint32_t)((0.25f + p0 * 7.5f) * 89478.485f);

    float ic1l = st->flt_ic1_l, ic2l = st->flt_ic2_l;
    float ic1r = st->flt_ic1_r, ic2r = st->flt_ic2_r;

    for (int i = 0; i < DSP_BLOCK_SIZE; i++) {
        float xl = l[i], xr = r[i];
        float pk = f_abs(xl) > f_abs(xr) ? f_abs(xl) : f_abs(xr);
        if (pk > env) env += 0.045f * (pk - env);  /* crisp ~0.5 ms funk attack */
        else          env += 0.00055f * (pk - env); /* smooth ~38 ms vowel decay */

        float sweep;
        if (m == 2u) {
            /* CryBaby Manual Wah: p0 directly controls heel-to-toe sweep! */
            sweep = p0;
        } else if (m == 4u) {
            /* LFO Auto-Filter */
            sweep = 0.5f + 0.5f * lfo_sin_approx(lph);
            lph += dph;
        } else {
            /* Envelope followers (Up / Down / Q-Tron) */
            float sens = 1.5f + p0 * 14.0f;
            float e = env * sens;
            if (e > 1.0f) e = 1.0f;
            sweep = (m == 1u) ? (1.0f - e) : e;
        }

        /* Map sweep [0..1] exponentially to 280 Hz .. 3400 Hz (g = 2*sin(pi*fc/48000) ~= 0.036 .. 0.44) */
        float base_oct = 0.6f * rng;
        float span_oct = 1.6f + 1.8f * rng;
        float fc = 260.0f * fast_exp2(base_oct + sweep * span_oct);
        if (fc > 4200.0f) fc = 4200.0f;
        float f = fc * (6.2831853f / 48000.0f);
        if (f > 0.55f) f = 0.55f;

        /* 2-pole SVF Left */
        float hpl = xl - k * ic1l - ic2l;
        ic1l = fast_tanh(ic1l + f * hpl);
        ic2l = ic2l + f * ic1l;

        /* 2-pole SVF Right */
        float hpr = xr - k * ic1r - ic2r;
        ic1r = fast_tanh(ic1r + f * hpr);
        ic2r = ic2r + f * ic1r;

        float wl, wr;
        if (m == 2u || m == 3u) {
            /* CryBaby & Q-Tron: vocal Bandpass + subtle low warmth */
            wl = ic1l * 1.45f + ic2l * 0.25f;
            wr = ic1r * 1.45f + ic2r * 0.25f;
        } else {
            /* Auto-Wah / Funk / LFO: resonant Lowpass + Bandpass vocal peak */
            wl = ic2l * 0.85f + ic1l * 0.85f;
            wr = ic2r * 0.85f + ic1r * 0.85f;
        }

        l[i] = xl * (1.0f - mix) + wl * mix;
        r[i] = xr * (1.0f - mix) + wr * mix;
    }

    st->flt_env = env;
    st->flt_lfo_ph = lph;
    st->flt_ic1_l = ic1l; st->flt_ic2_l = ic2l;
    st->flt_ic1_r = ic1r; st->flt_ic2_r = ic2r;
}

/* ----------------------------------------------------------------------------
 * 2. OVERDRIVE / FUZZ / BOOST
 *    model: 0=TS808, 1=Klon Centaur, 2=ProCo RAT, 3=Big Muff Fuzz, 4=Bluesbreaker, 5=Treble Booster
 *    p0=Drive, p1=Tone, p2=Level, p3=Clean Blend
 * ---------------------------------------------------------------------------- */
__attribute__((optimize("Os")))
void fx_process_drive(int slot_idx, float l[DSP_BLOCK_SIZE], float r[DSP_BLOCK_SIZE], const fx_block_t *b) {
    fx_slot_state_t *st = slot_st(slot_idx);
    float drv_n  = (float)b->p[0] * (1.0f / 127.0f);
    float ton_n  = (float)b->p[1] * (1.0f / 127.0f);
    uint8_t mode = fx_sub_model(b->model);
    float lvl    = (g_fx_preset_flags & 0x02u)
                 ? fx_curve_drive_unity_lvl(b->p[2], fx_curve_drive_unity_cal(0, mode))
                 : ((float)b->p[2] * (2.2f / 127.0f));
    float blend  = (float)b->p[3] * (0.75f / 127.0f);

    float hp_a, lp_c, gain, base_clean;
    switch (mode) {
    case 1u: /* Klon Centaur */
        hp_a = 0.965f; lp_c = 0.12f + ton_n * 0.45f; gain = 1.2f + drv_n * 11.0f; base_clean = 0.40f * (1.0f - 0.55f * drv_n); break;
    case 2u: /* ProCo RAT */
        hp_a = 0.975f; lp_c = 0.06f + ton_n * 0.42f; gain = 3.2f + drv_n * 34.0f; base_clean = 0.0f; break;
    case 3u: /* Big Muff Pi Fuzz (cascaded clipping + scooped tone) */
        hp_a = 0.985f; lp_c = 0.05f + ton_n * 0.48f; gain = 6.0f + drv_n * 55.0f; base_clean = 0.0f; break;
    case 4u: /* Bluesbreaker (open transparent light grit) */
        hp_a = 0.955f; lp_c = 0.14f + ton_n * 0.50f; gain = 1.4f + drv_n * 9.0f;  base_clean = 0.22f; break;
    case 5u: /* Dallas Rangemaster Treble Booster */
        hp_a = 0.840f; lp_c = 0.25f + ton_n * 0.60f; gain = 1.8f + drv_n * 12.0f; base_clean = 0.10f; break;
    case 6u: /* Boss SD-1 Super Overdrive (tighter bass cut, brighter upper-mid bite, pure asymmetric crunch) */
        hp_a = 0.855f; lp_c = 0.14f + ton_n * 0.56f; gain = 2.6f + drv_n * 28.0f; base_clean = 0.0f; break;
    default: /* 0: TS808 Tube Screamer (warm symmetric mid-hump + classic clean-feedback blend) */
        hp_a = 0.915f; lp_c = 0.07f + ton_n * 0.36f; gain = 1.8f + drv_n * 18.0f; base_clean = 0.14f; break;
    }
    float clean_mix = base_clean + blend * (1.0f - base_clean);

    float x1 = st->drv_hp_x1, y1 = st->drv_hp_y1, lp = st->drv_lp, lp2 = st->drv_lp2;
    for (int i = 0; i < DSP_BLOCK_SIZE; i++) {
        float x = 0.5f * (l[i] + r[i]);
        float hp = hp_a * (y1 + x - x1);
        x1 = x; y1 = hp;

        float driven = hp * gain;
        float wet;
        if (mode == 2u) {
            /* Asymmetric RAT clipping */
            wet = fast_tanh(driven + 0.18f * driven * driven * (driven > 0.0f ? 1.0f : -1.0f));
        } else if (mode == 3u) {
            /* Dual-stage Big Muff sustained fuzz */
            float s1 = fast_tanh(driven * 0.7f);
            lp2 += 0.22f * (s1 - lp2);
            wet = fast_tanh(lp2 * 4.5f);
        } else if (mode == 5u) {
            /* Germanium Treble Boost: bright upper-mid bite + mild asymmetric warmth */
            wet = fast_tanh(driven + 0.08f * driven * driven);
        } else if (mode == 6u) {
            /* Boss SD-1: strong 2-vs-1 silicon diode asymmetry + upper-mid presence shelf */
            float asym = (driven >= 0.0f) ? (fast_tanh(driven * 1.55f) * 0.78f)
                                          : (fast_tanh(driven * 0.60f) * 1.15f);
            lp2 += 0.18f * (asym - lp2);
            wet = asym + 0.42f * (asym - lp2);
        } else {
            wet = fast_tanh(driven);
        }
        float mix = wet * (1.0f - clean_mix) + x * clean_mix;
        lp += lp_c * (mix - lp);
        float out = lp * lvl;
        l[i] = out;
        r[i] = out;
    }
    st->drv_hp_x1 = x1; st->drv_hp_y1 = y1; st->drv_lp = lp; st->drv_lp2 = lp2;
}

/* ----------------------------------------------------------------------------
 * 2b. DRIVE 2: BOOST / FUZZ (FXCAT_DRIVE2, v1.3.46)
 *    model 0 = RC Booster: clean boost with active Baxandall-style tone
 *       p0=Gain (0..+20 dB), p1=Treble (+/-15 dB, 64 flat), p2=Volume, p3=Bass (+/-15 dB, 64 flat)
 *    model 1 = Fuzz Face (germanium), model 2 = Fuzz Face (silicon)
 *       p0=Fuzz, p1=Bias (64 = sweet spot; lower starves it into a gated sputter), p2=Volume,
 *       p3=Input (the guitar's volume knob: rolling it back cleans the fuzz up and brightens it)
 * ---------------------------------------------------------------------------- */
__attribute__((optimize("Os")))
void fx_process_drive2(int slot_idx, float l[DSP_BLOCK_SIZE], float r[DSP_BLOCK_SIZE], const fx_block_t *b) {
    fx_slot_state_t *st = slot_st(slot_idx);
    float p0  = (float)b->p[0] * (1.0f / 127.0f);
    float p1  = (float)b->p[1] * (1.0f / 127.0f);
    uint8_t mode = fx_sub_model(b->model);
    float lvl = (g_fx_preset_flags & 0x02u)
              ? fx_curve_drive_unity_lvl(b->p[2], fx_curve_drive_unity_cal(1, mode))
              : ((float)b->p[2] * (2.2f / 127.0f));
    float p3  = (float)b->p[3] * (1.0f / 127.0f);

    if (mode == 0u) {
        /* RC Booster. Bass: low shelf around 120 Hz, Treble: high shelf from 2.5 kHz, both one-pole
         * splits so each knob at 64 leaves the signal untouched. The gain stage only rounds off the
         * loudest peaks (at full Gain a touch of grit, like the pedal's 18 V headroom running out). */
        const float a_bass = 0.0154650f; /* one_pole_alpha(120) */
        const float a_treb = 0.2465620f; /* one_pole_alpha(2500) */
        float gb   = db_to_lin_approx(((float)b->p[3] - 64.0f) * (15.0f / 63.0f)) - 1.0f;
        float gt   = db_to_lin_approx(((float)b->p[1] - 64.0f) * (15.0f / 63.0f)) - 1.0f;
        float gain = 1.0f + 9.0f * p0 * p0;
        const float head = 1.6f, inv_head = 1.0f / 1.6f;
        float lb = st->drv_lp, lt = st->drv_lp2;
        for (int i = 0; i < DSP_BLOCK_SIZE; i++) {
            float x = 0.5f * (l[i] + r[i]);
            lb += a_bass * (x - lb);
            lt += a_treb * (x - lt);
            float y = (x + gb * lb + gt * (x - lt)) * gain;
            float out = head * fast_tanh(y * inv_head) * lvl;
            l[i] = out;
            r[i] = out;
        }
        st->drv_lp = lb; st->drv_lp2 = lt;
        return;
    }

    /* Fuzz Face: one high-gain stage clipping asymmetrically. The positive side saturates slowly
     * and stays rounded (v / (1 + v)); the negative side runs into cut-off earlier and squares off,
     * so even harmonics stay strong even at full Fuzz. Bias moves the resting point: low
     * Bias parks small signals in the flat cut-off region (gated, sputtering decay), high Bias
     * rounds it off. The coupling caps shift the bias with the signal's own DC (`env`, measured from
     * the resting point), so a note
     * blooms and, starved, decays into sputter; `env` is also the output's DC blocker (~16 Hz). */
    int si = (mode == 2u);
    float in_gain = p3 * p3 * p3;                               /* audio-taper guitar volume */
    float gain    = si ? (12.0f + 260.0f * p0 * p0) : (6.0f + 120.0f * p0 * p0);
    float off     = (p1 - 0.5f) * (si ? 1.8f : 1.6f);           /* resting point */
    float neg_c   = si ? 0.45f : 0.42f;                         /* cut-off side clips here */
    float inv_neg = 1.0f / neg_c;
    float shift   = 0.35f + 0.5f * p0;                          /* bias shift with the signal */
    /* Low input impedance loads the pickup (darker with more Fuzz); a lower guitar volume loads it
     * less, so the fuzz brightens as it cleans up. */
    float a_in  = one_pole_alpha((si ? 6500.0f : 4800.0f) - 2200.0f * p0 + 4000.0f * (1.0f - p3));
    float a_out = si ? 0.4953949f : 0.4229787f;                 /* one_pole_alpha(7.5k / 5.6k) */
    const float a_dc = 0.0020901f;                              /* one_pole_alpha(16) */
    float out_g = lvl * 0.8f;
    /* The DC the stage sits at with no signal: only the signal's own DC shifts the bias. */
    float y_rest = (off >= 0.0f) ? off / (1.0f + off) : -neg_c * fast_tanh(-off * inv_neg);

    float lin = st->drv_lp, lout = st->drv_lp2, env = st->drv_env;
    for (int i = 0; i < DSP_BLOCK_SIZE; i++) {
        float x = 0.5f * (l[i] + r[i]) * in_gain;
        lin += a_in * (x - lin);
        float v = lin * gain + off - shift * env;
        float y = (v >= 0.0f) ? v / (1.0f + v) : -neg_c * fast_tanh(-v * inv_neg);
        float d = y - y_rest;          /* 0 at rest, so a fresh block starts without a thump */
        env += a_dc * (d - env);
        float ac = d - env;
        lout += a_out * (ac - lout);
        l[i] = lout * out_g;
        r[i] = lout * out_g;
    }
    st->drv_lp = lin; st->drv_lp2 = lout; st->drv_env = env;
}

/* ----------------------------------------------------------------------------
 * 5. EQ
 *    model: 0=3-Band Amp Stack, 1=Mid-Scoop Metal, 2=Warm British, 3=Studio Tilt
 *           4=3-Band Parametric, 5=10-Band Graphic (ISO), 6=10-Band Parametric
 *    p0=Bass, p1=Mid, p2=Treble, p3=Presence (classic modes 0..3)
 *    Extended 32-byte eq_ext_cfg_t drives unified 10-band RBJ biquad engine (modes 4..6)
 * ---------------------------------------------------------------------------- */
/* eq_biquad_t is defined near the top of fx.c (shared with Delay/Reverb 12 dB/oct wet cuts).
 * eq_slot_cache_t / g_eq_slots are declared above fx_init(). */

static const uint8_t k_iso10_freq_cc[EQ_EXT_MAX_BANDS] = {
    8u, 21u, 34u, 46u, 59u, 72u, 85u, 97u, 110u, 123u
};

static const float k_iso10_hz[EQ_EXT_MAX_BANDS] = {
    31.25f, 62.5f, 125.0f, 250.0f, 500.0f, 1000.0f, 2000.0f, 4000.0f, 8000.0f, 16000.0f
};

static const float k_mesa5_hz[5] = {
    80.0f, 240.0f, 750.0f, 2200.0f, 6600.0f
};

void fx_eq_ext_default(eq_ext_cfg_t *cfg) {
    if (!cfg) return;
    for (int i = 0; i < EQ_EXT_MAX_BANDS; i++) {
        cfg->bands[i].freq_cc = k_iso10_freq_cc[i];
        cfg->bands[i].gain_cc = 64u;
        cfg->bands[i].q_cc    = 50u;
    }
    cfg->level_cc = 64u;
    cfg->flags    = EQ_FLAG_VALID;
}

__attribute__((optimize("Os")))
void fx_set_eq_ext_block(int sidx, const eq_ext_cfg_t *cfg) {
    if (sidx < 0 || sidx >= FX_ASSIGNABLE_SLOTS) return;
    eq_slot_cache_t *ec = g_eq_slots ? &g_eq_slots[sidx] : &g_eq_fallback;
    if (!cfg || (cfg->flags & EQ_FLAG_VALID) == 0u) {
        fx_eq_ext_default(&ec->cfg);
    } else {
        for (int i = 0; i < EQ_EXT_MAX_BANDS; i++) {
            ec->cfg.bands[i].freq_cc = cfg->bands[i].freq_cc & 0x7Fu;
            ec->cfg.bands[i].gain_cc = cfg->bands[i].gain_cc & 0x7Fu;
            ec->cfg.bands[i].q_cc    = cfg->bands[i].q_cc & 0x7Fu;
        }
        ec->cfg.level_cc = cfg->level_cc & 0x7Fu;
        ec->cfg.flags    = (cfg->flags | EQ_FLAG_VALID) & 0x7Fu;
    }
    ec->dirty = 1u;
    ec->cached_mode = 0xFFu;
}

__attribute__((optimize("Os")))
void fx_set_eq_ext(const eq_ext_cfg_t *cfg) {
    if (!g_eq_slots) {
        fx_set_eq_ext_block(0, cfg);
        return;
    }
    for (int s = 0; s < FX_ASSIGNABLE_SLOTS; s++) {
        fx_set_eq_ext_block(s, cfg);
    }
}

/* Accurate freestanding sin/cos for w in [0, pi] (< 1e-6 error, zero libm!) */
static void fast_sin_cos_pos(float w, float *out_s, float *out_c) {
    const float k_pi      = 3.14159265f;
    const float k_half_pi = 1.57079633f;
    float sign_c = 1.0f;
    float x = w;
    if (x > k_half_pi) {
        x = k_pi - x;
        sign_c = -1.0f;
    }
    float x2 = x * x;
    *out_s = x * (1.0f + x2 * (-0.16666667f + x2 * (0.00833333f - x2 * 0.00019841f)));
    *out_c = sign_c * (1.0f + x2 * (-0.5f + x2 * (0.04166667f + x2 * (-0.00138889f + x2 * 0.00002480f))));
}

static inline float eq_cc_to_db(uint8_t cc) {
    uint8_t v = cc & 0x7Fu;
    if (v == 64u) return 0.0f;
    return (v < 64u) ? ((float)((int)v - 64) * (12.0f / 64.0f))
                     : ((float)((int)v - 64) * (12.0f / 63.0f));
}

static inline int eq_ext_band_count(const eq_ext_cfg_t *cfg, uint8_t mode) {
    if (mode == 4u) return 3;
    if (mode == 7u) return 5;
    if (mode == 6u && (cfg->flags & EQ_FLAG_PARAM5) != 0u) return 5;
    return EQ_EXT_MAX_BANDS;
}

__attribute__((noinline, optimize("Os")))
COLD_TEXT static void eq_ext_update_coeffs(eq_slot_cache_t *ec, uint8_t mode) {
    const eq_ext_cfg_t *cfg = &ec->cfg;
    int n_bands = eq_ext_band_count(cfg, mode);
    int is_mesa = (mode == 7u && (cfg->flags & EQ_FLAG_PARAM5) == 0u);
    int is_geq  = (mode == 5u) || is_mesa;
    float trim_db = eq_cc_to_db(cfg->level_cc);
    ec->out_gain = (f_abs(trim_db) < 0.05f) ? 1.0f : db_to_lin_approx(trim_db);

    for (int i = 0; i < EQ_EXT_MAX_BANDS; i++) {
        if (i >= n_bands) {
            ec->bq[i].active = 0u;
            continue;
        }
        float gain_db = eq_cc_to_db(cfg->bands[i].gain_cc);
        if (f_abs(gain_db) < 0.05f) {
            ec->bq[i].active = 0u;
            continue;
        }
        float f0 = is_mesa ? k_mesa5_hz[i]
                 : is_geq  ? k_iso10_hz[i]
                           : (20.0f * fast_exp2((float)cfg->bands[i].freq_cc * (9.9657843f / 127.0f)));
        if (f0 < 20.0f) f0 = 20.0f;
        if (f0 > 21000.0f) f0 = 21000.0f;

        float q = is_geq ? 1.414f
                         : (0.4f * fast_exp2((float)cfg->bands[i].q_cc * (4.6438562f / 127.0f)));
        if (q < 0.4f) q = 0.4f;
        if (q > 10.0f) q = 10.0f;

        /* kind: 0 = Peak, 1 = Low Shelf, 2 = High Shelf */
        int kind = 0;
        if (!is_geq) {
            if (i == 0 && (cfg->flags & EQ_FLAG_LOW_SHELF) != 0u) kind = 1;
            else if (i == n_bands - 1 && (cfg->flags & EQ_FLAG_HIGH_SHELF) != 0u) kind = 2;
        }

        float A     = fast_exp2(gain_db * 0.08304820f); /* 10^(gain_db/40) */
        float w0    = (6.2831853f / 48000.0f) * f0;
        float sin_w, cos_w;
        fast_sin_cos_pos(w0, &sin_w, &cos_w);
        float alpha = sin_w / (2.0f * q);

        float b0, b1, b2, a0, a1, a2;
        if (kind == 1) {
            float beta = 2.0f * fast_exp2(gain_db * 0.04152410f) * alpha;
            b0 =  A * ((A + 1.0f) - (A - 1.0f) * cos_w + beta);
            b1 =  2.0f * A * ((A - 1.0f) - (A + 1.0f) * cos_w);
            b2 =  A * ((A + 1.0f) - (A - 1.0f) * cos_w - beta);
            a0 =       (A + 1.0f) + (A - 1.0f) * cos_w + beta;
            a1 = -2.0f * ((A - 1.0f) + (A + 1.0f) * cos_w);
            a2 =       (A + 1.0f) + (A - 1.0f) * cos_w - beta;
        } else if (kind == 2) {
            float beta = 2.0f * fast_exp2(gain_db * 0.04152410f) * alpha;
            b0 =  A * ((A + 1.0f) + (A - 1.0f) * cos_w + beta);
            b1 = -2.0f * A * ((A - 1.0f) + (A + 1.0f) * cos_w);
            b2 =  A * ((A + 1.0f) + (A - 1.0f) * cos_w - beta);
            a0 =       (A + 1.0f) - (A - 1.0f) * cos_w + beta;
            a1 =  2.0f * ((A - 1.0f) - (A + 1.0f) * cos_w);
            a2 =       (A + 1.0f) - (A - 1.0f) * cos_w - beta;
        } else {
            b0 =  1.0f + alpha * A;
            b1 = -2.0f * cos_w;
            b2 =  1.0f - alpha * A;
            a0 =  1.0f + alpha / A;
            a1 = -2.0f * cos_w;
            a2 =  1.0f - alpha / A;
        }
        float inv_a0 = 1.0f / a0;
        ec->bq[i].b0 = b0 * inv_a0;
        ec->bq[i].b1 = b1 * inv_a0;
        ec->bq[i].b2 = b2 * inv_a0;
        ec->bq[i].a1 = a1 * inv_a0;
        ec->bq[i].a2 = a2 * inv_a0;
        ec->bq[i].active = 1u;
    }
    ec->cached_mode = mode;
    ec->dirty = 0u;
}

/* EQ block Low Cut (HPF) / High Cut (LPF), 6/12/18/24 dB/oct Butterworth, per assignable slot (v1.3.62). */
static eq_biquad_t g_eq_cut[FX_ASSIGNABLE_SLOTS][2][2] __attribute__((section(".dtcm"))); /* [slot][0=Lo,1=Hi][sec0..1] */

COLD_TEXT __attribute__((optimize("Os")))
static void cut_design_1st(eq_biquad_t *bq, float f0, int highpass) {
    float s, c;
    fast_sin_cos_pos(6.2831853f * f0 * (1.0f / 48000.0f), &s, &c);
    float k = s / (1.0f + c);
    float inv = 1.0f / (1.0f + k);
    bq->b0 = highpass ? inv : (k * inv);
    bq->b1 = highpass ? -inv : (k * inv);
    bq->b2 = 0.0f;
    bq->a1 = (k - 1.0f) * inv;
    bq->a2 = 0.0f;
    bq->active = 1u;
}

COLD_TEXT __attribute__((optimize("Os")))
static void cut_design_2nd(eq_biquad_t *bq, float f0, int highpass, float q) {
    float s, c;
    fast_sin_cos_pos(6.2831853f * f0 * (1.0f / 48000.0f), &s, &c);
    float alpha = s / (2.0f * q);
    float inv_a0 = 1.0f / (1.0f + alpha);
    float k = highpass ? (1.0f + c) : (1.0f - c);
    bq->b0 = 0.5f * k * inv_a0;
    bq->b1 = (highpass ? -k : k) * inv_a0;
    bq->b2 = bq->b0;
    bq->a1 = -2.0f * c * inv_a0;
    bq->a2 = (1.0f - alpha) * inv_a0;
    bq->active = 1u;
}

COLD_TEXT __attribute__((optimize("Os")))
static void cut_design_pair(eq_biquad_t sec[2], float f0, int highpass, uint8_t slope, int enable) {
    sec[0].active = 0u;
    sec[1].active = 0u;
    if (!enable) return;
    switch (slope & 3u) {
    case 1u: /* 6 dB/oct */
        cut_design_1st(&sec[0], f0, highpass);
        break;
    case 2u: /* 18 dB/oct (3rd-order Butterworth) */
        cut_design_2nd(&sec[0], f0, highpass, 1.0f);
        cut_design_1st(&sec[1], f0, highpass);
        break;
    case 3u: /* 24 dB/oct (4th-order Butterworth) */
        cut_design_2nd(&sec[0], f0, highpass, 0.5411961f);
        cut_design_2nd(&sec[1], f0, highpass, 1.3065630f);
        break;
    default: /* 0: 12 dB/oct (2nd-order Butterworth) */
        cut_design_2nd(&sec[0], f0, highpass, 0.7071068f);
        break;
    }
}

COLD_TEXT __attribute__((optimize("Os")))
void fx_set_eq_cut_slot(int slot_idx, uint8_t lo_cc, uint8_t hi_cc, uint8_t lo_sl, uint8_t hi_sl) {
    if (slot_idx < 0 || slot_idx >= FX_ASSIGNABLE_SLOTS) return;
    lo_cc &= 0x7Fu;
    hi_cc &= 0x7Fu;
    cut_design_pair(g_eq_cut[slot_idx][0], 20.0f * fast_exp2((float)lo_cc * (4.9068906f / 127.0f)), 1, lo_sl & 3u, lo_cc != EQ_CUT_LO_OFF);
    cut_design_pair(g_eq_cut[slot_idx][1], 1500.0f * fast_exp2((float)hi_cc * (3.7369656f / 126.0f)), 0, hi_sl & 3u, hi_cc < EQ_CUT_HI_OFF);
}

COLD_TEXT __attribute__((optimize("Os")))
void fx_reset_extra_eq_cuts(void) {
    int primary = fx_slot_index(FX_EQ);
    for (int s = 0; s < FX_ASSIGNABLE_SLOTS; s++) {
        if (s == primary) continue;
        g_eq_cut[s][0][0].active = 0u;
        g_eq_cut[s][0][1].active = 0u;
        g_eq_cut[s][1][0].active = 0u;
        g_eq_cut[s][1][1].active = 0u;
    }
}

COLD_TEXT __attribute__((optimize("Os")))
void fx_set_eq_cut(uint8_t lo_cc, uint8_t hi_cc) {
    lo_cc &= 0x7Fu;
    hi_cc &= 0x7Fu;
    g_eq_cut_lo_cc = lo_cc;
    g_eq_cut_hi_cc = hi_cc;
    uint8_t lo_sl = (g_fx_tone.flags >> FX_TONE_EQ_LO_SLOPE_SH) & 3u;
    uint8_t hi_sl = (g_fx_tone.flags >> FX_TONE_EQ_HI_SLOPE_SH) & 3u;
    fx_set_eq_cut_slot(fx_slot_index(FX_EQ), lo_cc, hi_cc, lo_sl, hi_sl);
}

static inline void run_cut(const eq_biquad_t *bq, float z[2], float x[DSP_BLOCK_SIZE]) {
    float z1 = z[0], z2 = z[1];
    for (int i = 0; i < DSP_BLOCK_SIZE; i++) {
        float in = x[i];
        float y = bq->b0 * in + z1;
        z1 = bq->b1 * in - bq->a1 * y + z2;
        z2 = bq->b2 * in - bq->a2 * y;
        x[i] = y;
    }
    z[0] = z1;
    z[1] = z2;
}

static inline void eq_apply_cuts(int slot_idx, fx_slot_state_t *st, float l[DSP_BLOCK_SIZE], float r[DSP_BLOCK_SIZE]) {
    int sidx = (slot_idx >= 0 && slot_idx < FX_ASSIGNABLE_SLOTS) ? slot_idx : 0;
    for (int k = 0; k < 2; k++) {
        for (int s = 0; s < 2; s++) {
            if (!g_eq_cut[sidx][k][s].active) continue;
            int zi = (k * 2 + s) * 2;
            run_cut(&g_eq_cut[sidx][k][s], st->eq_cut_z[zi], l);
            run_cut(&g_eq_cut[sidx][k][s], st->eq_cut_z[zi + 1], r);
        }
    }
}

static inline float eq_curve(uint8_t v) {
    float n = (float)v * (1.0f / 127.0f);
    return (n <= 0.5f) ? (0.25f + n * 1.5f) : (1.0f + (n - 0.5f) * 3.0f);
}

__attribute__((section(".itcm")))
void fx_process_eq(int slot_idx, float l[DSP_BLOCK_SIZE], float r[DSP_BLOCK_SIZE], const fx_block_t *b) {
    fx_slot_state_t *st = slot_st(slot_idx);
    uint8_t m = fx_sub_model(b->model);

    if (m >= 4u && m <= 7u) {
        int sidx = (slot_idx >= 0 && slot_idx < FX_ASSIGNABLE_SLOTS) ? slot_idx : 0;
        eq_slot_cache_t *ec = g_eq_slots ? &g_eq_slots[sidx] : &g_eq_fallback;
        if (ec->dirty || ec->cached_mode != m) {
            eq_ext_update_coeffs(ec, m);
        }
        int n_bands = eq_ext_band_count(&ec->cfg, m);
        for (int band = 0; band < n_bands; band++) {
            if (!ec->bq[band].active) continue;
            float b0 = ec->bq[band].b0, b1 = ec->bq[band].b1, b2 = ec->bq[band].b2;
            float a1 = ec->bq[band].a1, a2 = ec->bq[band].a2;
            float z1l = st->eq_z1_l[band], z2l = st->eq_z2_l[band];
            float z1r = st->eq_z1_r[band], z2r = st->eq_z2_r[band];
            for (int i = 0; i < DSP_BLOCK_SIZE; i++) {
                float xl = l[i];
                float yl = b0 * xl + z1l;
                z1l = b1 * xl - a1 * yl + z2l;
                z2l = b2 * xl - a2 * yl;
                l[i] = yl;

                float xr = r[i];
                float yr = b0 * xr + z1r;
                z1r = b1 * xr - a1 * yr + z2r;
                z2r = b2 * xr - a2 * yr;
                r[i] = yr;
            }
            st->eq_z1_l[band] = z1l; st->eq_z2_l[band] = z2l;
            st->eq_z1_r[band] = z1r; st->eq_z2_r[band] = z2r;
        }
        float og = ec->out_gain;
        if (og != 1.0f) {
            for (int i = 0; i < DSP_BLOCK_SIZE; i++) {
                l[i] *= og;
                r[i] *= og;
            }
        }
        eq_apply_cuts(slot_idx, st, l, r);
        return;
    }

    float g_bass = eq_curve(b->p[0]);
    float g_mid  = eq_curve(b->p[1]);
    float g_treb = eq_curve(b->p[2]);
    float g_pres = 0.5f + ((float)b->p[3] * (1.5f / 127.0f));

    /* Voicing crossover coefficients per EQ model */
    float c_lo = 0.0233f, c_hi = 0.2800f, c_pr = 0.4500f;
    if (m == 1u) {
        /* Modern Metal: tighter low (120 Hz), deeper mid scoop (750 Hz), crisp top */
        c_lo = 0.0160f; c_hi = 0.2200f; c_pr = 0.5000f; g_mid *= 0.72f;
    } else if (m == 2u) {
        /* Warm British Plexi: lower-mid punch (250 Hz..2.2 kHz) */
        c_lo = 0.0320f; c_hi = 0.3200f; c_pr = 0.4000f; g_mid *= 1.15f;
    } else if (m == 3u) {
        /* Studio Tilt: wide gentle lows + sparkling highs */
        c_lo = 0.0450f; c_hi = 0.3600f; c_pr = 0.5500f;
    }

    float lo_l = st->eq_lp_lo_l, hi_l = st->eq_lp_hi_l, pr_l = st->eq_pres_l;
    float lo_r = st->eq_lp_lo_r, hi_r = st->eq_lp_hi_r, pr_r = st->eq_pres_r;

    for (int i = 0; i < DSP_BLOCK_SIZE; i++) {
        float xl = l[i];
        lo_l += c_lo * (xl - lo_l);
        hi_l += c_hi * (xl - hi_l);
        float yl = lo_l * g_bass + (hi_l - lo_l) * g_mid + (xl - hi_l) * g_treb;
        pr_l += c_pr * (yl - pr_l);
        l[i] = pr_l + (yl - pr_l) * g_pres;

        float xr = r[i];
        lo_r += c_lo * (xr - lo_r);
        hi_r += c_hi * (xr - hi_r);
        float yr = lo_r * g_bass + (hi_r - lo_r) * g_mid + (xr - hi_r) * g_treb;
        pr_r += c_pr * (yr - pr_r);
        r[i] = pr_r + (yr - pr_r) * g_pres;
    }
    st->eq_lp_lo_l = lo_l; st->eq_lp_hi_l = hi_l; st->eq_pres_l = pr_l;
    st->eq_lp_lo_r = lo_r; st->eq_lp_hi_r = hi_r; st->eq_pres_r = pr_r;
    eq_apply_cuts(slot_idx, st, l, r);
}

/* ----------------------------------------------------------------------------
 * 6. MOD 1 (Chorus / Flanger / Vibrato)
 *    model: 0=Stereo Chorus, 1=Tri-Chorus (3-voice 120°), 2=Classic Flanger,
 *           3=Jet Thru-Zero Flanger, 4=Pitch Vibrato
 *    p0=Rate, p1=Depth, p2=Mix, p3=Feedback / Width
 * ---------------------------------------------------------------------------- */
#ifdef FX_CLICKLESS_BLOCKS
/* Silences the chorus / flanger line the next fx_process_mod of this audio block uses. */
void fx_mod_line_clear(void) {
    memset((g_mod1_pool_idx == 0u) ? FXRAM->mod_l : REVRAM->mod_b_l, 0, MOD_BUF_LEN * sizeof(int16_t));
    memset((g_mod1_pool_idx == 0u) ? FXRAM->mod_r : REVRAM->mod_b_r, 0, MOD_BUF_LEN * sizeof(int16_t));
}
#endif

__attribute__((section(".itcm")))
void fx_process_mod(int slot_idx, float l[DSP_BLOCK_SIZE], float r[DSP_BLOCK_SIZE], const fx_block_t *b) {
    fx_slot_state_t *st = slot_st(slot_idx);
    uint8_t mode  = fx_sub_model(b->model);
    float rate_hz = fx_curve_mod_hz(mode, b->p[0]);
    uint32_t dph  = (uint32_t)(rate_hz * 89478.485f);
    if (slot_idx >= 0 && slot_idx < FX_ASSIGNABLE_SLOTS && g_fx_beat_cycles[slot_idx] && cold_code_ready()) {
        dph = beat_lfo(slot_idx, NULL);
    }
    float depth   = (float)b->p[1] * (1.0f / 127.0f);
    float mix     = (float)b->p[2] * (1.0f / 127.0f);
    float p3      = (float)b->p[3] * (1.0f / 127.0f);

    /* Supports 2 independent stereo Mod 1 instances per preset (OCRAM + DTCM)! */
    int16_t *ml = (g_mod1_pool_idx == 0u) ? FXRAM->mod_l : REVRAM->mod_b_l;
    int16_t *mr = (g_mod1_pool_idx == 0u) ? FXRAM->mod_r : REVRAM->mod_b_r;
    if (g_mod1_pool_idx < 1u) g_mod1_pool_idx++;

    uint32_t wr = st->mod_wr;
    uint32_t ph = st->mod_phase;

    if (mode == 1u) {
        /* 3-Voice 120° Tri-Chorus (lush 80s rack chorus!) */
        float span = depth * 220.0f;
        for (int i = 0; i < DSP_BLOCK_SIZE; i++) {
            float d0 = 420.0f + lfo_sin_approx(ph) * span;
            float d1 = 500.0f + lfo_sin_approx(ph + 0x55555555u) * span;
            float d2 = 580.0f + lfo_sin_approx(ph + 0xAAAAAAAAu) * span;
            uint32_t i0 = (uint32_t)d0; float f0 = d0 - (float)i0;
            uint32_t i1 = (uint32_t)d1; float f1 = d1 - (float)i1;
            uint32_t i2 = (uint32_t)d2; float f2 = d2 - (float)i2;

            float v0 = q15_to_f(ml[(wr - i0) & MOD_BUF_MASK]) * (1.0f - f0) + q15_to_f(ml[(wr - i0 - 1u) & MOD_BUF_MASK]) * f0;
            float v1 = q15_to_f(ml[(wr - i1) & MOD_BUF_MASK]) * (1.0f - f1) + q15_to_f(ml[(wr - i1 - 1u) & MOD_BUF_MASK]) * f1;
            float v2 = q15_to_f(mr[(wr - i2) & MOD_BUF_MASK]) * (1.0f - f2) + q15_to_f(mr[(wr - i2 - 1u) & MOD_BUF_MASK]) * f2;

            ml[wr & MOD_BUF_MASK] = f_to_q15(l[i]);
            mr[wr & MOD_BUF_MASK] = f_to_q15(r[i]);

            float wl = 0.55f * v0 + 0.35f * v1 + 0.25f * v2;
            float wrs = 0.25f * v0 + 0.35f * v1 + 0.55f * v2;
            l[i] = l[i] * (1.0f - 0.45f * mix) + wl * mix;
            r[i] = r[i] * (1.0f - 0.45f * mix) + wrs * mix;
            wr++; ph += dph;
        }
    } else {
        float base_dly, mod_span, fb;
        if (mode == 2u) { /* Classic Flanger */
            base_dly = 115.0f; mod_span = depth * 92.0f; fb = 0.20f + p3 * 0.62f;
        } else if (mode == 3u) { /* Jet Thru-Zero Flanger (inverted resonant swoosh!) */
            base_dly = 95.0f; mod_span = depth * 86.0f; fb = -(0.28f + p3 * 0.58f);
        } else if (mode == 4u) { /* Pitch Vibrato (100% wet pitch warble) */
            base_dly = 240.0f; mod_span = depth * 180.0f; fb = 0.0f;
        } else { /* 0: Stereo Chorus */
            base_dly = 480.0f; mod_span = depth * 260.0f; fb = p3 * 0.25f;
        }

        for (int i = 0; i < DSP_BLOCK_SIZE; i++) {
            float lfo_l = lfo_sin_approx(ph);
            float lfo_r = lfo_sin_approx(ph + (mode == 4u ? 0x40000000u : 0x80000000u));

            float dl = base_dly + lfo_l * mod_span;
            float dr = base_dly + lfo_r * mod_span;
            if (dl < 2.0f) dl = 2.0f;
            if (dr < 2.0f) dr = 2.0f;

            uint32_t il = (uint32_t)dl; float fl = dl - (float)il;
            uint32_t ir = (uint32_t)dr; float fr = dr - (float)ir;

            float s0l = q15_to_f(ml[(wr - il) & MOD_BUF_MASK]);
            float s1l = q15_to_f(ml[(wr - il - 1u) & MOD_BUF_MASK]);
            float wl  = s0l + fl * (s1l - s0l);

            float s0r = q15_to_f(mr[(wr - ir) & MOD_BUF_MASK]);
            float s1r = q15_to_f(mr[(wr - ir - 1u) & MOD_BUF_MASK]);
            float wrs = s0r + fr * (s1r - s0r);

            ml[wr & MOD_BUF_MASK] = f_to_q15(l[i] + wl * fb);
            mr[wr & MOD_BUF_MASK] = f_to_q15(r[i] + wrs * fb);

            if (mode == 4u) {
                l[i] = l[i] * (1.0f - mix) + wl * mix;
                r[i] = r[i] * (1.0f - mix) + wrs * mix;
            } else if (mode == 3u) {
                /* Thru-zero: compare swept tap against fixed reference tap at base_dly! */
                float refl = q15_to_f(ml[(wr - 95u) & MOD_BUF_MASK]);
                float refr = q15_to_f(mr[(wr - 95u) & MOD_BUF_MASK]);
                l[i] = refl * (1.0f - 0.5f * mix) - wl * 0.7f * mix;
                r[i] = refr * (1.0f - 0.5f * mix) - wrs * 0.7f * mix;
            } else {
                l[i] = l[i] * (1.0f - 0.5f * mix) + wl  * mix;
                r[i] = r[i] * (1.0f - 0.5f * mix) + wrs * mix;
            }
            wr++;
            ph += dph;
        }
    }
    st->mod_wr = wr;
    st->mod_phase = ph;
}

/* ----------------------------------------------------------------------------
 * 11. MOD 2 (Stackable with Mod 1!)
 *     model: 0=4-Stage Phaser (Phase 90), 1=8-Stage Deep Phaser, 2=Uni-Vibe,
 *            3=Optical Tremolo, 4=Harmonic Tremolo, 5=Rotary Speaker (Leslie)
 *     p0=Rate, p1=Depth, p2=Mix, p3=Feedback / Spread
 * ---------------------------------------------------------------------------- */
static inline float ap1_step(float x, float a, float *st) {
    float y = -a * x + *st;
    *st = x + a * y;
    return y;
}

static inline float trem_shape_val(uint32_t ph, uint8_t shape_cc) {
    float s = 0.5f + 0.5f * lfo_sin_approx(ph);
    if (shape_cc == 0u || shape_cc == 64u) return s;
    float f = (float)(ph >> 8) * (1.0f / 16777216.0f);
    if (shape_cc < 64u) {
        /* Aligned to Sine/Square phase: peak 1.0 at f=0.25, trough 0.0 at f=0.75. */
        float tri = (f < 0.25f) ? (0.5f + 2.0f * f)
                  : (f < 0.75f) ? (1.5f - 2.0f * f)
                                : (2.0f * f - 1.5f);
        float m = (float)(64u - shape_cc) * (1.0f / 63.0f);
        return s * (1.0f - m) + tri * m;
    }
    float sq = (f < 0.5f) ? 1.0f : 0.0f;
    float m = (float)(shape_cc - 64u) * (1.0f / 63.0f);
    return s * (1.0f - m) + sq * m;
}

__attribute__((section(".itcm")))
void fx_process_mod2(int slot_idx, float l[DSP_BLOCK_SIZE], float r[DSP_BLOCK_SIZE], const fx_block_t *b) {
    fx_slot_state_t *st = slot_st(slot_idx);
    uint8_t mode  = fx_sub_model(b->model);
    float rate_hz = fx_curve_mod2_hz(mode, b->p[0]);
    uint32_t dph  = (uint32_t)(rate_hz * 89478.485f);
    uint32_t ph = st->mod2_phase;
    if (slot_idx >= 0 && slot_idx < FX_ASSIGNABLE_SLOTS && g_fx_beat_cycles[slot_idx] && cold_code_ready()) {
        dph = beat_lfo(slot_idx, (mode == 3u || mode == 4u) ? &ph : NULL);
    }
    float depth   = (float)b->p[1] * (1.0f / 127.0f);
    float mix     = (float)b->p[2] * (1.0f / 127.0f);
    float p3      = (float)b->p[3] * (1.0f / 127.0f);

    if (mode <= 2u) {
        /* 0: 4-Stage Phaser, 1: 8-Stage Deep Phaser, 2: Uni-Vibe (asymmetric optical stages!) */
        int stages = (mode == 1u) ? 8 : 4;
        float fb = (mode == 2u) ? (0.15f + p3 * 0.45f) : (0.12f + p3 * 0.62f);
        float fbl = st->ph_fb_l, fbr = st->ph_fb_r;
        for (int i = 0; i < DSP_BLOCK_SIZE; i++) {
            float s_l = 0.5f + 0.5f * lfo_sin_approx(ph);
            float s_r = 0.5f + 0.5f * lfo_sin_approx(ph + (mode == 1u ? 0x40000000u : 0x20000000u));
            /* Sweep allpass coefficient a in [0.18 .. 0.94] */
            float al = 0.20f + (0.12f + 0.62f * depth * s_l);
            float ar = 0.20f + (0.12f + 0.62f * depth * s_r);

            float xl = l[i], xr = r[i];
            float yl = xl + fbl * fb;
            float yr = xr + fbr * fb;
            if (mode == 2u) {
                /* Uni-Vibe: staggered 4-stage optical ratios */
                static const float UV_OFF[4] = { 0.00f, 0.07f, -0.05f, 0.11f };
                for (int k = 0; k < 4; k++) {
                    float kl = al + UV_OFF[k]; if (kl > 0.96f) kl = 0.96f; if (kl < 0.05f) kl = 0.05f;
                    float kr = ar + UV_OFF[k]; if (kr > 0.96f) kr = 0.96f; if (kr < 0.05f) kr = 0.05f;
                    yl = ap1_step(yl, kl, &st->ph_ap_l[k]);
                    yr = ap1_step(yr, kr, &st->ph_ap_r[k]);
                }
            } else {
                for (int k = 0; k < stages; k++) {
                    yl = ap1_step(yl, al, &st->ph_ap_l[k]);
                    yr = ap1_step(yr, ar, &st->ph_ap_r[k]);
                }
            }
            fbl = fast_tanh(yl);
            fbr = fast_tanh(yr);
            l[i] = xl * (1.0f - 0.5f * mix) + yl * 0.65f * mix;
            r[i] = xr * (1.0f - 0.5f * mix) + yr * 0.65f * mix;
            ph += dph;
        }
        st->ph_fb_l = fbl; st->ph_fb_r = fbr;
    } else if (mode == 3u) {
        /* Optical Tremolo (p3 = stereo pan phase spread 0°..180°, fx_ext_p[0] = shape: 0/64 Sine, 1 Tri, 127 Sq) */
        uint32_t spread = (uint32_t)(p3 * 2147483648.0f);
        uint8_t shape_cc = (slot_idx >= 0 && slot_idx < FX_ASSIGNABLE_SLOTS) ? g_fx_ext_p[slot_idx][0] : 0u;
        float el = st->trem_env_l, er = st->trem_env_r;
        const float slew = coef_ms(1.0f);
        for (int i = 0; i < DSP_BLOCK_SIZE; i++) {
            el += slew * (trem_shape_val(ph, shape_cc) - el);
            er += slew * (trem_shape_val(ph + spread, shape_cc) - er);
            l[i] *= (1.0f - depth * mix * (1.0f - el));
            r[i] *= (1.0f - depth * mix * (1.0f - er));
            ph += dph;
        }
        st->trem_env_l = el; st->trem_env_r = er;
    } else if (mode == 4u) {
        /* Fender Brownface Harmonic Tremolo: lows & highs alternate in opposing phase! */
        float lpl = st->htrem_lp_l, lpr = st->htrem_lp_r;
        float el = st->trem_env_l, er = st->trem_env_r;
        uint32_t spread = (uint32_t)(p3 * 1073741824.0f);
        uint8_t shape_cc = (slot_idx >= 0 && slot_idx < FX_ASSIGNABLE_SLOTS) ? g_fx_ext_p[slot_idx][0] : 0u;
        const float slew = coef_ms(1.0f);
        for (int i = 0; i < DSP_BLOCK_SIZE; i++) {
            float xl = l[i], xr = r[i];
            lpl += 0.085f * (xl - lpl); /* ~650 Hz split */
            lpr += 0.085f * (xr - lpr);
            float hil = xl - lpl, hir = xr - lpr;

            el += slew * (trem_shape_val(ph, shape_cc) - el);
            er += slew * (trem_shape_val(ph + spread, shape_cc) - er);
            float d  = depth * mix;
            float wl = lpl * (1.0f - d * (1.0f - el)) + hil * (1.0f - d * el);
            float wrs = lpr * (1.0f - d * (1.0f - er)) + hir * (1.0f - d * er);
            l[i] = wl;
            r[i] = wrs;
            ph += dph;
        }
        st->htrem_lp_l = lpl; st->htrem_lp_r = lpr;
        st->trem_env_l = el;  st->trem_env_r = er;
    } else {
        /* 5: Leslie Rotary Speaker (horn fast Doppler + drum slower warm stereo swirl!) */
        int16_t *rl = (g_rotary_pool_idx == 0u) ? FXRAM->mod2_l : REVRAM->mod2_b_l;
        int16_t *rr = (g_rotary_pool_idx == 0u) ? FXRAM->mod2_r : REVRAM->mod2_b_r;
        if (g_rotary_pool_idx < 1u) g_rotary_pool_idx++;
        uint32_t wr = st->mod2_wr;
        uint32_t ph2 = st->mod2_phase2;
        uint32_t dph_drum = (uint32_t)(dph * 0.72f);
        float lpl = st->htrem_lp_l, lpr = st->htrem_lp_r;
        for (int i = 0; i < DSP_BLOCK_SIZE; i++) {
            float sl = lfo_sin_approx(ph);
            float sr = lfo_sin_approx(ph + 0x40000000u);
            float sd = lfo_sin_approx(ph2);

            float dl = 48.0f + sl * (28.0f * depth);
            float dr = 48.0f + sr * (28.0f * depth);
            uint32_t il = (uint32_t)dl; float fl = dl - (float)il;
            uint32_t ir = (uint32_t)dr; float fr = dr - (float)ir;

            float hl = q15_to_f(rl[(wr - il) & MOD2_BUF_MASK]) * (1.0f - fl)
                     + q15_to_f(rl[(wr - il - 1u) & MOD2_BUF_MASK]) * fl;
            float hr = q15_to_f(rr[(wr - ir) & MOD2_BUF_MASK]) * (1.0f - fr)
                     + q15_to_f(rr[(wr - ir - 1u) & MOD2_BUF_MASK]) * fr;

            rl[wr & MOD2_BUF_MASK] = f_to_q15(l[i]);
            rr[wr & MOD2_BUF_MASK] = f_to_q15(r[i]);

            lpl += 0.095f * (hl - lpl);
            lpr += 0.095f * (hr - lpr);
            float horn_l = (hl - lpl) * (0.65f + 0.35f * depth * sl);
            float horn_r = (hr - lpr) * (0.65f + 0.35f * depth * sr);
            float drum_l = lpl * (0.80f + 0.20f * depth * sd);
            float drum_r = lpr * (0.80f - 0.20f * depth * sd);

            l[i] = l[i] * (1.0f - mix) + (horn_l + drum_l) * mix;
            r[i] = r[i] * (1.0f - mix) + (horn_r + drum_r) * mix;
            wr++; ph += dph; ph2 += dph_drum;
        }
        st->mod2_wr = wr;
        st->mod2_phase2 = ph2;
        st->htrem_lp_l = lpl; st->htrem_lp_r = lpr;
    }

    st->mod2_phase = ph;
}

/* ----------------------------------------------------------------------------
 * 7. TRUE STEREO DELAY in OCRAM2
 *    model: 0=Tape Stereo, 1=Ping-Pong, 2=Crisp Digital, 3=Analog BBD Dark,
 *           4=Modulated Delay, 5=Slapback, 6=4-Tap Modulated, 7=Reverse
 *    p0=Time, p1=Feedback, p2=Mix, p3=Tone / Mod Depth
 * ---------------------------------------------------------------------------- */
int fx_delay_has_tail(int inst) {
    return (g_dly[inst & (FX_TIME_INSTANCES - 1)].drain_blocks > 0u) ? 1 : 0;
}

void fx_delay_request_clear(int inst) {
    g_dly[inst & (FX_TIME_INSTANCES - 1)].clear_req = 1u;
}

void fx_delay_set_kill_dry(int inst, uint8_t mode) {
    dly_inst_t *D = &g_dly[inst & (FX_TIME_INSTANCES - 1)];
    D->kill_dry_mode = (mode <= DLY_KILL_DRY_ON) ? mode : DLY_KILL_DRY_INHERIT;
}

static inline int dly_kill_dry_active(const dly_inst_t *D) {
    if (D->kill_dry_mode == DLY_KILL_DRY_OFF) return 0;
    if (D->kill_dry_mode == DLY_KILL_DRY_ON)  return 1;
    return (g_fx_tone.flags & FX_TONE_FLAG_KILL_DRY) != 0u;
}

int fx_delay_retire_tail(int inst) {
    int k = inst & (FX_TIME_INSTANCES - 1);
    dly_inst_t *D = &g_dly[k];
#ifdef FX_CLICKLESS_BLOCKS
    if (dly_kill_dry_active(D) && D->in_slew > 0.0f) return 0;
    D->in_slew = 0.0f;
#endif
    D->drain_blocks = 0u;
    D->trails_age = 0u;
    D->mix_slew = 0.0f;
    D->fb_slew = 0.0f;
    D->duck_env = 0.0f;
    D->duck_gain = 1.0f;
    dly_resize(k, 0u);
    return 1;
}

__attribute__((noinline, optimize("Os")))
static void dly_begin_clear(dly_inst_t *D) {
    D->wr = 0u;
    D->mod_ph = 0u;
    D->lp_l = D->lp_r = 0.0f;
    memset(D->lo_z, 0, sizeof(D->lo_z));
    memset(D->hi_z, 0, sizeof(D->hi_z));
    D->flp_l = D->flp_r = 0.0f;
    memset(D->flo_z, 0, sizeof(D->flo_z));
    memset(D->fhi_z, 0, sizeof(D->fhi_z));
    D->mix_slew = 0.0f;
    D->fb_slew = 0.0f;
#ifdef FX_CLICKLESS_BLOCKS
    D->in_slew = 0.0f;
#endif
    D->duck_env = 0.0f;
    D->duck_gain = 1.0f;
    D->drain_blocks = 0u;
    D->trails_age = 0u;
    D->clear_req = 0u;
    uint32_t clr_len = g_dly_sdram_ok ? D->dirty : D->len;
    if (D->clr_len > clr_len) clr_len = D->clr_len;
    if (clr_len > D->max_len) clr_len = D->max_len;
#if defined(__arm__)
    if (clr_len > 0u && D->buf_l && D->buf_r) {
        D->clr_off = 0u;
        D->clr_len = clr_len;
        D->clearing = 1u;
    } else {
        D->clearing = 0u;
        D->clr_off = 0u;
        D->clr_len = 0u;
    }
#else
    if (clr_len > 0u && D->buf_l && D->buf_r) dly_clear(D, 0u, clr_len);
    if (g_dly_sdram_ok) D->dirty = D->len;
    D->clearing = 0u;
    D->clr_off = 0u;
    D->clr_len = 0u;
#endif
}

__attribute__((noinline, optimize("Os")))
static int dly_clear_step(dly_inst_t *D, uint32_t max_smp) {
    if (!D->clearing) return 0;
    if (max_smp == 0u) max_smp = 1u;
    if (D->buf_l && D->buf_r && D->clr_off < D->clr_len) {
        uint32_t rem = D->clr_len - D->clr_off;
        uint32_t n = (rem > max_smp) ? max_smp : rem;
        dly_clear(D, D->clr_off, D->clr_off + n);
        D->clr_off += n;
    }
    if (!D->buf_l || !D->buf_r || D->clr_off >= D->clr_len) {
        D->clearing = 0u;
        D->clr_off = 0u;
        D->clr_len = 0u;
        if (g_dly_sdram_ok) D->dirty = D->len;
    }
    return 1;
}

static inline void dly_clear_inst(dly_inst_t *D) {
    dly_begin_clear(D);
}

__attribute__((optimize("Os")))
void fx_delay_force_clear(int inst) {
    dly_begin_clear(&g_dly[inst & (FX_TIME_INSTANCES - 1)]);
}

__attribute__((optimize("Os")))
void fx_reverb_force_clear(int inst) {
    rev_inst_t *R = &g_rev[inst & (FX_TIME_INSTANCES - 1)];
    R->dry_cut_slew = 0.0f;
#ifdef FX_CLICKLESS_BLOCKS
    R->in_slew = 0.0f;
#endif
    rev_begin_clear(R, (R->pl.mode != 0u || R->plate_dirty != 0u) ? 1 : 0);
}

void fx_delay_set_post_anchor(int inst, int is_post) {
    g_dly[inst & (FX_TIME_INSTANCES - 1)].at_unity = is_post ? 0u : 1u;
}

void fx_reverb_set_post_anchor(int inst, int is_post) {
    g_rev[inst & (FX_TIME_INSTANCES - 1)].at_unity = is_post ? 0u : 1u;
}

void fx_delay_snap_orphan_in(int inst) {
#ifdef FX_CLICKLESS_BLOCKS
    g_dly[inst & (FX_TIME_INSTANCES - 1)].in_slew = 0.0f;
#else
    (void)inst;
#endif
}

void fx_reverb_snap_orphan_in(int inst) {
    rev_inst_t *R = &g_rev[inst & (FX_TIME_INSTANCES - 1)];
    R->dry_cut_slew = 0.0f;
#ifdef FX_CLICKLESS_BLOCKS
    R->in_slew = 0.0f;
#endif
}

COLD_TEXT void fx_time_clear_begin(fx_time_clear_job_t *job, uint8_t dly_mask, uint8_t rev_mask) {
    memset(job, 0, sizeof(*job));
    job->dly_mask = dly_mask;
    job->rev_mask = rev_mask;
    for (int k = 0; k < FX_TIME_INSTANCES; k++) {
        if ((dly_mask >> k) & 1u) {
            dly_inst_t *D = &g_dly[k];
            uint32_t clr_len = g_dly_sdram_ok ? D->dirty : D->len;
            if (D->clr_len > clr_len) clr_len = D->clr_len;
            if (clr_len > D->max_len) clr_len = D->max_len;
            job->dly_len[k] = clr_len;
            D->clearing = 0u;
            D->clr_off = 0u;
            D->clr_len = g_dly_sdram_ok ? 0u : clr_len;
            D->wr = 0u;
            D->mod_ph = 0u;
            D->lp_l = D->lp_r = 0.0f;
            memset(D->lo_z, 0, sizeof(D->lo_z));
            memset(D->hi_z, 0, sizeof(D->hi_z));
            D->flp_l = D->flp_r = 0.0f;
            memset(D->flo_z, 0, sizeof(D->flo_z));
            memset(D->fhi_z, 0, sizeof(D->fhi_z));
            D->mix_slew = 0.0f;
            D->fb_slew = 0.0f;
#ifdef FX_CLICKLESS_BLOCKS
            D->in_slew = 0.0f;
#endif
            D->duck_env = 0.0f;
            D->duck_gain = 1.0f;
            D->drain_blocks = 0u;
            D->trails_age = 0u;
            D->clear_req = 0u;
            D->len = 0u;
        }
        if ((rev_mask >> k) & 1u) {
            rev_inst_t *R = &g_rev[k];
            R->dry_cut_slew = 0.0f;
            R->log_mix = 0u;
            R->rev_ext = REV_EXT_DEFAULT;
#ifdef FX_CLICKLESS_BLOCKS
            R->in_slew = 0.0f;
#endif
            rev_begin_clear(R, (R->pl.mode != 0u || R->plate_dirty != 0u) ? 1 : 0);
        }
    }
}

COLD_TEXT void fx_time_clear_add_grow(fx_time_clear_job_t *job, int inst, uint32_t need) {
    int k = inst & (FX_TIME_INSTANCES - 1);
    if (!g_dly_sdram_ok || ((job->dly_mask >> k) & 1u)) return;
    dly_inst_t *D = &g_dly[k];
    if (need > D->max_len) need = D->max_len;
    if (need > D->len && D->dirty > D->len) {
        job->grow_mask |= (uint8_t)(1u << k);
    }
}

COLD_TEXT int fx_time_clear_step(fx_time_clear_job_t *job, uint32_t max_bytes) {
    uint32_t max_smp = max_bytes / (uint32_t)sizeof(fxs_t);
    if (max_smp == 0u) max_smp = 1u;
    while (job->cur_dly < FX_TIME_INSTANCES) {
        int k = (int)job->cur_dly;
        if (!((job->dly_mask >> k) & 1u) || job->dly_len[k] == 0u) {
            job->cur_dly++;
            job->cur_side = 0u;
            job->dly_off = 0u;
            continue;
        }
        dly_inst_t *D = &g_dly[k];
        fxs_t *buf = job->cur_side ? D->buf_r : D->buf_l;
        if (buf && job->dly_off < job->dly_len[k]) {
            uint32_t rem = job->dly_len[k] - job->dly_off;
            uint32_t n = (rem > max_smp) ? max_smp : rem;
            int32_t p0 = D->anchor + D->dir * (int32_t)job->dly_off;
            int32_t p1 = D->anchor + D->dir * (int32_t)(job->dly_off + n - 1u);
            int32_t lo = (p0 < p1) ? p0 : p1;
            memset(&buf[lo], 0, n * sizeof(fxs_t));
            job->dly_off += n;
            if (job->dly_off >= job->dly_len[k]) {
                job->dly_off = 0u;
                if (++job->cur_side >= 2u) {
                    if (g_dly_sdram_ok) D->dirty = 0u;
                    D->clr_len = 0u;
                    job->cur_side = 0u;
                    job->cur_dly++;
                }
            }
            return 0;
        }
        if (g_dly_sdram_ok) D->dirty = 0u;
        D->clr_len = 0u;
        job->cur_side = 0u;
        job->dly_off = 0u;
        job->cur_dly++;
    }
    for (int k = 0; k < FX_TIME_INSTANCES; k++) {
        if (((job->grow_mask >> k) & 1u) && g_dly_sdram_ok) {
            dly_inst_t *D = &g_dly[k];
            if (D->dirty > D->len && D->buf_l && D->buf_r) {
                uint32_t step_smp = max_smp >> 1;
                if (step_smp == 0u) step_smp = 1u;
                uint32_t lo = (D->dirty - D->len > step_smp) ? (D->dirty - step_smp) : D->len;
                memset(&D->buf_l[lo], 0, (D->dirty - lo) * sizeof(fxs_t));
                memset(&D->buf_r[lo], 0, (D->dirty - lo) * sizeof(fxs_t));
                D->dirty = lo;
                if (D->dirty > D->len) return 0;
            }
            job->grow_mask &= (uint8_t)~(1u << k);
            return 0;
        }
    }
    for (int k = 0; k < FX_TIME_INSTANCES; k++) {
        if (((job->rev_mask >> k) & 1u) && rev_clear_step(&g_rev[k])) return 0;
    }
    return 1;
}

/* 4-Tap prefetch: the delay line is in uncached SDRAM, where every read costs about 100 cycles.
 * Read per sample, four taps cost 2-4 reads each (interpolation): 17 % of the block on a TONEX
 * Pedal. Each tap's window for the block (48 samples plus its drift) is contiguous in the line, so
 * it is fetched once per block, two samples per 32-bit read, and the loop reads the copy: the same
 * samples and the same arithmetic, so the output is unchanged. Host tests compare both paths (FX_MTAP_PREFETCH, fx.h). */
#ifdef FX_MTAP_PREFETCH
#define MT_WIN 64
static int g_mt_prefetch = 1;

static inline void mt_ring_fetch(const fxs_t *buf, uint32_t len, int32_t st, uint32_t n, float *out) {
    uint32_t p = (st < 0) ? (uint32_t)(st + (int32_t)len) : (uint32_t)st;
    while (n > 0u) {
        uint32_t run = len - p;
        if (run > n) run = n;
        const fxs_t *q = buf + p;
        uint32_t i = 0u;
        if (((uintptr_t)q & 2u) != 0u) { out[0] = fxs_ld(q[0]); i = 1u; }
        for (; i + 1u < run; i += 2u) {
            union { uint32_t u; fxs_t h[2]; } v;
            __builtin_memcpy(&v.u, q + i, 4u); /* one 32-bit read: q + i is 4-byte aligned */
            out[i]      = fxs_ld(v.h[0]);
            out[i + 1u] = fxs_ld(v.h[1]);
        }
        if (i < run) out[i] = fxs_ld(q[i]);
        out += run; n -= run; p = 0u;
    }
}
#endif

__attribute__((section(".itcm"), optimize("O2")))
void fx_process_delay_trails(int inst, float l[DSP_BLOCK_SIZE], float r[DSP_BLOCK_SIZE], const fx_block_t *b, int input_en) {
    dly_inst_t *D = &g_dly[inst & (FX_TIME_INSTANCES - 1)];
    if (D->clear_req) dly_begin_clear(D);
    if (dly_clear_step(D, 1024u)) return;
    if (D->len < DLY_MARGIN || !D->buf_l || !D->buf_r) return; /* owns no part of the delay line right now */
#ifdef FX_CLICKLESS_BLOCKS
    if (!input_en && D->drain_blocks == 0u) { D->in_slew = 0.0f; return; }
    const int kill_dry_set = dly_kill_dry_active(D);
    float ins = D->in_slew;
    if (!input_en && g_spill_wg0 <= 0.0f && g_spill_wg1 <= 0.0f) {
        if (kill_dry_set && ins > 0.0f) {
            for (int i = 0; i < DSP_BLOCK_SIZE; i++) {
                ins = fx_onoff_step(ins, 0.0f);
                const float in_g = sw_fade_shape(ins);
                l[i] *= (1.0f - in_g);
                r[i] *= (1.0f - in_g);
            }
            D->in_slew = ins;
        }
        return;
    }
#else
    if (!input_en && D->drain_blocks == 0u) return;
    if (!input_en && g_spill_wg0 <= 0.0f && g_spill_wg1 <= 0.0f) return;
#endif
    fxs_t *dl = D->buf_l + D->anchor, *dr = D->buf_r + D->anchor;
    const int32_t s = D->dir;
    const uint32_t len = D->len;

    uint8_t mode = fx_sub_model(b->model);
    const mtap_rt_t *M = &g_mtap[inst & (FX_TIME_INSTANCES - 1)];
    const int mt_custom = (mode == 6u) && M->custom;
    const float time_smp = dly_time_ms(b) * 48.0f;
    uint32_t dly  = (uint32_t)time_smp;
    if (dly >= len - 64u) dly = len - 64u;
    /* how long the line may sound silent between echoes: the longest tap for a 4-Tap with its own */
    uint32_t dly_blocks = ((mt_custom ? (uint32_t)mtap_longest(M, b) : (mode == 7u ? 2u * dly : dly)) / (uint32_t)DSP_BLOCK_SIZE) + 32u * DSP_BLK_PER_MS;

    if (input_en) D->log_mix = (uint8_t)(g_fx_preset_flags & 0x01u);
    const float time_lvl     = D->at_unity ? 1.0f : g_time_lvl;
    const float time_lvl_inv = D->at_unity ? 1.0f : g_time_lvl_inv;
    float fb_tgt  = (float)b->p[1] * ((mode == 5u ? 0.50f : 0.96f) / 127.0f);
    float mix_tgt = fx_time_mix_tgt(b->p[2], 1.00f, D->log_mix);
    float p3      = (float)b->p[3] * (1.0f / 127.0f);
    int pingpong  = (mode == 1u) ? 1 : 0;
    int kill_dry  = dly_kill_dry_active(D) && input_en;
    const eq_biquad_t dlo = g_dly_lo_bq;
    const eq_biquad_t dhi = g_dly_hi_bq;
    float lp_c    = (mode == 2u) ? (0.65f + p3 * 0.34f)
                  : (mode == 3u) ? (0.07f + p3 * 0.18f)
                  : (mode == 0u) ? (0.14f + p3 * 0.32f)
                  : (mode == 6u) ? 0.55f
                                 : (0.22f + p3 * 0.45f);
    float mod_span = (mode == 4u) ? (12.0f + p3 * 42.0f) : ((mode == 0u) ? (4.0f * p3) : 0.0f);

    uint32_t wr = D->wr;
    uint32_t mph = D->mod_ph;
    /* Reverse (model 7): the chunk length (Time, as long as half the line allows) and where in it
     * this block starts (kept in mod_ph, which Reverse doesn't use for modulation) */
    uint32_t rev_T = 0u, rev_half = 0u;
    float rev_inc = 0.0f;
    if (mode == 7u) {
        uint32_t cap = (len - DLY_MARGIN) / 2u;
        rev_T = (dly < 96u) ? 96u : dly;
        if (rev_T > cap) rev_T = cap;
        if (rev_T < 2u) rev_T = 2u;
        rev_half = rev_T / 2u;
        rev_inc = 4294967296.0f / (float)rev_T;
        if (mph >= rev_T) mph %= rev_T;
    }
    float lp_l = D->lp_l, lp_r = D->lp_r;
    float mix = D->mix_slew;
    float fb  = D->fb_slew;
    float in_pk = 0.0f, wet_pk = 0.0f;
    /* 4-Tap with its own taps: the taps' feedback shares, and a second filter path when they differ */
    const int split_fb  = mt_custom && !M->uniform_fb;
    const float fb_share = mt_custom ? M->fl[0] : 1.0f;
    if (mt_custom && fb_tgt > M->fb_max) fb_tgt = M->fb_max;
    float fsum_l = 0.0f, fsum_r = 0.0f;
    float flp_l = D->flp_l, flp_r = D->flp_r;

    /* 4-Tap Modulated (mode 6) block-level hoist: drop muted taps (2-Tap Dual Delay runs at half
     * CPU), hoist block-rate quadrature LFO ramp (zero lfo_sin_approx in the 48-sample loop), and
     * skip the second SDRAM read when a tap lands on an integer sample. */
    int      mt_cnt = 0;
    float    mt_gl[4], mt_gr[4], mt_fgl[4], mt_fgr[4];
    float    mt_dm[4], mt_ddm[4];
    const float mt_max_dm = (float)(len - 2u);
    if (mode == 6u) {
        const float d_base = mt_custom ? (float)(uint32_t)time_smp : (float)dly;
        const float span   = p3 * 44.0f;
        const int   mt_mod = (span >= 0.25f) ? 1 : 0;
        for (int t = 0; t < 4; t++) {
            float gl = M->custom ? M->gl[t] : MTAP_LEGACY_L[t];
            float gr = M->custom ? M->gr[t] : MTAP_LEGACY_R[t];
            if (gl == 0.0f && gr == 0.0f) continue;
            float base = !M->custom ? d_base * MTAP_LEGACY_RAT[t] : (M->free ? M->t[t] : d_base * M->t[t]);
            int k = mt_cnt++;
            mt_gl[k]  = gl;
            mt_gr[k]  = gr;
            mt_fgl[k] = split_fb ? (gl * M->fl[t]) : 0.0f;
            mt_fgr[k] = split_fb ? (gr * M->fl[t]) : 0.0f;
            if (mt_mod) {
                uint32_t tph0 = mph + ((uint32_t)t << 30);
                uint32_t tph1 = tph0 + ((uint32_t)DSP_BLOCK_SIZE * 58000u);
                float d0 = base + lfo_sin_approx(tph0) * span;
                float d1 = base + lfo_sin_approx(tph1) * span;
                mt_dm[k]  = d0;
                mt_ddm[k] = (d1 - d0) * (1.0f / (float)DSP_BLOCK_SIZE);
            } else {
                mt_dm[k]  = base;
                mt_ddm[k] = 0.0f;
            }
        }
    }
#ifdef FX_MTAP_PREFETCH
    /* Each tap's window: line positions wr - id .. wr + (DSP_BLOCK_SIZE - 1) - id (and one older for the
     * interpolation). Only when every tap is at least a block long (else it would read samples
     * this block writes), the line runs forwards (SDRAM) and the windows fit; else per sample. */
    float   mt_wl[4][MT_WIN], mt_wr[4][MT_WIN];
    int32_t mt_off[4];
    int     mt_pf = (mode == 6u) && g_mt_prefetch && s == 1 && mt_cnt > 0;
    for (int k = 0; k < mt_cnt && mt_pf; k++) {
        float a = mt_dm[k], z = mt_dm[k] + (float)(DSP_BLOCK_SIZE - 1) * mt_ddm[k];
        if (a > z) { float t = a; a = z; z = t; }
        if (a < 4.0f) a = 4.0f;
        if (a >= mt_max_dm) a = mt_max_dm;
        if (z < 4.0f) z = 4.0f;
        if (z >= mt_max_dm) z = mt_max_dm;
        int32_t id_lo = (int32_t)a - 1, id_hi = (int32_t)z + 1;
        if (id_lo < DSP_BLOCK_SIZE) { mt_pf = 0; break; }
        if (id_hi > (int32_t)len - 2) id_hi = (int32_t)len - 2;
        uint32_t n = (uint32_t)((DSP_BLOCK_SIZE + 1) + id_hi - id_lo);
        if (n > MT_WIN) { mt_pf = 0; break; }
        mt_off[k] = id_hi + 1;
        int32_t st = (int32_t)wr - mt_off[k];
        mt_ring_fetch(dl, len, st, n, mt_wl[k]);
        mt_ring_fetch(dr, len, st, n, mt_wr[k]);
    }
#endif

    /* Delay wet ducking (v1.3.67): tracks dry input peak relative to g_time_lvl and smoothly ducks
     * only the wet output mix (never the feedback loop) so repeats bloom cleanly in pauses. */
    float duck_g = (D->duck_gain > 0.0f) ? D->duck_gain : 1.0f;
    float duck_step = 0.0f;
    const uint8_t duck_cc = g_fx_tone.dly_duck_cc;
    if (duck_cc > 0u) {
        float blk_pk = 0.0f;
        if (input_en) {
            for (int i = 0; i < DSP_BLOCK_SIZE; i++) {
                float al = f_abs(l[i]), ar = f_abs(r[i]);
                if (al > blk_pk) blk_pk = al;
                if (ar > blk_pk) blk_pk = ar;
            }
        }
        float env = D->duck_env;
        env += (blk_pk > env ? (0.25f * DSP_BLK_MS_SCALE) : (0.012f * DSP_BLK_MS_SCALE)) * (blk_pk - env);
        D->duck_env = env;
        float norm = env * time_lvl_inv;
        float excess = norm - 0.012f;
        float duck_tgt = 1.0f;
        if (excess > 0.0f) {
            float depth = (float)duck_cc * (0.94f / 127.0f);
            duck_tgt = 1.0f - depth * (excess / (excess + 0.032f));
        }
        duck_step = (duck_tgt - duck_g) * (1.0f / (float)DSP_BLOCK_SIZE);
    } else if (duck_g < 0.9999f) {
        D->duck_env *= (DSP_BLOCK_SIZE <= 12) ? 0.97400f : (DSP_BLOCK_SIZE == 24) ? 0.9487f : 0.9f;
        duck_step = (1.0f - duck_g) * (1.0f / (float)DSP_BLOCK_SIZE);
    } else {
        D->duck_env = 0.0f;
        duck_g = 1.0f;
    }

    float wg0 = input_en ? 1.0f : g_spill_wg0;
    float wg1 = input_en ? 1.0f : g_spill_wg1;
    if ((g_evict_dly_mask >> (inst & (FX_TIME_INSTANCES - 1))) & 1u) {
        wg0 *= g_evict_g0;
        wg1 *= g_evict_g1;
    }
    const float spill_dg = (wg1 - wg0) * (1.0f / (float)DSP_BLOCK_SIZE);
    float spill_g = wg0;

    for (int i = 0; i < DSP_BLOCK_SIZE; i++) {
        mix += 0.008f * (mix_tgt - mix);
        fb  += 0.008f * (fb_tgt  - fb);
        duck_g += duck_step;
        spill_g += spill_dg;

        float tap_l, tap_r;
        if (mode == 6u) {
            float sum_l = 0.0f, sum_r = 0.0f;
            fsum_l = fsum_r = 0.0f;
            for (int k = 0; k < mt_cnt; k++) {
                float dm = mt_dm[k];
                mt_dm[k] = dm + mt_ddm[k];
                if (dm < 4.0f) dm = 4.0f;
                if (dm >= mt_max_dm) dm = mt_max_dm;
                uint32_t id = (uint32_t)dm;
                float fr = dm - (float)id;
                float sl, sr;
#ifdef FX_MTAP_PREFETCH
                if (mt_pf) {
                    const int32_t j0 = i - (int32_t)id + mt_off[k];
                    if (fr < 1e-4f) {
                        sl = mt_wl[k][j0];
                        sr = mt_wr[k][j0];
                    } else {
                        sl = mt_wl[k][j0] * (1.0f - fr) + mt_wl[k][j0 - 1] * fr;
                        sr = mt_wr[k][j0] * (1.0f - fr) + mt_wr[k][j0 - 1] * fr;
                    }
                    sum_l += sl * mt_gl[k];
                    sum_r += sr * mt_gr[k];
                    if (split_fb) {
                        fsum_l += sl * mt_fgl[k];
                        fsum_r += sr * mt_fgr[k];
                    }
                    continue;
                }
#endif
                uint32_t r0 = (wr >= id) ? (wr - id) : (wr + len - id);
                if (fr < 1e-4f) {
                    sl = fxs_ld(dl[s * (int32_t)r0]);
                    sr = fxs_ld(dr[s * (int32_t)r0]);
                } else {
                    uint32_t r1 = (r0 == 0u) ? (len - 1u) : (r0 - 1u);
                    sl = fxs_ld(dl[s * (int32_t)r0]) * (1.0f - fr) + fxs_ld(dl[s * (int32_t)r1]) * fr;
                    sr = fxs_ld(dr[s * (int32_t)r0]) * (1.0f - fr) + fxs_ld(dr[s * (int32_t)r1]) * fr;
                }
                sum_l += sl * mt_gl[k];
                sum_r += sr * mt_gr[k];
                if (split_fb) {
                    fsum_l += sl * mt_fgl[k];
                    fsum_r += sr * mt_fgr[k];
                }
            }
            tap_l = sum_l;
            tap_r = sum_r;
        } else if (mode == 7u) {
            /* Reverse: two read heads play the last chunk backwards, half a chunk apart. Each one
             * jumps back to the newest audio at the start of its chunk; it is silent there, because
             * the two raised-cosine windows sum to one and cross over at the jumps. */
            uint32_t kb = mph + rev_half;
            if (kb >= rev_T) kb -= rev_T;
            uint32_t da = 1u + 2u * mph, db = 1u + 2u * kb;
            uint32_t ra = (wr >= da) ? (wr - da) : (wr + len - da);
            uint32_t rb = (wr >= db) ? (wr - db) : (wr + len - db);
            float c  = lfo_sin_approx((uint32_t)((float)mph * rev_inc) + 0x40000000u);
            float wa = 0.5f - 0.5f * c, wb = 1.0f - wa;
            tap_l = fxs_ld(dl[s * (int32_t)ra]) * wa + fxs_ld(dl[s * (int32_t)rb]) * wb;
            tap_r = fxs_ld(dr[s * (int32_t)ra]) * wa + fxs_ld(dr[s * (int32_t)rb]) * wb;
            if (++mph >= rev_T) mph = 0u;
        } else if (mod_span > 0.5f) {
            float dm = (float)dly + lfo_sin_approx(mph) * mod_span;
            if (dm < 4.0f) dm = 4.0f;
            uint32_t id = (uint32_t)dm;
            float fr = dm - (float)id;
            uint32_t r0 = (wr >= id) ? (wr - id) : (wr + len - id);
            uint32_t r1 = (r0 == 0u) ? (len - 1u) : (r0 - 1u);
            tap_l = fxs_ld(dl[s * (int32_t)r0]) * (1.0f - fr) + fxs_ld(dl[s * (int32_t)r1]) * fr;
            tap_r = fxs_ld(dr[s * (int32_t)r0]) * (1.0f - fr) + fxs_ld(dr[s * (int32_t)r1]) * fr;
            mph += 65000u; /* ~0.72 Hz lush tape/mod wow */
        } else {
            uint32_t rd = (wr >= dly) ? (wr - dly) : (wr + len - dly);
            tap_l = fxs_ld(dl[s * (int32_t)rd]);
            tap_r = fxs_ld(dr[s * (int32_t)rd]);
        }

        lp_l += lp_c * (tap_l - lp_l);
        lp_r += lp_c * (tap_r - lp_r);
        if (mode == 0u || mode == 3u) {
            /* Gentle tape/BBD saturation inside feedback loop */
            lp_l = fast_tanh(lp_l * (1.15f * time_lvl_inv)) * (0.90f * time_lvl);
            lp_r = fast_tanh(lp_r * (1.15f * time_lvl_inv)) * (0.90f * time_lvl);
        }

        /* Optional 12 dB/oct Butterworth Low Cut (HPF) + High Cut (LPF) on wet repeats */
        float wl = lp_l, wrs = lp_r;
        if (dlo.active) {
            wl  = wet_bq_step(&dlo, D->lo_z[0], wl);
            wrs = wet_bq_step(&dlo, D->lo_z[1], wrs);
        }
        if (dhi.active) {
            wl  = wet_bq_step(&dhi, D->hi_z[0], wl);
            wrs = wet_bq_step(&dhi, D->hi_z[1], wrs);
        }

        float al = f_abs(wl), ar = f_abs(wrs);
        if (al > wet_pk) wet_pk = al;
        if (ar > wet_pk) wet_pk = ar;

        float dry_l = l[i], dry_r = r[i];
#ifdef FX_CLICKLESS_BLOCKS
        ins = fx_onoff_step(ins, input_en ? 1.0f : 0.0f);
        const float in_g = sw_fade_shape(ins);
        float feed_l = dry_l * in_g;
        float feed_r = dry_r * in_g;
#else
        float feed_l = input_en ? dry_l : 0.0f;
        float feed_r = input_en ? dry_r : 0.0f;
#endif
        if (input_en) {
            float ail = f_abs(dry_l), air = f_abs(dry_r);
            if (ail > in_pk) in_pk = ail;
            if (air > in_pk) in_pk = air;
        }

        /* What goes back into the line: the wet repeats, or for a 4-Tap whose taps send different
         * shares, their own filtered sum (same filters as the wet path) */
        float bl = wl * fb_share, br = wrs * fb_share;
        if (split_fb) {
            flp_l += lp_c * (fsum_l - flp_l);
            flp_r += lp_c * (fsum_r - flp_r);
            bl = flp_l; br = flp_r;
            if (dlo.active) {
                bl = wet_bq_step(&dlo, D->flo_z[0], bl);
                br = wet_bq_step(&dlo, D->flo_z[1], br);
            }
            if (dhi.active) {
                bl = wet_bq_step(&dhi, D->fhi_z[0], bl);
                br = wet_bq_step(&dhi, D->fhi_z[1], br);
            }
        }
        /* Gentle safety ceiling at extreme feedback (>85%) so self-oscillation stays warm */
        if (fb > 0.85f && mode != 0u && mode != 3u) {
            float lim = 1.15f * time_lvl;
            if (f_abs(bl) > lim) bl = fast_tanh(bl * (0.85f * time_lvl_inv)) * (1.18f * time_lvl);
            if (f_abs(br) > lim) br = fast_tanh(br * (0.85f * time_lvl_inv)) * (1.18f * time_lvl);
        }
        if (pingpong) {
            dl[s * (int32_t)wr] = fxs_st(0.5f * (feed_l + feed_r) + br * fb);
            dr[s * (int32_t)wr] = fxs_st(bl * fb);
        } else {
            dl[s * (int32_t)wr] = fxs_st(feed_l + bl * fb);
            dr[s * (int32_t)wr] = fxs_st(feed_r + br * fb);
        }

        float w_mix = mix * duck_g * spill_g;
#ifdef FX_CLICKLESS_BLOCKS
        if (kill_dry_set) { /* the dry signal leaves as the line's input comes in, and the other way round */
            l[i] = dry_l * (1.0f - in_g) + wl  * w_mix;
            r[i] = dry_r * (1.0f - in_g) + wrs * w_mix;
        } else
#endif
        if (kill_dry) {
            l[i] = wl  * w_mix;
            r[i] = wrs * w_mix;
        } else {
            l[i] = dry_l + wl  * w_mix;
            r[i] = dry_r + wrs * w_mix;
        }

        wr++;
        if (wr >= len) wr = 0u;
    }
    if (mode == 6u) mph += (uint32_t)DSP_BLOCK_SIZE * 58000u;
    D->wr = wr;
    D->mod_ph = mph;
    D->lp_l = lp_l;
    D->lp_r = lp_r;
    D->flp_l = flp_l; D->flp_r = flp_r;
    D->mix_slew = mix;
    D->fb_slew  = fb;
#ifdef FX_CLICKLESS_BLOCKS
    D->in_slew  = ins;
#endif
    D->duck_gain = duck_g;

    if (input_en) {
        D->trails_age = 0u;
        if (in_pk > 0.0005f * time_lvl || wet_pk > 0.0004f * time_lvl) D->drain_blocks = dly_blocks;
        else if (D->drain_blocks > 0u)        D->drain_blocks--;
    } else {
        D->trails_age++;
        if (D->trails_age > 10000u * DSP_BLK_PER_MS)      D->drain_blocks = 0u;
        else if (wet_pk > 0.0004f * time_lvl) D->drain_blocks = dly_blocks;
        else if (D->drain_blocks > 0u)   D->drain_blocks--;
    }
}

void fx_process_delay(int inst, float l[DSP_BLOCK_SIZE], float r[DSP_BLOCK_SIZE], const fx_block_t *b) {
    fx_process_delay_trails(inst, l, r, b, 1);
}

/* ----------------------------------------------------------------------------
 * 8. TRUE STEREO REVERB in OCRAM2
 *    model: 0=Hall, 1=Plate, 2=Spring, 3=Studio Room, 4=Ambient Shimmer (+1 Oct!),
 *           5=Studio Plate, 6=Cloud (figure-of-eight tank, fx_plate.c)
 *    p0=Decay, p1=Damping, p2=Mix, p3=Stereo Width / Shimmer Amount
 * ---------------------------------------------------------------------------- */
static inline DSP_ALWAYS_INLINE float rev_comb(fxs_t *buf, uint16_t len, uint16_t *idx, float *filt,
                                               float in, float fb, float damp1, float damp2) {
    uint16_t k = *idx;
    if (k >= len) k = 0;
    float out = fxs_ld(buf[k]);
    float f = out * damp2 + (*filt) * damp1;
    *filt = f;
    buf[k] = fxs_st(in + f * fb);
    k++;
    if (k >= len) k = 0;
    *idx = k;
    return out;
}

/* True unity-gain Schroeder allpass (|H(e^jw)| == 1.0 at all frequencies, zero metallic comb ripple). */
static inline DSP_ALWAYS_INLINE float rev_allpass(fxs_t *buf, uint16_t len, uint16_t *idx, float in, float coef) {
    uint16_t k = *idx;
    if (k >= len) k = 0;
    float bufout = fxs_ld(buf[k]);
    float w = in + bufout * coef;
    float out = bufout - w * coef;
    buf[k] = fxs_st(w);
    k++;
    if (k >= len) k = 0;
    *idx = k;
    return out;
}

int fx_reverb_has_tail(int inst) {
    return (g_rev[inst & (FX_TIME_INSTANCES - 1)].drain_blocks > 0u) ? 1 : 0;
}

void fx_reverb_request_clear(int inst) {
    g_rev[inst & (FX_TIME_INSTANCES - 1)].clear_req = 1u;
}

void fx_reverb_set_ext_p(int inst, uint8_t mod_cc, uint8_t drip_cc) {
    rev_inst_t *R = &g_rev[inst & (FX_TIME_INSTANCES - 1)];
    R->mod_cc  = mod_cc & 0x7Fu;
    R->drip_cc = drip_cc & 0x7Fu;
}

#define REV_TANK_BYTES       ((uint32_t)sizeof(rev_tank_t))
#define REV_PLATE_SLOW_BYTES ((uint32_t)(PLATE_SLOW_SAMPLES * sizeof(float)))
#define REV_CLR_FAST_CHUNK   4096u
#define REV_CLR_SLOW_CHUNK   2048u

static void rev_begin_clear(rev_inst_t *R, int need_slow) {
    rev_tank_t *t = R->t;
    float *pm = R->plate_mem;
    float dry_cut = R->dry_cut_slew;
    uint8_t mod_cc = R->mod_cc;
    uint8_t drip_cc = R->drip_cc;
    uint8_t at_unity = R->at_unity;
    uint8_t log_mix = R->log_mix;
    uint8_t rev_ext = R->rev_ext;
    uint8_t td = R->tank_dirty;
    uint8_t pd = R->plate_dirty;
    memset(R, 0, sizeof(*R));
    R->t = t;
    R->plate_mem = pm;
    R->dry_cut_slew = dry_cut;
    R->mod_cc = mod_cc;
    R->drip_cc = drip_cc;
    R->at_unity = at_unity;
    R->log_mix = log_mix;
    R->rev_ext = rev_ext;
    R->tank_dirty = td;
    R->plate_dirty = pd;
#if defined(__arm__)
    uint32_t fo = (td && t) ? 0u : REV_TANK_BYTES;
    uint32_t so = (need_slow && pd && pm) ? 0u : REV_PLATE_SLOW_BYTES;
    if (fo < REV_TANK_BYTES || so < REV_PLATE_SLOW_BYTES) {
        R->clr_fast_off = fo;
        R->clr_slow_off = so;
        R->clearing = 1u;
    }
#else
    if (td && t) { memset(t, 0, sizeof(*t)); R->tank_dirty = 0u; }
    if (need_slow && pd && pm) { memset(pm, 0, REV_PLATE_SLOW_BYTES); R->plate_dirty = 0u; }
#endif
}

int fx_reverb_retire_tail(int inst) {
    rev_inst_t *R = &g_rev[inst & (FX_TIME_INSTANCES - 1)];
    if (R->dry_cut_slew > 0.0f) return 0;
    rev_begin_clear(R, (R->pl.mode != 0u || R->plate_dirty != 0u) ? 1 : 0);
    return 1;
}

static int rev_clear_step(rev_inst_t *R) {
    if (!R->clearing) return 0;
    if (R->clr_fast_off < REV_TANK_BYTES && R->t) {
        uint32_t rem = REV_TANK_BYTES - R->clr_fast_off;
        uint32_t n = (rem > REV_CLR_FAST_CHUNK) ? REV_CLR_FAST_CHUNK : rem;
        memset((uint8_t *)R->t + R->clr_fast_off, 0, n);
        R->clr_fast_off += n;
        if (R->clr_fast_off >= REV_TANK_BYTES) R->tank_dirty = 0u;
        if (R->clr_fast_off >= REV_TANK_BYTES && R->clr_slow_off >= REV_PLATE_SLOW_BYTES)
            R->clearing = 0u;
        return 1;
    }
    if (R->clr_slow_off < REV_PLATE_SLOW_BYTES && R->plate_mem) {
        uint32_t rem = REV_PLATE_SLOW_BYTES - R->clr_slow_off;
        uint32_t n = (rem > REV_CLR_SLOW_CHUNK) ? REV_CLR_SLOW_CHUNK : rem;
        memset((uint8_t *)R->plate_mem + R->clr_slow_off, 0, n);
        R->clr_slow_off += n;
        if (R->clr_slow_off >= REV_PLATE_SLOW_BYTES) {
            R->plate_dirty = 0u;
            R->clearing = 0u;
        }
        return 1;
    }
    R->clearing = 0u;
    return 0;
}

/* Reverb Mix -> wet target + dry cut (0..1): p2 <= 64 keeps 100% dry, p2 > 64 blends to true 100%
 * wet at p2=127 (while input_en is 1; Trails draining keeps full dry pass-through). */
static inline void rev_mix_params(uint8_t p2, int input_en, uint8_t log_mix, float *mix_tgt, float *dry_cut_tgt) {
    if (p2 <= 64u) {
        *mix_tgt = fx_time_mix_tgt(p2, 0.72f, log_mix);
        *dry_cut_tgt = 0.0f;
    } else {
        float t = (float)(p2 - 64u) * (1.0f / 63.0f);
        float scale = 0.72f + 0.28f * t;
        *mix_tgt = fx_time_mix_tgt(p2, scale, log_mix);
        *dry_cut_tgt = input_en ? t : 0.0f;
    }
}

/* What every reverb type does with its wet signal (mix already in): true 12 dB/oct Butterworth
 * Low / High Cuts, adding it to the dry signal (with slewed dry cut), and keeping track of whether
 * a tail still rings. */
__attribute__((section(".itcm"), noinline, optimize("Os")))
static void rev_finish(rev_inst_t *R, float l[DSP_BLOCK_SIZE], float r[DSP_BLOCK_SIZE], float wbl[DSP_BLOCK_SIZE], float wbr[DSP_BLOCK_SIZE],
                       float in_pk, int input_en, float dry_cut_tgt) {
    const eq_biquad_t rlo = g_rev_lo_bq;
    const eq_biquad_t rhi = g_rev_hi_bq;
    float wet_pk = 0.0f;
    float dc = R->dry_cut_slew;
    int ridx = (R == &g_rev[1]) ? 1 : 0;
    float wg0 = input_en ? 1.0f : g_spill_wg0;
    float wg1 = input_en ? 1.0f : g_spill_wg1;
    if ((g_evict_rev_mask >> ridx) & 1u) {
        wg0 *= g_evict_g0;
        wg1 *= g_evict_g1;
    }
    const float spill_dg = (wg1 - wg0) * (1.0f / (float)DSP_BLOCK_SIZE);
    float spill_g = wg0;
    for (int i = 0; i < DSP_BLOCK_SIZE; i++) {
        float wl = wbl[i], wr = wbr[i];
        if (rlo.active) {
            wl = wet_bq_step(&rlo, R->lo_z[0], wl);
            wr = wet_bq_step(&rlo, R->lo_z[1], wr);
        }
        if (rhi.active) {
            wl = wet_bq_step(&rhi, R->hi_z[0], wl);
            wr = wet_bq_step(&rhi, R->hi_z[1], wr);
        }
        float al = f_abs(wl), ar = f_abs(wr);
        if (al > wet_pk) wet_pk = al;
        if (ar > wet_pk) wet_pk = ar;
        /* Smooth 6 ms cubic S-curve dry cut: zero corner clicks on block toggle, exact 0/1 endpoints. */
        const float dc_step = 1.0f / (6.0f * 48.0f);
        if (dc < dry_cut_tgt) { dc += dc_step; if (dc > dry_cut_tgt) dc = dry_cut_tgt; }
        else if (dc > dry_cut_tgt) { dc -= dc_step; if (dc < dry_cut_tgt) dc = dry_cut_tgt; }
        if (dry_cut_tgt == 0.0f && dc < 1e-5f) dc = 0.0f;
        else if (dry_cut_tgt == 1.0f && dc > 1.0f - 1e-5f) dc = 1.0f;
        float dry_g = 1.0f - sw_fade_shape(dc);
        spill_g += spill_dg;
        l[i] = l[i] * dry_g + wl * spill_g;
        r[i] = r[i] * dry_g + wr * spill_g;
    }
    R->dry_cut_slew = dc;

    const float time_lvl = R->at_unity ? 1.0f : g_time_lvl;
    if (input_en) {
        R->trails_age = 0u;
        if (in_pk > 0.0003f * time_lvl || wet_pk > 0.0003f * time_lvl) R->drain_blocks = 180u * DSP_BLK_PER_MS;
        else if (R->drain_blocks > 0u)        R->drain_blocks--;
    } else {
        R->trails_age++;
        if (R->trails_age > 10000u * DSP_BLK_PER_MS)    R->drain_blocks = 0u;
        else if (wet_pk > 0.0003f * time_lvl) R->drain_blocks = 150u * DSP_BLK_PER_MS;
        else if (R->drain_blocks > 0u) R->drain_blocks--;
    }
}

/* Reverb models 5 Studio Plate, 6 Cloud and 7 Shimmer Plate: the figure-of-eight tank of
 * fx_plate.c in this reverb's memory. p0 Decay, p1 Damping, p2 Mix, p3 Width (Shimmer Plate:
 * Shimmer, the amount pitch-shifted, at full width; its interval is the preset's reverb extras).
 * Runs from ITCM via the cold blob. */
EXT_ITCM static void rev_plate_block(rev_inst_t *R, float l[DSP_BLOCK_SIZE], float r[DSP_BLOCK_SIZE], const fx_block_t *b,
                                     int input_en, int kind) {
    const int shimmer = (kind == PLATE_SHIMMER);
    float in[DSP_BLOCK_SIZE], wl[DSP_BLOCK_SIZE], wr[DSP_BLOCK_SIZE];
    float in_pk = 0.0f;
#ifdef FX_CLICKLESS_BLOCKS
    float ins = R->in_slew;
#endif
    for (int i = 0; i < DSP_BLOCK_SIZE; i++) {
#ifdef FX_CLICKLESS_BLOCKS
        ins = fx_onoff_step(ins, input_en ? 1.0f : 0.0f);
        float x = 0.25f * (l[i] + r[i]) * sw_fade_shape(ins);
#else
        float x = input_en ? (0.25f * (l[i] + r[i])) : 0.0f;
#endif
        in[i] = x;
        float ax = f_abs(x);
        if (ax > in_pk) in_pk = ax;
    }
#ifdef FX_CLICKLESS_BLOCKS
    R->in_slew = ins;
#endif
    plate_block(&R->pl, R->t->plate_fast, R->plate_mem, in, wl, wr,
                (float)b->p[0] * (1.0f / 127.0f), (float)b->p[1] * (1.0f / 127.0f),
                shimmer ? (float)b->p[3] * (1.0f / 127.0f) : 0.0f,
                R->rev_ext & REV_EXT_SHIM_MASK, R->mod_cc);

    float mix_tgt, dry_cut_tgt;
    rev_mix_params(b->p[2], input_en, R->log_mix, &mix_tgt, &dry_cut_tgt);
    const float width   = shimmer ? 1.0f : (0.5f + (float)b->p[3] * (0.5f / 127.0f));
    float mix = R->mix_slew;
    for (int i = 0; i < DSP_BLOCK_SIZE; i++) {
        mix += 0.008f * (mix_tgt - mix);
        const float w1 = mix * (0.5f * width + 0.5f), w2 = mix * (0.5f * (1.0f - width));
        const float yl = wl[i], yr = wr[i];
        wl[i] = yl * w1 + yr * w2;
        wr[i] = yr * w1 + yl * w2;
    }
    R->mix_slew = mix;
    rev_finish(R, l, r, wl, wr, in_pk, input_en, dry_cut_tgt);
}

static inline __attribute__((always_inline)) void rev_clear_dry_step(rev_inst_t *R,
                                                                       float l[DSP_BLOCK_SIZE],
                                                                       float r[DSP_BLOCK_SIZE],
                                                                       const fx_block_t *b,
                                                                       int input_en) {
    float mix_tgt, dry_cut_tgt;
    rev_mix_params(b->p[2], input_en, R->log_mix, &mix_tgt, &dry_cut_tgt);
    (void)mix_tgt;
    float dc = R->dry_cut_slew;
    const float dc_step = 1.0f / (6.0f * 48.0f);
    if (dc <= 0.0f && dry_cut_tgt <= 0.0f) return;
    for (int i = 0; i < DSP_BLOCK_SIZE; i++) {
        if (dc < dry_cut_tgt) { dc += dc_step; if (dc > dry_cut_tgt) dc = dry_cut_tgt; }
        else if (dc > dry_cut_tgt) { dc -= dc_step; if (dc < dry_cut_tgt) dc = dry_cut_tgt; }
        if (dry_cut_tgt == 0.0f && dc < 1e-5f) dc = 0.0f;
        else if (dry_cut_tgt == 1.0f && dc > 1.0f - 1e-5f) dc = 1.0f;
        float dry_g = 1.0f - sw_fade_shape(dc);
        l[i] *= dry_g;
        r[i] *= dry_g;
    }
    R->dry_cut_slew = dc;
}

__attribute__((section(".itcm"), optimize("Os")))
void fx_process_reverb_trails(int inst, float l[DSP_BLOCK_SIZE], float r[DSP_BLOCK_SIZE], const fx_block_t *b, int input_en) {
    rev_inst_t *R = &g_rev[inst & (FX_TIME_INSTANCES - 1)];
    if (input_en) {
        R->log_mix = (uint8_t)(g_fx_preset_flags & 0x01u);
        R->rev_ext = g_rev_ext;
    }
    if (R->clear_req) rev_begin_clear(R, (R->pl.mode != 0u) ? 1 : 0);
    if (rev_clear_step(R)) { rev_clear_dry_step(R, l, r, b, input_en); return; }
    rev_tank_t *T = R->t;
    if (!input_en && (R->drain_blocks == 0u || (g_spill_wg0 <= 0.0f && g_spill_wg1 <= 0.0f))) {
#ifdef FX_CLICKLESS_BLOCKS
        R->in_slew = 0.0f;
#endif
        if (R->dry_cut_slew <= 0.0f) return;
        float dc = R->dry_cut_slew;
        const float dc_step = 1.0f / (6.0f * 48.0f);
        for (int i = 0; i < DSP_BLOCK_SIZE; i++) {
            dc -= dc_step;
            if (dc < 1e-5f) dc = 0.0f;
            float dry_g = 1.0f - sw_fade_shape(dc);
            l[i] *= dry_g;
            r[i] *= dry_g;
        }
        R->dry_cut_slew = dc;
        return;
    }

    uint8_t mode = fx_sub_model(b->model);
    if (mode >= 5u) { /* 5 Studio Plate, 6 Cloud, 7 Shimmer Plate: the float tank */
        if (ext_itcm_ready() && R->plate_mem) {
            int kind = (int)mode - 5;
            if (R->pl.mode != (uint8_t)(kind + 1) || R->sp.active) {
                R->sp.active = 0u;
                if (R->tank_dirty || R->plate_dirty) {
                    rev_begin_clear(R, 1);
                    if (rev_clear_step(R)) { rev_clear_dry_step(R, l, r, b, input_en); return; }
                }
                plate_setup(&R->pl, kind);
            }
            R->tank_dirty = 1u;
            R->plate_dirty = 1u;
            rev_plate_block(R, l, r, b, input_en, kind);
            return;
        }
        /* without SDRAM / cold ITCM: the nearest classic type */
        mode = (mode == 5u) ? 1u : ((mode == 7u) ? 4u : 0u);
    }
    if (mode == 2u && ext_itcm_ready() && T) {
        /* v1.6 (#76): clean-room MIT Spring Reverb tank in T->plate_fast (zero DTCM bloat). */
        if (!R->sp.active || R->last_mode != 2u || R->pl.mode != 0u) {
            rev_begin_clear(R, 0);
            if (rev_clear_step(R)) { rev_clear_dry_step(R, l, r, b, input_en); return; }
            spring_reset(&R->sp, NULL);
            R->sp.active = 1u;
            R->last_mode = 2u;
        }
        R->tank_dirty = 1u;
        float in[DSP_BLOCK_SIZE], wl[DSP_BLOCK_SIZE], wr[DSP_BLOCK_SIZE];
        float in_pk = 0.0f;
#ifdef FX_CLICKLESS_BLOCKS
        float ins = R->in_slew;
#endif
        for (int i = 0; i < DSP_BLOCK_SIZE; i++) {
#ifdef FX_CLICKLESS_BLOCKS
            ins = fx_onoff_step(ins, input_en ? 1.0f : 0.0f);
            float x = 0.25f * (l[i] + r[i]) * sw_fade_shape(ins);
#else
            float x = input_en ? (0.25f * (l[i] + r[i])) : 0.0f;
#endif
            in[i] = x;
            float ax = f_abs(x);
            if (ax > in_pk) in_pk = ax;
        }
#ifdef FX_CLICKLESS_BLOCKS
        R->in_slew = ins;
#endif
        spring_block(&R->sp, T->plate_fast, in, wl, wr,
                     (float)b->p[0] * (1.0f / 127.0f),
                     (float)b->p[1] * (1.0f / 127.0f),
                     (float)b->p[3] * (1.0f / 127.0f),
                     R->mod_cc, R->drip_cc);
        float mix_tgt, dry_cut_tgt;
        rev_mix_params(b->p[2], input_en, R->log_mix, &mix_tgt, &dry_cut_tgt);
        const float width = 0.5f + (float)b->p[3] * (0.5f / 127.0f);
        float mix = R->mix_slew;
        for (int i = 0; i < DSP_BLOCK_SIZE; i++) {
            mix += 0.008f * (mix_tgt - mix);
            const float w1 = mix * (0.5f * width + 0.5f), w2 = mix * (0.5f * (1.0f - width));
            const float yl = wl[i], yr = wr[i];
            wl[i] = yl * w1 + yr * w2;
            wr[i] = yr * w1 + yl * w2;
        }
        R->mix_slew = mix;
        rev_finish(R, l, r, wl, wr, in_pk, input_en, dry_cut_tgt);
        return;
    }
    if (R->pl.mode || R->sp.active) {
        rev_begin_clear(R, 0);
        if (rev_clear_step(R)) { rev_clear_dry_step(R, l, r, b, input_en); return; }
    }
    /* shim_buf is shared between Shimmer's +1 oct ring (mode 4) and natural pre-delay (modes 0..3) */
    if (R->last_mode != mode && (R->last_mode == 4u || mode == 4u)) {
        memset(T->shim_buf, 0, sizeof(T->shim_buf));
        R->shim_wr = 0u;
    }
    R->last_mode = mode;
    R->tank_dirty = 1u;
    /* Effective comb lengths, diffusion & natural pre-delay per reverb architecture (v1.3.62) */
    uint16_t c0l = RC0_L, c1l = RC1_L, c2l = RC2_L, c3l = RC3_L;
    uint16_t c0r = RC0_R, c1r = RC1_R, c2r = RC2_R, c3r = RC3_R;
    uint32_t pre_smp = 864u; /* Hall: 18 ms pre-delay keeps dry pick attack crisp */
    float fb_min = 0.55f, fb_span = 0.39f;
    float ap_c   = 0.50f;
    float damp_off = 0.12f;

    if (mode == 1u) { /* Plate: dense bright metallic tail */
        c0l = 860u; c1l = 950u; c2l = 1040u; c3l = 1130u;
        c0r = 883u; c1r = 973u; c2r = 1063u; c3r = 1153u;
        pre_smp = 720u; /* 15 ms */
        ap_c = 0.62f; damp_off = 0.04f; fb_min = 0.60f; fb_span = 0.35f;
    } else if (mode == 2u) { /* Spring: bouncy short-tank surf drip */
        c0l = 420u; c1l = 510u; c2l = 640u; c3l = 790u;
        c0r = 439u; c1r = 529u; c2r = 659u; c3r = 809u;
        pre_smp = 384u; /* 8 ms */
        ap_c = 0.68f; fb_min = 0.50f; fb_span = 0.40f;
    } else if (mode == 3u) { /* Studio Room: intimate natural early ambience */
        c0l = 540u; c1l = 620u; c2l = 710u; c3l = 810u;
        c0r = 563u; c1r = 643u; c2r = 733u; c3r = 833u;
        pre_smp = 480u; /* 10 ms */
        fb_min = 0.48f; fb_span = 0.45f;
    } else if (mode == 4u) { /* Ambient Shimmer: lush long hall + unconditionally stable +1 Oct shimmer! */
        pre_smp = 0u; /* uses shim_buf for pitch ring; combs start at 25.3 ms */
        fb_min = 0.72f; fb_span = 0.26f; damp_off = 0.10f;
    }

    float fb      = fb_min + ((float)b->p[0] * (fb_span / 127.0f));
    float damp1   = damp_off + ((float)b->p[1] * (0.68f / 127.0f));
    if (damp1 > 0.88f) damp1 = 0.88f;
    float damp2   = 1.0f - damp1;
    float mix_tgt, dry_cut_tgt;
    rev_mix_params(b->p[2], input_en, R->log_mix, &mix_tgt, &dry_cut_tgt);
    float p3      = (float)b->p[3] * (1.0f / 127.0f);
    float width   = (mode == 4u) ? 0.90f : (0.5f + p3 * 0.5f);
    float shim_amt = (mode == 4u) ? (0.15f + p3 * 0.85f) : 0.0f;

    float mix = R->mix_slew;
    uint32_t swr = R->shim_wr;
    float slp = R->shim_lp, sdx = R->shim_dc_x, sdy = R->shim_dc_y;
    float in_pk = 0.0f;
    float wbl[DSP_BLOCK_SIZE], wbr[DSP_BLOCK_SIZE];
#ifdef FX_CLICKLESS_BLOCKS
    float ins = R->in_slew;
#endif

    for (int i = 0; i < DSP_BLOCK_SIZE; i++) {
        mix += 0.008f * (mix_tgt - mix);
        float wet1 = mix * (0.5f * width + 0.5f);
        float wet2 = mix * (0.5f * (1.0f - width));

#ifdef FX_CLICKLESS_BLOCKS
        ins = fx_onoff_step(ins, input_en ? 1.0f : 0.0f);
        float in = 0.18f * (l[i] + r[i]) * sw_fade_shape(ins);
#else
        float in = input_en ? (0.18f * (l[i] + r[i])) : 0.0f;
#endif
        if (input_en) {
            float ai = f_abs(in);
            if (ai > in_pk) in_pk = ai;
        }
        if (pre_smp > 0u) {
            /* Natural pre-delay via unused shim_buf so early reflections stay off the pick transient */
            T->shim_buf[swr & SHIM_BUF_MASK] = f_to_q15(in);
            in = q15_to_f(T->shim_buf[(swr - pre_smp) & SHIM_BUF_MASK]);
            swr++;
        }
        float oct_out = 0.0f;
        if (mode == 4u) {
            const float time_lvl     = R->at_unity ? 1.0f : g_time_lvl;
            const float time_lvl_inv = R->at_unity ? 1.0f : g_time_lvl_inv;
            /* Pitch-shift normalized reverb tail +1 Octave (SOLA phase-locked), DC-block + warm LPF */
            float raw_oct = pitch_voice_step(T->shim_buf, SHIM_BUF_MASK, swr, &R->shim_v, 1328.0f, 2.0f);
            float hp = 0.985f * (sdy + raw_oct - sdx);
            sdx = raw_oct; sdy = hp;
            slp += 0.36f * (hp - slp);
            oct_out = fast_tanh(slp * time_lvl_inv) * time_lvl;
            in += oct_out * shim_amt * 0.28f;
        }

        float out_l = 0.0f;
        out_l += rev_comb(T->rc_l0, c0l, &R->rc_i[0], &R->rc_f[0], in, fb, damp1, damp2);
        out_l += rev_comb(T->rc_l1, c1l, &R->rc_i[1], &R->rc_f[1], in, fb, damp1, damp2);
        out_l += rev_comb(T->rc_l2, c2l, &R->rc_i[2], &R->rc_f[2], in, fb, damp1, damp2);
        out_l += rev_comb(T->rc_l3, c3l, &R->rc_i[3], &R->rc_f[3], in, fb, damp1, damp2);
        out_l = rev_allpass(T->ra_l0, RA0_L, &R->ra_i[0], out_l, ap_c);
        out_l = rev_allpass(T->ra_l1, RA1_L, &R->ra_i[1], out_l, ap_c);

        float out_r = 0.0f;
        out_r += rev_comb(T->rc_r0, c0r, &R->rc_i[4], &R->rc_f[4], in, fb, damp1, damp2);
        out_r += rev_comb(T->rc_r1, c1r, &R->rc_i[5], &R->rc_f[5], in, fb, damp1, damp2);
        out_r += rev_comb(T->rc_r2, c2r, &R->rc_i[6], &R->rc_f[6], in, fb, damp1, damp2);
        out_r += rev_comb(T->rc_r3, c3r, &R->rc_i[7], &R->rc_f[7], in, fb, damp1, damp2);
        out_r = rev_allpass(T->ra_r0, RA0_R, &R->ra_i[2], out_r, ap_c);
        out_r = rev_allpass(T->ra_r1, RA1_R, &R->ra_i[3], out_r, ap_c);

        if (mode == 4u) {
            /* Soft-clip 4-comb sum before storing into shimmer pitch ring so int16_t never wraps. */
            T->shim_buf[swr & SHIM_BUF_MASK] = f_to_q15(fast_tanh(0.32f * (out_l + out_r)));
            swr++;
        }

        wbl[i] = out_l * wet1 + out_r * wet2 + oct_out * (mix * shim_amt * 0.85f);
        wbr[i] = out_r * wet1 + out_l * wet2 + oct_out * (mix * shim_amt * 0.85f);
    }
    R->mix_slew = mix;
#ifdef FX_CLICKLESS_BLOCKS
    R->in_slew = ins;
#endif
    R->shim_wr = swr;
    R->shim_lp = slp; R->shim_dc_x = sdx; R->shim_dc_y = sdy;
    rev_finish(R, l, r, wbl, wbr, in_pk, input_en, dry_cut_tgt);
}
