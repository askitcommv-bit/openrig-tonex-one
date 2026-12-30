#ifndef TONEX_FX_H
#define TONEX_FX_H

#include <stdint.h>
#include "dsp_block.h"
#include "cold.h"

/* Modular onboard ToneX One Cortex-M7 DSP block IDs (14 freely reorderable slots in chain_order[14]!)
 * Original IDs 0..11 preserved; Cab IR Loaders appended at 12..13.
 * In FW v1.2.6+, the 10 non-Amp/Cab slots are dynamically reassignable to any FXCAT_* effect type
 * via bits 3..6 of `fx_block_t.model` (`cat = (model >> 3) & 0x0F`, `sub = model & 0x07`).
 * When `(model >> 3) == 0`, each slot uses its classic out-of-the-box category (100% backwards-compatible). */
enum {
    FX_GATE   = 0,  /* Default: Gate (0=Classic Gate, 1=Hard Metal Gate) */
    FX_COMP   = 1,  /* Default: Comp (0=Opto, 1=VCA Studio, 2=Dyna, 3=Ross, 4=Blend, 5=CS-3, 6=FET, 7=Squeezer; comp.h) */
    FX_DRIVE  = 2,  /* Default: Drive (0=TS808, 1=Klon, 2=RAT, 3=Big Muff, 4=Bluesbreaker, 5=Treble Boost) */
    FX_NAM1   = 3,  /* NAM A2-Lite Capture #1 (Primary Amp/Rig — fixed Amp/NAM slot) */
    FX_NAM2   = 4,  /* NAM A2-Lite Capture #2 (Pedal / 2nd Amp — fixed Amp/NAM slot) */
    FX_EQ     = 5,  /* Default: EQ (0=3-Band, 1=Mid-Scoop, 2=Warm British, 3=Studio Tilt, 4=3-Band Param, 5=10-Band GEQ, 6=10-Band Param) */
    FX_MOD    = 6,  /* Default: Mod 1 (0=Stereo Chorus, 1=Tri-Chorus, 2=Classic Flanger, 3=Jet Flanger, 4=Pitch Vibrato, 5=Modern Stereo Widener, 6=Classic Haas Widener, 7=Stereo Expander) */
    FX_DELAY  = 7,  /* Default: Delay (0=Tape Stereo, 1=Ping-Pong, 2=Crisp Digital, 3=Analog BBD, 4=Mod Delay, 5=Slapback, 6=4-Tap, 7=Reverse) */
    FX_REVERB = 8,  /* Default: Reverb (0=Hall, 1=Plate, 2=Spring, 3=Studio Room, 4=Ambient Shimmer +1 Oct, 5=Studio Plate, 6=Cloud, 7=Shimmer Plate) */
    FX_PITCH  = 9,  /* Default: Pitch (0=Octave Down, 1=Octave Up, 2=Organ -1/+1, 3=Detune Doubler, 4=Whammy -12..+12) */
    FX_FILTER = 10, /* Default: Filter (0=Auto-Wah Up, 1=Funk Wah Down, 2=CryBaby Manual, 3=Q-Tron Bandpass, 4=LFO Filter) */
    FX_MOD2   = 11, /* Default: Mod 2 (0=4-Stage Phaser, 1=8-Stage Phaser, 2=Uni-Vibe, 3=Optical Trem, 4=Harmonic Trem, 5=Rotary) */
    FX_CAB1   = 12, /* Cab IR #1 (fixed Cab/IR slot) */
    FX_CAB2   = 13, /* Cab IR #2 (fixed Cab/IR slot) */
    FX_NUM_BLOCKS = 14
};

