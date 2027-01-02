/* fx_v16.c - Milestone 3 Extended FX DSP Engines (v1.6.0 / FW v1.4.0)
 *
 * MIT License Attribution:
 * The Airwindows-inspired DSP topologies in this file (Tape saturation /
 * ToTape9-inspired head bump + slew limiting, Galactic-inspired 4x4
 * Householder modulated reverb, and kCyberCity / kRockstar-inspired 3x3 early
 * reflection + 6x6 feedback matrix reverb) are clean-room MIT-licensed
 * implementations inspired by Chris Johnson's MIT-licensed Airwindows DSP
 * concepts (https://github.com/airwindows/airwindows).
 *
 * Memory contract:
 *   - Every function is placed in .coldtext (SDRAM, L1 I-cacheable).
 *   - Every static const lookup table is placed in .coldrodata (SDRAM).
 *   - All mutable state and delay buffers are allocated from external SDRAM
 *     via sdram_alloc() inside fx_v16_init(). Only a single 4-byte pointer
 *     (g_v16) resides in DTCM .bss.
 *   - Total SDRAM budget: ~1.65 MB (strictly <= 2.2 MB).
 */

#include "fx_v16.h"
#include "dsp_math.h"
#if defined(__arm__)
static __attribute__((section(".coldtext"), noinline, optimize("Os"))) float v16_exp2(float p);
#define db_to_lin_approx(db) v16_exp2((db) * 0.1660964f)
#endif
#include "fx_curves.h"
#include "tempo.h"
#include "sdram.h"
#include <stddef.h>

extern void *memset(void *dst, int c, size_t n);

#if defined(__GNUC__) || defined(__clang__)
#define V16_INLINE static inline __attribute__((always_inline))
#else
#define V16_INLINE static inline
#endif

#if defined(__arm__)
#define V16_COLD_OS  COLD_TEXT __attribute__((optimize("Os")))
#define V16_LOCAL    static __attribute__((section(".coldtext"), noinline))
#define V16_LOCAL_OS static __attribute__((section(".coldtext"), optimize("Os")))
#define V16_HELPER   static __attribute__((section(".coldtext"), noinline, optimize("Os")))
#else
#define V16_COLD_OS  COLD_TEXT
#define V16_LOCAL    static __attribute__((noinline))
#define V16_LOCAL_OS static
#define V16_HELPER   static __attribute__((noinline))
#endif

#define V16_SR          48000.0f
#define V16_INV_SR      (1.0f / 48000.0f)
#define V16_TWO_PI      6.2831853f
#define V16_LOG_MIX_BIT 0x01u /* PRESET_V2_FLAG_LOG_MIX */

/* Buffer-backed pool IDs */
enum {
    V16_POOL_GRABBER   = 0,
    V16_POOL_GALACTIC  = 1,
    V16_POOL_CYBERCITY = 2,
    V16_POOL_LOFI_DLY  = 3,
    V16_POOL_LOFI_REV  = 4,
    V16_POOL_RESONATOR = 5,
    V16_POOL_FB_LOOPER = 6,
    V16_POOL_COUNT     = 7
};

/* Dirty-mask region IDs (bits 0..8: per-slot FX pools, bits 9..22: pooled instances) */
#define V16_REG_SLICER      0u
#define V16_REG_BITCRUSH    1u
#define V16_REG_TAPE        2u
#define V16_REG_SAG         3u
#define V16_REG_SWELL       4u
#define V16_REG_MOD_STEREO  5u
#define V16_REG_CLS_STEREO  6u
#define V16_REG_EXPANDER    7u
#define V16_REG_DOUBLER     8u
#define V16_REG_POOL_BASE   9u
#define V16_REG_COUNT       (V16_REG_POOL_BASE + V16_POOL_COUNT * FX_V16_INSTANCES)
#define V16_DIRTY_SLOT(r)   (1u << (r))
#define V16_DIRTY_INST(p,k) (1u << (V16_REG_POOL_BASE + (uint32_t)(p) * FX_V16_INSTANCES + (uint32_t)(k)))

#define V16_STEREO_LEN          1024u
#define V16_STEREO_MASK         (V16_STEREO_LEN - 1u)

#define V16_DBL_BLOCK           32
#define V16_DBL_RING_BLOCKS     100
#define V16_DBL_RING_SIZE       (V16_DBL_RING_BLOCKS * V16_DBL_BLOCK)
#define V16_DBL_XFADE_LEN       384
#define V16_DBL_INV_XFADE       (1.0f / 384.0f)
#define V16_DBL_PRE_ATTACK      96
#define V16_DBL_RISE_BLOCKS     2
#define V16_DBL_DECAY_BLOCKS    60
#define V16_DBL_HOLDOFF_BLOCKS  150
#define V16_DBL_NO_CROSS        (-10000)
#define V16_DBL_GAIN_SMOOTH     0.0014f
#define V16_DBL_POWER_FLOOR     3.162e-6f
#define V16_DBL_RISE_ALPHA      0.9794f
#define V16_DBL_FALL_ALPHA      0.9998f
#define V16_DBL_THRESHOLD       0.3f
#define V16_DBL_MIN_WIN_MS      2.5f
#define V16_DBL_BACK_MS         4.5f
#define V16_DBL_FWD_MS          4.5f
#define V16_DBL_ENV_DEPTH       0.5f
#define V16_DBL_MAX_DELAY_MS    64.0f

/* Buffer lengths (int16_t Q15 storage keeps SDRAM <= 2.2 MB) */
#define V16_TAPE_LEN     512u
#define V16_TAPE_MASK    (V16_TAPE_LEN - 1u)

#define V16_GRAB_LEN     48000u /* 1.0 s @ 48 kHz */

#define V16_GAL_AP0      223u
#define V16_GAL_AP1      347u
#define V16_GAL_AP2      491u
#define V16_GAL_AP3      619u
#define V16_GAL_D0       2393u
#define V16_GAL_D1       2909u
#define V16_GAL_D2       3671u
#define V16_GAL_D3       4447u
#define V16_GAL_R_OFF    31u
#define V16_GAL_VIB_LEN  256u
#define V16_GAL_VIB_MASK (V16_GAL_VIB_LEN - 1u)

#define V16_CYB_ER_LEN   1536u
#define V16_CYB_D0       1187u
#define V16_CYB_D1       1511u
#define V16_CYB_D2       1933u
#define V16_CYB_D3       2411u
#define V16_CYB_D4       3001u
#define V16_CYB_D5       3697u
#define V16_CYB_R_OFF    37u

#define V16_LFD_LEN      72000u /* 1.5 s @ 48 kHz */

#define V16_LFR_PD_LEN   5760u  /* 120 ms pre-delay */
#define V16_LFR_AP0      251u
#define V16_LFR_AP1      389u
#define V16_LFR_D0       1877u
#define V16_LFR_D1       2383u
#define V16_LFR_D2       2969u
#define V16_LFR_D3       3557u
#define V16_LFR_R_OFF    31u

#define V16_RES_STRINGS  6
#define V16_RES_MAX_LEN  1024u  /* C2 (~65.4 Hz) = ~734 samples */
#define V16_RES_MASK     (V16_RES_MAX_LEN - 1u)

#define V16_FBL_LEN      24000u /* 500 ms @ 48 kHz */

/* -------------------------------------------------------------------------
 * Lookup tables (.coldrodata)
 * ------------------------------------------------------------------------- */

COLD_RODATA static const uint8_t k_slicer_pat_l[16][16] = {
    { 100,0,100,0, 100,0,100,0, 100,0,100,0, 100,0,100,0 }, /* 0: 8th chop */
    { 100,0,0,0,   100,0,0,0,   100,0,0,0,   100,0,0,0   }, /* 1: Quarter gate */
    { 100,100,0,0, 100,100,0,0, 100,100,0,0, 100,100,0,0 }, /* 2: 8th square */
    { 100,0,100,0, 0,0,100,0,   100,0,100,0, 0,0,100,100 }, /* 3: Syncopated */
    { 100,0,0,100, 0,0,100,0,   100,0,0,100, 0,0,100,0   }, /* 4: Tresillo 3-3-2 */
    { 100,60,30,0, 100,60,30,0, 100,60,30,0, 100,60,30,0 }, /* 5: Saw down */
    { 0,30,60,100, 0,30,60,100, 0,30,60,100, 0,30,60,100 }, /* 6: Saw up */
    { 100,0,60,0,  100,0,100,0, 40,0,100,0,  60,0,100,0  }, /* 7: Accented 16ths */
    { 100,0,100,0, 0,100,0,100, 100,0,100,0, 0,100,0,100 }, /* 8: Ping-pong Alt */
    { 100,100,100,0, 0,0,0,0,   100,100,100,0, 0,0,0,0   }, /* 9: Burst */
    { 100,0,0,100, 0,100,100,0, 100,0,0,100, 0,100,100,0 }, /* 10: Breakbeat */
    { 100,50,100,50, 100,50,100,50, 50,100,50,100, 50,100,50,100 }, /* 11: Pulse */
    { 100,0,0,0,   0,100,0,0,   0,0,100,0,   0,0,0,100   }, /* 12: Sparse walk */
    { 100,80,60,40, 20,0,20,40, 60,80,100,80, 60,40,20,0 }, /* 13: Triangle */
    { 100,0,100,100, 0,100,0,0, 100,0,100,100, 0,100,0,100 }, /* 14: Funk */
    { 100,0,100,0, 100,0,0,100, 0,100,0,100, 0,0,100,0   }, /* 15: Trance gate */
};

COLD_RODATA static const uint8_t k_slicer_pat_r[16][16] = {
    { 0,100,0,100, 0,100,0,100, 0,100,0,100, 0,100,0,100 },
    { 0,0,100,0,   0,0,100,0,   0,0,100,0,   0,0,100,0   },
    { 0,0,100,100, 0,0,100,100, 0,0,100,100, 0,0,100,100 },
    { 0,100,0,100, 100,0,0,100, 0,100,0,100, 100,0,0,0   },
    { 0,100,0,0,   100,0,0,100, 0,100,0,0,   100,0,0,100 },
    { 0,30,60,100, 0,30,60,100, 0,30,60,100, 0,30,60,100 },
    { 100,60,30,0, 100,60,30,0, 100,60,30,0, 100,60,30,0 },
    { 0,100,0,60,  0,100,0,100, 0,40,0,100,  0,60,0,100  },
    { 0,100,0,100, 100,0,100,0, 0,100,0,100, 100,0,100,0 },
    { 0,0,0,0,     100,100,100,0, 0,0,0,0,   100,100,100,0 },
    { 0,100,100,0, 100,0,0,100, 0,100,100,0, 100,0,0,100 },
    { 50,100,50,100, 50,100,50,100, 100,50,100,50, 100,50,100,50 },
    { 0,0,0,100,   0,0,100,0,   0,100,0,0,   100,0,0,0   },
    { 0,20,40,60,  80,100,80,60, 40,20,0,20, 40,60,80,100 },
    { 0,100,0,0,   100,0,100,100, 0,100,0,0, 100,0,100,0 },
    { 0,100,0,100, 0,0,100,0,   100,0,100,0, 100,100,0,100 },
};

COLD_RODATA static const int8_t k_res_chords[6][V16_RES_STRINGS] = {
    { 0, 7, 12, 19, 24, 31 }, /* 0: 5ths */
    { 0, 4,  7, 12, 16, 19 }, /* 1: Major */
    { 0, 3,  7, 12, 15, 19 }, /* 2: Minor */
    { 0, 5,  7, 12, 17, 19 }, /* 3: Sus4 */
    { 0, 12, 24, 0, 12, 24 }, /* 4: Octaves */
    { 0, 2,  4,  6,  8, 10 }, /* 5: Whole-Tone */
};

COLD_RODATA static const float k_res_root_hz[24] = {
    65.406f, 69.296f, 73.416f, 77.782f, 82.407f, 87.307f,
    92.499f, 97.999f, 103.826f, 110.000f, 116.541f, 123.471f,
    130.813f, 138.591f, 146.832f, 155.563f, 164.814f, 174.614f,
    184.997f, 195.998f, 207.652f, 220.000f, 233.082f, 246.942f
};

COLD_RODATA static const uint32_t k_gal_dlen_l[4] = {
    V16_GAL_D0, V16_GAL_D1, V16_GAL_D2, V16_GAL_D3
};

COLD_RODATA static const uint32_t k_cyb_dlen_l[6] = {
    V16_CYB_D0, V16_CYB_D1, V16_CYB_D2, V16_CYB_D3, V16_CYB_D4, V16_CYB_D5
};

COLD_RODATA static const uint32_t k_cyb_er_taps[3] = { 311u, 743u, 1193u };

COLD_RODATA static const uint32_t k_lfr_dlen_l[4] = {
    V16_LFR_D0, V16_LFR_D1, V16_LFR_D2, V16_LFR_D3
};

/* -------------------------------------------------------------------------
 * State structs (allocated in SDRAM)
 * ------------------------------------------------------------------------- */

/* A setting that can't slide to its next value (another mode, another place to read a delay line) goes over in
 * V16_OVER samples: `at` plays and `to` takes its place. A value that comes meanwhile waits its turn. */
typedef struct {
    uint8_t  at, to;
    uint8_t  on;   /* it has played: the first value is just there */
    uint16_t left; /* samples to go */
} v16_over_t;

typedef struct {
    float    phase;
    uint32_t phase_u32;
    float    env_l;
    float    env_r;
} v16_slicer_st_t;

typedef struct {
    float    hold_l;
    float    hold_r;
    float    phase;
    float    lp1_l, lp2_l;
    float    lp1_r, lp2_r;
    uint32_t rng;
} v16_bitcrush_st_t;

typedef struct {
    float    hb_z1_l, hb_z2_l;
    float    hb_z1_r, hb_z2_r;
    float    slew_l, slew_r;
    float    hf_l, hf_r;
    float    wow_ph, flt_ph;
    float    wow_d_sm, flt_d_sm, az_sm;
    float    gate_env;
    v16_over_t voice;
    uint32_t wr;
    uint32_t rng;
    float    buf_l[V16_TAPE_LEN];
    float    buf_r[V16_TAPE_LEN];
} v16_tape_st_t;

typedef struct {
    float    env;
    float    v_rail;
    float    hit_scale;
    float    sputter_tgt;
    float    sputter_env;
    float    svf_lp_l, svf_bp_l;
    float    svf_lp_r, svf_bp_r;
    float    dc_x_l, dc_y_l;
    float    dc_x_r, dc_y_r;
    uint32_t rng;
    uint16_t sputter_cnt;
    uint8_t  above_trig;
    v16_over_t mode;
} v16_sag_st_t;

typedef struct {
    float    fast_env;
    float    swell_env;
    float    prev_env;
    float    lp_l, lp_r;
    uint8_t  triggered;
} v16_swell_st_t;

typedef struct {
    uint32_t wr;
    uint32_t valid;
    float    d1;       /* explicit delay behind wr in [0, loop_len) */
    float    env;
    float    prev_env;
    uint32_t hold_cnt;
    uint32_t loop_len;
    float    dir;
    uint8_t  latched;
    uint8_t  prev_trig;
    uint8_t  frozen;
    uint16_t seam;     /* samples recorded since it last stood still, up to V16_GRAB_SEAM */
    uint16_t hop;      /* Scrub jumped or turned round: samples until only the new way sounds */
    float    from, from_dir; /* where it was, going on as before */
    uint32_t rng;
    int16_t  buf_l[V16_GRAB_LEN];
    int16_t  buf_r[V16_GRAB_LEN];
} v16_grab_st_t;

typedef struct {
    uint32_t ap_pl[4], ap_pr[4];
    uint32_t d_pl[4], d_pr[4];
    uint32_t vib_p;
    float    damp_l[4], damp_r[4];
    float    dc_xl, dc_yl, dc_xr, dc_yr;
    float    lfo_ph;
    float    mix_slew;
    uint8_t  mix_primed;
    v16_over_t big;
    int16_t  ap0_l[V16_GAL_AP0], ap0_r[V16_GAL_AP0];
    int16_t  ap1_l[V16_GAL_AP1], ap1_r[V16_GAL_AP1];
    int16_t  ap2_l[V16_GAL_AP2], ap2_r[V16_GAL_AP2];
    int16_t  ap3_l[V16_GAL_AP3], ap3_r[V16_GAL_AP3];
    int16_t  d0_l[V16_GAL_D0],   d0_r[V16_GAL_D0 + V16_GAL_R_OFF];
    int16_t  d1_l[V16_GAL_D1],   d1_r[V16_GAL_D1 + V16_GAL_R_OFF];
    int16_t  d2_l[V16_GAL_D2],   d2_r[V16_GAL_D2 + V16_GAL_R_OFF];
    int16_t  d3_l[V16_GAL_D3],   d3_r[V16_GAL_D3 + V16_GAL_R_OFF];
    int16_t  vib_l[V16_GAL_VIB_LEN], vib_r[V16_GAL_VIB_LEN];
} v16_gal_st_t;

typedef struct {
    uint32_t er_p;
    uint32_t d_pl[6], d_pr[6];
    float    lp_l[6], lp_r[6];
    float    dc_xl, dc_yl, dc_xr, dc_yr;
    float    lfo_ph;
    float    gate_env;
    float    mix_slew;
    uint8_t  mix_primed;
    uint32_t rng;
    int16_t  er_l[V16_CYB_ER_LEN], er_r[V16_CYB_ER_LEN];
    int16_t  d0_l[V16_CYB_D0], d0_r[V16_CYB_D0 + V16_CYB_R_OFF];
    int16_t  d1_l[V16_CYB_D1], d1_r[V16_CYB_D1 + V16_CYB_R_OFF];
    int16_t  d2_l[V16_CYB_D2], d2_r[V16_CYB_D2 + V16_CYB_R_OFF];
    int16_t  d3_l[V16_CYB_D3], d3_r[V16_CYB_D3 + V16_CYB_R_OFF];
    int16_t  d4_l[V16_CYB_D4], d4_r[V16_CYB_D4 + V16_CYB_R_OFF];
    int16_t  d5_l[V16_CYB_D5], d5_r[V16_CYB_D5 + V16_CYB_R_OFF];
} v16_cyb_st_t;

typedef struct {
    uint32_t wr;
    uint32_t valid;
    float    smooth_dly;
    float    fb_lp_l, fb_lp_r;
    float    dc_xl, dc_yl, dc_xr, dc_yr;
    float    hold_l, hold_r;
    float    sr_ph;
    float    lfo_ph;
    float    p_ph;
    float    mix_slew;
    uint8_t  mix_primed;
    uint32_t glitch_cnt;
    uint32_t glitch_half;
    uint32_t glitch_pos;
    uint32_t glitch_base;
    uint32_t rng;
    int16_t  buf_l[V16_LFD_LEN];
    int16_t  buf_r[V16_LFD_LEN];
} v16_lfd_st_t;

typedef struct {
    uint32_t pd_p;
    uint32_t ap_pl[2], ap_pr[2];
    uint32_t d_pl[4], d_pr[4];
    float    damp_l[4], damp_r[4];
    float    dc_xl, dc_yl, dc_xr, dc_yr;
    float    lfo_ph;
    float    sr_ph;
    float    hold_l, hold_r;
    float    mix_slew;
    uint8_t  mix_primed;
    v16_over_t pre;
    int16_t  pd_l[V16_LFR_PD_LEN], pd_r[V16_LFR_PD_LEN];
    int16_t  ap0_l[V16_LFR_AP0],   ap0_r[V16_LFR_AP0];
    int16_t  ap1_l[V16_LFR_AP1],   ap1_r[V16_LFR_AP1];
    int16_t  d0_l[V16_LFR_D0],     d0_r[V16_LFR_D0 + V16_LFR_R_OFF];
    int16_t  d1_l[V16_LFR_D1],     d1_r[V16_LFR_D1 + V16_LFR_R_OFF];
    int16_t  d2_l[V16_LFR_D2],     d2_r[V16_LFR_D2 + V16_LFR_R_OFF];
    int16_t  d3_l[V16_LFR_D3],     d3_r[V16_LFR_D3 + V16_LFR_R_OFF];
} v16_lfr_st_t;

typedef struct {
    uint32_t wr[V16_RES_STRINGS];
    float    lp_l[V16_RES_STRINGS];
    float    lp_r[V16_RES_STRINGS];
    float    dc_xl, dc_yl, dc_xr, dc_yr;
    float    ring;        /* 1: the strings ring freely, 0: muted, the moment they get another tuning */
    uint8_t  note, chord; /* what they are tuned to */
    int16_t  buf_l[V16_RES_STRINGS][V16_RES_MAX_LEN];
    int16_t  buf_r[V16_RES_STRINGS][V16_RES_MAX_LEN];
} v16_res_st_t;

