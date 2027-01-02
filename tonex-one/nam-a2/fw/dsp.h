#ifndef TONEX_DSP_H
#define TONEX_DSP_H

#include "pool_keep.h"
#include <stdint.h>
#include "dsp_block.h"
#include "cold.h"
#include "fx.h"
#include "pedal_fs.h"
#include "dyneq.h"
#include "amp_sim.h"
#include "cab_ir.h"
#include "env_trig.h"

#define DSP_NUM_SLOTS       150
#define DSP_CAP_POOL_SIZE   160
#define DSP_SLOT_MASK_WORDS 5u
#define DSP_A2LITE_WEIGHTS  1871
#define DSP_CAP_NONE        0xFFu

/* OCRAM2 address where boot loader places default a2lite.namb for Slot 0 */
#define DEFAULT_NAMB_ADDR   0x2027D000u
#define DEFAULT_NAMB_SIZE   7980u

/* Per-preset EQ block Low Cut / High Cut (see fx_set_eq_cut). */
#define EQ_CUT_MAGIC 0x43u /* 'C' */
typedef struct {
    uint8_t magic; /* EQ_CUT_MAGIC when valid */
    uint8_t lo_cc; /* 0 = off */
    uint8_t hi_cc; /* 127 = off */
    uint8_t reserved;
} eq_cut_cfg_t;

/* Per-block NAM metadata calibration & 3-mode output (FW v1.3.62):
 * Separates capture metadata gain compensation from manual Input Gain (p[0]) and Block Level (p[1]). */
#define NAM_CAL_MAGIC      0x4Eu /* 'N' */
#define NAM_CAL_WIRE_LEN   9u    /* flags + 4 x (hi7, lo7) encoded as db10 + NAM_CAL_DB10_MAX */
#define NAM_CAL_DB10_MAX   240   /* +/-24.0 dB in 0.1 dB steps */
#define NAM_OUT_RAW        0u
#define NAM_OUT_NORMALIZED 1u
#define NAM_OUT_CALIBRATED 2u

typedef struct {
    uint8_t magic;       /* NAM_CAL_MAGIC when valid */
    uint8_t flags;       /* bit0: nam1 in_cal_on, bit1: nam2 in_cal_on,
                          * bits2..3: nam1 out_mode (0..2), bits4..5: nam2 out_mode (0..2) */
    int16_t in_db10[2];  /* NAM 1/2 input calibration delta in 0.1 dB (-240..+240) */
    int16_t out_db10[2]; /* NAM 1/2 output compensation delta in 0.1 dB (-240..+240) */
} __attribute__((packed)) nam_cal_cfg_t; /* 10 bytes */

/* Per-slot extra EQ Low/High Cut records (FW v1.3.62): up to 3 additional EQ blocks beyond
 * primary FX_EQ (which stays in EQ_CUT_SLOTS + FX_TONE_SLOTS for full backwards compatibility). */
#define EQ_CUT_EXT_MAGIC    0x45u /* 'E' */
#define EQ_CUT_EXT_MAX      3u
#define EQ_CUT_EXT_WIRE_LEN (EQ_CUT_EXT_MAX * 4u) /* 3 x { blk|0x7F, lo_cc, hi_cc, slopes } = 12 B */
#define EQ_CUT_EXT_EMPTY    0x0Fu

typedef struct {
    uint8_t sidx_slopes; /* bits0..3: slot index 0..9 (0x0F=empty), bits4..5: lo_sl, bits6..7: hi_sl */
    uint8_t lo_cc;       /* 0 = off */
    uint8_t hi_cc;       /* 127 = off */
} __attribute__((packed)) eq_cut_entry_t; /* 3 bytes */

typedef struct {
    uint8_t        magic;    /* EQ_CUT_EXT_MAGIC when valid */
    uint8_t        reserved;
    eq_cut_entry_t e[EQ_CUT_EXT_MAX];
    uint8_t        pad;
} __attribute__((packed)) eq_cut_ext_t; /* 12 bytes */

/* Per-preset knob assignments: Bass, Mid, Treble, and the Main knob on both the Main and ALT
 * layers can each control a block setting instead of their built-in job (Main: Bass / Mid /
 * Treble / Volume; ALT: Gate threshold / Compressor amount / Reverb mix / Amp gain).
 * Main-knob targets are packed into the 3 trailing bytes of knob_map_t (v1.3.10+) so the 16-byte
 * flash slot stays binary-compatible with presets saved by older firmware. */
#define KNOB_COUNT        3u    /* 0 = Bass, 1 = Mid, 2 = Treble (legacy wire prefix) */
#define KNOB_ALL_COUNT    4u    /* 0 = Bass, 1 = Mid, 2 = Treble, 3 = Main */
#define KNOB_LAYERS       2u    /* 0 = Main, 1 = ALT */
#define KNOB_BUILTIN      0x7Fu /* target.block: the knob's built-in job */
#define KNOB_BLK_EXT         14u   /* virtual block for non-FX parameters (Input/Output/Split/Cab Mics/EQ) */
#define KNOB_EXT_OUT_LEVEL_L 34u   /* global Left analog output level (PARAM_OUT_LEVEL_L) */
#define KNOB_EXT_OUT_LEVEL_R 35u   /* global Right analog output level (PARAM_OUT_LEVEL_R) */
#define KNOB_EXT_COUNT       36u   /* pidx 0..35 under KNOB_BLK_EXT (33 = Scene 1..4, 34/35 = Out L/R) */
#define KNOB_MAP_MAGIC      0x4Bu /* 'K' */
#define KNOB_EXT_CTRL_MAGIC 0x45u /* 'E': ext_ctrl_packed valid (v1.4.32, #183) */
#define KNOB_MAIN_MAGIC   0x4Du /* 'M': main_packed[0..1] valid (v1.3.10+) */
#define KNOB_PACK_BUILTIN 0x7Fu /* packed 7-bit target = built-in job */
#define KNOB_MAP_WIRE     (KNOB_LAYERS * KNOB_COUNT * 2u) /* 12 bytes: Bass/Mid/Treble x 2 layers */
#define KNOB_MAP_WIRE_V2  (KNOB_LAYERS * KNOB_ALL_COUNT * 2u) /* 16 bytes: + Main x 2 layers */

