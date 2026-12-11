#ifndef TONEX_DSP_H
#define TONEX_DSP_H

#include <stdint.h>
#include "cold.h"
#include "fx.h"
#include "amp_sim.h"
#include "cab_ir.h"

#define DSP_NUM_SLOTS       16
#define DSP_CAP_POOL_SIZE   22
#define DSP_A2LITE_WEIGHTS  1871
#define DSP_BLOCK_SIZE      48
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

/* Per-preset knob assignments: Bass, Mid, Treble, and the Main knob on both the Main and ALT
 * layers can each control a block setting instead of their built-in job (Main: Bass / Mid /
 * Treble / Volume; ALT: Gate threshold / Compressor amount / Reverb mix / Amp gain).
 * Main-knob targets are packed into the 3 trailing bytes of knob_map_t (v1.3.10+) so the 16-byte
 * flash slot stays binary-compatible with presets saved by older firmware. */
#define KNOB_COUNT        3u    /* 0 = Bass, 1 = Mid, 2 = Treble (legacy wire prefix) */
#define KNOB_ALL_COUNT    4u    /* 0 = Bass, 1 = Mid, 2 = Treble, 3 = Main */
#define KNOB_LAYERS       2u    /* 0 = Main, 1 = ALT */
#define KNOB_BUILTIN      0x7Fu /* target.block: the knob's built-in job */
#define KNOB_BLK_EXT      14u   /* virtual block for non-FX parameters (Input/Output/Split/Cab Mics/EQ) */
#define KNOB_EXT_COUNT    33u   /* pidx 0..32 under KNOB_BLK_EXT */
#define KNOB_MAP_MAGIC    0x4Bu /* 'K' */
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
    eq_cut_cfg_t  eq_cut;           /* active preset's EQ Low Cut / High Cut */
    fx_tone_cfg_t fx_tone;          /* active preset's Delay/Reverb cuts + Kill Dry + Gate Sidechain */
    mtap_cfg_t    mtap;             /* active preset's 4-Tap per-tap settings (v1.3.46) */
    tempo_cfg_t   tempo;            /* active preset's tempo sync (v1.3.52) */
    uint16_t      bpm_x10;          /* the pedal's tempo, BPM x 10 (Global, kept in flash; v1.3.52) */
    fx_block_t    fx[FX_NUM_BLOCKS];
    uint32_t   last_block_cycles;
    uint32_t   cpu_pct_x10;     /* e.g. 310 = 31.0% */
    float      in_peak;         /* 0.0 .. 1.0 decaying peak meter */
    float      out_peak;        /* 0.0 .. 1.0 decaying peak meter */
    uint32_t   usb_rx_frames;
    uint32_t   usb_rx_peak16;
} dsp_state_t;

void dsp_init(void);
void dsp_usb_out_events(uint32_t *dry, uint32_t *drop);
void dsp_usb_out_events_clear(void);

/* Load a .namb buffer into a slot's NAM unit (nam_unit: 0=NAM1, 1=NAM2) */
COLD_TEXT int  dsp_load_namb_to_slot(int slot, const void *namb_data, uint32_t namb_len, const char *name);

/* Load raw 1871 float32 weights into a slot's NAM1 (unit=0) or NAM2 (unit=1).
 * _ex returns: 0 = error, 1 = loaded new weights, 2 = unchanged (identical weights already in RAM).
 * When silent != 0, does not force FX_NAM1/2 enabled (caller applies exact FX state via cmd 0x35). */
COLD_TEXT int  dsp_load_raw_weights_to_slot(int slot, const float *weights, int count, const char *name);
COLD_TEXT int  dsp_load_raw_weights_unit(int slot, int nam_unit, const float *weights, int count, const char *name);
COLD_TEXT int  dsp_load_raw_weights_unit_ex(int slot, int nam_unit, const float *weights, int count, const char *name, int silent);

/* Unload/clear NAM2 on a slot */
COLD_TEXT void dsp_clear_nam2(int slot);