typedef struct {
    uint32_t wr;
    uint32_t valid;
    float    smooth_len;
    float    svf_lp_l, svf_bp_l;
    float    svf_lp_r, svf_bp_r;
    float    dc_in_xl, dc_in_yl, dc_in_xr, dc_in_yr;
    float    dc_out_xl, dc_out_yl, dc_out_xr, dc_out_yr;
    v16_over_t mode;
    int16_t  buf_l[V16_FBL_LEN];
    int16_t  buf_r[V16_FBL_LEN];
} v16_fbl_st_t;

typedef struct {
    float b0, b1, b2, a1, a2;
} v16_biquad_c_t;

typedef struct {
    float x1, x2, y1, y2;
} v16_biquad_st_t;

typedef struct {
    uint32_t        wr;
    uint8_t         inited;
    float           tap;
    float           depth;
    float           low;
    float           high;
    v16_biquad_c_t  hp_c;
    v16_biquad_c_t  lp_c;
    v16_biquad_st_t lp_l, hp_l;
    v16_biquad_st_t lp_r, hp_r;
    float           buf_l[V16_STEREO_LEN];
    float           buf_r[V16_STEREO_LEN];
} v16_mod_stereo_st_t;

typedef struct {
    uint32_t wr;
    uint8_t  inited;
    float    tap;
    float    delayed_gain;
    float    direct_gain;
    float    a_sign;
    float    b_sign;
    float    buf_l[V16_STEREO_LEN];
} v16_cls_stereo_st_t;

typedef struct {
    uint8_t inited;
    float   width;
    float   wa;
    float   wb;
} v16_expander_st_t;

typedef struct {
    uint8_t  inited;
    int      holdoff;
    float    power_env;
    float    hb_s1[6];
    float    hb_s2[6];
    float    hb_s3[6];
    float    sm_zf[7];
    float    sm_zs[7];
    uint32_t delay_rng;
    uint32_t gain_rng;
    float    fx_gain_cur;
    int16_t  last_cross_neg;
    float    prev_sample;
    int32_t  write_pos;
    int32_t  write_blk;
    int32_t  pos_dist;
    int32_t  cur_delay_samples;
    int32_t  old_delay_samples;
    uint8_t  crossfading;
    int32_t  xfade_pos;
    int32_t  target_off_samp;
    int32_t  last_sel_blk;
    int32_t  prev_tap_pos;
    int32_t  gain_countdown;
    int32_t  env_blocks_left;
    float    env_cur;
    float    rise_step;
    float    decay_step;
    float    env_sample;
    float    env_sample_step;
    int32_t  env_samples_left;
    int32_t  stage_pos;
    float    stage_clean[V16_DBL_BLOCK];
    float    stage_audio[V16_DBL_BLOCK];
    int16_t  cross_off[V16_DBL_RING_BLOCKS];
    int32_t  cross_dist[V16_DBL_RING_BLOCKS];
    float    ring[V16_DBL_RING_SIZE];
} v16_doubler_st_t;

typedef struct {
    /* Config & bookkeeping at TOP: NEVER wiped by fx_v16_reset_all() or stepped clear */
    uint16_t            preset_flags;
    uint8_t             ext_p[FX_ASSIGNABLE_SLOTS][4];
    int8_t              slot_inst[V16_POOL_COUNT][FX_ASSIGNABLE_SLOTS];
    uint32_t            used_this_block[V16_POOL_COUNT];
    uint32_t            used_last_block[V16_POOL_COUNT];
    uint32_t            dirty_mask;
    uint32_t            pending_clear_mask;
    uint32_t            bg_reg;
    uint32_t            bg_off;

    /* Mutable DSP state & delay buffers (cleared per-region when dirty) */
    v16_slicer_st_t     slicer[FX_ASSIGNABLE_SLOTS];
    v16_bitcrush_st_t   bitcrush[FX_ASSIGNABLE_SLOTS];
    v16_tape_st_t       tape[FX_ASSIGNABLE_SLOTS];
    v16_sag_st_t        sag[FX_ASSIGNABLE_SLOTS];
    v16_swell_st_t      swell[FX_ASSIGNABLE_SLOTS];
    v16_mod_stereo_st_t mod_stereo[FX_ASSIGNABLE_SLOTS];
    v16_cls_stereo_st_t cls_stereo[FX_ASSIGNABLE_SLOTS];
    v16_expander_st_t   expander[FX_ASSIGNABLE_SLOTS];
    v16_doubler_st_t    dbl[FX_ASSIGNABLE_SLOTS];
    v16_grab_st_t       grab[FX_V16_INSTANCES];
    v16_gal_st_t        gal[FX_V16_INSTANCES];
    v16_cyb_st_t        cyb[FX_V16_INSTANCES];
    v16_lfd_st_t        lfd[FX_V16_INSTANCES];
    v16_lfr_st_t        lfr[FX_V16_INSTANCES];
    v16_res_st_t        res[FX_V16_INSTANCES];
    v16_fbl_st_t        fbl[FX_V16_INSTANCES];
} v16_mem_t;

/* Single 4-byte DTCM pointer to all SDRAM state & buffers */
static v16_mem_t *g_v16;
uint8_t g_fx_v16_needs_tick;

/* -------------------------------------------------------------------------
 * Forced-inline helpers (zero OCRAM leak)
 * ------------------------------------------------------------------------- */

V16_INLINE float v16_abs(float x) {
    return (x < 0.0f) ? -x : x;
}

V16_INLINE float v16_clamp(float x, float lo, float hi) {
    if (x < lo) return lo;
    if (x > hi) return hi;
    return x;
}

V16_INLINE float v16_san(float x) {
    union { float f; uint32_t u; } v = { x };
    uint32_t exp = v.u & 0x7F800000u;
    if (exp == 0x7F800000u || exp == 0u) return 0.0f;
    if (x > 32.0f) return 32.0f;
    if (x < -32.0f) return -32.0f;
    return x;
}

V16_HELPER float v16_tanh(float x) {
    if (x > 2.98f) return 1.0f;
    if (x < -2.98f) return -1.0f;
    float x2 = x * x;
    return x * (27.0f + x2) / (27.0f + 9.0f * x2);
}

V16_HELPER float v16_exp2(float p) {
    int ip = (int)p;
    if (p < (float)ip) ip--;
    float fp = p - (float)ip;
    float m = 1.0f + fp * (0.69314718f + fp * (0.24022651f + fp * (0.05550411f + fp * 0.00961813f)));
    int exp = ip + 127;
    if (exp < 1) return 0.0f;
    if (exp > 250) exp = 250;
    union { uint32_t u; float f; } scale = { (uint32_t)exp << 23 };
    return m * scale.f;
}

V16_INLINE float v16_coef_ms(float ms) {
    return 1.0f / (1.0f + ms * 48.0f);
}

V16_INLINE int16_t v16_f2q15(float x) {
    x = v16_san(x);
    if (x > 0.999f) x = 0.999f;
    if (x < -0.999f) x = -0.999f;
    return (int16_t)(x * 32760.0f);
}

V16_INLINE float v16_q152f(int16_t s) {
    return (float)s * (1.0f / 32760.0f);
}

/* Smooth sine approximation on phase in [0, 1): sin(0)=0, sin(0.25)=+1, sin(0.5)=0, sin(0.75)=-1 */
V16_INLINE float v16_sin01(float ph) {
    ph -= (float)(int)ph;
    if (ph < 0.0f) ph += 1.0f;
    float x = ph * 2.0f - 1.0f;
    float y = -4.0f * x * (1.0f - v16_abs(x));
    return 0.225f * (y * v16_abs(y) - y) + y;
}

V16_INLINE float v16_noise(uint32_t *rng) {
    uint32_t s = *rng;
    if (s == 0u) s = 0x12345678u;
    s ^= s << 13;
    s ^= s >> 17;
    s ^= s << 5;
    *rng = s;
    return ((float)(int32_t)s) * (1.0f / 2147483648.0f);
}

V16_INLINE float v16_dc(float x, float *zx, float *zy) {
    float y = x - *zx + 0.995f * (*zy);
    y = v16_san(y);
    *zx = v16_san(x);
    *zy = y;
    return y;
}

V16_LOCAL float v16_mix_gain(float k, uint16_t flags) {
    if (flags & V16_LOG_MIX_BIT) return fx_curve_time_mix_log(k);
    return k * (1.0f / 127.0f);
}

V16_LOCAL float v16_lofi_delay_ms(float k) {
    return fx_curve_lofi_delay_ms(k);
}

/* Conditional-wrap linear ring read with logical valid-sample watermark so large delay/looper
 * rings reset in O(1) by zeroing their scalar header (valid = 0) instead of a 288 KB memset. */
V16_LOCAL float v16_read_ring_lin_valid(const int16_t *buf, uint32_t len, uint32_t wr, uint32_t valid, float delay) {
    if (delay < 0.0f) delay = 0.0f;
    float max_d = (float)(len - 2u);
    if (delay > max_d) delay = max_d;
    uint32_t id = (uint32_t)delay;
    if (id >= valid) return 0.0f;
    float frac = delay - (float)id;
    int32_t i0 = (int32_t)wr - 1 - (int32_t)id;
    if (i0 < 0) i0 += (int32_t)len;
    float s0 = v16_q152f(buf[i0]);
    if (id + 1u >= valid) return s0 * (1.0f - frac);
    int32_t i1 = i0 - 1;
    if (i1 < 0) i1 += (int32_t)len;
    float s1 = v16_q152f(buf[i1]);
    return s0 + (s1 - s0) * frac;
}

/* Conditional-wrap linear ring read (no integer division / modulo). */
V16_INLINE float v16_read_ring_lin(const int16_t *buf, uint32_t len, uint32_t wr, float delay) {
    return v16_read_ring_lin_valid(buf, len, wr, len, delay);
}

/* Power-of-2 bitmask linear ring read. */
V16_INLINE float v16_read_ring_pow2_lin(const int16_t *buf, uint32_t mask, uint32_t wr, float delay) {
    if (delay < 0.0f) delay = 0.0f;
    float max_d = (float)(mask - 1u);
    if (delay > max_d) delay = max_d;
    uint32_t id = (uint32_t)delay;
    float frac = delay - (float)id;
    uint32_t i0 = (wr - 1u - id) & mask;
    uint32_t i1 = (i0 - 1u) & mask;
    float s0 = v16_q152f(buf[i0]);
    float s1 = v16_q152f(buf[i1]);
    return s0 + (s1 - s0) * frac;
}

/* Power-of-2 bitmask linear ring read for float32 delay lines (zero Q15 clipping/quantization). */
V16_INLINE float v16_read_ring_pow2_f32(const float *buf, uint32_t mask, uint32_t wr, float delay) {
    if (delay < 0.0f) delay = 0.0f;
    float max_d = (float)(mask - 1u);
    if (delay > max_d) delay = max_d;
    uint32_t id = (uint32_t)delay;
    float frac = delay - (float)id;
    uint32_t i0 = (wr - 1u - id) & mask;
    uint32_t i1 = (i0 - 1u) & mask;
    float s0 = buf[i0];
    float s1 = buf[i1];
    return s0 + (s1 - s0) * frac;
}

V16_LOCAL float v16_allpass_step(int16_t *buf, uint32_t len, uint32_t *pos, float x, float g) {
    uint32_t p = *pos;
    float d = v16_q152f(buf[p]);
    float y = -x * g + d;
    float w = v16_san(x + d * g);
    buf[p] = v16_f2q15(v16_tanh(w));
    p++;
    if (p >= len) p = 0u;
    *pos = p;
    return v16_san(y);
}

#define V16_OVER 480u /* 10 ms, a whole number of audio blocks */

/* One audio block of `s` on its way to `want`. While it goes over (returns 1), w is the share of s->to. */
V16_HELPER int v16_go_over(v16_over_t *s, uint8_t want, float w[DSP_MAX_BLOCK_SIZE]) {
    if (!s->on) {
        s->on = 1u;
        s->to = want;
        s->left = 0u;
    }
    if (s->left == 0u) {
        s->at = s->to;
        if (s->at == want) return 0;
        s->to = want;
        s->left = V16_OVER;
    }
    for (int i = 0; i < DSP_BLOCK_SIZE; i++) {
        float t = (float)(V16_OVER - s->left + (uint32_t)i + 1u) * (1.0f / (float)V16_OVER);
        if (t > 1.0f) t = 1.0f;
        w[i] = t * t * (3.0f - 2.0f * t);
    }
    s->left = (s->left > (uint16_t)DSP_BLOCK_SIZE) ? (uint16_t)(s->left - (uint16_t)DSP_BLOCK_SIZE) : 0u;
    return 1;
}
#ifdef DSP_RUNTIME_AUDIO_MODE
_Static_assert((V16_OVER % 12u == 0u) && (V16_OVER % 48u == 0u), "v16_go_over ends with an audio block");
#else
_Static_assert(V16_OVER % DSP_BLOCK_SIZE == 0u, "v16_go_over ends with an audio block");
#endif

V16_INLINE float v16_between(float a, float b, float w) {
    return a + (b - a) * w;
}

V16_INLINE int v16_slot_ok(int sidx) {
    return (sidx >= 0 && sidx < FX_ASSIGNABLE_SLOTS);
}

static int v16_region_info(uint32_t r, uint8_t **ptr, uint32_t *size);
static void v16_restore_region_defaults(uint32_t r);
static inline uint32_t v16_irq_save(void);
static inline void v16_irq_restore(uint32_t pm);

COLD_TEXT __attribute__((optimize("Os"))) static void v16_finish_pending_region(uint32_t r) {
    uint8_t *p = NULL;
    uint32_t n = 0u;
    if (v16_region_info(r, &p, &n) && p && n > 0u) {
        uint32_t start = (g_v16->bg_reg == r && g_v16->bg_off < n) ? g_v16->bg_off : 0u;
        if (start < n) memset(p + start, 0, n - start);
        v16_restore_region_defaults(r);
    }
    uint32_t pm = v16_irq_save();
    g_v16->pending_clear_mask &= ~(1u << r);
    g_v16->dirty_mask &= ~(1u << r);
    if (g_v16->bg_reg == r) {
        g_v16->bg_reg = (r + 1u < V16_REG_COUNT) ? (r + 1u) : 0u;
        g_v16->bg_off = 0u;
    }
    v16_irq_restore(pm);
}

/* Sticky instance allocation: keeps a slot's owned instance across blocks;
 * a new slot only claims an unowned instance or one not used on the prior block
 * and not currently being cleared incrementally in SDRAM. */
COLD_TEXT __attribute__((optimize("Os"))) static int v16_pick_inst(int pool, int sidx) {
    if (!g_v16 || !v16_slot_ok(sidx)) return -1;
    uint32_t pend = (g_v16->pending_clear_mask >> (V16_REG_POOL_BASE + (uint32_t)pool * FX_V16_INSTANCES))
                  & ((1u << FX_V16_INSTANCES) - 1u);
    int8_t inst = g_v16->slot_inst[pool][sidx];
    if (inst >= 0 && inst < FX_V16_INSTANCES && ((pend >> (uint32_t)inst) & 1u) == 0u) {
        g_v16->used_this_block[pool] |= (1u << (uint32_t)inst);
        g_v16->dirty_mask |= V16_DIRTY_INST(pool, inst);
        g_fx_v16_needs_tick = 1u;
        return (int)inst;
    }
    /* Pass 1: find an unowned, non-clearing instance */
    uint32_t owned = 0u;
    for (int s = 0; s < FX_ASSIGNABLE_SLOTS; s++) {
        int8_t o = g_v16->slot_inst[pool][s];
        if (o >= 0 && o < FX_V16_INSTANCES) owned |= (1u << (uint32_t)o);
    }
    for (int k = 0; k < FX_V16_INSTANCES; k++) {
        uint32_t bit = 1u << (uint32_t)k;
        if (((owned | pend) & bit) == 0u && (g_v16->used_this_block[pool] & bit) == 0u) {
            g_v16->slot_inst[pool][sidx] = (int8_t)k;
            g_v16->used_this_block[pool] |= bit;
            g_v16->dirty_mask |= V16_DIRTY_INST(pool, k);
            g_fx_v16_needs_tick = 1u;
            return k;
        }
    }
    /* Pass 2: if an idle instance is pending background clear, finish clearing it before stealing
     * another slot's idle, non-cleared instance so reset slots never inherit stale audio history. */
    uint32_t active = g_v16->used_this_block[pool] | g_v16->used_last_block[pool];
    for (int k = 0; k < FX_V16_INSTANCES; k++) {
        uint32_t bit = 1u << (uint32_t)k;
        if ((pend & bit) != 0u && (active & bit) == 0u) {
            uint32_t r = V16_REG_POOL_BASE + (uint32_t)pool * FX_V16_INSTANCES + (uint32_t)k;
            v16_finish_pending_region(r);
            for (int s = 0; s < FX_ASSIGNABLE_SLOTS; s++) {
                if (g_v16->slot_inst[pool][s] == (int8_t)k) {
                    g_v16->slot_inst[pool][s] = -1;
                }
            }
            g_v16->slot_inst[pool][sidx] = (int8_t)k;
            g_v16->used_this_block[pool] |= bit;
            g_v16->dirty_mask |= V16_DIRTY_INST(pool, k);
            g_fx_v16_needs_tick = 1u;
            return k;
        }
    }
    /* Pass 3: steal an instance not used on the previous or current block and not clearing */
    uint32_t busy = active | pend;
    for (int k = 0; k < FX_V16_INSTANCES; k++) {
        uint32_t bit = 1u << (uint32_t)k;
        if ((busy & bit) == 0u) {
            for (int s = 0; s < FX_ASSIGNABLE_SLOTS; s++) {
                if (g_v16->slot_inst[pool][s] == (int8_t)k) {
                    g_v16->slot_inst[pool][s] = -1;
                }
            }
            g_v16->slot_inst[pool][sidx] = (int8_t)k;
            g_v16->used_this_block[pool] |= bit;
            g_v16->dirty_mask |= V16_DIRTY_INST(pool, k);
            g_fx_v16_needs_tick = 1u;
            return k;
        }
    }
    return -1;
}

/* -------------------------------------------------------------------------
 * Region table & default restoration (for stepped dirty clear)
 * ------------------------------------------------------------------------- */

COLD_TEXT __attribute__((optimize("Os"))) static int v16_region_info(uint32_t r, uint8_t **ptr, uint32_t *size) {
    if (!g_v16 || r >= V16_REG_COUNT) return 0;
    if (r < V16_REG_POOL_BASE) {
        switch (r) {
        case V16_REG_SLICER:   *ptr = (uint8_t *)g_v16->slicer;   *size = sizeof(g_v16->slicer);   return 1;
        case V16_REG_BITCRUSH: *ptr = (uint8_t *)g_v16->bitcrush; *size = sizeof(g_v16->bitcrush); return 1;
        case V16_REG_TAPE:     *ptr = (uint8_t *)g_v16->tape;     *size = sizeof(g_v16->tape);     return 1;
        case V16_REG_SAG:      *ptr = (uint8_t *)g_v16->sag;      *size = sizeof(g_v16->sag);      return 1;
        case V16_REG_SWELL:      *ptr = (uint8_t *)g_v16->swell;      *size = sizeof(g_v16->swell);      return 1;
        case V16_REG_MOD_STEREO: *ptr = (uint8_t *)g_v16->mod_stereo; *size = sizeof(g_v16->mod_stereo); return 1;
        case V16_REG_CLS_STEREO: *ptr = (uint8_t *)g_v16->cls_stereo; *size = sizeof(g_v16->cls_stereo); return 1;
        case V16_REG_EXPANDER:   *ptr = (uint8_t *)g_v16->expander;   *size = sizeof(g_v16->expander);   return 1;
        case V16_REG_DOUBLER:    *ptr = (uint8_t *)g_v16->dbl;        *size = sizeof(g_v16->dbl);        return 1;
        default: return 0;
        }
    }
    uint32_t idx  = r - V16_REG_POOL_BASE;
    uint32_t pool = idx / FX_V16_INSTANCES;
    uint32_t k    = idx % FX_V16_INSTANCES;
    switch (pool) {
    case V16_POOL_GRABBER:   *ptr = (uint8_t *)&g_v16->grab[k]; *size = (uint32_t)offsetof(v16_grab_st_t, buf_l); return 1;
    case V16_POOL_GALACTIC:  *ptr = (uint8_t *)&g_v16->gal[k];  *size = sizeof(v16_gal_st_t);  return 1;
    case V16_POOL_CYBERCITY: *ptr = (uint8_t *)&g_v16->cyb[k];  *size = sizeof(v16_cyb_st_t);  return 1;
    case V16_POOL_LOFI_DLY:  *ptr = (uint8_t *)&g_v16->lfd[k];  *size = (uint32_t)offsetof(v16_lfd_st_t, buf_l); return 1;
    case V16_POOL_LOFI_REV:  *ptr = (uint8_t *)&g_v16->lfr[k];  *size = sizeof(v16_lfr_st_t);  return 1;
    case V16_POOL_RESONATOR: *ptr = (uint8_t *)&g_v16->res[k];  *size = sizeof(v16_res_st_t);  return 1;
    case V16_POOL_FB_LOOPER: *ptr = (uint8_t *)&g_v16->fbl[k];  *size = (uint32_t)offsetof(v16_fbl_st_t, buf_l); return 1;
    default: return 0;
    }
}