typedef struct {
    uint8_t block; /* 0..FX_NUM_BLOCKS-1, or KNOB_BUILTIN */
    uint8_t pidx;  /* 0..3 */
} knob_target_t;

typedef struct {
    uint8_t       magic;                 /* KNOB_MAP_MAGIC when valid */
    knob_target_t t[KNOB_LAYERS][KNOB_COUNT];
    uint8_t       main_packed[KNOB_LAYERS]; /* (block << 2) | pidx, or KNOB_PACK_BUILTIN */
    uint8_t       main_magic;            /* KNOB_MAIN_MAGIC when main_packed is valid */
} knob_map_t; /* 16 B */

/* 2-Path Parallel Split / Merge configuration (9 bytes, stored per preset!) */
typedef struct {
    uint8_t enabled;     /* 0 = Serial (all 14 blocks in chain_order), 1 = Parallel Split (PRE -> A // B -> POST) */
    uint8_t split_type;  /* 0 = Y-Split (full signal to both), 1 = Crossover (Lows -> Path A, Highs -> Path B) */
    uint8_t xover_cc;    /* 0..127 -> 80 Hz .. 4000 Hz crossover split point */
    uint8_t level_a;     /* 0..127 Path A output level (96 = 0 dB, 127 = +6 dB) */
    uint8_t level_b;     /* 0..127 Path B output level (96 = 0 dB, 127 = +6 dB) */
    uint8_t pan_a;       /* 0..127 Path A stereo pan (0 = Hard L, 64 = Center, 127 = Hard R) */
    uint8_t pan_b;       /* 0..127 Path B stereo pan (0 = Hard L, 64 = Center, 127 = Hard R) */
    uint8_t flags;       /* bit 0 = invert_phase_b (180 deg) */
    uint8_t blend_cc;    /* 0..127 A/B Blend (0 = 100% A, 64 = 100% A + 100% B, 127 = 100% B) */
} split_cfg_t;

/* Shared NAM A2-Lite capture pool entry in OCRAM2 (0x20249000, 22 x 7516 B = ~165 KB) */
typedef struct {
    uint32_t valid;          /* 0x43415032 ("CAP2") when valid */
    char     name[24];
    float    weights[DSP_A2LITE_WEIGHTS];
} capture_pool_slot_t;

/* Compact preset metadata in OCRAM2 (0x20248000, 16 x ~172 B = ~2.7 KB) */
typedef struct {
    uint32_t    valid;        /* 0x4E414D32 ("NAM2") when valid */
    char        name[20];
    float       gain;         /* 0.0 .. 1.0 (synced with FX_NAM1 p0) */
    float       bass;         /* 0.0 .. 1.0 (synced with FX_EQ p0) */
    float       mid;          /* 0.0 .. 1.0 (synced with FX_EQ p1) */
    float       treble;       /* 0.0 .. 1.0 (synced with FX_EQ p2) */
    float       volume;       /* 0.0 .. 1.0 (master post-chain level) */
    uint8_t     color_idx;    /* 0..7 LED palette */
    uint8_t     bypass;       /* 0 = active, 1 = bypassed */
    uint8_t     route_mode;   /* 0 = stereo wet, 1 = L=wet R=dry, 2 = internal test tone -> NAM */
    uint8_t     nam1_cap_idx; /* 0..21 capture pool index for NAM 1 (0xFF = none) */
    uint8_t     nam2_cap_idx; /* 0..21 capture pool index for NAM 2 (0xFF = none) */
    uint8_t     cab1_ir_idx;  /* 0..19 IR pool index for CAB 1 custom IR (0xFF = none) */
    uint8_t     cab2_ir_idx;  /* 0..19 IR pool index for CAB 2 custom IR (0xFF = none) */
    uint8_t       chain_order[FX_NUM_BLOCKS];
    uint8_t       block_lane[FX_NUM_BLOCKS]; /* LANE_PRE / LANE_A / LANE_B / LANE_POST */
    split_cfg_t   split;
    cab_mic_cfg_t cab_mic[CAB_NUM_UNITS];    /* Dual-mic & position per Cab IR block */
    fx_block_t    fx[FX_NUM_BLOCKS];
} preset_slot_t;

/* Tempo sync of one preset (v1.3.52, tempo.h): per block, the beat division its Delay Time or Mod
 * Rate follows (TEMPO_FREE = its own p0). The BPM itself is one value for the whole pedal. */
#define TEMPO_CFG_MAGIC 0x54u /* 'T' */
typedef struct {
    uint8_t magic;
    uint8_t div[FX_NUM_BLOCKS];
    uint8_t rsv;
} tempo_cfg_t; /* 16 B */

#include "scenes.h"