/* Assignable FX category codes encoded in bits 3..6 of `fx_block_t.model` (0 = use slot's default). */
enum {
    FXCAT_DEFAULT = 0,
    FXCAT_GATE    = 1,
    FXCAT_COMP    = 2,
    FXCAT_DRIVE   = 3,
    FXCAT_EQ      = 4,
    FXCAT_FILTER  = 5,
    FXCAT_MOD     = 6,
    FXCAT_MOD2    = 7,
    FXCAT_PITCH   = 8,
    FXCAT_DELAY    = 9,
    FXCAT_REVERB   = 10,
    FXCAT_ACOUSTIC = 11, /* Body sim: voice in bits 0..2 (0 dread, 1 jumbo, 2 parlor, 3 nylon, 4 12-str dread, 5 12-str jumbo) */
    FXCAT_FREEZE   = 12, /* SDRAM Audio Freeze: 0=Latch, 1=Momentary */
    FXCAT_DRIVE2   = 13, /* Boost / Fuzz (v1.3.46): 0=RC Booster, 1=Fuzz Face Ge, 2=Fuzz Face Si */
    FXCAT_FEEDBACK = 14, /* Feedbacker (v1.3.46, feedback.h): bits 0..1 harmonic, bit 2 Hold */
    FXCAT_EXT      = 15  /* Extended categories (v1.3.61): sub_model (bits 0..2) picks FXEXT_* */
};

/* Extended M3 FX sub-models (v1.6.0 / FW v1.4.0) */
enum {
    FXMOD_MODERN_STEREO   = 5,
    FXMOD_CLASSIC_STEREO  = 6,
    FXMOD_STEREO_EXPANDER = 7
};
enum {
    FXMOD2_SLICER = 6
};
enum {
    FXDRV2_BITCRUSH = 3,
    FXDRV2_TAPE     = 4,
    FXDRV2_SAG      = 5
};
enum {
    FXFRZ_AUTO_SWELL = 2,
    FXFRZ_GRABBER    = 3
};
/* Extended categories (FXCAT_EXT): the block's sub_model says which. */
enum {
    FXEXT_DYNEQ        = 0, /* Dynamic EQ (dyneq.h) */
    FXEXT_AW_GALACTIC  = 1, /* Airwindows Galactic-inspired reverb (MIT) */
    FXEXT_AW_CYBERCITY = 2, /* Airwindows kCyberCity / kRockstar-inspired reverb (MIT) */
    FXEXT_LOFI_DELAY   = 3, /* Lo-Fi / Glitch / Pitch Delay */
    FXEXT_LOFI_REVERB  = 4, /* Lo-Fi Reverb */
    FXEXT_RESONATOR    = 5, /* Sympathetic String Resonator */
    FXEXT_FB_LOOPER    = 6, /* Internal FX Feedback Looper */
    FXEXT_DOUBLER      = 7  /* Attack-retargeted stereo doubler */
};
#define FX_MODEL_DYNEQ ((uint8_t)((FXCAT_EXT << 3) | FXEXT_DYNEQ))

/* A category has room for eight types, and the Delay's eight are taken. Its ninth goes by a number no Gate
 * uses (Gate sub-models 3..7 are free), in every slot, the Delay's own too. Only fx_effective_cat, fx_sub_model
 * and fx_type_of know: to everything else it's Delay sub-model FXDLY_TWIN. */
#define FXDLY_TWIN 8u /* Twin Echo (fx_twin.h) */
#define FX_MODEL_TWIN_ECHO ((uint8_t)((FXCAT_GATE << 3) | 3u))
/* Gate sub-model 4 is Soft Gate (sub 3 is reserved for FX_MODEL_TWIN_ECHO). */
#define FXGATE_SOFT 4u
/* The Extended category's eight are taken too: its ninth, the IR Reverb, goes by Gate number 5 the same way. */
#define FXEXT_CONV_REVERB 8u /* Convolution reverb with an uploaded impulse (conv_rev.h) */
#define FX_MODEL_IR_REVERB ((uint8_t)((FXCAT_GATE << 3) | 5u))

/* Filter sub-model 5 is the ring modulator (fx_ringmod.h), dispatched apart from fx_process_filter. */
#define FXFLT_RINGMOD 5u

#define FX_ASSIGNABLE_SLOTS 10
/* Delay, Reverb and Pitch keep their own memory: a preset can hold this many of each (v1.3.3).
 * Instance 0 = the one in the lower slot (fx_slot_index order), 1 = the other. */
#define FX_TIME_INSTANCES   2

/* Clickless block changes: a block turning on or off, or changing type, crossfades over 5 ms, and the
 * input into a Delay / Reverb line ramps over the same 5 ms. Switched in one go the waveform jumps (a
 * click), and a step written into a delay line comes back in every echo. */