COLD_TEXT __attribute__((optimize("Os"))) static void v16_restore_region_defaults(uint32_t r) {
    if (!g_v16) return;
    if (r < V16_REG_POOL_BASE) {
        switch (r) {
        case V16_REG_SLICER:
            for (int s = 0; s < FX_ASSIGNABLE_SLOTS; s++) {
                g_v16->slicer[s].env_l = 1.0f;
                g_v16->slicer[s].env_r = 1.0f;
            }
            break;
        case V16_REG_BITCRUSH:
            for (int s = 0; s < FX_ASSIGNABLE_SLOTS; s++) {
                g_v16->bitcrush[s].rng = 0x13579BDFu + (uint32_t)s * 97u;
            }
            break;
        case V16_REG_TAPE:
            for (int s = 0; s < FX_ASSIGNABLE_SLOTS; s++) {
                g_v16->tape[s].rng = 0x2468ACE1u + (uint32_t)s * 131u;
            }
            break;
        case V16_REG_SAG:
            for (int s = 0; s < FX_ASSIGNABLE_SLOTS; s++) {
                g_v16->sag[s].v_rail = 1.0f;
                g_v16->sag[s].rng = 0x5A61C0DEu + (uint32_t)s * 173u;
                g_v16->sag[s].hit_scale = 1.0f;
                g_v16->sag[s].sputter_tgt = 0.0f;
                g_v16->sag[s].sputter_env = 0.0f;
                g_v16->sag[s].sputter_cnt = 0u;
                g_v16->sag[s].above_trig = 0u;
            }
            break;
        case V16_REG_SWELL:
            for (int s = 0; s < FX_ASSIGNABLE_SLOTS; s++) {
                g_v16->swell[s].swell_env = 1.0f;
            }
            break;
        default: break;
        }
        return;
    }
    uint32_t idx  = r - V16_REG_POOL_BASE;
    uint32_t pool = idx / FX_V16_INSTANCES;
    uint32_t k    = idx % FX_V16_INSTANCES;
    switch (pool) {
    case V16_POOL_GRABBER:
        g_v16->grab[k].dir      = 1.0f;
        g_v16->grab[k].loop_len = 12000u;
        g_v16->grab[k].rng      = 0xCAFEBABEu + k * 257u;
        break;
    case V16_POOL_CYBERCITY:
        g_v16->cyb[k].rng = 0x9E3779B9u + k * 313u;
        break;
    case V16_POOL_LOFI_DLY:
        g_v16->lfd[k].rng        = 0x85EBCA6Bu + k * 199u;
        g_v16->lfd[k].smooth_dly = 12000.0f;
        break;
    case V16_POOL_FB_LOOPER:
        g_v16->fbl[k].smooth_len = 4800.0f;
        break;
    default: break;
    }
}

/* -------------------------------------------------------------------------
 * Lifecycle
 * ------------------------------------------------------------------------- */

COLD_TEXT __attribute__((optimize("Os"))) int fx_v16_init(void) {
    if (g_v16) return 1;
    if (!sdram_ok()) return 0;
    size_t sz = sizeof(v16_mem_t);
    v16_mem_t *m = (v16_mem_t *)sdram_alloc(sz);
    if (!m) return 0;
    g_v16 = m;
    /* Zero config fields ONLY here on initial cold allocation */
    memset(g_v16, 0, sizeof(v16_mem_t));
    for (int p = 0; p < V16_POOL_COUNT; p++) {
        for (int s = 0; s < FX_ASSIGNABLE_SLOTS; s++) {
            g_v16->slot_inst[p][s] = -1;
        }
    }
    for (uint32_t r = 0u; r < V16_REG_COUNT; r++) {
        v16_restore_region_defaults(r);
    }
    return 1;
}

COLD_TEXT size_t fx_v16_sdram_bytes(void) {
    return g_v16 ? sizeof(v16_mem_t) : 0u;
}

#if defined(__arm__)
static inline uint32_t v16_irq_save(void) {
    uint32_t pm;
    __asm__ volatile("mrs %0, primask\ncpsid i" : "=r"(pm) :: "memory");
    return pm;
}
static inline void v16_irq_restore(uint32_t pm) {
    if (!pm) __asm__ volatile("cpsie i" ::: "memory");
}
#else
static inline uint32_t v16_irq_save(void) { return 0u; }
static inline void v16_irq_restore(uint32_t pm) { (void)pm; }
#endif

COLD_TEXT __attribute__((optimize("Os"))) static void v16_bg_clear_step(uint32_t max_bytes) {
    if (!g_v16 || g_v16->pending_clear_mask == 0u || max_bytes == 0u) return;
    if (g_v16->bg_reg >= V16_REG_COUNT) {
        g_v16->bg_reg = 0u;
        g_v16->bg_off = 0u;
    }
    for (uint32_t tries = 0u; tries < V16_REG_COUNT; tries++) {
        uint32_t r = g_v16->bg_reg;
        if (((g_v16->pending_clear_mask >> r) & 1u) == 0u) {
            g_v16->bg_reg = (r + 1u < V16_REG_COUNT) ? (r + 1u) : 0u;
            g_v16->bg_off = 0u;
            continue;
        }
        uint8_t *p = NULL;
        uint32_t n = 0u;
        if (!v16_region_info(r, &p, &n) || !p || n == 0u) {
            uint32_t pm = v16_irq_save();
            g_v16->pending_clear_mask &= ~(1u << r);
            g_v16->dirty_mask &= ~(1u << r);
            v16_irq_restore(pm);
            g_v16->bg_reg = (r + 1u < V16_REG_COUNT) ? (r + 1u) : 0u;
            g_v16->bg_off = 0u;
            continue;
        }
        uint32_t c = n - g_v16->bg_off;
        if (c > max_bytes) c = max_bytes;
        memset(p + g_v16->bg_off, 0, c);
        g_v16->bg_off += c;
        if (g_v16->bg_off >= n) {
            v16_restore_region_defaults(r);
            uint32_t pm = v16_irq_save();
            g_v16->pending_clear_mask &= ~(1u << r);
            g_v16->dirty_mask &= ~(1u << r);
            v16_irq_restore(pm);
            g_v16->bg_reg = (r + 1u < V16_REG_COUNT) ? (r + 1u) : 0u;
            g_v16->bg_off = 0u;
        }
        return;
    }
}

COLD_TEXT void fx_v16_begin_block(void) {
    if (!g_v16) { g_fx_v16_needs_tick = 0u; return; }
    uint32_t any = 0u;
    for (int p = 0; p < V16_POOL_COUNT; p++) {
        uint32_t u = g_v16->used_this_block[p];
        g_v16->used_last_block[p] = u;
        g_v16->used_this_block[p] = 0u;
        any |= u;
    }
    if (g_v16->pending_clear_mask != 0u) {
        v16_bg_clear_step(2048u);
        any |= g_v16->pending_clear_mask;
    }
    if (any == 0u) g_fx_v16_needs_tick = 0u;
}

/* Full synchronous reset of mutable DSP state & buffers.
 * NEVER zeroes preset_flags or ext_p (those are only zeroed in fx_v16_init). */
COLD_TEXT __attribute__((optimize("Os"))) void fx_v16_reset_all(void) {
    if (!g_v16) return;
    const size_t state_off = offsetof(v16_mem_t, slicer);
    memset((uint8_t *)g_v16 + state_off, 0, sizeof(v16_mem_t) - state_off);
    g_v16->dirty_mask = 0u;
    g_v16->pending_clear_mask = 0u;
    g_v16->bg_reg = 0u;
    g_v16->bg_off = 0u;
    g_fx_v16_needs_tick = 0u;
    for (int p = 0; p < V16_POOL_COUNT; p++) {
        g_v16->used_this_block[p] = 0u;
        g_v16->used_last_block[p] = 0u;
        for (int s = 0; s < FX_ASSIGNABLE_SLOTS; s++) {
            g_v16->slot_inst[p][s] = -1;
        }
    }
    for (uint32_t r = 0u; r < V16_REG_COUNT; r++) {
        v16_restore_region_defaults(r);
    }
}

/* Stepped clear of ONLY dirty v16 FX state/buffers in chunks of <= max_bytes.
 * Returns 1 when all dirty regions are cleared (0 bytes cleared if none dirty).
 * NEVER touches preset_flags or ext_p. */
COLD_TEXT __attribute__((optimize("Os"))) int fx_v16_clear_dirty_step(uint32_t *region, uint32_t *off, uint32_t max_bytes) {
    if (!g_v16 || !region || !off) return 1;
    if ((g_v16->dirty_mask | g_v16->pending_clear_mask) == 0u) {
        for (int p = 0; p < V16_POOL_COUNT; p++) {
            g_v16->used_this_block[p] = 0u;
            g_v16->used_last_block[p] = 0u;
        }
        g_fx_v16_needs_tick = 0u;
        return 1;
    }
    if (max_bytes == 0u) return 0;

    while (*region < V16_REG_COUNT) {
        uint32_t r = *region;
        if ((((g_v16->dirty_mask | g_v16->pending_clear_mask) >> r) & 1u) == 0u) {
            (*region)++;
            *off = 0u;
            continue;
        }
        uint8_t *p = NULL;
        uint32_t n = 0u;
        if (!v16_region_info(r, &p, &n) || !p || n == 0u) {
            uint32_t pm = v16_irq_save();
            g_v16->dirty_mask &= ~(1u << r);
            g_v16->pending_clear_mask &= ~(1u << r);
            v16_irq_restore(pm);
            (*region)++;
            *off = 0u;
            continue;
        }
        uint32_t c = n - *off;
        if (c > max_bytes) c = max_bytes;
        memset(p + *off, 0, c);
        *off += c;
        if (*off >= n) {
            v16_restore_region_defaults(r);
            uint32_t pm = v16_irq_save();
            g_v16->dirty_mask &= ~(1u << r);
            g_v16->pending_clear_mask &= ~(1u << r);
            if (g_v16->bg_reg == r) {
                g_v16->bg_reg = (r + 1u < V16_REG_COUNT) ? (r + 1u) : 0u;
                g_v16->bg_off = 0u;
            }
            v16_irq_restore(pm);
            if (r >= V16_REG_POOL_BASE) {
                uint32_t idx  = r - V16_REG_POOL_BASE;
                uint32_t pool = idx / FX_V16_INSTANCES;
                uint32_t k    = idx % FX_V16_INSTANCES;
                for (int s = 0; s < FX_ASSIGNABLE_SLOTS; s++) {
                    if (g_v16->slot_inst[pool][s] == (int8_t)k) {
                        g_v16->slot_inst[pool][s] = -1;
                    }
                }
                g_v16->used_this_block[pool] &= ~(1u << k);
                g_v16->used_last_block[pool] &= ~(1u << k);
            }
            (*region)++;
            *off = 0u;
        }
        return 0;
    }

    for (int p = 0; p < V16_POOL_COUNT; p++) {
        g_v16->used_this_block[p] = 0u;
        g_v16->used_last_block[p] = 0u;
    }
    return 1;
}

COLD_TEXT __attribute__((optimize("Os"))) void fx_v16_reset_slot(int sidx) {
    if (!g_v16 || !v16_slot_ok(sidx) || g_v16->dirty_mask == 0u) return;
    if (g_v16->dirty_mask & V16_DIRTY_SLOT(V16_REG_SLICER)) {
        memset(&g_v16->slicer[sidx], 0, sizeof(v16_slicer_st_t));
        g_v16->slicer[sidx].env_l = 1.0f;
        g_v16->slicer[sidx].env_r = 1.0f;
    }
    if (g_v16->dirty_mask & V16_DIRTY_SLOT(V16_REG_BITCRUSH)) {
        memset(&g_v16->bitcrush[sidx], 0, sizeof(v16_bitcrush_st_t));
        g_v16->bitcrush[sidx].rng = 0x13579BDFu + (uint32_t)sidx * 97u;
    }
    if (g_v16->dirty_mask & V16_DIRTY_SLOT(V16_REG_TAPE)) {
        memset(&g_v16->tape[sidx], 0, sizeof(v16_tape_st_t));
        g_v16->tape[sidx].rng = 0x2468ACE1u + (uint32_t)sidx * 131u;
    }
    if (g_v16->dirty_mask & V16_DIRTY_SLOT(V16_REG_SAG)) {
        memset(&g_v16->sag[sidx], 0, sizeof(v16_sag_st_t));
        g_v16->sag[sidx].v_rail = 1.0f;
        g_v16->sag[sidx].rng = 0x5A61C0DEu + (uint32_t)sidx * 173u;
        g_v16->sag[sidx].hit_scale = 1.0f;
        g_v16->sag[sidx].sputter_tgt = 0.0f;
        g_v16->sag[sidx].sputter_env = 0.0f;
        g_v16->sag[sidx].sputter_cnt = 0u;
        g_v16->sag[sidx].above_trig = 0u;
    }
    if (g_v16->dirty_mask & V16_DIRTY_SLOT(V16_REG_SWELL)) {
        memset(&g_v16->swell[sidx], 0, sizeof(v16_swell_st_t));
        g_v16->swell[sidx].swell_env = 1.0f;
    }
    if ((g_v16->dirty_mask & V16_DIRTY_SLOT(V16_REG_MOD_STEREO)) && g_v16->mod_stereo[sidx].inited) {
        memset(&g_v16->mod_stereo[sidx], 0, sizeof(v16_mod_stereo_st_t));
    }
    if ((g_v16->dirty_mask & V16_DIRTY_SLOT(V16_REG_CLS_STEREO)) && g_v16->cls_stereo[sidx].inited) {
        memset(&g_v16->cls_stereo[sidx], 0, sizeof(v16_cls_stereo_st_t));
    }
    if ((g_v16->dirty_mask & V16_DIRTY_SLOT(V16_REG_EXPANDER)) && g_v16->expander[sidx].inited) {
        memset(&g_v16->expander[sidx], 0, sizeof(v16_expander_st_t));
    }
    if ((g_v16->dirty_mask & V16_DIRTY_SLOT(V16_REG_DOUBLER)) && g_v16->dbl[sidx].inited) {
        memset(&g_v16->dbl[sidx], 0, sizeof(v16_doubler_st_t));
    }

    /* Release any pooled SDRAM instance owned by this slot immediately and queue its
     * SDRAM buffer for non-blocking 2 KB/block incremental clearing so preset/category
     * switches never stall the real-time audio loop. */
    uint32_t pm = v16_irq_save();
    for (int p = 0; p < V16_POOL_COUNT; p++) {
        int8_t inst = g_v16->slot_inst[p][sidx];
        if (inst >= 0 && inst < FX_V16_INSTANCES) {
            uint32_t r = V16_REG_POOL_BASE + (uint32_t)p * FX_V16_INSTANCES + (uint32_t)inst;
            g_v16->pending_clear_mask |= (1u << r);
            g_v16->dirty_mask |= (1u << r);
            g_v16->used_this_block[p] &= ~(1u << (uint32_t)inst);
            g_v16->used_last_block[p] &= ~(1u << (uint32_t)inst);
            g_v16->slot_inst[p][sidx] = -1;
            g_fx_v16_needs_tick = 1u;
        }
    }
    v16_irq_restore(pm);
}

V16_COLD_OS void fx_v16_reset_stereo_slot(int sidx, uint8_t sub) {
    if (!g_v16 || !v16_slot_ok(sidx)) return;
    if (sub == FXMOD_MODERN_STEREO) {
        if ((g_v16->dirty_mask & V16_DIRTY_SLOT(V16_REG_MOD_STEREO)) && g_v16->mod_stereo[sidx].inited) {
            memset(&g_v16->mod_stereo[sidx], 0, sizeof(v16_mod_stereo_st_t));
        }
    } else if (sub == FXMOD_CLASSIC_STEREO) {
        if ((g_v16->dirty_mask & V16_DIRTY_SLOT(V16_REG_CLS_STEREO)) && g_v16->cls_stereo[sidx].inited) {
            memset(&g_v16->cls_stereo[sidx], 0, sizeof(v16_cls_stereo_st_t));
        }
    } else if (sub == FXMOD_STEREO_EXPANDER) {
        if ((g_v16->dirty_mask & V16_DIRTY_SLOT(V16_REG_EXPANDER)) && g_v16->expander[sidx].inited) {
            memset(&g_v16->expander[sidx], 0, sizeof(v16_expander_st_t));
        }
    }
}

V16_COLD_OS void fx_v16_reset_doubler_slot(int sidx) {
    if (!g_v16 || !v16_slot_ok(sidx)) return;
    if ((g_v16->dirty_mask & V16_DIRTY_SLOT(V16_REG_DOUBLER)) && g_v16->dbl[sidx].inited) {
        memset(&g_v16->dbl[sidx], 0, sizeof(v16_doubler_st_t));
    }
}

COLD_TEXT void fx_v16_set_ext_p(int sidx, const uint8_t p[4]) {
    if (!g_v16 || !v16_slot_ok(sidx) || !p) return;
    for (int k = 0; k < 4; k++) g_v16->ext_p[sidx][k] = p[k] & 0x7Fu;
}

COLD_TEXT void fx_v16_set_preset_flags(uint16_t flags) {
    if (!g_v16) return;
    g_v16->preset_flags = flags;
}

/* -------------------------------------------------------------------------
 * 1. Slicer (FXCAT_MOD2, sub 6)
 *    p0=Rate (0.5..12.0 Hz quarter-note), p1=Depth, p2=Mix,
 *    p3=Pattern(0..15), ext[0]=Attack/Duty Shape
 * ------------------------------------------------------------------------- */
COLD_TEXT void fx_v16_process_slicer(int sidx, float l[DSP_MAX_BLOCK_SIZE], float r[DSP_MAX_BLOCK_SIZE], const fx_run_t *b) {
    if (!g_v16 || !v16_slot_ok(sidx) || !b) return;
    g_v16->dirty_mask |= V16_DIRTY_SLOT(V16_REG_SLICER);
    v16_slicer_st_t *st = &g_v16->slicer[sidx];
    float hz = fx_curve_mod2_hz(FX_MOD2_SLICER, b->k[0]); /* 0.5..12.0 Hz */
    float depth = b->k[1] * (1.0f / 127.0f);
    float mix   = b->k[2] * (1.0f / 127.0f);
    uint8_t pat = (uint8_t)(((uint32_t)(b->p[3] & 0x7Fu) * 15u + 63u) / 127u);
    if (pat > 15u) pat = 15u;
    uint8_t shape_cc = g_v16->ext_p[sidx][0];
    float shape = (shape_cc == 0u) ? 0.5f : ((float)shape_cc * (1.0f / 127.0f));
    float sm_ms = 0.4f + (1.0f - shape) * 14.0f;
    float env_c = v16_coef_ms(sm_ms);
    const uint32_t cycles = g_fx_beat_cycles[sidx];
    uint32_t dph;
    uint32_t ph;
    if (cycles != 0u) {
        dph = beat_u64_div_u32((uint64_t)g_beat_inc * (uint64_t)(cycles / 4u) + (uint64_t)(DSP_BLOCK_SIZE / 2u),
                               (uint32_t)DSP_BLOCK_SIZE);
        ph = g_beat_held ? (g_beat_phase * (cycles / 4u)) : st->phase_u32;
    } else {
        dph = (uint32_t)(hz * 0.25f * V16_INV_SR * 4294967296.0f);
        ph = st->phase_u32;
    }
    float el = v16_san(st->env_l);
    float er = v16_san(st->env_r);
    for (int i = 0; i < DSP_BLOCK_SIZE; i++) {
        float xl = v16_san(l[i]);
        float xr = v16_san(r[i]);
        int step = (int)(ph >> 28) & 15;
        float tl = (float)k_slicer_pat_l[pat][step] * 0.01f;
        float tr = (float)k_slicer_pat_r[pat][step] * 0.01f;
        el += (tl - el) * env_c;
        er += (tr - er) * env_c;
        float gl = 1.0f - depth * (1.0f - el);
        float gr = 1.0f - depth * (1.0f - er);
        l[i] = xl * (1.0f - mix + mix * gl);
        r[i] = xr * (1.0f - mix + mix * gr);
        ph += dph;
    }
    st->phase_u32 = ph;
    st->phase = (float)(ph >> 8) * (1.0f / 16777216.0f);
    st->env_l = el;
    st->env_r = er;
}