typedef struct {
    float      gain;
    float      bass;
    float      mid;
    float      treble;
    float      volume;
    uint8_t    active_slot;
    uint8_t    bypass;
    uint8_t    route_mode;      /* live preset's output byte (out_route.h; v1.3.51) */
    uint8_t    color_idx;
    uint8_t    usb_reamp;       /* 0 = clean stereo USB playback to 1/4" HP, 1 = USB DI into NAM */
    uint8_t    vol_follow_knob; /* 1 = keep live volume across preset changes, 0 = recall per-preset */
    uint8_t    hp_boost_cc;     /* 0..127 -> 0.0..+12.0 dB hardware AK4619VN DAC boost */
    uint8_t    input_trim_cc;   /* 0..127 -> -15.0..+15.0 dB (64 = 0.0 dB; hybrid analog ADC + digital) */
    float      in_trim_lin;     /* residual fine digital trim multiplier after AK4619VN analog 3 dB step */
    uint8_t    stomp_mode;      /* 0 = A/B Dual (Stock default), 1 = Stomp Bypass, 2 = Extended Cycle (A/B/C...) */
    uint8_t    ab_slot_a;       /* 0..15 Slot A for A/B Dual mode */
    uint8_t    ab_slot_b;       /* 0..15 Slot B for A/B Dual mode */
    uint8_t    ext_count;       /* 2..16 number of steps in Extended Cycle mode */
    uint8_t    ext_slots[16];   /* Ordered hardware slot (0..15) for each step 0..ext_count-1 */
    uint8_t    ext_led_mode;    /* 0=Off (level meter), 1=1-of-4 + Bank Color (4/bank), 2=1-of-4 + All-4 (5/bank), 3=Binary, 4=3-light + preset colour on ALT (4/bank, v1.3.46) */
    uint8_t    ext_bank_colors[4]; /* Palette index 0..6 for Banks 1..4 */
    uint8_t    ext_step;        /* Active step index (0..ext_count-1) in Extended Cycle mode */
    uint8_t    alt_layer;       /* 0 = Main knobs (Vol/B/M/T), 1 = ALT knobs (Gain/Gate/Comp/Rev) */
    uint8_t    out_usb_g;       /* v1.3.51: Global USB mode (OUT_AMP..OUT_OFF) */
    uint8_t    out_hp_g;        /* v1.3.51: Global Headphones mode (OUT_AMP..OUT_OFF) */
    uint8_t    hp_mix_usb;      /* v1.3.51: 1 = computer playback plays on the headphones (default) */
    uint8_t    out_lim_en;      /* v1.3.60 (#46): 1 = Global stereo-linked Output Limiter enabled */
    uint8_t    out_lim_ceil_cc; /* v1.3.60 (#46): 0..127 -> -12.7..0.0 dBFS (default 117 = -1.0 dB) */
    uint8_t    out_bal_mono;    /* v1.4.43 (#202): 1 = Global TRS balanced mono on analog out (L=+S, R=-S) */
    uint8_t    out_lr_split;    /* v1.4.45 (#197): 1 = Separate global L/R analog output levels */
    uint8_t    out_level_l_cc;  /* v1.4.45 (#197): 0..127 (96 = 0.0 dB unity) */
    uint8_t    out_level_r_cc;  /* v1.4.45 (#197): 0..127 (96 = 0.0 dB unity) */
    uint8_t    test_riff;       /* v1.3.51: live-only internal test riff (was route_mode 2) */
    uint8_t    trails_en;       /* 1 = Delay & Reverb Spillover/Trails + Gapless switching (default ON) */
    uint8_t    tuner_hold_en;     /* 1 = Hold Stomp 3.0s runs stomp_hold_action (CC 31, default ON) */
    uint8_t    tuner_mute;        /* 1 = Mute guitar output while Tuner is active (CC 32, default ON) */
    uint8_t    stomp_hold_action; /* 0 = Tuner (default), 1 = Bypass (CC 34, persisted) */
    uint8_t    pb_focus;          /* 0..FX_NUM_BLOCKS-1: focused block in Mode 4 (Pedalboard Mode, CC 35) */
    uint16_t   stomp_lock_mask;   /* bit blk = preserve fx[blk].enabled across preset switches (SysEx 0x3D) */
    uint8_t    nam1_ready;        /* 1 if NAM 1 engine has a loaded capture */
    uint8_t    nam2_ready;      /* 1 if NAM 2 engine has a loaded capture */
    uint8_t    cab1_ir_ready;   /* 1 if CAB 1 has a custom .wav IR loaded */
    uint8_t    cab2_ir_ready;   /* 1 if CAB 2 has a custom .wav IR loaded */
    uint8_t    cab1_ir_long;    /* 1 if CAB 1 plays a long (2048-sample) IR (CAB 2 passes through) */
    uint8_t       chain_order[FX_NUM_BLOCKS];
    uint8_t       block_lane[FX_NUM_BLOCKS];
    split_cfg_t   split;
    cab_mic_cfg_t cab_mic[CAB_NUM_UNITS];
    eq_ext_cfg_t  eq_ext;
    knob_map_t    knobs;            /* active preset's knob assignments */
    uint8_t       ext_ctrl_magic;   /* KNOB_EXT_CTRL_MAGIC when ext_ctrl_packed is valid (#183) */
    uint8_t       ext_ctrl_packed;  /* packed knob_target_t (KNOB_PACK_BUILTIN = Master Volume) */
    uint8_t       pedal_fs_magic;   /* PEDAL_FS_MAGIC when pedal_fs is valid (v1.4.39) */
    pedal_fs_cfg_t pedal_fs;        /* full-size TONEX Pedal Stomp Mode FS A/B/C assignments */
    uint8_t       ext_fs_magic;     /* EXT_FS_MAGIC when ext_fs is valid (v1.4.41) */
    ext_fs_cfg_t  ext_fs;           /* full-size TONEX Pedal EXT CONTROL Ext FS 1/2 assignments */
    eq_cut_cfg_t  eq_cut;           /* active preset's EQ Low Cut / High Cut */
    fx_tone_cfg_t fx_tone;          /* active preset's Delay/Reverb cuts + Kill Dry + Gate Sidechain */
    mtap_cfg_t    mtap;             /* active preset's 4-Tap per-tap settings (v1.3.46) */
    tempo_cfg_t   tempo;            /* active preset's tempo sync (v1.3.52) */
    dyneq_cfg_t   dyneq;            /* active preset's Dynamic EQ 4-band config (v1.3.61) */
    nam_cal_cfg_t nam_cal;          /* active preset's per-block NAM metadata calibration (v1.3.62) */
    eq_cut_ext_t  eq_cut_ext;       /* active preset's extra per-EQ-slot HP/LP cuts (v1.3.62) */
    uint16_t      bpm_x10;          /* the pedal's tempo, BPM x 10 (Global, kept in flash; v1.3.52) */
    fx_block_t    fx[FX_NUM_BLOCKS];
    uint32_t   last_block_cycles;
    uint32_t   cpu_pct_x10;     /* e.g. 310 = 31.0% */
    float      in_peak;         /* 0.0 .. 1.0 decaying peak meter */
    float      out_peak;        /* 0.0 .. 1.0 decaying peak meter */
    uint32_t   usb_rx_frames;
    uint32_t   usb_rx_peak16;
    uint8_t    pedal_lock;      /* v1.3.74: 1 = the 4 knobs do nothing (param 44, hold ALT 3 s; persisted) */
    uint8_t    rev_ext;         /* v1.3.71: active preset's reverb extras (REV_EXT_*: Shimmer Plate interval) */
    uint16_t   preset_flags;    /* v1.6: active preset's PRESET_V2_FLAG_* */
    uint8_t    looper_pos;      /* v1.6 Usability #3: 0 = Post-Chain (default), 1 = Pre-Chain */
    uint8_t    fx_out_vol[FX_NUM_BLOCKS];    /* v1.6 #93: 0/64=0dB, 1..63=-18..0dB, 65..127=0..+12dB */
    uint8_t        fx_ext_p[FX_NUM_BLOCKS][4];   /* v1.6 #64/#77: per-block extended params */
    env_trig_cfg_t env_trig;                     /* v1.4.4: per-preset Envelope / Level Trigger */
    uint8_t    fs_mode_mask;    /* v1.6 Usability #1: bits 0..4 enabled footswitch modes (default 0x1F) */
    uint8_t    fs_mode_order[5];/* v1.6 Usability #1: permutation of 0..4 (default {0,1,2,3,4}) */
    uint8_t    stomp_hold_arg;  /* v1.6 Usability #2: arg for hold action (e.g. block 0..13 for action 5) */
    uint8_t    knob_pickup;     /* v1.4.6 (#202): 1 = opt-in Soft Parameter Takeover / Pickup mode */
    uint8_t    input_pad;       /* v1.4.6 (#209): 1 = opt-in Hardware Analog Input Pad ON */
    uint8_t    fs_trigger_mode; /* 0 = Release (default), 1 = Press (keep chords), 2 = Press (instant) */
    uint8_t    fs_active_action;/* TONEX Pedal active switch: 0 = Bypass, 1 = No Bypass, 2 = Reload */
    uint8_t    ext_cycle_bank;  /* ToneX One Cycle scope: 0 = Custom List, 1 = Current Bank (all 15), 2..14 = First N in bank */
    uint8_t    ext_ctrl_mode;   /* TONEX Pedal EXT CONTROL jack mode (EXT_JACK_*, fs_opts.h; v1.4.41) */
    uint8_t    scene_count;     /* Active preset's scene count (1..SCENE_MAX_COUNT, FW v1.4.40) */
    uint8_t    active_scene;    /* Active scene index (0..scene_count-1, FW v1.4.40) */
} dsp_state_t;