/* Load a 1024-sample int16 + scale custom Cab IR into a slot's CAB unit (0=CAB1, 1=CAB2) */
COLD_TEXT int  dsp_load_ir_unit(int slot, int cab_unit, const int16_t pcm[CAB_IR_SAMPLES], float scale, const char *name);
COLD_TEXT int  dsp_load_ir_unit_ex(int slot, int cab_unit, const int16_t pcm[CAB_IR_SAMPLES], float scale, const char *name, int silent);
/* Load a 2048-sample int16 + scale long IR into a slot's CAB 1; its second half takes the slot's
 * CAB 2 IR entry and CAB 2 passes audio through (switched off unless `silent`). */
COLD_TEXT int  dsp_load_ir_long_ex(int slot, const int16_t pcm[CAB_LONG_SAMPLES], float scale, const char *name, int silent);
COLD_TEXT void dsp_clear_ir_unit(int slot, int cab_unit);

/* Switch active preset slot (loads NAM1 + optional NAM2 + custom IRs into DTCM & restores FX chain) */
COLD_TEXT int  dsp_select_slot(int slot);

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

/* Overwrites slot `slot`'s records (preset, EQ cuts, knobs, EQ) in `sector0`, a copy of the 4 KB
 * pool sector at 0x20248000, with the copies saved in flash (pool image at QSPI `flash_pool_off`).
 * The display name stays the one in RAM: a name is stored when it is set, it is not an edit. */
COLD_TEXT int dsp_restore_saved_slot_records(uint8_t *sector0, uint32_t flash_pool_off, int slot);

/* Set a slot's (0..15) or the live preset's (0x7F; also stored in the active slot, like EQ) EQ cuts. */
void dsp_set_eq_cut(int slot_or_live, uint8_t lo_cc, uint8_t hi_cc);
/* Set a slot's (0..15) or the live preset's (-1) Delay/Reverb cuts + Kill Dry + Gate Sidechain. */
void dsp_set_fx_tone(int slot_or_live, const fx_tone_cfg_t *cfg);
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
void knob_map_to_wire(const knob_map_t *m, uint8_t wire[KNOB_MAP_WIRE]);
void knob_map_main_to_wire(const knob_map_t *m, uint8_t wire[4]);
/* Set a slot's (0..15) or the live preset's (0x7F) knob assignments. */
void dsp_set_knob_map(int slot_or_live, const knob_map_t *m);

/* Pedal Bass / Mid / Treble knob (0..2) at `pos` (0..1) on a multi-band EQ (3-band parametric: the band's
 * gain; 10-band: its group of bands, moved together; `fresh` = a new turn of the knob). 0 = the EQ block
 * isn't multi-band (the knob keeps its tone-stack job). */
int  dsp_eq_knob(uint8_t knob, float pos, int fresh);

/* Live or per-slot 10-Band Graphic / 3- & 10-Band Parametric EQ config (slot_or_live: 0..15 or 0x7F = live) */
void dsp_set_eq_ext(int slot_or_live, const eq_ext_cfg_t *cfg);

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

/* Get valid-slot bitmask (bit i = slot i has valid preset) */
uint16_t dsp_valid_slot_mask(void);

/* Live state pointer */
dsp_state_t *dsp_state(void);

/* Read and reset peak-hold meters since last call (for 25 fps USB MIDI meter telemetry) */
void dsp_take_peaks(float *in_pk_out, float *out_pk_out);
/* Read and reset post-block output peak-hold meters for each chain block (0..FX_NUM_BLOCKS-1). */
void dsp_take_block_peaks(float blk_pk_out[FX_NUM_BLOCKS]);
/* Global Output Limiter (v1.3.60, #46): configure and read/reset min gain (1.0 = no reduction). */
COLD_TEXT void dsp_set_out_limiter(uint8_t en, uint8_t ceil_cc);
COLD_TEXT float dsp_take_out_lim_min_g(void);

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

void dsp_process_hw_block(const float hw_l[DSP_BLOCK_SIZE], const float hw_r[DSP_BLOCK_SIZE],
                          float out_l[DSP_BLOCK_SIZE], float out_r[DSP_BLOCK_SIZE]);

#endif /* TONEX_DSP_H */