/* -------------------------------------------------------------------------
 * 2. Bitcrusher (FXCAT_DRIVE2, sub 3)
 *    p0=Bit Depth, p1=Sample Rate, p2=Mix, p3=Post LPF, ext[0]=Clock Jitter
 * ------------------------------------------------------------------------- */
V16_COLD_OS void fx_v16_process_bitcrusher(int sidx, float l[DSP_MAX_BLOCK_SIZE], float r[DSP_MAX_BLOCK_SIZE], const fx_run_t *b) {
    if (!g_v16 || !v16_slot_ok(sidx) || !b) return;
    g_v16->dirty_mask |= V16_DIRTY_SLOT(V16_REG_BITCRUSH);
    v16_bitcrush_st_t *st = &g_v16->bitcrush[sidx];
    float bits_n = b->k[0] * (1.0f / 127.0f);
    float bits   = 16.0f - bits_n * 14.0f;
    float levels = v16_exp2(bits - 1.0f);
    if (levels < 1.0f) levels = 1.0f;
    float inv_levels = 1.0f / levels;

    float sr_n = b->k[1] * (1.0f / 127.0f);
    float target_sr = 48000.0f * v16_exp2(-sr_n * 6.32f);
    if (target_sr < 600.0f) target_sr = 600.0f;
    float base_inc = target_sr * V16_INV_SR;

    float mix = b->k[2] * (1.0f / 127.0f);
    float fc_n = b->k[3] * (1.0f / 127.0f);
    float fc_hz = 600.0f * v16_exp2(fc_n * 4.737f);
    float lp_c = v16_clamp(V16_TWO_PI * fc_hz * V16_INV_SR, 0.01f, 0.85f);
    float jitter = (float)(g_v16->ext_p[sidx][0] & 0x7Fu) * (1.0f / 127.0f);

    float ph = st->phase;
    float hl = v16_san(st->hold_l), hr = v16_san(st->hold_r);
    float lp1l = v16_san(st->lp1_l), lp2l = v16_san(st->lp2_l);
    float lp1r = v16_san(st->lp1_r), lp2r = v16_san(st->lp2_r);
    uint32_t rng = st->rng;

    for (int i = 0; i < DSP_BLOCK_SIZE; i++) {
        float xl = v16_san(l[i]);
        float xr = v16_san(r[i]);
        float j = (jitter > 0.0f) ? (1.0f + jitter * 0.45f * v16_noise(&rng)) : 1.0f;
        ph += base_inc * j;
        if (ph >= 1.0f) {
            ph -= (float)(int)ph;
            float ql = xl * levels;
            float qr = xr * levels;
            int32_t il = (ql >= 0.0f) ? (int32_t)(ql + 0.5f) : (int32_t)(ql - 0.5f);
            int32_t ir = (qr >= 0.0f) ? (int32_t)(qr + 0.5f) : (int32_t)(qr - 0.5f);
            hl = v16_clamp((float)il * inv_levels, -1.5f, 1.5f);
            hr = v16_clamp((float)ir * inv_levels, -1.5f, 1.5f);
        }
        lp1l += (hl - lp1l) * lp_c;
        lp2l += (lp1l - lp2l) * lp_c;
        lp1r += (hr - lp1r) * lp_c;
        lp2r += (lp1r - lp2r) * lp_c;
        l[i] = xl * (1.0f - mix) + lp2l * mix;
        r[i] = xr * (1.0f - mix) + lp2r * mix;
    }
    st->phase = ph;
    st->hold_l = hl; st->hold_r = hr;
    st->lp1_l = lp1l; st->lp2_l = lp2l;
    st->lp1_r = lp1r; st->lp2_r = lp2r;
    st->rng = rng;
}

/* -------------------------------------------------------------------------
 * 3. Tape (FXCAT_DRIVE2, sub 4) - Airwindows ToTape9-inspired (MIT)
 *    p0=Drive/Saturation, p1=Wow/Flutter, p2=HF Rolloff, p3=Mix,
 *    ext[0]=Hiss/Crackle, ext[1]=Voicing (0=Studio, 1=Cassette, 2=VHS)
 * ------------------------------------------------------------------------- */
typedef struct {
    float drive, bump, slew, hf_c, wow, flutter;
} v16_tape_voice_t;

V16_LOCAL_OS v16_tape_voice_t v16_tape_voice(uint8_t voice, float drv_n, float wf_n, float hf_n) {
    v16_tape_voice_t v;
    v.drive = 1.0f + drv_n * ((voice == 0u) ? 2.4f : (voice == 1u) ? 3.5f : 4.6f);
    v.bump = (voice == 0u) ? 0.14f : (voice == 1u) ? 0.22f : 0.28f;
    v.slew = (voice == 0u) ? (0.80f - drv_n * 0.45f)
           : (voice == 1u) ? (0.55f - drv_n * 0.32f)
           : (0.40f - drv_n * 0.24f);
    const float hf_hz = (voice == 0u) ? (4500.0f + hf_n * 11500.0f)
                      : (voice == 1u) ? (2600.0f + hf_n * 8400.0f)
                      : (1600.0f + hf_n * 5400.0f);
    v.hf_c = v16_clamp(V16_TWO_PI * hf_hz * V16_INV_SR, 0.05f, 0.85f);
    v.wow = wf_n * ((voice == 0u) ? 14.0f : (voice == 1u) ? 32.0f : 56.0f);
    v.flutter = wf_n * ((voice == 0u) ? 4.5f  : (voice == 1u) ? 11.0f : 22.0f);
    return v;
}

V16_COLD_OS void fx_v16_process_tape(int sidx, float l[DSP_MAX_BLOCK_SIZE], float r[DSP_MAX_BLOCK_SIZE], const fx_run_t *b) {
    if (!g_v16 || !v16_slot_ok(sidx) || !b) return;
    g_v16->dirty_mask |= V16_DIRTY_SLOT(V16_REG_TAPE);
    v16_tape_st_t *st = &g_v16->tape[sidx];
    float drv_n = b->k[0] * (1.0f / 127.0f);
    float wf_n  = b->k[1] * (1.0f / 127.0f);
    float hf_n  = b->k[2] * (1.0f / 127.0f);
    float mix   = b->k[3] * (1.0f / 127.0f);
    float hiss_n = (float)(g_v16->ext_p[sidx][0] & 0x7Fu) * (1.0f / 127.0f);
    uint8_t voice = g_v16->ext_p[sidx][1];
    if (voice > 2u) voice = 0u;

    float w[DSP_MAX_BLOCK_SIZE];
    const int going = v16_go_over(&st->voice, voice, w);
    v16_tape_voice_t v = v16_tape_voice(st->voice.at, drv_n, wf_n, hf_n);
    if (going) {
        const v16_tape_voice_t to = v16_tape_voice(st->voice.to, drv_n, wf_n, hf_n);
        const float share = w[DSP_BLOCK_SIZE - 1];
        v.drive   = v16_between(v.drive, to.drive, share);
        v.bump    = v16_between(v.bump, to.bump, share);
        v.slew    = v16_between(v.slew, to.slew, share);
        v.hf_c    = v16_between(v.hf_c, to.hf_c, share);
        v.wow     = v16_between(v.wow, to.wow, share);
        v.flutter = v16_between(v.flutter, to.flutter, share);
    }
    const float drive = v.drive, head_bump_amt = v.bump, max_slew = v.slew, hf_c = v.hf_c;
    /* Scale transport modulation and L/R azimuth skew by mix so dry/wet blend happens
     * before the modulated delay (no comb-filter pulsing at low Mix; clean dry at Mix=0). */
    const float wow_depth = v.wow * mix;
    const float flt_depth = v.flutter * mix;
    const float az_tgt    = 2.0f * mix;
    float wow_d_sm  = (st->wow_d_sm >= 0.0f && st->wow_d_sm <= 64.0f) ? st->wow_d_sm : 0.0f;
    float flt_d_sm  = (st->flt_d_sm >= 0.0f && st->flt_d_sm <= 32.0f) ? st->flt_d_sm : 0.0f;
    float az_sm     = (st->az_sm >= 0.0f && st->az_sm <= 4.0f) ? st->az_sm : 0.0f;
    float wow_inc = 0.6f * V16_INV_SR;
    float flt_inc = 5.5f * V16_INV_SR;
    float comp = (1.0f / (0.65f + 0.35f * drive)) * 1.35f;

    const float hb_c = 0.0118f;
    uint32_t wr = st->wr;
    uint32_t rng = st->rng;
    float gate_env = v16_san(st->gate_env);
    float hb_z1_l = st->hb_z1_l, hb_z2_l = st->hb_z2_l;
    float hb_z1_r = st->hb_z1_r, hb_z2_r = st->hb_z2_r;
    float slew_l = st->slew_l, slew_r = st->slew_r;
    float hf_l = st->hf_l, hf_r = st->hf_r;
    float wow_ph = st->wow_ph, flt_ph = st->flt_ph;

    for (int i = 0; i < DSP_BLOCK_SIZE; i++) {
        float xl = v16_san(l[i]);
        float xr = v16_san(r[i]);
        float pk = v16_abs(xl) > v16_abs(xr) ? v16_abs(xl) : v16_abs(xr);
        gate_env += (pk - gate_env) * ((pk > gate_env) ? 0.08f : 0.0005f);

        hb_z1_l += (xl - hb_z1_l) * hb_c;
        hb_z2_l += (hb_z1_l - hb_z2_l) * (hb_c * 0.4f);
        float bl = xl + (hb_z1_l - hb_z2_l) * head_bump_amt;
        hb_z1_r += (xr - hb_z1_r) * hb_c;
        hb_z2_r += (hb_z1_r - hb_z2_r) * (hb_c * 0.4f);
        float br = xr + (hb_z1_r - hb_z2_r) * head_bump_amt;

        float dl = v16_clamp(bl * drive, -1.0f, 1.0f);
        float dr = v16_clamp(br * drive, -1.0f, 1.0f);
        float sl = v16_sin01(dl * 0.25f) * comp;
        float sr = v16_sin01(dr * 0.25f) * comp;

        float dl_s = v16_clamp(sl - slew_l, -max_slew, max_slew);
        float dr_s = v16_clamp(sr - slew_r, -max_slew, max_slew);
        slew_l = v16_san(slew_l + dl_s);
        slew_r = v16_san(slew_r + dr_s);

        hf_l += (slew_l - hf_l) * hf_c;
        hf_r += (slew_r - hf_r) * hf_c;

        /* Blend dry and zero-delay tape electronics BEFORE the modulated transport delay. */
        float pre_l = v16_san(xl * (1.0f - mix) + v16_clamp(hf_l, -1.5f, 1.5f) * mix);
        float pre_r = v16_san(xr * (1.0f - mix) + v16_clamp(hf_r, -1.5f, 1.5f) * mix);
        st->buf_l[wr] = pre_l;
        st->buf_r[wr] = pre_r;
        wr = (wr + 1u) & V16_TAPE_MASK;

        wow_ph += wow_inc;
        if (wow_ph >= 1.0f) wow_ph -= 1.0f;
        flt_ph += flt_inc;
        if (flt_ph >= 1.0f) flt_ph -= 1.0f;
        wow_d_sm += (wow_depth - wow_d_sm) * 0.005f;
        flt_d_sm += (flt_depth - flt_d_sm) * 0.005f;
        az_sm    += (az_tgt    - az_sm)    * 0.005f;
        float base_d = wow_d_sm + flt_d_sm + 2.0f;
        float mod_d = base_d + wow_d_sm * v16_sin01(wow_ph)
                             + flt_d_sm * v16_sin01(flt_ph);
        mod_d = v16_clamp(mod_d, 2.0f, (float)(V16_TAPE_MASK - 3u));
        float out_l = v16_read_ring_pow2_f32(st->buf_l, V16_TAPE_MASK, wr, mod_d);
        float out_r = v16_read_ring_pow2_f32(st->buf_r, V16_TAPE_MASK, wr, mod_d + az_sm);

        if (mix > 0.001f && hiss_n > 0.005f && gate_env > 1e-4f) {
            float g = v16_clamp((gate_env - 1e-4f) * 50.0f, 0.0f, 1.0f);
            float h_amp = hiss_n * hiss_n * 0.012f * g * mix;
            out_l += v16_noise(&rng) * h_amp;
            out_r += v16_noise(&rng) * h_amp;
        }

        l[i] = out_l;
        r[i] = out_r;
    }
    st->hb_z1_l = hb_z1_l; st->hb_z2_l = hb_z2_l;
    st->hb_z1_r = hb_z1_r; st->hb_z2_r = hb_z2_r;
    st->slew_l = slew_l; st->slew_r = slew_r;
    st->hf_l = hf_l; st->hf_r = hf_r;
    st->wow_ph = wow_ph; st->flt_ph = flt_ph;
    st->wow_d_sm = wow_d_sm; st->flt_d_sm = flt_d_sm; st->az_sm = az_sm;
    st->wr = wr;
    st->rng = rng;
    st->gate_env = gate_env;
}

/* -------------------------------------------------------------------------
 * 4. Voltage Sag / Env Follower (FXCAT_DRIVE2, sub 5)
 *    p0=Trigger, p1=Sag Amount, p2=Recovery (10..800 ms exp), p3=Mix,
 *    ext[0]: 0=Voltage Sag, 1=Env Filter, 2=Blowup Fuzz/Gate
 *    Another mode: down to the dry sound, over, and back up.
 * ------------------------------------------------------------------------- */
V16_COLD_OS void fx_v16_process_sag(int sidx, float l[DSP_MAX_BLOCK_SIZE], float r[DSP_MAX_BLOCK_SIZE], const fx_run_t *b) {
    if (!g_v16 || !v16_slot_ok(sidx) || !b) return;
    g_v16->dirty_mask |= V16_DIRTY_SLOT(V16_REG_SAG);
    v16_sag_st_t *st = &g_v16->sag[sidx];
    float trig_n = b->k[0] * (1.0f / 127.0f);
    float trig   = 0.02f + trig_n * 0.60f;
    float sag_amt = b->k[1] * (1.0f / 127.0f);
    float rec_t  = b->k[2] * (1.0f / 127.0f);
    float rec_ms = 10.0f * v16_exp2(6.3219f * rec_t); /* 10..800 ms exp */
    float rec_c  = v16_coef_ms(rec_ms);
    float mix    = b->k[3] * (1.0f / 127.0f);
    uint8_t mode = g_v16->ext_p[sidx][0];
    if (mode > 2u) mode = 0u;
    float w[DSP_MAX_BLOCK_SIZE];
    const int going = v16_go_over(&st->mode, mode, w);
    mode = st->mode.at;
    uint8_t col_cc = g_v16->ext_p[sidx][1] & 0x7Fu;
    float collapse = (col_cc == 0u) ? 0.60f : ((float)(col_cc - 1u) * (1.0f / 126.0f));
    uint8_t chaos_cc = g_v16->ext_p[sidx][2] & 0x7Fu;
    float chaos = (chaos_cc == 0u) ? 0.30f : ((float)(chaos_cc - 1u) * (1.0f / 126.0f));

    float env = v16_san(st->env);
    float vr  = v16_clamp(v16_san(st->v_rail), 0.08f, 1.0f);
    float hit_scale = (st->hit_scale > 0.1f) ? st->hit_scale : 1.0f;
    float sput_tgt = v16_clamp(v16_san(st->sputter_tgt), -1.0f, 1.0f);
    float sput_env = v16_clamp(v16_san(st->sputter_env), -1.0f, 1.0f);
    uint16_t sput_cnt = st->sputter_cnt;
    if (chaos <= 0.0f) {
        hit_scale = 1.0f;
        sput_tgt = 0.0f;
        sput_env = 0.0f;
        sput_cnt = 0u;
    }
    uint32_t rng = st->rng ? st->rng : (0x5A61C0DEu + (uint32_t)sidx * 173u);
    uint8_t above_trig = st->above_trig;
    for (int i = 0; i < DSP_BLOCK_SIZE; i++) {
        float xl = v16_san(l[i]);
        float xr = v16_san(r[i]);
        float pk = v16_abs(xl) > v16_abs(xr) ? v16_abs(xl) : v16_abs(xr);
        env += (pk - env) * ((pk > env) ? 0.18f : 0.0025f);
        if (env > trig) {
            if (!above_trig) {
                if (chaos > 0.0f) {
                    hit_scale = v16_clamp(1.0f + v16_noise(&rng) * (0.65f * chaos), 0.35f, 1.75f);
                } else {
                    hit_scale = 1.0f;
                }
                above_trig = 1u;
            }
        } else if (env < trig * 0.7f) {
            above_trig = 0u;
        }
        /* Smooth low-frequency brownout / unstable-rectifier sputter (28..140 ms steps, ~6.3 ms slew).
         * Strictly gated on input audio presence (NEVER vr < 0.96f) so silence recovers cleanly to 1.0f. */
        if (chaos > 0.0f && env > trig * 0.25f) {
            if (sput_cnt == 0u) {
                float u = v16_noise(&rng) * 0.5f + 0.5f;
                sput_cnt = (uint16_t)(1344u + (uint32_t)(u * 5376.0f));
                sput_tgt = v16_noise(&rng) * chaos;
            } else {
                sput_cnt--;
            }
        } else {
            sput_tgt = 0.0f;
            sput_cnt = 0u;
        }
        sput_env += (sput_tgt - sput_env) * 0.0033f;

        float over = (env > trig) ? ((env - trig) / (1.0f - trig + 0.05f)) : 0.0f;
        float max_sag = 0.92f * sag_amt;
        float sag_drv = v16_clamp(over * hit_scale * (1.2f + sag_amt * 2.4f), 0.0f, max_sag);
        if (env > trig * 0.25f) {
            sag_drv -= sput_env * 0.45f * (0.35f + 0.65f * sag_amt);
        }
        float target_rail = 1.0f - v16_clamp(sag_drv, 0.0f, max_sag);
        if (target_rail < vr) {
            vr += (target_rail - vr) * 0.15f;
        } else {
            float rec_c_eff = rec_c * v16_clamp(1.0f + sput_env * 0.75f, 0.25f, 2.2f);
            vr += (target_rail - vr) * rec_c_eff;
        }

        float yl = xl, yr = xr;
        float wet = mix;
        if (going) {
            const float g = 1.0f - 2.0f * w[i];
            wet = mix * g * g;
            if (g <= 0.0f) mode = st->mode.to;
        }
        if (mode == 0u) {
            float bias = (1.0f - vr) * 0.18f * sag_amt;
            float head = 0.15f + 0.85f * vr;
            yl = v16_tanh((xl + bias) / head) * head;
            yr = v16_tanh((xr + bias) / head) * head;
            if (collapse > 0.0f) {
                float depth = 1.0f - vr;
                float sput_dip = sput_env * collapse * (0.32f + 0.38f * depth);
                float vol_g = 1.0f - collapse * (0.96f * depth * (0.42f + 0.58f * depth)) + sput_dip;
                vol_g = v16_clamp(vol_g, 0.02f, 1.35f);
                yl *= vol_g;
                yr *= vol_g;
                if (collapse > 0.15f && (depth > 0.28f || (chaos > 0.31f && sput_env < -0.2f))) {
                    float dz_raw = depth - 0.28f - sput_env * 0.30f;
                    if (dz_raw > 0.0f) {
                        float dz = (collapse - 0.15f) * v16_clamp(dz_raw, 0.0f, 1.0f) * 0.095f;
                        yl = (v16_abs(yl) < dz) ? 0.0f : (yl > 0.0f ? yl - dz : yl + dz);
                        yr = (v16_abs(yr) < dz) ? 0.0f : (yr > 0.0f ? yr - dz : yr + dz);
                    }
                }
            }
            yl = v16_dc(yl, &st->dc_x_l, &st->dc_y_l);
            yr = v16_dc(yr, &st->dc_x_r, &st->dc_y_r);
        } else if (mode == 1u) {
            float mod = v16_clamp(env * (1.0f + sag_amt * 3.0f) * vr, 0.0f, 1.0f);
            float fc_hz = 220.0f + mod * 3400.0f;
            float f = v16_clamp(V16_TWO_PI * fc_hz * V16_INV_SR, 0.02f, 0.58f);
            const float q = 0.35f;
            float hpl = xl - st->svf_lp_l - q * st->svf_bp_l;
            st->svf_bp_l = v16_san(st->svf_bp_l + f * hpl);
            st->svf_lp_l = v16_san(st->svf_lp_l + f * st->svf_bp_l);
            float hpr = xr - st->svf_lp_r - q * st->svf_bp_r;
            st->svf_bp_r = v16_san(st->svf_bp_r + f * hpr);
            st->svf_lp_r = v16_san(st->svf_lp_r + f * st->svf_bp_r);
            yl = st->svf_lp_l + 0.45f * st->svf_bp_l;
            yr = st->svf_lp_r + 0.45f * st->svf_bp_r;
        } else {
            float gate_thr = (1.0f - vr) * 0.25f * sag_amt;
            float gl = (v16_abs(xl) < gate_thr) ? (v16_abs(xl) / (gate_thr + 1e-4f)) : 1.0f;
            float gr = (v16_abs(xr) < gate_thr) ? (v16_abs(xr) / (gate_thr + 1e-4f)) : 1.0f;
            float drv = 3.0f + sag_amt * 8.0f;
            float bias = (1.0f - vr) * 0.35f;
            yl = v16_tanh((xl * drv + bias) * gl) * 0.85f;
            yr = v16_tanh((xr * drv + bias) * gr) * 0.85f;
            yl = v16_dc(yl, &st->dc_x_l, &st->dc_y_l);
            yr = v16_dc(yr, &st->dc_x_r, &st->dc_y_r);
        }
        l[i] = xl * (1.0f - wet) + v16_clamp(yl, -1.5f, 1.5f) * wet;
        r[i] = xr * (1.0f - wet) + v16_clamp(yr, -1.5f, 1.5f) * wet;
    }
    st->env = env;
    st->v_rail = vr;
    st->hit_scale = hit_scale;
    st->sputter_tgt = sput_tgt;
    st->sputter_env = sput_env;
    st->sputter_cnt = sput_cnt;
    st->rng = rng;
    st->above_trig = above_trig;
}