/* v1.6 Usability #1: sanitize footswitch mode mask (always >= 1 bit set in bits 0..4). */
static inline uint8_t fs_mode_mask_sanitize(uint8_t mask) {
    mask &= 0x1Fu;
    return mask ? mask : 0x1Fu;
}

/* v1.6 Usability #1: validate permutation of 0..4; fall back to {0,1,2,3,4} if invalid. */
static inline void fs_mode_order_sanitize(uint8_t out[5], const uint8_t in[5]) {
    uint8_t seen = 0u;
    int ok = 1;
    if (!in) ok = 0;
    else {
        for (int i = 0; i < 5; i++) {
            if (in[i] >= 5u || (seen & (uint8_t)(1u << in[i]))) { ok = 0; break; }
            seen |= (uint8_t)(1u << in[i]);
        }
    }
    if (ok && seen == 0x1Fu) {
        for (int i = 0; i < 5; i++) out[i] = in[i];
    } else {
        for (int i = 0; i < 5; i++) out[i] = (uint8_t)i;
    }
}

/* v1.6 Usability #1: return next enabled mode after cur_mode following order[0..4]. */
static inline uint8_t fs_mode_next(uint8_t cur_mode, uint8_t mask, const uint8_t order[5]) {
    uint8_t m = fs_mode_mask_sanitize(mask);
    uint8_t ord[5];
    fs_mode_order_sanitize(ord, order);
    int pos = -1;
    for (int i = 0; i < 5; i++) {
        if (ord[i] == cur_mode) { pos = i; break; }
    }
    for (int step = 1; step <= 5; step++) {
        int idx = (pos + step) % 5;
        uint8_t cand = ord[idx];
        if (m & (uint8_t)(1u << cand)) return cand;
    }
    return 0u;
}