#define FX_ONOFF_STEP (1.0f / 240.0f) /* 5 ms at 48 kHz */

/* 4-Tap Modulated reads each tap's window of the delay line once per block (fx.c), not per sample:
 * the same output for about 10 % of the block less. Enabled for all boards in v1.6. */
#ifndef FX_MTAP_PREFETCH
#define FX_MTAP_PREFETCH 1
#endif
/* Pitch's SOLA splice search reads a copy of the searched span (fx.c), not the OCRAM ring: the same
 * splice points, without one-block spikes of up to about 36 %. Enabled for all boards (#157). */
#ifndef FX_PITCH_SOLA_COPY
#define FX_PITCH_SOLA_COPY 1
#endif
/* The Harmonizer's pitch tracker works out four lags per pass (fx.c): the same result in half the time.
 * Enabled for all boards (#157). */
#ifndef FX_HARM_TAU4
#define FX_HARM_TAU4 1
#endif

/* One sample of a 5 ms ramp towards tgt (0 or 1); heard through sw_fade_shape (no corner at either end). */
#if defined(__GNUC__)
static inline __attribute__((always_inline)) float fx_onoff_step(float v, float tgt) {
#else
static inline float fx_onoff_step(float v, float tgt) {
#endif
    if (v < tgt) { v += FX_ONOFF_STEP; return (v > tgt) ? tgt : v; }
    v -= FX_ONOFF_STEP;
    return (v < tgt) ? tgt : v;
}

/* Extended 10-band Graphic / 3-band & 10-band Parametric EQ configuration (32 bytes, 7-bit clean!)
 * Matches openrig_core::views::eq_panel::MultiBandEqCfg byte-for-byte. */
#define EQ_EXT_MAX_BANDS   10
#define EQ_FLAG_LOW_SHELF  0x01u
#define EQ_FLAG_HIGH_SHELF 0x02u
#define EQ_FLAG_PARAM5     0x04u /* With EQ sub-model 6/7: run 5-band parametric */
#define EQ_FLAG_VALID      0x40u

/* Per-preset Delay/Reverb Low & High Cuts + Delay Kill Dry + Gate Clean-Input Sidechain
 * + EQ Low/High Cut Slopes (8 B).
 * flags bitfield (7-bit clean):
 *   bit 0 (0x01): Delay Kill Dry (0% dry)
 *   bit 1 (0x02): Gate Clean-Input Sidechain
 *   bits 2..3 (0x0C): EQ Low Cut Slope  (0=12 dB/oct default, 1=6 dB, 2=18 dB, 3=24 dB)
 *   bits 4..5 (0x30): EQ High Cut Slope (0=12 dB/oct default, 1=6 dB, 2=18 dB, 3=24 dB)
 *   bit 6 (0x40): Compressor Hiss Guard OFF (0=ON default, 1=OFF) */
#define FX_TONE_MAGIC             0x54u /* 'T' */
#define FX_TONE_FLAG_KILL_DRY     0x01u /* Delay: output wet repeats only (0% dry) */
#define FX_TONE_FLAG_GATE_SC      0x02u /* Gate: detect envelope from pre-chain clean Guitar In */
#define FX_TONE_EQ_LO_SLOPE_SH    2u
#define FX_TONE_EQ_HI_SLOPE_SH    4u
#define FX_TONE_FLAG_COMP_NO_HISS 0x40u /* Compressor: disable -60 dB hiss guard (1=OFF) */
typedef struct {
    uint8_t magic;       /* FX_TONE_MAGIC when valid */
    uint8_t dly_lo_cc;   /* 0 = Off, 1..127 -> 20..1000 Hz Delay wet Low Cut */
    uint8_t dly_hi_cc;   /* 127 = Off, 0..126 -> 800..16000 Hz Delay wet High Cut */
    uint8_t rev_lo_cc;   /* 0 = Off, 1..127 -> 20..1000 Hz Reverb wet Low Cut */
    uint8_t rev_hi_cc;   /* 127 = Off, 0..126 -> 800..16000 Hz Reverb wet High Cut */
    uint8_t flags;       /* FX_TONE_FLAG_* */
    uint8_t dly_duck_cc; /* 0 = Off, 1..127 -> 0..100% Delay wet ducking (v1.3.67, was rsv0) */
    uint8_t frz_motion_cc; /* 0 = default (25 %), 1..127 -> 0..100 % Audio Freeze Motion (v1.3.68, was rsv1) */
} fx_tone_cfg_t; /* 8 B */

/* 4-Tap Modulated per-tap settings (v1.3.46). A preset holds one unit per delay block (a preset
 * can hold two delays); a delay block without a unit plays the original fixed taps (25 / 50 / 75 /
 * 100 % of Time, fixed pans), so presets made before keep their sound exactly. 7-bit clean bytes,
 * the same on the wire (SysEx 0x4B / 0x4C -> 0x64) as in the slot store. */
#define MTAP_TAPS        4u
#define MTAP_MAGIC       0x4Du  /* 'M' */
#define MTAP_BLOCK_NONE  0x7Fu  /* unit not in use */
#define MTAP_FLAG_FREE   0x01u  /* tap times in ms (Free) instead of shares of Time (Sync) */
#define MTAP_FLAG_LOUD   0x02u  /* v1.6 (#90): MTAP_LEVEL_MAX_LOUD + normalized feedback */
static inline uint8_t mtap_sanitize_flags(uint8_t flags) {
    return (uint8_t)(flags & (MTAP_FLAG_FREE | MTAP_FLAG_LOUD));
}
#define MTAP_SYNC_ONE    8192u  /* Sync: time14 / 8192 = share of Time (0 .. 2.0; 8192 = 100 %) */
#define MTAP_FREE_MS_MAX 2000.0f /* Free: time14 * 2000 / 16383 ms */
#define MTAP_LEVEL_MAX      0.6f /* tap gain at level 127 (the original taps sit at 0.58 / 0.60) */
#define MTAP_LEVEL_MAX_LOUD 2.0f /* tap gain at level 127 when MTAP_FLAG_LOUD is set */
typedef struct {
    uint8_t time_hi, time_lo; /* 14-bit time (7 + 7 bits), see MTAP_SYNC_ONE / MTAP_FREE_MS_MAX */
    uint8_t fb_cc;            /* 0..127: share of the block's Feedback this tap sends back (127 = all) */
    uint8_t pan_cc;           /* 0 = left, 64 = centre, 127 = right */
    uint8_t lvl_cc;           /* 0..127 -> 0 .. MTAP_LEVEL_MAX */
} mtap_tap_t; /* 5 B */
typedef struct {
    uint8_t    block;  /* FX block (FX_GATE..) this unit belongs to, or MTAP_BLOCK_NONE */
    uint8_t    flags;  /* MTAP_FLAG_* */
    mtap_tap_t tap[MTAP_TAPS];
} mtap_unit_t; /* 22 B */
typedef struct {
    uint8_t     magic; /* MTAP_MAGIC when valid */
    uint8_t     rsv;
    mtap_unit_t u[FX_TIME_INSTANCES];
} mtap_cfg_t; /* 46 B */
#define MTAP_UNIT_WIRE 22u
void mtap_cfg_default(mtap_cfg_t *c);       /* valid, no units: every delay plays the original taps */
void mtap_unit_default(mtap_unit_t *u, uint8_t block); /* the original taps as editable settings */
const mtap_unit_t *mtap_find(const mtap_cfg_t *c, uint8_t block); /* NULL when the block has none */
int  mtap_unit_valid(const mtap_unit_t *u);

typedef struct {
    uint8_t freq_cc; /* 0..127 -> 20 Hz .. 20 kHz logarithmic */
    uint8_t gain_cc; /* 0..127 -> -12 .. +12 dB (64 = 0.0 dB) */
    uint8_t q_cc;    /* 0..127 -> Q 0.40 .. 10.00 logarithmic */
} eq_ext_band_t;

typedef struct {
    eq_ext_band_t bands[EQ_EXT_MAX_BANDS]; /* 30 bytes */
    uint8_t       level_cc;                /* 0..127 -> -12 .. +12 dB output trim (64 = 0.0 dB) */
    uint8_t       flags;                   /* bit0=LowShelf, bit1=HighShelf, bit6=Valid */
} eq_ext_cfg_t;

/* Signal-path lane per block when 2-Path Parallel Split is enabled */
enum {
    LANE_PRE  = 0, /* Shared input chain BEFORE Split (can be empty -> Split starts right at Guitar IN!) */
    LANE_A    = 1, /* Parallel Path A (top) */
    LANE_B    = 2, /* Parallel Path B (bottom) */
    LANE_POST = 3  /* Shared output chain AFTER Merge (can be empty -> Merge rejoins right at OUT!) */
};

typedef struct {
    uint8_t enabled; /* 0 = bypassed, 1 = active */
    uint8_t model;   /* 0..127: for Amp/Cab = model; for 10 FX slots = (cat << 3) | (sub_model & 7) */
    uint8_t p[4];    /* 0..127 four full normalized parameters */
} fx_block_t;

/* What an effect runs with: the block as it is set, and its knobs as they are right now. A knob that is
 * turned goes to its new setting in ~10 ms (fx_run.h): under an expression pedal every step of 1/127 is
 * a small click. Effects read k[]; p[] is for what has nothing in between (a key, a pattern, a note)
 * and for what moves at a pace of its own (Delay Time, Whammy). */
typedef struct {
    union {
        fx_block_t set;
        struct { uint8_t enabled, model, p[4]; };
    };
    uint8_t moving;  /* bit n: k[n] is on its way to p[n] */
    float   k[4];    /* 0..127 */
    float   lead[4]; /* the first of the two steps k[] follows with: no corner where a big move starts */
} fx_run_t;

/* Maps an assignable block ID (0..11 except 3,4) to a dense 0..9 state index (-1 for NAM/CAB). */
static inline int fx_slot_index(uint8_t blk) {
    switch (blk) {
    case FX_GATE:   return 0;
    case FX_COMP:   return 1;
    case FX_DRIVE:  return 2;
    case FX_EQ:     return 3;
    case FX_MOD:    return 4;
    case FX_DELAY:  return 5;
    case FX_REVERB: return 6;
    case FX_PITCH:  return 7;
    case FX_FILTER: return 8;
    case FX_MOD2:   return 9;
    default:        return -1;
    }
}

/* Default out-of-the-box FXCAT_* for each assignable slot (0 for NAM/CAB). */
static inline uint8_t fx_default_cat(uint8_t blk) {
    switch (blk) {
    case FX_GATE:   return FXCAT_GATE;
    case FX_COMP:   return FXCAT_COMP;
    case FX_DRIVE:  return FXCAT_DRIVE;
    case FX_EQ:     return FXCAT_EQ;
    case FX_MOD:    return FXCAT_MOD;
    case FX_DELAY:  return FXCAT_DELAY;
    case FX_REVERB: return FXCAT_REVERB;
    case FX_PITCH:  return FXCAT_PITCH;
    case FX_FILTER: return FXCAT_FILTER;
    case FX_MOD2:   return FXCAT_MOD2;
    default:        return 0u;
    }
}

/* Effective FXCAT_* for block `blk` given its 7-bit `raw_model` byte. */
static inline uint8_t fx_effective_cat(uint8_t blk, uint8_t raw_model) {
    uint8_t def = fx_default_cat(blk);
    if (def == 0u) return 0u;
    if (raw_model == FX_MODEL_TWIN_ECHO) return FXCAT_DELAY;
    if (raw_model == FX_MODEL_IR_REVERB) return FXCAT_EXT;
    uint8_t ov = (raw_model >> 3) & 0x0Fu;
    if (ov >= FXCAT_GATE && ov <= FXCAT_EXT) return ov;
    return def;
}

static inline uint8_t fx_sub_model(uint8_t raw_model) {
    if (raw_model == FX_MODEL_TWIN_ECHO) return FXDLY_TWIN;
    if (raw_model == FX_MODEL_IR_REVERB) return FXEXT_CONV_REVERB;
    return raw_model & 0x07u;
}

/* The model byte that names this type in any slot: a slot's own category spelled out. A Gate number without a
 * type plays as the Classic Gate, so it is that; only FX_MODEL_TWIN_ECHO and FX_MODEL_IR_REVERB are themselves. */
static inline uint8_t fx_type_of(uint8_t blk, uint8_t raw_model) {
    raw_model &= 0x7Fu;
    const uint8_t type = (raw_model >> 3) ? raw_model : (uint8_t)((fx_default_cat(blk) << 3) | raw_model);
    const int gate = (type >> 3) == FXCAT_GATE && raw_model != FX_MODEL_TWIN_ECHO && raw_model != FX_MODEL_IR_REVERB;
    const uint8_t sub = type & 7u;
    return (gate && sub > 2u && sub != FXGATE_SOFT) ? (uint8_t)(FXCAT_GATE << 3) : type;
}

/* Phase-locked SOLA dual-tap pitch shifter voice state (shared with Acoustic 12-String) */
typedef struct {
    float   ph;
    float   d1;
    float   d2;
    uint8_t inited;
    uint8_t dir_up;
} fx_pitch_voice_t;

float fx_pitch_voice_step(const int16_t *buf, uint32_t mask, uint32_t wr,
                          fx_pitch_voice_t *v, float win_len, float ratio);

void fx_init(void);
void fx_reset_state(void);
/* fx_reset_state in steps, for preset switches: each call clears at most `max_bytes` (or, last,
 * resets the small state) and returns 1 once everything fx_reset_state does is done. Nothing may
 * run the time effects until it returns 1. Start with a zeroed job. */
typedef struct { uint32_t region, off, v16_reg, v16_off; } fx_reset_job_t;
int  fx_reset_state_step(fx_reset_job_t *job, uint32_t max_bytes);
/* Clears a slice of reverb memory nothing plays from any more, between audio blocks. Returns 1 if it
 * did some. Not while a fx_reset_state_step job is running. */
int  fx_background_step(void);
void fx_reset_pre_time_state(void); /* Reset pre-Delay/Reverb transient filters at 0.0 without touching trails! */
/* The same, except the state slots in keep_slots and the pitch instances in keep_pitch (the
 * effects that play on through a switch, sw_keep.h). */
COLD_TEXT void fx_reset_pre_time_keep(uint16_t keep_slots, uint8_t keep_pitch);
/* Clears the ring memory of Mod 1 / rotary / pitch (sw_keep.h SW_RING_* bits, kept when set in
 * `keep`), up to max_bytes a call; returns 1 when done. Start with a zeroed job. Only at 0.0, with
 * the effects that read a cleared ring reset too (fx_reset_pre_time_keep). */
typedef struct { uint32_t ring, off, v16_reg, v16_off; } fx_ring_job_t;
int  fx_ring_clear_step(fx_ring_job_t *job, uint8_t keep, uint32_t max_bytes);
void fx_reset_slot_state(int slot_idx); /* Clear a single assignable slot's DSP state when its category changes */

/* A gate's detector level, gain and hold. A preset switch hands the outgoing preset's gate state
 * to the incoming preset's gate, so the gate stays as closed (or open) as it was instead of
 * reopening at the switch and being heard closing on the noise again (GitHub #24). */
typedef struct { float env, gain; uint32_t hold; } fx_gate_state_t;
/* The slot index of the first enabled gate along `order` (a chain order) in `fx`, or -1. */
int  fx_first_gate_slot(const fx_block_t fx[FX_NUM_BLOCKS], const uint8_t order[FX_NUM_BLOCKS]);
void fx_gate_save(int slot_idx, fx_gate_state_t *out);
void fx_gate_restore(int slot_idx, const fx_gate_state_t *in);
/* EQ block Low Cut / High Cut (12 dB/oct, every voicing; FW v1.2.11+).
 * lo_cc: 0 = off, 1..127 = 20..600 Hz.  hi_cc: 127 = off, 0..126 = 1.5..20 kHz. */
#define EQ_CUT_LO_OFF 0u
#define EQ_CUT_HI_OFF 127u
COLD_TEXT void fx_set_eq_cut(uint8_t lo_cc, uint8_t hi_cc);
COLD_TEXT void fx_set_eq_cut_slot(int slot_idx, uint8_t lo_cc, uint8_t hi_cc, uint8_t lo_sl, uint8_t hi_sl);
COLD_TEXT void fx_reset_extra_eq_cuts(void);
void fx_tone_default(fx_tone_cfg_t *cfg);

/* Reverb extras, one byte per preset (v1.3.71; the persisted pool's last free bytes, 0x2027BFE0).
 * Stored as REV_EXT_MAGIC | bits; on the wire (SysEx 0x3F byte 9, the 0x73 dump) only the bits.
 *   bits 0..1: Shimmer Plate interval (REV_SHIM_*), bits 2..3: reserved (0). */
#define REV_EXT_MAGIC     0x50u
#define REV_EXT_BITS      0x0Fu
#define REV_EXT_DEFAULT   REV_EXT_MAGIC  /* +1 octave */
#define REV_EXT_SHIM_MASK 0x03u
enum { REV_SHIM_OCT = 0, REV_SHIM_FIFTH = 1, REV_SHIM_OCT_FIFTH = 2, REV_SHIM_OCT_DOWN = 3 };
/* A stored byte as a valid one: flash saved by older firmware (0xFF, 0x00) reads as the default. */
static inline uint8_t rev_ext_valid(uint8_t v) {
    return ((v & 0xF0u) == REV_EXT_MAGIC) ? v : (uint8_t)REV_EXT_DEFAULT;
}
void fx_set_rev_ext(uint8_t v);
void fx_set_preset_flags(uint16_t flags);
/* 1 while Pitch Glide instance `inst` is away from rest: it sounds on after the block is switched off. */
COLD_TEXT int fx_pitch_gliding(int inst);
void fx_set_ext_p(int slot_idx, const uint8_t p[4]);
COLD_TEXT void fx_set_tone_cfg(const fx_tone_cfg_t *cfg);
/* Delay instance `inst` plays these taps when its block is 4-Tap Modulated (NULL = the original
 * fixed taps). Call before fx_delay_need for that instance. */
void fx_set_mtap(int inst, const mtap_unit_t *u);
void fx_set_gate_sidechain(const float *dry_mono); /* Pre-chain clean guitar buffer (48 samples) */
int  fx_delay_sdram_ready(void); /* 1 when each delay instance owns its own 2000 ms SDRAM stereo ring */

/* Gain already applied to the signal reaching Delay / Reverb (see dsp.c volume_before_time_fx). */
void fx_set_time_fx_level(float g);
void fx_begin_block(void); /* Reset per-48-sample dynamic buffer pool counters (Mod1 / Rotary dual-instance) */

/* Exact beat clock (v1.4.7, #141) */
extern volatile uint32_t g_beat_phase, g_beat_inc;
extern volatile uint8_t  g_beat_held;
extern uint8_t           g_fx_beat_cycles[FX_ASSIGNABLE_SLOTS];
static inline void fx_beat_tick(void) { g_beat_phase += g_beat_inc; }
COLD_TEXT void fx_beat_one(void);
COLD_TEXT void fx_beat_free(void);
void fx_eq_ext_default(eq_ext_cfg_t *cfg);
void fx_set_eq_ext_block(int sidx, const eq_ext_cfg_t *cfg);
void fx_set_eq_ext(const eq_ext_cfg_t *cfg);

/* Individual 48-sample stereo block processors (run in ITCM/OCRAM @ 48 kHz) */
void fx_process_gate(int slot_idx, float l[DSP_MAX_BLOCK_SIZE], float r[DSP_MAX_BLOCK_SIZE], const fx_run_t *b);
void fx_process_comp(int slot_idx, float l[DSP_MAX_BLOCK_SIZE], float r[DSP_MAX_BLOCK_SIZE], const fx_run_t *b);
/* Each assignable slot's compressor meters since the last call, in fx_slot_index order, then
 * clears them. gain: what the compressor does to the level (out vs in) as 64 + 2 x dB (0.5 dB
 * steps, -32..+31.5 dB; the one furthest from 0 dB; 64 when silent or not a compressor).
 * in_pk / out_pk: peaks going in and coming out (0 when not a compressor). */
COLD_TEXT void fx_take_comp_meters(uint8_t gain[FX_ASSIGNABLE_SLOTS], float in_pk[FX_ASSIGNABLE_SLOTS],
                         float out_pk[FX_ASSIGNABLE_SLOTS]);
/* Pitch model 7 (Pitch Glide) glides to its interval while the block is on and back to unison
 * after it is switched off: call it for an Off Pitch Glide block too (at rest it only keeps its
 * ring fresh, so switching on starts at once). */
void fx_process_pitch(int slot_idx, int inst, float l[DSP_MAX_BLOCK_SIZE], float r[DSP_MAX_BLOCK_SIZE], const fx_run_t *b);
void fx_process_filter(int slot_idx, float l[DSP_MAX_BLOCK_SIZE], float r[DSP_MAX_BLOCK_SIZE], const fx_run_t *b);
void fx_process_drive(int slot_idx, float l[DSP_MAX_BLOCK_SIZE], float r[DSP_MAX_BLOCK_SIZE], const fx_run_t *b);
void fx_process_drive2(int slot_idx, float l[DSP_MAX_BLOCK_SIZE], float r[DSP_MAX_BLOCK_SIZE], const fx_run_t *b); /* FXCAT_DRIVE2 */
void fx_process_eq(int slot_idx, float l[DSP_MAX_BLOCK_SIZE], float r[DSP_MAX_BLOCK_SIZE], const fx_run_t *b);
void fx_mod_line_clear(void);
void fx_process_mod(int slot_idx, float l[DSP_MAX_BLOCK_SIZE], float r[DSP_MAX_BLOCK_SIZE], const fx_run_t *b);
void fx_process_mod2(int slot_idx, float l[DSP_MAX_BLOCK_SIZE], float r[DSP_MAX_BLOCK_SIZE], const fx_run_t *b);
void fx_process_delay(int inst, float l[DSP_MAX_BLOCK_SIZE], float r[DSP_MAX_BLOCK_SIZE], const fx_run_t *b);
/* Delay line memory a delay with these settings needs (its time + margin), in samples. */
uint32_t fx_delay_need(const fx_block_t *b, int inst);
/* What each delay instance needs now (0 = not playing). Each has its own SDRAM line; without SDRAM
 * they share one, A from the start and B from the end, so together they get up to 435 ms. */
void fx_set_delay_needs(uint32_t n0, uint32_t n1);

/* A Delay block's settings besides its knobs (fx_ext_p[blk]). [0]: Kill Dry (v1.4.8, #90); the Twin Echo's
 * [1] Modulation Rate, [2] Saturation, [3] Spacing (twin_set_t, fx_twin.h). */
#define DLY_KILL_DRY_INHERIT 0u /* Follow preset-level FX_TONE_FLAG_KILL_DRY (legacy default) */
#define DLY_KILL_DRY_OFF     1u /* Explicit OFF for this delay block */
#define DLY_KILL_DRY_ON      2u /* Explicit ON  for this delay block */

/* Spillover / Trails variants: input_en=1 feeds guitar into FX, input_en=0 lets existing tail ring out! */
void fx_delay_set_ext_p(int inst, const uint8_t p[4]);
COLD_TEXT uint8_t fx_delay_spacing(int inst); /* the Spacing it plays with */
void fx_process_delay_trails(int inst, float l[DSP_MAX_BLOCK_SIZE], float r[DSP_MAX_BLOCK_SIZE], const fx_run_t *b, int input_en);
void fx_reverb_set_ext_p(int inst, uint8_t mod_cc, uint8_t drip_cc);
void fx_process_reverb_trails(int inst, float l[DSP_MAX_BLOCK_SIZE], float r[DSP_MAX_BLOCK_SIZE], const fx_run_t *b, int input_en);
int  fx_delay_has_tail(int inst);
int  fx_reverb_has_tail(int inst);
/* Request a tank / ring wipe on the next audio block (enable rising edge / model change). */
void fx_reverb_request_clear(int inst);
void fx_delay_request_clear(int inst);
void fx_delay_let_go(int inst); /* its tail ends here: the line is free */

COLD_TEXT void fx_on_audio_mode_change(void);

#endif /* TONEX_FX_H */