/* -------------------------------------------------------------------------
 * 5. Auto Swell (FXCAT_FREEZE, sub 2)
 *    p0=Sensitivity, p1=Attack (20..2000 ms exp), p2=Tone LPF, p3=Mix,
 *    ext[0]=Curve (0=Violin Exp, 1=Linear, 2=S-Curve)
 * ------------------------------------------------------------------------- */
V16_COLD_OS void fx_v16_process_auto_swell(int sidx, float l[DSP_MAX_BLOCK_SIZE], float r[DSP_MAX_BLOCK_SIZE], const fx_run_t *b) {
    if (!g_v16 || !v16_slot_ok(sidx) || !b) return;
    g_v16->dirty_mask |= V16_DIRTY_SLOT(V16_REG_SWELL);
    v16_swell_st_t *st = &g_v16->swell[sidx];
    float sens = 0.01f + (1.0f - b->k[0] * (1.0f / 127.0f)) * 0.25f;
    float atk_t = b->k[1] * (1.0f / 127.0f);
    float atk_ms = 20.0f * v16_exp2(6.6439f * atk_t); /* 20..2000 ms exp */
    float atk_inc = 1.0f / (atk_ms * 48.0f);
    float tone_hz = 800.0f * v16_exp2((b->k[2] * (1.0f / 127.0f)) * 4.32f);
    float lp_c = v16_clamp(V16_TWO_PI * tone_hz * V16_INV_SR, 0.02f, 0.85f);
    float mix = b->k[3] * (1.0f / 127.0f);
    uint8_t curve = g_v16->ext_p[sidx][0];
    if (curve > 2u) curve = 0u;

    float fe = v16_san(st->fast_env);
    float pe = v16_san(st->prev_env);
    float se = v16_clamp(v16_san(st->swell_env), 0.0f, 1.0f);
    float lp_l = st->lp_l, lp_r = st->lp_r;
    uint8_t trig = st->triggered;
    for (int i = 0; i < DSP_BLOCK_SIZE; i++) {
        float xl = v16_san(l[i]);
        float xr = v16_san(r[i]);
        float pk = v16_abs(xl) > v16_abs(xr) ? v16_abs(xl) : v16_abs(xr);
        fe += (pk - fe) * ((pk > fe) ? 0.12f : 0.0008f);
        if (fe > sens && fe > pe * 2.2f + sens * 0.5f && !trig) {
            se = 0.0f;
            trig = 1u;
        } else if (fe < sens * 0.35f) {
            trig = 0u;
        }
        pe += (fe - pe) * 0.004f;
        se += atk_inc;
        if (se > 1.0f) se = 1.0f;

        float g = se;
        if (curve == 0u)      g = se * se;
        else if (curve == 2u) g = se * se * (3.0f - 2.0f * se);

        lp_l += (xl - lp_l) * lp_c;
        lp_r += (xr - lp_r) * lp_c;
        l[i] = xl * (1.0f - mix) + (lp_l * g) * mix;
        r[i] = xr * (1.0f - mix) + (lp_r * g) * mix;
    }
    st->fast_env  = fe;
    st->prev_env  = pe;
    st->swell_env = se;
    st->lp_l      = lp_l;
    st->lp_r      = lp_r;
    st->triggered = trig;
}

/* -------------------------------------------------------------------------
 * 6. Sample Grabber (FXCAT_FREEZE, sub 3) - CBA Mood-style micro-looper
 *    p0=Length(15..1000 ms exp), p1=Clock/Pitch(0.5x..2x), p2=Scrub/Slip,
 *    p3=Mix, ext[0]=Mode (0=Auto-Grab, 1=Continuous Slip, 2=Latch trig_held)
 * ------------------------------------------------------------------------- */
/* Recording goes on after a stand-still: what was there and what comes don't fit together, and the loop would play
 * that jump. The old end fades out and the new start fades in. */
#define V16_GRAB_SEAM 144u /* 3 ms */
V16_INLINE float v16_seam_gain(uint32_t n) {
    const float t = (float)n * (1.0f / (float)V16_GRAB_SEAM);
    return t * t * (3.0f - 2.0f * t);
}

COLD_TEXT static void v16_grab_end_fade(v16_grab_st_t *st, uint32_t wr, uint32_t valid) {
    uint32_t lim = (valid < V16_GRAB_SEAM) ? valid : V16_GRAB_SEAM;
    for (uint32_t n = 0u; n < lim; n++) {
        wr = wr ? wr - 1u : V16_GRAB_LEN - 1u;
        const float g = v16_seam_gain(n);
        st->buf_l[wr] = (int16_t)((float)st->buf_l[wr] * g);
        st->buf_r[wr] = (int16_t)((float)st->buf_r[wr] * g);
    }
}

/* One sample further round the loop; 1: it went past an end. */
V16_INLINE int v16_grab_on(float *d, float step, float len) {
    *d += step;
    if (*d >= 0.0f && *d < len) return 0;
    if (*d < 0.0f) *d += len;
    if (*d >= len) *d -= len;
    if (*d < 0.0f || *d >= len) *d = 0.0f;
    return 1;
}

/* The loop at `d1`: two heads half a loop apart, each silent (triangle crossfade) where it goes past an end */
V16_INLINE void v16_grab_heads(const v16_grab_st_t *st, uint32_t wr, uint32_t valid, float d1, float len, float inv_len, float *l, float *r) {
    float d2 = d1 + 0.5f * len;
    if (d2 >= len) d2 -= len;
    const float t = d1 * inv_len;
    const float w1 = (t < 0.5f) ? (t * 2.0f) : ((1.0f - t) * 2.0f);
    const float w2 = 1.0f - w1;
    *l = v16_read_ring_lin_valid(st->buf_l, V16_GRAB_LEN, wr, valid, d1) * w1
       + v16_read_ring_lin_valid(st->buf_l, V16_GRAB_LEN, wr, valid, d2) * w2;
    *r = v16_read_ring_lin_valid(st->buf_r, V16_GRAB_LEN, wr, valid, d1) * w1
       + v16_read_ring_lin_valid(st->buf_r, V16_GRAB_LEN, wr, valid, d2) * w2;
}

COLD_TEXT void fx_v16_process_grabber(int sidx, float l[DSP_MAX_BLOCK_SIZE], float r[DSP_MAX_BLOCK_SIZE], const fx_run_t *b, int trig_held) {
    int inst = v16_pick_inst(V16_POOL_GRABBER, sidx);
    if (inst < 0 || !b) return;
    v16_grab_st_t *st = &g_v16->grab[inst];
    float len_t = b->k[0] * (1.0f / 127.0f);
    float len_ms = 15.0f * v16_exp2(6.0589f * len_t); /* 15..1000 ms exp */
    uint32_t target_len = (uint32_t)(len_ms * 48.0f);
    if (target_len < 720u) target_len = 720u;
    if (target_len >= V16_GRAB_LEN) target_len = V16_GRAB_LEN - 2u;
    st->loop_len = target_len;

    float pitch_n = b->k[1] * (1.0f / 127.0f);
    float rate = v16_exp2((pitch_n - 0.5f) * 2.0f); /* 0.5x .. 2.0x */
    float scrub = b->k[2] * (1.0f / 127.0f);
    float mix = b->k[3] * (1.0f / 127.0f);
    uint8_t mode = g_v16->ext_p[sidx][0];
    if (mode > 2u) mode = 0u;

    uint8_t trig_now = trig_held ? 1u : 0u;
    if (mode == 2u && trig_now && !st->prev_trig) {
        st->latched ^= 1u;
    }
    st->prev_trig = trig_now;

    uint32_t wr = st->wr;
    uint32_t valid = st->valid;
    float d1 = st->d1;
    float len_f = (float)target_len;
    float inv_len = 1.0f / len_f;
    if (d1 >= len_f) d1 = 0.0f;

    float env = st->env;
    float prev_env = st->prev_env;
    uint32_t hold_cnt = st->hold_cnt;
    float dir = (st->dir < 0.0f) ? -1.0f : 1.0f;
    uint32_t rng = st->rng;

    for (int i = 0; i < DSP_BLOCK_SIZE; i++) {
        float xl = v16_san(l[i]);
        float xr = v16_san(r[i]);
        float pk = v16_abs(xl) > v16_abs(xr) ? v16_abs(xl) : v16_abs(xr);
        env += (pk - env) * ((pk > env) ? 0.1f : 0.001f);

        int freeze_rec = 0;
        if (mode == 0u) {
            if (env > 0.08f && env > prev_env * 2.0f) {
                hold_cnt = target_len;
            }
            if (hold_cnt > 0u) hold_cnt--;
            else freeze_rec = (env > 0.005f) ? 1 : 0;
        } else if (mode == 2u) {
            freeze_rec = st->latched ? 1 : 0;
        }
        prev_env += (env - prev_env) * 0.005f;

        if (!freeze_rec) {
            if (st->frozen) {
                v16_grab_end_fade(st, wr, valid);
                st->seam = 0u;
            }
            float g = 1.0f;
            if (st->seam < V16_GRAB_SEAM) g = v16_seam_gain(st->seam++);
            st->buf_l[wr] = v16_f2q15(xl * g);
            st->buf_r[wr] = v16_f2q15(xr * g);
            wr++;
            if (wr >= V16_GRAB_LEN) wr = 0u;
            if (valid < V16_GRAB_LEN) valid++;
        }
        st->frozen = (uint8_t)freeze_rec;

        /* Explicit delay d1 behind wr:
         * read_idx = wr - 1 - d1 advances by +(rate * dir) per sample!
         *   freeze_rec == 0: d1_inc = 1.0 - rate * dir (live slip / forward delay)
         *   freeze_rec == 1: d1_inc = 0.0 - rate * dir (forward loop when dir=+1) */
        const float rec = freeze_rec ? 0.0f : 1.0f;
        if (st->hop) {
            st->hop--;
            (void)v16_grab_on(&st->from, rec - rate * st->from_dir, len_f);
        }
        if (v16_grab_on(&d1, rec - rate * dir, len_f) && scrub > 0.25f && !st->hop) {
            const float rval = v16_noise(&rng) * 0.5f + 0.5f;
            const int turn = rval < scrub * 0.45f, jump = rval > 1.0f - scrub * 0.5f;
            if (turn || jump) {
                st->from = d1;
                st->from_dir = dir;
                st->hop = V16_GRAB_SEAM;
            }
            if (turn) dir = -dir;
            if (jump) d1 = rval * (len_f - 2.0f);
        }
        float wl, wr_s;
        v16_grab_heads(st, wr, valid, d1, len_f, inv_len, &wl, &wr_s);
        if (st->hop) {
            float ol, or;
            v16_grab_heads(st, wr, valid, st->from, len_f, inv_len, &ol, &or);
            const float g = v16_seam_gain(st->hop);
            wl = v16_between(wl, ol, g);
            wr_s = v16_between(wr_s, or, g);
        }

        l[i] = xl * (1.0f - mix) + v16_clamp(wl, -1.5f, 1.5f) * mix;
        r[i] = xr * (1.0f - mix) + v16_clamp(wr_s, -1.5f, 1.5f) * mix;
    }
    st->wr = wr;
    st->valid = valid;
    st->d1 = d1;
    st->env = env;
    st->prev_env = prev_env;
    st->hold_cnt = hold_cnt;
    st->dir = dir;
    st->rng = rng;
}

/* -------------------------------------------------------------------------
 * 7. Airwindows Galactic-inspired Reverb (FXCAT_EXT, sub 1, MIT)
 *    p0=Replace/Decay, p1=Brightness (higher=brighter), p2=Detune/Vibrato,
 *    p3=Mix (log taper), ext[0]=Bigness/Size (0=default 64, 1..127 -> 0.45..1.0x)
 *    Another size is another place to read the lines: a second read head fades in.
 * ------------------------------------------------------------------------- */
typedef struct {
    float    vib; /* depth of the vibrato, in samples */
    uint32_t tap_l[4], tap_r[4];
} v16_gal_size_t;

V16_LOCAL v16_gal_size_t v16_gal_size(uint8_t cc, float det_n) {
    v16_gal_size_t z;
    const float big = (cc == 0u) ? (64.0f / 127.0f) : ((float)(cc & 0x7Fu) * (1.0f / 127.0f));
    const float scale = 0.45f + big * 0.55f;
    z.vib = det_n * 28.0f * (0.5f + big * 0.8f);
    for (int k = 0; k < 4; k++) {
        uint32_t tl = (uint32_t)((float)k_gal_dlen_l[k] * scale);
        if (tl < 64u) tl = 64u;
        if (tl > k_gal_dlen_l[k]) tl = k_gal_dlen_l[k];
        z.tap_l[k] = tl;
        z.tap_r[k] = tl + V16_GAL_R_OFF;
    }
    return z;
}

/* What went into a line of `len` `tap` samples ago; p is where it writes next */
V16_INLINE float v16_line_ago(const int16_t *line, uint32_t len, uint32_t p, uint32_t tap) {
    int32_t i = (int32_t)p - (int32_t)tap;
    if (i < 0) i += (int32_t)len;
    return v16_q152f(line[i]);
}

COLD_TEXT void fx_v16_process_aw_galactic(int sidx, float l[DSP_MAX_BLOCK_SIZE], float r[DSP_MAX_BLOCK_SIZE], const fx_run_t *b) {
    int inst = v16_pick_inst(V16_POOL_GALACTIC, sidx);
    if (inst < 0 || !b) return;
    v16_gal_st_t *st = &g_v16->gal[inst];
    float dec_n = b->k[0] * (1.0f / 127.0f);
    float fb = 0.55f + dec_n * 0.41f;
    /* Higher p1 = brighter (higher LPF cutoff coefficient) */
    float damp = 0.12f + (b->k[1] * (1.0f / 127.0f)) * 0.72f;
    float det_n = b->k[2] * (1.0f / 127.0f);
    const float mix_tgt = v16_mix_gain(b->k[3], g_v16->preset_flags);
    float mix = st->mix_primed ? st->mix_slew : mix_tgt;
    st->mix_primed = 1u;
    float w[DSP_MAX_BLOCK_SIZE];
    const int going = v16_go_over(&st->big, g_v16->ext_p[sidx][0], w);
    const v16_gal_size_t at = v16_gal_size(st->big.at, det_n), to = v16_gal_size(st->big.to, det_n);
    float lfo_inc = (0.28f + det_n * 0.65f) * V16_INV_SR;

    int16_t *dl[4] = { st->d0_l, st->d1_l, st->d2_l, st->d3_l };
    int16_t *dr[4] = { st->d0_r, st->d1_r, st->d2_r, st->d3_r };

    uint32_t vib_p = st->vib_p;
    float lfo_ph = st->lfo_ph;
    for (int i = 0; i < DSP_BLOCK_SIZE; i++) {
        mix += 0.008f * (mix_tgt - mix);
        float xl = v16_san(l[i]);
        float xr = v16_san(r[i]);
        float in_l = xl * 0.5f;
        float in_r = xr * 0.5f;

        /* 4 cascaded input diffusers with independent L/R positions */
        in_l = v16_allpass_step(st->ap0_l, V16_GAL_AP0, &st->ap_pl[0], in_l, 0.52f);
        in_l = v16_allpass_step(st->ap1_l, V16_GAL_AP1, &st->ap_pl[1], in_l, 0.52f);
        in_l = v16_allpass_step(st->ap2_l, V16_GAL_AP2, &st->ap_pl[2], in_l, 0.50f);
        in_l = v16_allpass_step(st->ap3_l, V16_GAL_AP3, &st->ap_pl[3], in_l, 0.50f);
        in_r = v16_allpass_step(st->ap0_r, V16_GAL_AP0, &st->ap_pr[0], in_r, 0.52f);
        in_r = v16_allpass_step(st->ap1_r, V16_GAL_AP1, &st->ap_pr[1], in_r, 0.52f);
        in_r = v16_allpass_step(st->ap2_r, V16_GAL_AP2, &st->ap_pr[2], in_r, 0.50f);
        in_r = v16_allpass_step(st->ap3_r, V16_GAL_AP3, &st->ap_pr[3], in_r, 0.50f);

        /* 4x4 Householder FDN read using size-scaled tap offset (no modulo) */
        float ol[4], or_[4];
        float sum_l = 0.0f, sum_r = 0.0f;
        for (int k = 0; k < 4; k++) {
            uint32_t ll = k_gal_dlen_l[k];
            uint32_t lr = ll + V16_GAL_R_OFF;
            float sl = v16_line_ago(dl[k], ll, st->d_pl[k], at.tap_l[k]);
            float sr = v16_line_ago(dr[k], lr, st->d_pr[k], at.tap_r[k]);
            if (going) {
                sl = v16_between(sl, v16_line_ago(dl[k], ll, st->d_pl[k], to.tap_l[k]), w[i]);
                sr = v16_between(sr, v16_line_ago(dr[k], lr, st->d_pr[k], to.tap_r[k]), w[i]);
            }
            st->damp_l[k] += (sl - st->damp_l[k]) * damp;
            st->damp_r[k] += (sr - st->damp_r[k]) * damp;
            ol[k] = v16_san(st->damp_l[k]);
            or_[k] = v16_san(st->damp_r[k]);
            sum_l += ol[k];
            sum_r += or_[k];
        }
        float hl = sum_l * 0.5f;
        float hr = sum_r * 0.5f;
        for (int k = 0; k < 4; k++) {
            float nl = (ol[k] - hl) * fb + ((k & 1) ? in_r : in_l) * 0.35f;
            float nr = (or_[k] - hr) * fb + ((k & 1) ? in_l : in_r) * 0.35f;
            uint32_t ll = k_gal_dlen_l[k];
            uint32_t lr = ll + V16_GAL_R_OFF;
            uint32_t pl = st->d_pl[k];
            uint32_t pr = st->d_pr[k];
            dl[k][pl] = v16_f2q15(v16_tanh(nl));
            dr[k][pr] = v16_f2q15(v16_tanh(nr));
            if (++pl >= ll) pl = 0u;
            if (++pr >= lr) pr = 0u;
            st->d_pl[k] = pl;
            st->d_pr[k] = pr;
        }

        float wet_l = (ol[0] + ol[1] - ol[2] + ol[3]) * 0.45f;
        float wet_r = (or_[0] - or_[1] + or_[2] + or_[3]) * 0.45f;

        st->vib_l[vib_p] = v16_f2q15(wet_l);
        st->vib_r[vib_p] = v16_f2q15(wet_r);
        vib_p = (vib_p + 1u) & V16_GAL_VIB_MASK;
        lfo_ph += lfo_inc;
        if (lfo_ph >= 1.0f) lfo_ph -= 1.0f;
        const float vib_depth = going ? v16_between(at.vib, to.vib, w[i]) : at.vib;
        float dl_v = 64.0f + vib_depth * v16_sin01(lfo_ph);
        float dr_v = 64.0f + vib_depth * v16_sin01(lfo_ph + 0.25f);
        wet_l = v16_read_ring_pow2_lin(st->vib_l, V16_GAL_VIB_MASK, vib_p, dl_v);
        wet_r = v16_read_ring_pow2_lin(st->vib_r, V16_GAL_VIB_MASK, vib_p, dr_v);

        wet_l = v16_tanh(v16_dc(wet_l, &st->dc_xl, &st->dc_yl));
        wet_r = v16_tanh(v16_dc(wet_r, &st->dc_xr, &st->dc_yr));
        l[i] = xl * (1.0f - mix) + wet_l * mix;
        r[i] = xr * (1.0f - mix) + wet_r * mix;
    }
    if (v16_abs(mix_tgt - mix) < 1e-5f) mix = mix_tgt;
    st->mix_slew = mix;
    st->vib_p = vib_p;
    st->lfo_ph = lfo_ph;
}