void dsp_init(void);
/* Refresh cached preset_store SDRAM pointers after preset_store_load_or_migrate(). */
void dsp_sync_store_ptrs(void);
void dsp_set_draft_bits(const uint32_t bits[DSP_SLOT_MASK_WORDS]);
/* `slot` gets its first unsaved edit (its draft bit goes on). */
COLD_TEXT void dsp_unsaved_edits_begin(int slot);
void dsp_usb_out_events(uint32_t *dry, uint32_t *drop);
void dsp_usb_out_events_clear(void);

/* Load a .namb buffer into a slot's NAM unit (nam_unit: 0=NAM1, 1=NAM2) */
COLD_TEXT int  dsp_load_namb_to_slot(int slot, const void *namb_data, uint32_t namb_len, const char *name);

/* Load raw 1871 float32 weights into a slot's NAM1 (unit=0) or NAM2 (unit=1).
 * _ex returns: 0 = error, 1 = loaded new weights, 2 = unchanged (identical weights already in RAM).
 * When silent != 0, does not force FX_NAM1/2 enabled (caller applies exact FX state via cmd 0x35). */
COLD_TEXT int  dsp_load_raw_weights_unit(int slot, int nam_unit, const float *weights, int count, const char *name);
COLD_TEXT int  dsp_load_raw_weights_unit_ex(int slot, int nam_unit, const float *weights, int count, const char *name, int silent);

/* Unload/clear NAM2 on a slot */
COLD_TEXT void dsp_clear_nam2(int slot);

/* Load a 1024-sample int16 + scale custom Cab IR into a slot's CAB unit (0=CAB1, 1=CAB2) */
COLD_TEXT int  dsp_load_ir_unit_ex(int slot, int cab_unit, const int16_t pcm[CAB_IR_SAMPLES], float scale, const char *name, int silent);
/* Load a 2048-sample int16 + scale long IR into a slot's CAB 1; its second half takes the slot's
 * CAB 2 IR entry and CAB 2 passes audio through (switched off unless `silent`). */
COLD_TEXT int  dsp_load_ir_long_ex(int slot, const int16_t pcm[CAB_LONG_SAMPLES], float scale, const char *name, int silent);
COLD_TEXT void dsp_clear_ir_unit(int slot, int cab_unit);
/* 6 persistent 200 ms (9,600-sample) Acoustic IR slots (v1.4.37): store, clear, and assign to CAB 1. */
COLD_TEXT int  dsp_store_ac200_slot(int ac_slot, const int16_t pcm[CAB_AC200_SAMPLES], float scale, const char *name, int *saved_out);
COLD_TEXT int  dsp_clear_ac200_slot(int ac_slot, int *saved_out);
COLD_TEXT int  dsp_assign_ac200_to_slot(int slot, int ac_slot, int silent);

/* Switch active preset slot (loads NAM1 + optional NAM2 + custom IRs into DTCM & restores FX chain) */
COLD_TEXT int  dsp_select_slot(int slot);

/* Reload only NAM unit (0 or 1) from active slot's capture pool without touching live FX/EQ/knob/cab state. */
COLD_TEXT int  dsp_reload_live_nam_unit(int nam_unit);

/* Save current live params + FX chain + order + split into a slot */
COLD_TEXT void dsp_save_params_to_slot(int slot);

/* Like dsp_save_params_to_slot, but the slot keeps the bypass state it was saved with (auto-save:
 * stepping on bypass is not an edit of the preset). */
COLD_TEXT void dsp_save_edits_to_slot(int slot);

/* `out` = the live state with slot `slot`'s stored preset in place of the active one (sound,
 * FX chain, split, mics, EQ, knob map; engine readiness stays the live one). 0 = no such preset. */
COLD_TEXT int  dsp_slot_view(int slot, dsp_state_t *out);

/* A preset's display name (preset_slot_t.name: up to 19 characters, NUL-terminated), as the
 * controller protocol's PRESETS reports it. It starts as the name the NAM 1 capture was uploaded
 * with; the OpenRig app sets it with PRESET_SET_NAME (controller_proto.h). Saving and cloning keep
 * it, and a flash save stores it even for a slot whose other edits stay unsaved (draft).
 * dsp_slot_name: NULL for an empty slot. dsp_set_slot_name: 0 = empty slot (nothing set). */
COLD_TEXT const char *dsp_slot_name(int slot);
COLD_TEXT int  dsp_set_slot_name(int slot, const char *name);
#ifdef TONEX_PEDAL_IK129
COLD_TEXT uint8_t dsp_slot_color(int slot);
#endif

/* 1 when the live preset differs from what slot `slot` holds (sound, chain, split, mics, EQ, knob
 * assignments; bypass and, with "volume follows the knob", volume don't count): unsaved edits. */
COLD_TEXT int  dsp_live_differs_from_slot(int slot);