/* -------------------------------------------------------------------------
 * 8. Airwindows kCyberCity / kRockstar-inspired Reverb (FXCAT_EXT, sub 2, MIT)
 *    p0=Regen/Decay, p1=Tone/Distance (higher=brighter), p2=Atmosphere/Air,
 *    p3=Mix (log taper), ext[0]=Voicing (0=kCyberCity Neon Space, 1=kRockstar Airy Hall)
 * ------------------------------------------------------------------------- */
COLD_TEXT void fx_v16_process_aw_cybercity(int sidx, float l[DSP_MAX_BLOCK_SIZE], float r[DSP_MAX_BLOCK_SIZE], const fx_run_t *b) {
    int inst = v16_pick_inst(V16_POOL_CYBERCITY, sidx);
    if (inst < 0 || !b) return;
    v16_cyb_st_t *st = &g_v16->cyb[inst];
    float reg_n = b->k[0] * (1.0f / 127.0f);
    float tone_n = b->k[1] * (1.0f / 127.0f);
    float air_n = b->k[2] * (1.0f / 127.0f);
    const float mix_tgt = v16_mix_gain(b->k[3], g_v16->preset_flags);
    float mix = st->mix_primed ? st->mix_slew : mix_tgt;
    st->mix_primed = 1u;
    uint8_t voice = g_v16->ext_p[sidx][0] ? 1u : 0u;

    float fb = (voice == 0u) ? (0.48f + reg_n * 0.44f) : (0.52f + reg_n * 0.42f);
    /* Higher p1 = brighter / closer */
    float damp = 0.16f + tone_n * ((voice == 0u) ? 0.65f : 0.45f);
    float lfo_inc = (voice == 0u ? 0.42f : 0.25f) * V16_INV_SR;

    int16_t *dl[6] = { st->d0_l, st->d1_l, st->d2_l, st->d3_l, st->d4_l, st->d5_l };
    int16_t *dr[6] = { st->d0_r, st->d1_r, st->d2_r, st->d3_r, st->d4_r, st->d5_r };

    uint32_t er_p = st->er_p;
    float lfo_ph = st->lfo_ph;
    float gate_env = st->gate_env;
    uint32_t rng = st->rng;

    for (int i = 0; i < DSP_BLOCK_SIZE; i++) {
        mix += 0.008f * (mix_tgt - mix);
        float xl = v16_san(l[i]);
        float xr = v16_san(r[i]);
        float pk = v16_abs(xl) > v16_abs(xr) ? v16_abs(xl) : v16_abs(xr);
        gate_env += (pk - gate_env) * ((pk > gate_env) ? 0.1f : 0.0005f);

        st->er_l[er_p] = v16_f2q15(xl);
        st->er_r[er_p] = v16_f2q15(xr);
        float er_l = 0.0f, er_r = 0.0f;
        for (int t = 0; t < 3; t++) {
            int32_t idx = (int32_t)er_p - (int32_t)k_cyb_er_taps[t];
            if (idx < 0) idx += (int32_t)V16_CYB_ER_LEN;
            float g = 0.34f - (float)t * 0.08f;
            er_l += v16_q152f(st->er_l[idx]) * g;
            er_r += v16_q152f(st->er_r[idx]) * g;
        }
        if (++er_p >= V16_CYB_ER_LEN) er_p = 0u;

        float ol[6], or_[6];
        float sum_l = 0.0f, sum_r = 0.0f;
        for (int k = 0; k < 6; k++) {
            float sl = v16_q152f(dl[k][st->d_pl[k]]);
            float sr = v16_q152f(dr[k][st->d_pr[k]]);
            st->lp_l[k] += (sl - st->lp_l[k]) * damp;
            st->lp_r[k] += (sr - st->lp_r[k]) * damp;
            ol[k] = v16_san(st->lp_l[k]);
            or_[k] = v16_san(st->lp_r[k]);
            sum_l += ol[k];
            sum_r += or_[k];
        }
        float hl = sum_l * (2.0f / 6.0f);
        float hr = sum_r * (2.0f / 6.0f);
        lfo_ph += lfo_inc;
        if (lfo_ph >= 1.0f) lfo_ph -= 1.0f;
        float air_mod = v16_sin01(lfo_ph) * air_n * 0.04f;
        float room = (voice == 0u && air_n > 0.05f && gate_env > 1e-4f)
                   ? (v16_noise(&rng) * air_n * 0.002f * v16_clamp((gate_env - 1e-4f) * 40.0f, 0.0f, 1.0f))
                   : 0.0f;

        for (int k = 0; k < 6; k++) {
            float src_l = (k < 3) ? er_l : xl * 0.35f;
            float src_r = (k < 3) ? er_r : xr * 0.35f;
            float nl = (ol[k] - hl) * (fb + ((k & 1) ? air_mod : -air_mod)) + src_l * 0.28f + room;
            float nr = (or_[k] - hr) * (fb - ((k & 1) ? air_mod : -air_mod)) + src_r * 0.28f - room;
            uint32_t ll = k_cyb_dlen_l[k];
            uint32_t lr = ll + V16_CYB_R_OFF;
            uint32_t pl = st->d_pl[k];
            uint32_t pr = st->d_pr[k];
            dl[k][pl] = v16_f2q15(v16_tanh(nl));
            dr[k][pr] = v16_f2q15(v16_tanh(nr));
            if (++pl >= ll) pl = 0u;
            if (++pr >= lr) pr = 0u;
            st->d_pl[k] = pl;
            st->d_pr[k] = pr;
        }

        float wet_l = (ol[0] - ol[1] + ol[2] + ol[3] - ol[4] + ol[5]) * 0.32f + er_l * 0.25f;
        float wet_r = (or_[0] + or_[1] - or_[2] + or_[3] + or_[4] - or_[5]) * 0.32f + er_r * 0.25f;
        wet_l = v16_tanh(v16_dc(wet_l, &st->dc_xl, &st->dc_yl));
        wet_r = v16_tanh(v16_dc(wet_r, &st->dc_xr, &st->dc_yr));
        l[i] = xl * (1.0f - mix) + wet_l * mix;
        r[i] = xr * (1.0f - mix) + wet_r * mix;
    }
    if (v16_abs(mix_tgt - mix) < 1e-5f) mix = mix_tgt;
    st->mix_slew = mix;
    st->er_p = er_p;
    st->lfo_ph = lfo_ph;
    st->gate_env = gate_env;
    st->rng = rng;
}

/* -------------------------------------------------------------------------
 * 9. Lo-Fi / Glitch / Pitch Delay (FXCAT_EXT, sub 3)
 *    p0=Time(20..1500 ms quadratic via fx_curve_lofi_delay_ms), p1=Feedback,
 *    p2=Mode(0..42 LoFi, 43..84 Pitch, 85..127 Glitch), p3=Mix (log taper),
 *    ext[0]=Pitch Interval (0=0 st, 1..127 -> -12..+12 st centered at 64),
 *    ext[1]=Flutter/Degrad
 * ------------------------------------------------------------------------- */
V16_COLD_OS void fx_v16_process_lofi_delay(int sidx, float l[DSP_MAX_BLOCK_SIZE], float r[DSP_MAX_BLOCK_SIZE], const fx_run_t *b) {
    int inst = v16_pick_inst(V16_POOL_LOFI_DLY, sidx);
    if (inst < 0 || !b) return;
    v16_lfd_st_t *st = &g_v16->lfd[inst];
    float dly_ms = v16_lofi_delay_ms(b->k[0]);
    float target_dly = v16_clamp(dly_ms * 48.0f, 960.0f, (float)(V16_LFD_LEN - 4u));
    float fb = (b->k[1] * (1.0f / 127.0f)) * 0.94f;
    uint8_t mode_cc = b->p[2] & 0x7Fu;
    const float mix_tgt = v16_mix_gain(b->k[3], g_v16->preset_flags);
    float mix = st->mix_primed ? st->mix_slew : mix_tgt;
    st->mix_primed = 1u;
    uint8_t intv_cc = g_v16->ext_p[sidx][0] & 0x7Fu;
    int semi = 0;
    if (intv_cc != 0u) {
        int num = ((int)intv_cc - 64) * 12;
        semi = (num >= 0) ? ((num + 31) / 63) : ((num - 31) / 63);
        if (semi < -12) semi = -12;
        if (semi > 12) semi = 12;
    }
    float pitch_ratio = v16_exp2((float)semi * (1.0f / 12.0f));
    float flt_n = (float)(g_v16->ext_p[sidx][1] & 0x7Fu) * (1.0f / 127.0f);
    float lp_c = 0.45f - flt_n * 0.30f;

    uint32_t wr = st->wr;
    uint32_t valid = st->valid;
    float sd = v16_san(st->smooth_dly);
    float lfo_ph = st->lfo_ph;
    float lfo_inc = (1.8f + flt_n * 3.5f) * V16_INV_SR;
    float p_inc = (1.0f - pitch_ratio) * (1.0f / 1024.0f);
    float sr_inc = 0.25f + (1.0f - flt_n) * 0.65f;

    for (int i = 0; i < DSP_BLOCK_SIZE; i++) {
        mix += 0.008f * (mix_tgt - mix);
        float xl = v16_san(l[i]);
        float xr = v16_san(r[i]);
        sd += (target_dly - sd) * 0.002f;
        lfo_ph += lfo_inc;
        if (lfo_ph >= 1.0f) lfo_ph -= 1.0f;
        float mod = v16_sin01(lfo_ph) * flt_n * 24.0f;
        float rd_l, rd_r;

        if (mode_cc <= 42u) {
            rd_l = v16_read_ring_lin_valid(st->buf_l, V16_LFD_LEN, wr, valid, sd + mod);
            rd_r = v16_read_ring_lin_valid(st->buf_r, V16_LFD_LEN, wr, valid, sd - mod);
            st->sr_ph += sr_inc;
            if (st->sr_ph >= 1.0f) {
                st->sr_ph -= 1.0f;
                st->hold_l = rd_l;
                st->hold_r = rd_r;
            }
            rd_l = st->hold_l;
            rd_r = st->hold_r;
        } else if (mode_cc <= 84u) {
            float d0 = v16_read_ring_lin_valid(st->buf_l, V16_LFD_LEN, wr, valid, sd);
            float d1 = v16_read_ring_lin_valid(st->buf_r, V16_LFD_LEN, wr, valid, sd);
            st->p_ph += p_inc;
            if (st->p_ph >= 1.0f) st->p_ph -= 1.0f;
            else if (st->p_ph < 0.0f) st->p_ph += 1.0f;
            float p2 = st->p_ph + 0.5f;
            if (p2 >= 1.0f) p2 -= 1.0f;
            float w1 = v16_abs(v16_sin01(st->p_ph * 0.5f));
            float w2 = 1.0f - w1;
            float o1 = sd + st->p_ph * 1024.0f;
            float o2 = sd + p2 * 1024.0f;
            rd_l = 0.25f * d0 + 0.75f * (v16_read_ring_lin_valid(st->buf_l, V16_LFD_LEN, wr, valid, o1) * w1
                                       + v16_read_ring_lin_valid(st->buf_l, V16_LFD_LEN, wr, valid, o2) * w2);
            rd_r = 0.25f * d1 + 0.75f * (v16_read_ring_lin_valid(st->buf_r, V16_LFD_LEN, wr, valid, o1) * w1
                                       + v16_read_ring_lin_valid(st->buf_r, V16_LFD_LEN, wr, valid, o2) * w2);
        } else {
            if (st->glitch_cnt == 0u) {
                uint32_t gl = 600u + (uint32_t)((v16_noise(&st->rng) * 0.5f + 0.5f) * 3000.0f);
                st->glitch_half = (gl >> 1) + 1u;
                st->glitch_pos = st->glitch_half - 1u;
                st->glitch_base = (uint32_t)sd;
                st->glitch_cnt = gl;
            }
            st->glitch_cnt--;
            if (st->glitch_pos == 0u) st->glitch_pos = st->glitch_half - 1u;
            else st->glitch_pos--;
            float gd = (float)(st->glitch_base + st->glitch_pos);
            rd_l = v16_read_ring_lin_valid(st->buf_l, V16_LFD_LEN, wr, valid, gd + mod);
            rd_r = v16_read_ring_lin_valid(st->buf_r, V16_LFD_LEN, wr, valid, gd - mod);
        }

        st->fb_lp_l += (rd_l - st->fb_lp_l) * lp_c;
        st->fb_lp_r += (rd_r - st->fb_lp_r) * lp_c;
        float fl = v16_dc(v16_tanh(xl + st->fb_lp_l * fb), &st->dc_xl, &st->dc_yl);
        float fr = v16_dc(v16_tanh(xr + st->fb_lp_r * fb), &st->dc_xr, &st->dc_yr);
        st->buf_l[wr] = v16_f2q15(fl);
        st->buf_r[wr] = v16_f2q15(fr);
        if (++wr >= V16_LFD_LEN) wr = 0u;
        if (valid < V16_LFD_LEN) valid++;

        l[i] = xl * (1.0f - mix) + v16_tanh(rd_l) * mix;
        r[i] = xr * (1.0f - mix) + v16_tanh(rd_r) * mix;
    }
    if (v16_abs(mix_tgt - mix) < 1e-5f) mix = mix_tgt;
    st->mix_slew = mix;
    st->wr = wr;
    st->valid = valid;
    st->smooth_dly = sd;
    st->lfo_ph = lfo_ph;
}

/* -------------------------------------------------------------------------
 * 10. Lo-Fi Reverb (FXCAT_EXT, sub 4)
 *     p0=Decay(0.4..10 s), p1=Warp/Flutter, p2=Crush/Grit, p3=Mix (log taper),
 *     ext[0]=Pre-delay (0..120 ms); another one: a second read head fades in
 * ------------------------------------------------------------------------- */
V16_INLINE float v16_lfr_pre(uint8_t cc) {
    const float ms = ((float)(cc & 0x7Fu) * (1.0f / 127.0f)) * 118.0f;
    return v16_clamp(ms * 48.0f, 1.0f, (float)(V16_LFR_PD_LEN - 2u));
}

COLD_TEXT void fx_v16_process_lofi_reverb(int sidx, float l[DSP_MAX_BLOCK_SIZE], float r[DSP_MAX_BLOCK_SIZE], const fx_run_t *b) {
    int inst = v16_pick_inst(V16_POOL_LOFI_REV, sidx);
    if (inst < 0 || !b) return;
    v16_lfr_st_t *st = &g_v16->lfr[inst];
    float dec_n = b->k[0] * (1.0f / 127.0f);
    float t60_s = 0.4f + dec_n * 9.6f;
    float fb = v16_clamp(v16_exp2(-0.55985f / t60_s), 0.25f, 0.975f);
    float warp = b->k[1] * (1.0f / 127.0f);
    float crush = b->k[2] * (1.0f / 127.0f);
    const float mix_tgt = v16_mix_gain(b->k[3], g_v16->preset_flags);
    float mix = st->mix_primed ? st->mix_slew : mix_tgt;
    st->mix_primed = 1u;
    float w[DSP_MAX_BLOCK_SIZE];
    const int going = v16_go_over(&st->pre, g_v16->ext_p[sidx][0], w);
    const float pd_s = v16_lfr_pre(st->pre.at), pd_to = v16_lfr_pre(st->pre.to);
    float damp = 0.72f - crush * 0.45f;
    float lfo_inc = (0.4f + warp * 2.4f) * V16_INV_SR;
    float sr_inc = 0.25f + (1.0f - crush) * 0.70f;

    int16_t *dl[4] = { st->d0_l, st->d1_l, st->d2_l, st->d3_l };
    int16_t *dr[4] = { st->d0_r, st->d1_r, st->d2_r, st->d3_r };

    uint32_t pd_p = st->pd_p;
    float lfo_ph = st->lfo_ph;
    for (int i = 0; i < DSP_BLOCK_SIZE; i++) {
        mix += 0.008f * (mix_tgt - mix);
        float xl = v16_san(l[i]);
        float xr = v16_san(r[i]);
        st->pd_l[pd_p] = v16_f2q15(xl);
        st->pd_r[pd_p] = v16_f2q15(xr);
        if (++pd_p >= V16_LFR_PD_LEN) pd_p = 0u;
        float pl = v16_read_ring_lin(st->pd_l, V16_LFR_PD_LEN, pd_p, pd_s);
        float pr = v16_read_ring_lin(st->pd_r, V16_LFR_PD_LEN, pd_p, pd_s);
        if (going) {
            pl = v16_between(pl, v16_read_ring_lin(st->pd_l, V16_LFR_PD_LEN, pd_p, pd_to), w[i]);
            pr = v16_between(pr, v16_read_ring_lin(st->pd_r, V16_LFR_PD_LEN, pd_p, pd_to), w[i]);
        }

        /* 2 input allpass diffusers with independent L/R positions */
        pl = v16_allpass_step(st->ap0_l, V16_LFR_AP0, &st->ap_pl[0], pl, 0.55f);
        pl = v16_allpass_step(st->ap1_l, V16_LFR_AP1, &st->ap_pl[1], pl, 0.50f);
        pr = v16_allpass_step(st->ap0_r, V16_LFR_AP0, &st->ap_pr[0], pr, 0.55f);
        pr = v16_allpass_step(st->ap1_r, V16_LFR_AP1, &st->ap_pr[1], pr, 0.50f);

        lfo_ph += lfo_inc;
        if (lfo_ph >= 1.0f) lfo_ph -= 1.0f;
        float mod = v16_sin01(lfo_ph) * warp * 0.03f;
        float ol[4], or_[4];
        float sum_l = 0.0f, sum_r = 0.0f;
        for (int k = 0; k < 4; k++) {
            float sl = v16_q152f(dl[k][st->d_pl[k]]);
            float sr = v16_q152f(dr[k][st->d_pr[k]]);
            st->damp_l[k] += (sl - st->damp_l[k]) * damp;
            st->damp_r[k] += (sr - st->damp_r[k]) * damp;
            ol[k] = v16_san(st->damp_l[k]);
            or_[k] = v16_san(st->damp_r[k]);
            sum_l += ol[k];
            sum_r += or_[k];
        }
        float hl = sum_l * 0.5f, hr = sum_r * 0.5f;
        for (int k = 0; k < 4; k++) {
            float m = (k & 1) ? mod : -mod;
            float nl = (ol[k] - hl) * (fb + m) + pl * 0.35f;
            float nr = (or_[k] - hr) * (fb - m) + pr * 0.35f;
            uint32_t ll = k_lfr_dlen_l[k];
            uint32_t lr = ll + V16_LFR_R_OFF;
            uint32_t p_l = st->d_pl[k];
            uint32_t p_r = st->d_pr[k];
            dl[k][p_l] = v16_f2q15(v16_tanh(nl));
            dr[k][p_r] = v16_f2q15(v16_tanh(nr));
            if (++p_l >= ll) p_l = 0u;
            if (++p_r >= lr) p_r = 0u;
            st->d_pl[k] = p_l;
            st->d_pr[k] = p_r;
        }

        float wet_l = (ol[0] + ol[1] - ol[2] + ol[3]) * 0.42f;
        float wet_r = (or_[0] - or_[1] + or_[2] + or_[3]) * 0.42f;
        if (crush > 0.05f) {
            st->sr_ph += sr_inc;
            if (st->sr_ph >= 1.0f) {
                st->sr_ph -= 1.0f;
                st->hold_l = wet_l;
                st->hold_r = wet_r;
            }
            wet_l = wet_l * (1.0f - crush) + st->hold_l * crush;
            wet_r = wet_r * (1.0f - crush) + st->hold_r * crush;
        }
        wet_l = v16_tanh(v16_dc(wet_l, &st->dc_xl, &st->dc_yl));
        wet_r = v16_tanh(v16_dc(wet_r, &st->dc_xr, &st->dc_yr));
        l[i] = xl * (1.0f - mix) + wet_l * mix;
        r[i] = xr * (1.0f - mix) + wet_r * mix;
    }
    if (v16_abs(mix_tgt - mix) < 1e-5f) mix = mix_tgt;
    st->mix_slew = mix;
    st->pd_p = pd_p;
    st->lfo_ph = lfo_ph;
}

/* -------------------------------------------------------------------------
 * 11. Sympathetic String Resonator (FXCAT_EXT, sub 5)
 *     p0=Decay, p1=Root Note (C2..B3), p2=Damping, p3=Mix,
 *     ext[0]=Chord Voicing (0..5)
 *     Another root or chord: the strings are muted for V16_RES_MUTE_S, tuned, and let go again. Tuned
 *     while they ring they would click, and the click would ring on.
 *     Inverted loop: outer s=0..5, inner i=0..47 for cache & register locality.
 * ------------------------------------------------------------------------- */
#define V16_RES_MUTE_S 0.006f

COLD_TEXT void fx_v16_process_resonator(int sidx, float l[DSP_MAX_BLOCK_SIZE], float r[DSP_MAX_BLOCK_SIZE], const fx_run_t *b) {
    int inst = v16_pick_inst(V16_POOL_RESONATOR, sidx);
    if (inst < 0 || !b) return;
    v16_res_st_t *st = &g_v16->res[inst];
    float dec_n = b->k[0] * (1.0f / 127.0f);
    float fb = 0.75f + dec_n * 0.244f;
    if (fb > 0.995f) fb = 0.995f;
    uint32_t note = ((uint32_t)(b->p[1] & 0x7Fu) * 23u + 63u) / 127u;
    if (note > 23u) note = 23u;
    float damp = 0.15f + (1.0f - b->k[2] * (1.0f / 127.0f)) * 0.72f;
    float mix = b->k[3] * (1.0f / 127.0f);
    uint8_t chord = g_v16->ext_p[sidx][0];
    if (chord > 5u) chord = 0u;

    float ring = v16_clamp(st->ring, 0.0f, 1.0f);
    if (ring == 0.0f) {
        st->note = (uint8_t)note;
        st->chord = chord;
    }
    int retune = st->note != note || st->chord != chord;
    const float step = (retune ? -1.0f : 1.0f) / (V16_RES_MUTE_S * V16_SR);
    float g[DSP_MAX_BLOCK_SIZE]; /* an S-curve: no corner to hear */
    for (int i = 0; i < DSP_BLOCK_SIZE; i++) {
        ring = v16_clamp(ring + step, 0.0f, 1.0f);
        g[i] = ring * ring * (3.0f - 2.0f * ring);
    }
    st->ring = ring;

    float base_hz = k_res_root_hz[st->note];
    float sum_l[DSP_MAX_BLOCK_SIZE], sum_r[DSP_MAX_BLOCK_SIZE];
    for (int i = 0; i < DSP_BLOCK_SIZE; i++) {
        sum_l[i] = 0.0f;
        sum_r[i] = 0.0f;
    }

    for (int s = 0; s < V16_RES_STRINGS; s++) {
        float freq = base_hz * v16_exp2((float)k_res_chords[st->chord][s] * (1.0f / 12.0f));
        float dly = v16_clamp(V16_SR / freq, 8.0f, (float)(V16_RES_MAX_LEN - 4u));
        uint32_t id_s = (uint32_t)dly;
        float frac_s = dly - (float)id_s;
        uint32_t wr = st->wr[s];
        float lp_l = v16_san(st->lp_l[s]);
        float lp_r = v16_san(st->lp_r[s]);
        int16_t *bl = st->buf_l[s];
        int16_t *br = st->buf_r[s];

        for (int i = 0; i < DSP_BLOCK_SIZE; i++) {
            float xl = v16_san(l[i]);
            float xr = v16_san(r[i]);
            uint32_t i0 = (wr - 1u - id_s) & V16_RES_MASK;
            uint32_t i1 = (i0 - 1u) & V16_RES_MASK;
            float sl0 = v16_q152f(bl[i0]);
            float sl1 = v16_q152f(bl[i1]);
            float sr0 = v16_q152f(br[i0]);
            float sr1 = v16_q152f(br[i1]);
            float dl = (sl0 + (sl1 - sl0) * frac_s) * g[i];
            float dr = (sr0 + (sr1 - sr0) * frac_s) * g[i];
            lp_l += (dl - lp_l) * damp;
            lp_r += (dr - lp_r) * damp;
            bl[wr] = v16_f2q15(v16_tanh(xl * 0.18f + lp_l * fb));
            br[wr] = v16_f2q15(v16_tanh(xr * 0.18f + lp_r * fb));
            wr = (wr + 1u) & V16_RES_MASK;
            sum_l[i] += dl;
            sum_r[i] += dr;
        }
        st->wr[s] = wr;
        st->lp_l[s] = lp_l;
        st->lp_r[s] = lp_r;
    }

    for (int i = 0; i < DSP_BLOCK_SIZE; i++) {
        float xl = v16_san(l[i]);
        float xr = v16_san(r[i]);
        float out_l = v16_dc(sum_l[i] * (1.0f / 3.2f), &st->dc_xl, &st->dc_yl);
        float out_r = v16_dc(sum_r[i] * (1.0f / 3.2f), &st->dc_xr, &st->dc_yr);
        l[i] = xl * (1.0f - mix) + v16_tanh(out_l) * mix;
        r[i] = xr * (1.0f - mix) + v16_tanh(out_r) * mix;
    }
}

/* -------------------------------------------------------------------------
 * 12. Internal FX Feedback Looper (FXCAT_EXT, sub 6)
 *     p0=Feedback(0..100%), p1=Loop Time(2..500 ms log), p2=Filter/Drive,
 *     p3=Mix, ext[0]=Mode (0=Warm Tape FB, 1=Inverted Hollow, 2=Resonant Chaos)
 *     Mandatory safety chain inside loop AND at output:
 *       DC blocker (0.995) + rational tanh + hard clamp [-0.95, +0.95] + NaN guard
 * ------------------------------------------------------------------------- */
typedef struct {
    float q, drv, pol, bp; /* resonance, drive, polarity and how much of the band-pass goes round */
} v16_fbl_mode_t;

V16_LOCAL_OS v16_fbl_mode_t v16_fbl_mode(uint8_t mode, float flt_n) {
    v16_fbl_mode_t m;
    m.q   = (mode == 2u) ? 0.25f : 0.65f;
    m.drv = 1.0f + flt_n * ((mode == 2u) ? 2.5f : 1.5f);
    m.pol = (mode == 1u) ? -1.0f : 1.0f;
    m.bp  = (mode == 2u) ? 0.35f : 0.0f;
    return m;
}

V16_COLD_OS void fx_v16_process_fb_looper(int sidx, float l[DSP_MAX_BLOCK_SIZE], float r[DSP_MAX_BLOCK_SIZE], const fx_run_t *b) {
    int inst = v16_pick_inst(V16_POOL_FB_LOOPER, sidx);
    if (inst < 0 || !b) return;
    v16_fbl_st_t *st = &g_v16->fbl[inst];
    float fb_n = b->k[0] * (1.0f / 127.0f);
    float fb = fb_n * 0.99f;
    float t_n = b->k[1] * (1.0f / 127.0f);
    float len_ms = 2.0f * v16_exp2(t_n * 7.965f);
    float target_len = v16_clamp(len_ms * 48.0f, 96.0f, (float)(V16_FBL_LEN - 4u));
    float flt_n = b->k[2] * (1.0f / 127.0f);
    float mix = b->k[3] * (1.0f / 127.0f);
    uint8_t mode = g_v16->ext_p[sidx][0];
    if (mode > 2u) mode = 0u;

    float fc_hz = 250.0f * v16_exp2(flt_n * 4.9f);
    float f = v16_clamp(V16_TWO_PI * fc_hz * V16_INV_SR, 0.02f, 0.55f);
    float w[DSP_MAX_BLOCK_SIZE];
    const int going = v16_go_over(&st->mode, mode, w);
    const v16_fbl_mode_t at = v16_fbl_mode(st->mode.at, flt_n), to = v16_fbl_mode(st->mode.to, flt_n);
    float q = at.q, drv = at.drv, pol = at.pol, bp = at.bp;

    uint32_t wr = st->wr;
    uint32_t valid = st->valid;
    float sl = v16_san(st->smooth_len);
    for (int i = 0; i < DSP_BLOCK_SIZE; i++) {
        float xl = v16_san(l[i]);
        float xr = v16_san(r[i]);
        if (going) {
            q   = v16_between(at.q, to.q, w[i]);
            drv = v16_between(at.drv, to.drv, w[i]);
            pol = v16_between(at.pol, to.pol, w[i]);
            bp  = v16_between(at.bp, to.bp, w[i]);
        }
        sl += (target_len - sl) * 0.004f;
        float rd_l = v16_read_ring_lin_valid(st->buf_l, V16_FBL_LEN, wr, valid, sl);
        float rd_r = v16_read_ring_lin_valid(st->buf_r, V16_FBL_LEN, wr, valid, sl);

        float sum_l = xl + rd_l * fb * pol;
        float sum_r = xr + rd_r * fb * pol;

        float hpl = sum_l - st->svf_lp_l - q * st->svf_bp_l;
        st->svf_bp_l = v16_san(st->svf_bp_l + f * hpl);
        st->svf_lp_l = v16_san(st->svf_lp_l + f * st->svf_bp_l);
        float hpr = sum_r - st->svf_lp_r - q * st->svf_bp_r;
        st->svf_bp_r = v16_san(st->svf_bp_r + f * hpr);
        st->svf_lp_r = v16_san(st->svf_lp_r + f * st->svf_bp_r);

        float fb_l = st->svf_lp_l + bp * st->svf_bp_l;
        float fb_r = st->svf_lp_r + bp * st->svf_bp_r;

        fb_l = v16_clamp(v16_tanh(v16_dc(fb_l, &st->dc_in_xl, &st->dc_in_yl) * drv), -0.95f, 0.95f);
        fb_r = v16_clamp(v16_tanh(v16_dc(fb_r, &st->dc_in_xr, &st->dc_in_yr) * drv), -0.95f, 0.95f);

        st->buf_l[wr] = v16_f2q15(fb_l);
        st->buf_r[wr] = v16_f2q15(fb_r);
        if (++wr >= V16_FBL_LEN) wr = 0u;
        if (valid < V16_FBL_LEN) valid++;

        float out_l = xl * (1.0f - mix) + rd_l * mix;
        float out_r = xr * (1.0f - mix) + rd_r * mix;
        out_l = v16_clamp(v16_tanh(v16_dc(out_l, &st->dc_out_xl, &st->dc_out_yl)), -0.95f, 0.95f);
        out_r = v16_clamp(v16_tanh(v16_dc(out_r, &st->dc_out_xr, &st->dc_out_yr)), -0.95f, 0.95f);
        l[i] = v16_san(out_l);
        r[i] = v16_san(out_r);
    }
    st->wr = wr;
    st->valid = valid;
    st->smooth_len = sl;
}

V16_INLINE float v16_approach(float v, float target, float step) {
    float d = target - v;
    if (d > step) return v + step;
    if (d < -step) return v - step;
    return target;
}

V16_INLINE float v16_unit_f(float k) {
    float v = v16_clamp(k, 0.0f, 127.0f);
    if (v <= 64.0f) return v * (0.5f / 64.0f);
    return 0.5f + (v - 64.0f) * (0.5f / 63.0f);
}

V16_INLINE float v16_unit_cc(uint8_t cc) {
    return v16_unit_f((float)(cc & 0x7Fu));
}

V16_INLINE float v16_expander_width_f(float k) {
    float v = v16_clamp(k, 0.0f, 127.0f);
    if (v <= 42.0f) return v * (1.0f / 42.0f);
    if (v <= 85.0f) return 1.0f + (v - 42.0f) * (1.0f / 43.0f);
    return 2.0f + (v - 85.0f) * (1.0f / 42.0f);
}

V16_INLINE float v16_expander_width_cc(uint8_t cc) {
    return v16_expander_width_f((float)(cc & 0x7Fu));
}

V16_INLINE float v16_flush_denorm(float x) {
    union { float f; uint32_t u; } v = { x };
    uint32_t exp = v.u & 0x7F800000u;
    if (exp == 0x7F800000u || exp == 0u) return 0.0f;
    return (v16_abs(x) < 1e-24f) ? 0.0f : x;
}