/* Output hold: 1 fades everything the pedal plays (1/4" DAC AND USB Audio IN) to silence in 8 ms,
 * 0 fades it back in. */
void dsp_set_output_hold(int hold);
/* 1 while output hold is requested (fading out or silent). */
int  dsp_output_hold_active(void);
/* 1 once the output is held and has reached silence. */
int  dsp_output_silent(void);
/* Resets USB audio TX/RX rings & playback priming while UAC2 is held during a flash write. */
void dsp_usb_rings_clear_for_resume(void);

/* Clone a full slot (NAM1/2 + CAB1/2 IRs + FX chain + split) on-device in <1 ms */
COLD_TEXT int  dsp_clone_slot(int src_slot, int dst_slot);

/* Empties a preset slot (v1.3.49, GitHub #26): not valid any more, so the footswitch, Cycle and
 * next / previous skip it like a slot that was never filled; its NAM / IR pool entries are free and
 * its side records (EQ, knobs, cuts, tone, 4-tap) back to defaults, so a refill starts clean.
 * 0 (nothing changed) for slot 0, which the app clones into new slots, and for the active slot. */
COLD_TEXT int  dsp_clear_slot(int slot);

/* Silently write a slot's full metadata + FX chain + order + optional split/lanes/mics without interrupting live audio.
 * If defer_live != 0, only updates SLOTS[slot] so caller can perform a single clickless dsp_select_slot(slot). */
COLD_TEXT int  dsp_write_slot_state(int slot, float gain, float bass, float mid, float treble, float volume,
                          uint8_t color_idx, uint8_t route_mode,
                          const uint8_t order[FX_NUM_BLOCKS], const fx_block_t fx[FX_NUM_BLOCKS],
                          const uint8_t *lanes_opt, const split_cfg_t *split_opt,
                          const cab_mic_cfg_t *mics_opt, int defer_live);

/* Live 2-Path Split / Merge + block lane assignment */
void dsp_set_split_cfg(const split_cfg_t *cfg, const uint8_t lanes[FX_NUM_BLOCKS]);

/* Live Cab Dual-Mic & Position config (unit: 0=CAB1, 1=CAB2) */
void dsp_set_cab_mic(int unit, const cab_mic_cfg_t *cfg);

/* The pool bytes of slot `slot`'s saved preset, pool-relative (pool_keep.h): all its records
 * except the display name (a name is stored when it is set, it is not an edit), and the capture
 * and IR pool entries its saved record in flash (pool image at QSPI `flash_pool_off`) plays.
 * Returns the number of ranges written to `out` (at most POOL_KEEP_MAX_RANGES), -1 if flash
 * couldn't be read. */
COLD_TEXT int dsp_saved_slot_ranges(int slot, uint32_t flash_pool_off, pool_range_t *out);

/* Set a slot's (0..15) or the live preset's (0x7F; also stored in the active slot, like EQ) EQ cuts. */
COLD_TEXT void dsp_set_eq_cut(int slot_or_live, uint8_t lo_cc, uint8_t hi_cc);
/* Set a slot's (0..15) or the live preset's (-1) Delay/Reverb cuts + Kill Dry + Gate Sidechain. */
COLD_TEXT void dsp_set_fx_tone(int slot_or_live, const fx_tone_cfg_t *cfg);
COLD_TEXT void dsp_set_mtap(int slot_or_live, uint8_t unit, const mtap_unit_t *u);
COLD_TEXT void dsp_get_mtap(int slot_or_live, mtap_cfg_t *out);
/* Tempo (v1.3.52). Division of `block` in slot 0..15 or the live preset (any other value). */
COLD_TEXT void dsp_set_tempo_div(int slot_or_live, uint8_t block, uint8_t div);
COLD_TEXT void dsp_set_bpm(uint16_t bpm_x10);
/* Puts every synced block of the live preset on the beat (its p0). Returns 1 when a p0 changed. */
COLD_TEXT int  dsp_tempo_apply(void);
COLD_TEXT int  dsp_tempo_tap_free(uint16_t bpm_x10); /* a tap: Delays on Free go to a quarter note */

/* Knob assignments: all built-in; validate (bad entries -> built-in); wire format (12 + 4 bytes, 7-bit). */
void knob_map_default(knob_map_t *m);
knob_target_t knob_map_get(const knob_map_t *m, uint8_t layer, uint8_t knob);
void knob_map_validate(knob_map_t *dst, const knob_map_t *src);
void knob_map_from_wire(knob_map_t *m, const uint8_t *wire, int len);
COLD_TEXT void knob_map_to_wire(const knob_map_t *m, uint8_t wire[KNOB_MAP_WIRE]);
COLD_TEXT void knob_map_main_to_wire(const knob_map_t *m, uint8_t wire[4]);
/* Set a slot's (0..15) or the live preset's (0x7F) knob assignments. */
void dsp_set_knob_map(int slot_or_live, const knob_map_t *m);

/* Pedal Bass / Mid / Treble knob (0..2) at `pos` (0..1) on a multi-band EQ (3-band parametric: the band's
 * gain; 10-band: its group of bands, moved together; `fresh` = a new turn of the knob). 0 = the EQ block
 * isn't multi-band (the knob keeps its tone-stack job). */
int  dsp_eq_knob(uint8_t knob, float pos, int fresh);
COLD_TEXT float dsp_eq_knob_current(uint8_t knob);