V16_INLINE void v16_sin_cos_pos(float w, float *out_s, float *out_c) {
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

V16_HELPER v16_biquad_c_t v16_stereo_biquad(float hz, int highpass) {
    hz = v16_clamp(hz, 10.0f, 22000.0f);
    float s, c;
    v16_sin_cos_pos(V16_TWO_PI * hz * V16_INV_SR, &s, &c);
    float alpha = s * (1.0f / (2.0f * 0.707f));
    float norm  = 1.0f / (1.0f + alpha);
    float b0    = 0.5f * (highpass ? (1.0f + c) : (1.0f - c)) * norm;
    v16_biquad_c_t out;
    out.b0 = b0;
    out.b1 = (highpass ? -2.0f : 2.0f) * b0;
    out.b2 = b0;
    out.a1 = -2.0f * c * norm;
    out.a2 = (1.0f - alpha) * norm;
    return out;
}

V16_HELPER float v16_biquad_tick(v16_biquad_st_t *s, float x, const v16_biquad_c_t *c) {
    float y = v16_san(c->b0 * x + c->b1 * s->x1 + c->b2 * s->x2 - c->a1 * s->y1 - c->a2 * s->y2);
    s->x2 = s->x1;
    s->x1 = x;
    s->y2 = s->y1;
    s->y1 = y;
    return y;
}

V16_INLINE float v16_sqrtf(float x) {
    if (x <= 0.0f) return 0.0f;
#if defined(__arm__) && defined(__VFP_FP__) && !defined(__SOFTFP__)
    float r;
    __asm__("vsqrt.f32 %0, %1" : "=t"(r) : "t"(x));
    return r;
#else
    return __builtin_sqrtf(x);
#endif
}

V16_INLINE float v16_stereo_hicut(float norm) {
    return v16_sqrtf(v16_clamp(norm, 0.0f, 1.0f));
}

V16_INLINE void v16_expander_weights(float w, float *out_a, float *out_b) {
    if (w <= 1.0f) {
        *out_a = 0.5f * (1.0f + w);
        *out_b = 0.5f * (1.0f - w);
        return;
    }
    float ex = w - 1.0f;
    float mid_g = 1.0f / (1.0f + 0.08f * ex);
    float side_g = 1.0f + 0.80f * ex;
    *out_a = 0.5f * (mid_g + side_g);
    *out_b = 0.5f * (mid_g - side_g);
}

V16_COLD_OS void fx_v16_process_modern_stereo(int sidx, float l[DSP_MAX_BLOCK_SIZE], float r[DSP_MAX_BLOCK_SIZE], const fx_run_t *b) {
    if (!g_v16 || !v16_slot_ok(sidx) || !b) return;
    g_v16->dirty_mask |= V16_DIRTY_SLOT(V16_REG_MOD_STEREO);
    v16_mod_stereo_st_t *st = &g_v16->mod_stereo[sidx];

    float w_norm  = v16_unit_f(b->k[0]);
    float d_tgt   = v16_unit_f(b->k[1]);
    float lo_tgt  = v16_unit_f(b->k[2]);
    float hi_tgt  = v16_stereo_hicut(v16_unit_f(b->k[3]));
    float tap_tgt = 96.0f + 864.0f * w_norm;

    if (!st->inited) {
        st->tap    = tap_tgt;
        st->depth  = d_tgt;
        st->low    = lo_tgt;
        st->high   = hi_tgt;
        st->hp_c   = v16_stereo_biquad(20.0f + 380.0f * lo_tgt, 1);
        st->lp_c   = v16_stereo_biquad(2000.0f + 18000.0f * (1.0f - hi_tgt), 0);
        st->inited = 1u;
    }

    float tap_step    = v16_abs(tap_tgt - st->tap) * 0.00025f;
    if (tap_step < 0.001f) tap_step = 0.001f;
    const float pstep = 0.0001f;
    const float pstep_blk = pstep * (float)DSP_BLOCK_SIZE;
    if (st->low != lo_tgt) {
        st->low  = v16_approach(st->low, lo_tgt, pstep_blk);
        st->hp_c = v16_stereo_biquad(20.0f + 380.0f * st->low, 1);
    }
    if (st->high != hi_tgt) {
        st->high = v16_approach(st->high, hi_tgt, pstep_blk);
        st->lp_c = v16_stereo_biquad(2000.0f + 18000.0f * (1.0f - st->high), 0);
    }
    uint32_t wr = st->wr;

    for (int i = 0; i < DSP_BLOCK_SIZE; i++) {
        st->tap   = v16_approach(st->tap, tap_tgt, tap_step);
        st->depth = v16_approach(st->depth, d_tgt, pstep);

        float xl = v16_san(l[i]);
        float xr = v16_san(r[i]);
        st->buf_l[wr] = xl;
        st->buf_r[wr] = xr;

        uint32_t whole = (uint32_t)st->tap;
        float frac     = st->tap - (float)whole;
        uint32_t newer = (wr - whole) & V16_STEREO_MASK;
        uint32_t older = (newer - 1u) & V16_STEREO_MASK;
        wr = (wr + 1u) & V16_STEREO_MASK;

        float dl = (1.0f - frac) * st->buf_l[newer] + frac * st->buf_l[older];
        float dr = (1.0f - frac) * st->buf_r[newer] + frac * st->buf_r[older];

        float wet_l = v16_biquad_tick(&st->hp_l, v16_biquad_tick(&st->lp_l, dl, &st->lp_c), &st->hp_c);
        float wet_r = v16_biquad_tick(&st->hp_r, v16_biquad_tick(&st->lp_r, dr, &st->lp_c), &st->hp_c);

        l[i] = v16_san(xl - st->depth * wet_l);
        r[i] = v16_san(xr + st->depth * wet_r);
    }
    st->wr = wr;
}

V16_COLD_OS void fx_v16_process_classic_stereo(int sidx, float l[DSP_MAX_BLOCK_SIZE], float r[DSP_MAX_BLOCK_SIZE], const fx_run_t *b) {
    if (!g_v16 || !v16_slot_ok(sidx) || !b) return;
    g_v16->dirty_mask |= V16_DIRTY_SLOT(V16_REG_CLS_STEREO);
    v16_cls_stereo_st_t *st = &g_v16->cls_stereo[sidx];

    float w_norm    = v16_unit_f(b->k[0]);
    uint32_t pol    = ((uint32_t)(b->p[1] & 0x7Fu) * 3u + 63u) / 127u;
    if (pol > 3u) pol = 3u;
    float del_tgt   = v16_unit_f(b->k[2]);
    float dir_tgt   = v16_unit_f(b->k[3]);
    float tap_tgt   = 960.0f * w_norm;
    float a_sign_t  = (pol & 1u) ? -1.0f : 1.0f;
    float b_sign_t  = (pol & 2u) ? -1.0f : 1.0f;

    if (!st->inited) {
        st->tap          = tap_tgt;
        st->delayed_gain = del_tgt;
        st->direct_gain  = dir_tgt;
        st->a_sign       = a_sign_t;
        st->b_sign       = b_sign_t;
        st->inited       = 1u;
    }

    float tap_step    = v16_abs(tap_tgt - st->tap) * 0.00025f;
    if (tap_step < 0.001f) tap_step = 0.001f;
    const float pstep = 0.0001f;
    const float sstep = 1.0f / 240.0f;
    uint32_t wr = st->wr;

    for (int i = 0; i < DSP_BLOCK_SIZE; i++) {
        st->tap          = v16_approach(st->tap, tap_tgt, tap_step);
        st->delayed_gain = v16_approach(st->delayed_gain, del_tgt, pstep);
        st->direct_gain  = v16_approach(st->direct_gain, dir_tgt, pstep);
        st->a_sign       = v16_approach(st->a_sign, a_sign_t, sstep);
        st->b_sign       = v16_approach(st->b_sign, b_sign_t, sstep);

        float xl = v16_san(l[i]);
        float xr = v16_san(r[i]);
        st->buf_l[wr] = xl;

        uint32_t whole = (uint32_t)st->tap;
        float frac     = st->tap - (float)whole;
        uint32_t newer = (wr - whole) & V16_STEREO_MASK;
        uint32_t older = (newer - 1u) & V16_STEREO_MASK;
        wr = (wr + 1u) & V16_STEREO_MASK;

        float dl = (1.0f - frac) * st->buf_l[newer] + frac * st->buf_l[older];
        l[i] = v16_san(2.0f * st->delayed_gain * st->a_sign * dl);
        r[i] = v16_san(2.0f * st->direct_gain  * st->b_sign * xr);
    }
    st->wr = wr;
}

V16_COLD_OS void fx_v16_process_stereo_expander(int sidx, float l[DSP_MAX_BLOCK_SIZE], float r[DSP_MAX_BLOCK_SIZE], const fx_run_t *b) {
    if (!g_v16 || !v16_slot_ok(sidx) || !b) return;
    g_v16->dirty_mask |= V16_DIRTY_SLOT(V16_REG_EXPANDER);
    v16_expander_st_t *st = &g_v16->expander[sidx];

    float w_tgt = v16_expander_width_f(b->k[0]);

    if (!st->inited) {
        st->width = w_tgt;
        v16_expander_weights(w_tgt, &st->wa, &st->wb);
        st->inited = 1u;
    }

    const float wstep = 0.002f;

    for (int i = 0; i < DSP_BLOCK_SIZE; i++) {
        if (st->width != w_tgt) {
            st->width = v16_approach(st->width, w_tgt, wstep);
            v16_expander_weights(st->width, &st->wa, &st->wb);
        }

        float xl = v16_san(l[i]);
        float xr = v16_san(r[i]);
        l[i] = v16_san(st->wa * xl + st->wb * xr);
        r[i] = v16_san(st->wa * xr + st->wb * xl);
    }
}

/* -------------------------------------------------------------------------
 * 16. Attack Doubler (FXCAT_EXT, sub 7)
 * ------------------------------------------------------------------------- */

COLD_RODATA static const float k_dbl_gf[7] = {
    0.0013072863f, 0.0026111642f, 0.0052087625f, 0.010363825f,
    0.020517242f,  0.040226430f,  0.040226430f
};
COLD_RODATA static const float k_dbl_af[7] = {
    0.99738543f, 0.99477767f, 0.98958247f, 0.97927235f,
    0.95896552f, 0.91954714f, 0.91954714f
};
COLD_RODATA static const float k_dbl_gs[7] = {
    0.00032714223f, 0.00065407058f, 0.0013072863f, 0.0026111642f,
    0.0052087625f,  0.010363825f,   0.010363825f
};
COLD_RODATA static const float k_dbl_as[7] = {
    0.99934572f, 0.99869186f, 0.99738543f, 0.99477767f,
    0.98958247f, 0.97927235f, 0.97927235f
};

V16_INLINE int32_t v16_mod(int32_t v, int32_t m) {
    int32_t r = v % m;
    return (r < 0) ? (r + m) : r;
}

V16_INLINE int32_t v16_iabs(int32_t v) {
    return (v < 0) ? -v : v;
}

V16_INLINE float v16_dbl_rand_u01(uint32_t *rng) {
    uint32_t s = *rng;
    if (s == 0u) s = 0x6D2B79F5u;
    s ^= s << 13;
    s ^= s >> 17;
    s ^= s << 5;
    *rng = s;
    return (float)(s >> 8) * (1.0f / 16777216.0f);
}

V16_HELPER float v16_dbl_band_smooth(v16_doubler_st_t *st, int band, const float *x, int n) {
    float zf = st->sm_zf[band];
    float zs = st->sm_zs[band];
    float gf = k_dbl_gf[band];
    float af = k_dbl_af[band];
    float gs = k_dbl_gs[band];
    float as = k_dbl_as[band];
    int cascade = (band < 6);
    float last_f = 0.0f;
    float last_s = 0.0f;
    for (int idx = 0; idx < n; idx++) {
        float x2   = x[idx] * x[idx];
        float wf   = zf * af + x2;
        float yf   = (wf + zf) * gf;
        zf         = wf;
        float s_in = cascade ? yf : x2;
        float ws   = zs * as + s_in;
        float ys   = (ws + zs) * gs;
        zs         = ws;
        last_f     = yf;
        last_s     = ys;
    }
    st->sm_zf[band] = v16_flush_denorm(zf);
    st->sm_zs[band] = v16_flush_denorm(zs);
    float denom = last_f + last_s;
    if (denom < 1e-12f) denom = 1e-12f;
    return (last_f - last_s) / denom;
}

V16_LOCAL_OS int v16_dbl_onset_process(v16_doubler_st_t *st, const float blk32[V16_DBL_BLOCK]) {
    float pe = st->power_env;
    for (int i = 0; i < V16_DBL_BLOCK; i++) {
        float x = blk32[i];
        float p = x * x;
        float a = (p > pe) ? V16_DBL_RISE_ALPHA : V16_DBL_FALL_ALPHA;
        pe      = (pe - p) * a + p;
    }
    st->power_env = v16_flush_denorm(pe);
    int above = (st->power_env > V16_DBL_POWER_FLOOR);

    float buf[V16_DBL_BLOCK];
    float lo[V16_DBL_BLOCK];
    float hi[V16_DBL_BLOCK];
    for (int i = 0; i < V16_DBL_BLOCK; i++) buf[i] = blk32[i];

    int len = V16_DBL_BLOCK;
    float score_sum = 0.0f;
    const float c1 = 1.0f / 3.0f;
    const float c2 = 2.0f / 3.0f;
    for (int stage = 0; stage < 6; stage++) {
        float s1 = st->hb_s1[stage];
        float s2 = st->hb_s2[stage];
        float s3 = st->hb_s3[stage];
        for (int idx = 0; idx < len; idx++) {
            float v      = buf[idx];
            float a      = c2 * s3 + c1 * s1;
            float t      = (v - s2) * c1;
            float b      = t + s2;
            float old_s3 = s3;
            s1           = b;
            s2           = old_s3;
            s3           = t + v;
            lo[idx]      = 0.5f * (b + a);
            hi[idx]      = 0.5f * (b - a);
        }
        st->hb_s1[stage] = v16_flush_denorm(s1);
        st->hb_s2[stage] = v16_flush_denorm(s2);
        st->hb_s3[stage] = v16_flush_denorm(s3);

        score_sum += v16_dbl_band_smooth(st, stage, hi, len);
        if (stage < 5) {
            int next_len = len >> 1;
            for (int k = 0; k < next_len; k++) buf[k] = lo[k << 1];
            len = next_len;
        } else {
            score_sum += v16_dbl_band_smooth(st, 6, lo, len);
        }
    }

    float avg = score_sum * (1.0f / 7.0f);
    int fired = 0;
    if (avg > V16_DBL_THRESHOLD && st->holdoff == 0 && above) {
        st->holdoff = V16_DBL_HOLDOFF_BLOCKS;
        fired = 1;
    }
    if (st->holdoff > 0) st->holdoff--;
    return fired;
}

V16_LOCAL_OS void v16_dbl_record_crossings(v16_doubler_st_t *st, const float blk32[V16_DBL_BLOCK]) {
    int32_t wb = st->write_pos >> 5;
    st->write_blk = wb;
    int32_t first_neg  = -1;
    int32_t first_dist = -1;
    float prev = st->prev_sample;
    int32_t pdist = st->pos_dist;
    for (int k = 0; k < V16_DBL_BLOCK; k++) {
        float x = blk32[k];
        int neg_c = (x < 0.0f && prev >= 0.0f);
        int pos_c = (x > 0.0f && prev <= 0.0f);
        prev  = x;
        pdist = pos_c ? 0 : ((pdist < V16_DBL_RING_SIZE) ? (pdist + 1) : V16_DBL_RING_SIZE);
        if (first_neg < 0 && neg_c) {
            first_neg  = k;
            first_dist = pdist;
        }
    }
    st->prev_sample = prev;
    st->pos_dist    = pdist;
    if (first_neg >= 0) {
        st->last_cross_neg = (int16_t)(-(wb + 1));
        st->cross_off[wb]  = (int16_t)first_neg;
        st->cross_dist[wb] = first_dist;
    } else {
        st->cross_off[wb]  = st->last_cross_neg;
        st->cross_dist[wb] = 100;
    }
}

V16_LOCAL_OS void v16_dbl_find_ref_crossing(v16_doubler_st_t *st, int32_t *out_delta, int32_t *out_ref_hp) {
    int32_t start_blk = st->prev_tap_pos >> 5;
    int32_t avail     = v16_mod(st->write_blk - start_blk + 1, V16_DBL_RING_BLOCKS);
    int32_t max_ahead = (st->target_off_samp >> 5) - 1;
    if (max_ahead > 7) max_ahead = 7;
    if (max_ahead < 0) max_ahead = 0;
    int32_t scan = (avail < max_ahead) ? avail : max_ahead;
    int32_t off0 = (int32_t)st->cross_off[start_blk];

    int valid0 = 0;
    int32_t cand = start_blk;
    if (off0 < 0) {
        cand = -off0 - 1;
        if (cand >= 0 && cand < V16_DBL_RING_BLOCKS) {
            int32_t r8 = v16_mod(st->write_blk - start_blk, V16_DBL_RING_BLOCKS);
            int32_t rc = v16_mod(start_blk - cand, V16_DBL_RING_BLOCKS);
            valid0 = ((r8 + rc) < V16_DBL_RING_BLOCKS) ? 1 : 0;
        }
    } else {
        valid0 = (off0 <= 31) ? 1 : 0;
        cand   = start_blk;
    }

    int32_t dist_blk = v16_mod(start_blk - cand, V16_DBL_RING_BLOCKS);
    int32_t c_hp     = (cand >= 0 && cand < V16_DBL_RING_BLOCKS) ? st->cross_dist[cand] : -1;
    int32_t best_hp  = 1;
    int32_t best_blk = start_blk;
    if (valid0 != 0 && dist_blk < 16 && c_hp > -1) {
        best_hp  = c_hp;
        best_blk = cand;
    }

    for (int32_t step = 1; step < scan; step++) {
        int32_t b  = v16_mod(start_blk + step, V16_DBL_RING_BLOCKS);
        int32_t ob = (int32_t)st->cross_off[b];
        if (ob >= 0 && ob <= 31) {
            int32_t hp = st->cross_dist[b];
            if (hp > best_hp) {
                best_hp  = hp;
                best_blk = b;
            }
        }
    }

    st->last_sel_blk = best_blk;
    *out_ref_hp      = st->cross_dist[best_blk];
    int32_t ob       = (int32_t)st->cross_off[best_blk];
    int32_t best_smp = (best_blk << 5) + ((ob >= 0 && ob < 32) ? ob : 0);
    int32_t p        = st->prev_tap_pos;
    if (p >= best_smp) {
        int32_t d_back = p - best_smp;
        int32_t d_fwd  = best_smp - p + V16_DBL_RING_SIZE;
        *out_delta     = (d_back < d_fwd) ? (best_smp - p) : (best_smp - p + V16_DBL_RING_SIZE);
    } else {
        int32_t d_fwd  = best_smp - p;
        int32_t d_back = p - best_smp + V16_DBL_RING_SIZE;
        *out_delta     = (d_fwd < d_back) ? (best_smp - p) : (best_smp - p - V16_DBL_RING_SIZE);
    }
}

V16_LOCAL_OS int32_t v16_dbl_find_target_pos(const v16_doubler_st_t *st, int32_t ref_hp, int32_t ref_off, float arg_fwd, float arg_back) {
    if (ref_off == V16_DBL_NO_CROSS) ref_off = V16_DBL_XFADE_LEN / 2;

    int32_t center = ref_off - st->target_off_samp;
    int32_t hi_lim = (ref_off < 31) ? ref_off : 31;
    int32_t lo_lim = ((ref_off > 0) ? ref_off : 0) - (V16_DBL_RING_SIZE - V16_DBL_BLOCK);
    int32_t hi_rel = center + (int32_t)(arg_back * 48.0f);
    int32_t lo_rel = center - (int32_t)(arg_fwd  * 48.0f);
    if (hi_rel > hi_lim) hi_rel = hi_lim;
    if (lo_rel < lo_lim) lo_rel = lo_lim;
    if (lo_rel > hi_rel) lo_rel = hi_rel;

    int32_t hi_pos = v16_mod(st->write_pos + hi_rel, V16_DBL_RING_SIZE);
    int32_t lo_pos = v16_mod(st->write_pos + lo_rel, V16_DBL_RING_SIZE);
    int32_t hi_blk = hi_pos >> 5;
    int32_t hi_sub = hi_pos & 31;
    int32_t lo_blk = lo_pos >> 5;
    int32_t lo_sub = lo_pos & 31;
    int32_t clamped = center;
    if (clamped > hi_rel) clamped = hi_rel;
    if (clamped < lo_rel) clamped = lo_rel;
    int32_t fb_pos = v16_mod(st->write_pos + clamped, V16_DBL_RING_SIZE);
    int32_t fb_blk = fb_pos >> 5;

    int32_t count = v16_mod(hi_blk - lo_blk, V16_DBL_RING_BLOCKS) + 1;
    int32_t best_diff = 2000;
    int32_t best_blk  = fb_blk;
    for (int32_t i = 0; i < count; i++) {
        int32_t b  = v16_mod(lo_blk + i, V16_DBL_RING_BLOCKS);
        int32_t ob = (int32_t)st->cross_off[b];
        if (ob < 0 || ob >= 32 || b == st->last_sel_blk) continue;
        if (b == lo_blk && ob < lo_sub) continue;
        if (b == hi_blk && ob > hi_sub) continue;
        int32_t diff = v16_iabs(st->cross_dist[b] - ref_hp);
        if (diff < best_diff) {
            best_diff = diff;
            best_blk  = b;
        }
    }
    if (best_diff < 2000) {
        int32_t ob = (int32_t)st->cross_off[best_blk];
        return v16_mod((best_blk << 5) + ob - ref_off, V16_DBL_RING_SIZE);
    }
    return v16_mod(fb_pos - ref_off, V16_DBL_RING_SIZE);
}

V16_LOCAL_OS void v16_dbl_retarget(v16_doubler_st_t *st, float min_delay_ms, float span_ms) {
    float u   = v16_dbl_rand_u01(&st->delay_rng);
    float nom = u * span_ms + min_delay_ms;
    if (nom > V16_DBL_MAX_DELAY_MS) nom = V16_DBL_MAX_DELAY_MS;
    float back = V16_DBL_BACK_MS;
    if (nom - back < V16_DBL_MIN_WIN_MS) {
        back = nom - V16_DBL_MIN_WIN_MS;
        if (back < 0.0f) back = 0.0f;
    }
    float factor  = ((V16_DBL_BACK_MS - back) <= 0.0f) ? 1.0f : 0.5f;
    float arg_fwd = V16_DBL_FWD_MS + 0.2f * factor * (V16_DBL_BACK_MS - back);

    st->target_off_samp = (int32_t)(nom * 48.0f);
    st->prev_tap_pos    = v16_mod(st->write_pos - st->cur_delay_samples, V16_DBL_RING_SIZE);

    int32_t ref_off = 0;
    int32_t ref_hp  = 1;
    v16_dbl_find_ref_crossing(st, &ref_off, &ref_hp);
    int32_t new_pos  = v16_dbl_find_target_pos(st, ref_hp, ref_off, arg_fwd, back);
    int32_t lag_samp = v16_mod(st->write_pos - new_pos, V16_DBL_RING_SIZE);
    if (lag_samp < 0) lag_samp = 0;
    if (lag_samp > V16_DBL_RING_SIZE - V16_DBL_BLOCK) lag_samp = V16_DBL_RING_SIZE - V16_DBL_BLOCK;

    st->old_delay_samples = st->cur_delay_samples;
    st->cur_delay_samples = lag_samp;
    st->crossfading       = 1u;
    st->xfade_pos         = 0;
    st->gain_countdown    = lag_samp - V16_DBL_PRE_ATTACK;
}

V16_LOCAL_OS void v16_dbl_step_env_block(v16_doubler_st_t *st, float *out_start, float *out_step) {
    if (st->gain_countdown > 0) {
        st->gain_countdown -= V16_DBL_BLOCK;
        if (st->gain_countdown <= 0) {
            float ug   = v16_dbl_rand_u01(&st->gain_rng);
            float peak = 1.0f + (ug - 0.5f) * V16_DBL_ENV_DEPTH;
            st->rise_step       = (peak - 1.0f) * (1.0f / (float)V16_DBL_RISE_BLOCKS);
            st->decay_step      = (1.0f - peak) * (1.0f / (float)V16_DBL_DECAY_BLOCKS);
            st->env_blocks_left = V16_DBL_RISE_BLOCKS + V16_DBL_DECAY_BLOCKS;
            st->env_cur         = 1.0f;
        }
    }
    if (st->env_blocks_left > 0) {
        float nxt = st->env_cur + ((st->env_blocks_left > V16_DBL_DECAY_BLOCKS) ? st->rise_step : st->decay_step);
        *out_start = st->env_cur;
        *out_step  = (nxt - st->env_cur) * (1.0f / (float)V16_DBL_BLOCK);
        st->env_cur = nxt;
        st->env_blocks_left--;
    } else {
        *out_start = 1.0f;
        *out_step  = 0.0f;
    }
}

V16_COLD_OS void fx_v16_process_doubler(int sidx, float l[DSP_MAX_BLOCK_SIZE], float r[DSP_MAX_BLOCK_SIZE], const float *sc, const fx_run_t *b) {
    if (!g_v16 || !v16_slot_ok(sidx) || !b) return;
    g_v16->dirty_mask |= V16_DIRTY_SLOT(V16_REG_DOUBLER);
    v16_doubler_st_t *st = &g_v16->dbl[sidx];

    float spread_ms   = 3.0f + (float)(b->p[0] & 0x7Fu) * (17.0f / 127.0f);
    float level_db    = -12.0f + (float)(b->p[1] & 0x7Fu) * (18.0f / 127.0f);
    float fx_gain_tgt = v16_exp2(level_db * 0.166096405f);
    int use_sc        = ((b->p[2] & 0x7Fu) < 64u && sc != 0);

    if (!st->inited) {
        st->delay_rng         = 0x6D2B79F5u;
        st->gain_rng          = 0x9E3779B9u;
        st->last_cross_neg    = V16_DBL_NO_CROSS;
        for (int i = 0; i < V16_DBL_RING_BLOCKS; i++) {
            st->cross_off[i] = V16_DBL_NO_CROSS;
        }
        st->cur_delay_samples = 48;
        st->old_delay_samples = 48;
        st->target_off_samp   = 10;
        st->last_sel_blk      = -1;
        st->env_blocks_left   = -1;
        st->env_cur           = 1.0f;
        st->env_sample        = 1.0f;
        st->fx_gain_cur       = fx_gain_tgt;
        st->inited            = 1u;
    }

    for (int k = 0; k < DSP_BLOCK_SIZE; k++) {
        float xl   = v16_san(l[k]);
        float xr   = v16_san(r[k]);
        float cln  = use_sc ? v16_san(sc[k]) : (0.5f * (xl + xr));
        int32_t slot = st->write_pos + st->stage_pos;

        st->ring[slot]                    = xr;
        st->stage_audio[st->stage_pos]    = xr;
        st->stage_clean[st->stage_pos]    = cln;

        int32_t rd = slot - st->cur_delay_samples;
        if (rd < 0) rd += V16_DBL_RING_SIZE;
        float s_out = st->ring[rd];
        if (st->crossfading) {
            float t = v16_clamp((float)st->xfade_pos * V16_DBL_INV_XFADE, 0.0f, 1.0f);
            int32_t old_rd = slot - st->old_delay_samples;
            if (old_rd < 0) old_rd += V16_DBL_RING_SIZE;
            float old_s = st->ring[old_rd];
            s_out = (1.0f - t) * old_s + t * s_out;
            if (++st->xfade_pos >= V16_DBL_XFADE_LEN) {
                st->xfade_pos   = 0;
                st->crossfading = 0u;
            }
        }

        if (st->stage_pos == 0) {
            float next_start = 1.0f;
            float next_step  = 0.0f;
            v16_dbl_step_env_block(st, &next_start, &next_step);
            if (next_start != 1.0f || next_step != 0.0f) {
                st->env_sample       = next_start;
                st->env_sample_step  = next_step;
                st->env_samples_left = V16_DBL_BLOCK;
            } else {
                st->env_sample       = 1.0f;
                st->env_sample_step  = 0.0f;
                st->env_samples_left = 0;
            }
        }

        float env_g = 1.0f;
        if (st->env_samples_left > 0) {
            env_g = st->env_sample;
            st->env_sample += st->env_sample_step;
            st->env_samples_left--;
        }

        st->fx_gain_cur += V16_DBL_GAIN_SMOOTH * (fx_gain_tgt - st->fx_gain_cur);
        l[k] = xl;
        r[k] = v16_san(s_out * env_g * st->fx_gain_cur);

        if (++st->stage_pos >= V16_DBL_BLOCK) {
            st->stage_pos = 0;
            int fired = v16_dbl_onset_process(st, st->stage_clean);
            v16_dbl_record_crossings(st, st->stage_audio);
            if (fired) v16_dbl_retarget(st, spread_ms, 10.0f);
            st->write_pos += V16_DBL_BLOCK;
            if (st->write_pos >= V16_DBL_RING_SIZE) st->write_pos -= V16_DBL_RING_SIZE;
            st->write_blk = st->write_pos >> 5;
        }
    }
}