/* Live or per-slot 10-Band Graphic / 3- & 10-Band Parametric EQ config (slot_or_live: 0..15 or 0x7F = live) */
void dsp_set_eq_ext(int slot_or_live, const eq_ext_cfg_t *cfg);
COLD_TEXT void dsp_set_eq_ext_block(int slot_or_live, int blk, const eq_ext_cfg_t *cfg);
COLD_TEXT void dsp_get_eq_ext(int slot_or_live, int blk, eq_ext_cfg_t *out);
COLD_TEXT int  dsp_block_is_multiband_eq(const dsp_state_t *st, uint8_t blk);
COLD_TEXT void dsp_apply_eq_ext(void);
COLD_TEXT void dsp_eq_ext_save(int slot);

/* Configure Extended Cycle mode (step count 2..16, 4-LED indicator mode, 4 bank colors, ordered slots) */
COLD_TEXT void dsp_set_ext_stomp_cfg(uint8_t count, uint8_t led_mode, const uint8_t bank_colors[4], const uint8_t slots[16]);

/* Live FX chain editing */
/* A Time / Rate (p0) set by hand frees that block from the tempo (v1.3.52). */
COLD_TEXT void dsp_set_fx_param(uint8_t block, uint8_t pidx, uint8_t val);
void dsp_set_fx_enable(uint8_t block, uint8_t en);
void dsp_set_fx_model(uint8_t block, uint8_t model);
int  dsp_set_chain_order(const uint8_t order[FX_NUM_BLOCKS]);

/* Sync legacy CC 14..17 into FX_NAM1 / FX_EQ block params */
void dsp_sync_legacy_knobs_to_fx(void);

/* Set Global Guitar Input Trim (CC 25: 0..127 -> -15.0..+15.0 dB, 64 = 0.0 dB).
 * Splits gain cleanly between AK4619VN analog preamp (-6..+9 dB in 3 dB steps) & float32 fine trim! */
void dsp_set_input_trim_cc(uint8_t cc_val);
int  dsp_set_input_pad(uint8_t pad);

/* Get valid-slot bitmask (bit i = slot i has valid preset; legacy slots 0..15) */
uint16_t dsp_valid_slot_mask(void);
/* Check whether any slot (0..DSP_NUM_SLOTS-1) has a valid preset. */
int  dsp_slot_is_valid(int slot);
/* Fill 150-bit valid-slot bitmask (5 x uint32_t). */
void dsp_valid_slot_bits(uint32_t out[DSP_SLOT_MASK_WORDS]);

/* Live state pointer */
dsp_state_t *dsp_state(void);

/* Read and reset peak-hold meters since last call (for 25 fps USB MIDI meter telemetry) */
void dsp_take_peaks(float *in_pk_out, float *out_pk_out);
/* Read and reset post-block output peak-hold meters for each chain block (0..FX_NUM_BLOCKS-1). */
void dsp_take_block_peaks(float blk_pk_out[FX_NUM_BLOCKS]);
/* Global Output Limiter (v1.3.60, #46): configure and read/reset min gain (1.0 = no reduction). */
COLD_TEXT void dsp_set_out_limiter(uint8_t en, uint8_t ceil_cc);
COLD_TEXT float dsp_take_out_lim_min_g(void);

/* Dynamic EQ per-preset config & live per-band gain meters (v1.3.61, #33). */
/* Dynamic EQ: `blk` = an FX_* block (its own setting, v1.3.73, #79), or -1 = the preset's setting
 * (set: every block gets it, as editors before v1.3.73 expect). */
COLD_TEXT void dsp_set_dyneq(int slot_or_live, int blk, const dyneq_cfg_t *c);
COLD_TEXT void dsp_get_dyneq(int slot_or_live, int blk, dyneq_cfg_t *out);
COLD_TEXT int  dsp_block_is_dyneq(const dsp_state_t *st, uint8_t blk);
COLD_TEXT void dsp_apply_dyneq(void);          /* the engine plays the live preset's settings */
COLD_TEXT void dsp_dyneq_save(int slot);       /* dsp_save_params_to_slot */
COLD_TEXT void dsp_take_dyneq_meters(uint8_t out[DYNEQ_BANDS]);
COLD_TEXT void dsp_take_dyneq_block_meters(uint8_t out[FX_ASSIGNABLE_SLOTS * DYNEQ_BANDS]);

/* Per-block NAM metadata calibration & per-slot extra EQ HP/LP cuts (v1.3.62). */
COLD_TEXT void dsp_set_nam_cal(int slot_or_live, const nam_cal_cfg_t *c);
COLD_TEXT void dsp_get_nam_cal(int slot_or_live, nam_cal_cfg_t *out);
COLD_TEXT void dsp_set_eq_cut_block(int slot_or_live, uint8_t blk, uint8_t lo_cc, uint8_t hi_cc, uint8_t slopes);
COLD_TEXT void dsp_get_eq_cut_ext(int slot_or_live, eq_cut_ext_t *out);
/* Reverb extras (v1.3.71): `bits` = REV_EXT_* bits (0..15) for a slot, or the live preset (-1). */
COLD_TEXT void dsp_set_rev_ext(int slot_or_live, uint8_t bits);

/* v1.6 preset extras & global footswitch config (slot_or_live: 0..DSP_NUM_SLOTS-1 or <0 / 0x7F = live). */
COLD_TEXT void dsp_set_preset_flags(int slot_or_live, uint16_t flags);
COLD_TEXT uint16_t dsp_get_preset_flags(int slot_or_live);
COLD_TEXT void dsp_set_fx_out_vol(int slot_or_live, int blk, uint8_t vol_cc);
COLD_TEXT void dsp_get_fx_out_vol(int slot_or_live, uint8_t out[FX_NUM_BLOCKS]);
COLD_TEXT void dsp_set_fx_ext_p(int slot_or_live, uint8_t blk, const uint8_t p[4]);
COLD_TEXT void dsp_get_fx_ext_p(int slot_or_live, uint8_t blk, uint8_t out[4]);
COLD_TEXT void dsp_set_env_trig(int slot_or_live, const env_trig_cfg_t *cfg);
knob_target_t dsp_ext_ctrl_target(const dsp_state_t *st);
COLD_TEXT void dsp_set_ext_ctrl_target(int slot_or_live, knob_target_t t);
COLD_TEXT void dsp_get_ext_ctrl(int slot_or_live, uint8_t out[2]);
COLD_TEXT void dsp_pedal_fs_cfg(const dsp_state_t *st, pedal_fs_cfg_t *out);
COLD_TEXT void dsp_set_pedal_fs(int slot_or_live, const pedal_fs_cfg_t *cfg);
COLD_TEXT void dsp_get_pedal_fs(int slot_or_live, pedal_fs_cfg_t *out);
COLD_TEXT void dsp_ext_fs_cfg(const dsp_state_t *st, ext_fs_cfg_t *out);
COLD_TEXT void dsp_set_ext_fs(int slot_or_live, const ext_fs_cfg_t *cfg);
COLD_TEXT void dsp_get_ext_fs(int slot_or_live, ext_fs_cfg_t *out);
COLD_TEXT void dsp_set_ext_ctrl_mode(uint8_t mode);
/* Per-preset Scenes (FW v1.4.40+): up to 4 gapless scenes sharing NAM/IR captures. */
COLD_TEXT int  dsp_select_scene(uint8_t idx);
COLD_TEXT int  dsp_select_slot_scene(int slot, uint8_t scene);
COLD_TEXT int  dsp_set_startup_scene(int slot, uint8_t scene);
#ifdef TONEX_PEDAL_IK129
COLD_TEXT const char *dsp_active_scene_name(void);
#endif
COLD_TEXT int  dsp_add_scene_duplicate(uint8_t src_idx);
COLD_TEXT int  dsp_delete_scene(uint8_t idx);
COLD_TEXT int  dsp_rename_scene(int slot_or_live, uint8_t idx, const char *name, size_t len);
COLD_TEXT void dsp_get_scenes_meta(int slot_or_live, uint8_t *count_out, uint8_t *active_out,
                                   char names_out[SCENE_MAX_COUNT][SCENE_NAME_LEN + 1u]);
COLD_TEXT int  dsp_get_scene_snap(int slot_or_live, uint8_t idx, scene_snap_t *out,
                                  uint8_t *count_out, uint8_t *active_out);
COLD_TEXT int  dsp_set_scene_snap(int slot_or_live, uint8_t idx, const scene_snap_t *snap,
                                  uint8_t scene_count, uint8_t active_scene);
COLD_TEXT void dsp_get_env_trig(int slot_or_live, env_trig_cfg_t *out);
COLD_TEXT void dsp_set_looper_pos(int slot_or_live, uint8_t pos);
COLD_TEXT uint8_t dsp_get_looper_pos(int slot_or_live);
COLD_TEXT void dsp_set_fs_mode_cfg(uint8_t mask, const uint8_t order[5]);
COLD_TEXT void dsp_set_stomp_hold_cfg(uint8_t action, uint8_t arg);
COLD_TEXT void dsp_set_fs_opts_cfg(uint8_t trigger_mode, uint8_t active_action, uint8_t ext_cycle_bank);

/* Per-slot asset readback (v1.3.60, #45): kind 0=NAM1, 1=NAM2, 2=CAB1 IR, 3=CAB2 IR. */
COLD_TEXT int dsp_get_slot_asset_info(int slot, uint8_t kind, uint8_t *flags_out,
                                      uint32_t *len_out, float *scale_out, char name_out[24]);
COLD_TEXT int dsp_read_slot_asset_chunk(int slot, uint8_t kind, uint32_t off,
                                        uint32_t len, uint8_t *dst);

/* USB Audio callbacks */
void dsp_on_usb_audio_rx(const int16_t *stereo_in, int num_frames);
void dsp_on_usb_audio_tx(int16_t *stereo_out, int num_frames);

/* UAC2 stream hooks for usb_dev_set_uac2_dsp (v1.3.53): the IN / OUT rings at 24 bits, run from
 * the USB interrupt (ITCM). */
#include "usb_dev.h"
const usb_uac2_dsp_t *dsp_usb2_hooks(void);

/* Main hardware audio block (48 frames @ 48 kHz = 1 ms) */
/* Preset-switch work that must stay out of the audio block (spare-engine warm-up, putting the new
 * preset in place): one slice of at most ~0.45 ms. The main loop calls it whenever no audio block
 * is waiting. Returns 1 while more work is pending. */
int dsp_background_step(void);

void dsp_process_hw_block(const float hw_l[DSP_MAX_BLOCK_SIZE], const float hw_r[DSP_MAX_BLOCK_SIZE],
                          float out_l[DSP_MAX_BLOCK_SIZE], float out_r[DSP_MAX_BLOCK_SIZE]);

COLD_TEXT void dsp_on_audio_mode_change(void);
int  dsp_is_switching(void);

#endif /* TONEX_DSP_H */
