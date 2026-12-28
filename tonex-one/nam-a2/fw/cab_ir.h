#ifndef TONEX_CAB_IR_H
#define TONEX_CAB_IR_H

#include <stdint.h>
#include "fx.h"
#include "cold.h"
#include "cab_ir_ac200.h"

/* 1024-sample (21.33 ms @ 48 kHz) Zero-Latency Partitioned-FFT Cabinet IR + Dual-Mic Studio Engine!
 * Partition size B = 48 samples (matches DSP_BLOCK_SIZE), FFT size N = 128, 22 partitions = 1056 >= 1024.
 * Supports:
 *   - model == 0:     Custom uploaded .wav IR (1024 samples)
 *   - model == 1..16: 16 Iconic Real-World Speaker Cabinets synthesized with Dual Studio Microphones,
 *                     Cap-to-Edge position, Straight/45/90 deg angle, Close-to-Room distance & Blend! */
#define CAB_IR_SAMPLES   1024u
#define CAB_NUM_UNITS    2u
#define CAB_IR_POOL_SIZE 160u
#define CAB_IR_NONE      0xFFu

/* 16 Iconic Speaker Cabinets (0 = Custom .wav IR, 1..16 = Built-in Cabinets) */
enum {
    CAB_MODEL_CUSTOM        = 0,  /* Custom uploaded .wav Impulse Response */
    CAB_MODEL_MESA_412_V30  = 1,  /* Mesa Boogie Rectifier 4x12 (Celestion V30) */
    CAB_MODEL_MARSH_412_GB  = 2,  /* Marshall 1960A 4x12 (Celestion Greenback G12M) */
    CAB_MODEL_MARSH_412_T75 = 3,  /* Marshall 1960B 4x12 (Celestion G12T-75) */
    CAB_MODEL_EVH_412       = 4,  /* EVH 5150 III 4x12 (Celestion G12EVH) */
    CAB_MODEL_ORANGE_412    = 5,  /* Orange PPC412 4x12 (Celestion V30 Dark) */
    CAB_MODEL_BOGNER_412    = 6,  /* Bogner Uberkab 4x12 (V30 + G12T-75 Mix) */
    CAB_MODEL_FRIEDMAN_412  = 7,  /* Friedman 4x12 (Greenback + V30 Mix) */
    CAB_MODEL_TWIN_212      = 8,  /* Fender '65 Twin 2x12 Open-Back (Jensen C12K) */
    CAB_MODEL_VOX_212_BLUE  = 9,  /* Vox AC30 2x12 Open-Back (Celestion Alnico Blue) */
    CAB_MODEL_MESA_212_V30  = 10, /* Mesa Boogie 2x12 Horizontal (Celestion V30) */
    CAB_MODEL_JC120_212     = 11, /* Roland JC-120 2x12 Open-Back (Clean) */
    CAB_MODEL_BASSMAN_410   = 12, /* Fender '59 Bassman 4x10 Open-Back (Jensen P10R) */
    CAB_MODEL_TWEED_112     = 13, /* Fender Tweed Deluxe 1x12 Open-Back (Jensen P12Q) */
    CAB_MODEL_CREAM_112     = 14, /* Boutique 1x12 (Celestion Creamback G12M-65) */
    CAB_MODEL_SVT_810       = 15, /* Ampeg SVT-810E 8x10 Fridge (Classic Bass) */
    CAB_MODEL_BASS_410_HRN  = 16, /* Aguilar / Ampeg 4x10 + Tweeter (Modern Bass) */
    CAB_NUM_MODELS          = 17
};

/* 8 Studio Microphones (for Mic 1: 0..7; for Mic 2: 0=Off, 1..8 = MIC_SM57..MIC_M160) */
enum {
    MIC_SM57  = 0, /* Shure SM57 Dynamic */
    MIC_R121  = 1, /* Royer R-121 Ribbon */
    MIC_MD421 = 2, /* Sennheiser MD421 Dynamic */
    MIC_U87   = 3, /* Neumann U87 Condenser */
    MIC_E906  = 4, /* Sennheiser e906 Flat Dynamic */
    MIC_C414  = 5, /* AKG C414 Condenser */
    MIC_SM7B  = 6, /* Shure SM7B Broadcast Dynamic */
    MIC_M160  = 7, /* Beyerdynamic M160 Hypercardioid Ribbon */
    MIC_COUNT = 8
};

/* cab_mic_cfg_t.reserved bitfield (7-bit clean):
 *   bit 0 (0x01): Mute Mic 1 / Custom IR 1
 *   bit 1 (0x02): Mute Mic 2 / Custom IR 2
 *   bits 2..3 (0x0C): Low Cut Slope  (0=12 dB/oct default, 1=6 dB, 2=18 dB, 3=24 dB)
 *   bits 4..5 (0x30): High Cut Slope (0=12 dB/oct default, 1=6 dB, 2=18 dB, 3=24 dB)
 *   bit 6 (0x40): Dual 1024-sample Custom IR Mix on Cab 1 (blends slot's IR 1 + IR 2 via mic_blend/phase/mute) */
#define CAB_FLAG_MIC1_MUTE     0x01u
#define CAB_FLAG_MIC2_MUTE     0x02u
#define CAB_FLAG_LO_SLOPE_SH   2u
#define CAB_FLAG_HI_SLOPE_SH   4u
#define CAB_FLAG_DUAL_IR_MIX   0x40u

/* Dual-Mic & Position configuration per Cab unit (12 compact 7-bit bytes!) */
typedef struct {
    uint8_t mic1_type;   /* 0..7 (MIC_SM57 .. MIC_M160) */
    uint8_t mic1_pos;    /* 0..127 (0 = Center Dust Cap, 64 = Cap Edge, 127 = Outer Cone) */
    uint8_t mic1_angle;  /* 0 = Straight (0 deg on-axis), 1 = Angled 45 deg, 2 = Off-Axis 90 deg */
    uint8_t mic1_dist;   /* 0..127 (0 = Close Grille 0", 48 = 3", 96 = 12", 127 = Room 24") */
    uint8_t mic2_type;   /* 0 = Off (Single Mic), 1..8 = Mic 2 (mic2_type - 1 -> MIC_SM57..MIC_M160) */
    uint8_t mic2_pos;    /* 0..127 (Cap -> Edge -> Cone) */
    uint8_t mic2_angle;  /* 0 = Straight 0 deg, 1 = 45 deg, 2 = 90 deg */
    uint8_t mic2_dist;   /* 0..127 (Close -> Room) */
    uint8_t mic_blend;   /* 0..127 (0 = 100% Mic 1, 64 = 50/50, 127 = 100% Mic 2) */
    uint8_t mic2_phase;  /* 0 = Normal (0 deg), 1 = Invert Mic 2 (180 deg) */
    uint8_t room_mix;    /* 0..127 Studio Room Early Reflections Ambience */
    uint8_t reserved;    /* CAB_FLAG_* */
} cab_mic_cfg_t;

/* Shared IR pool slot in OCRAM2 (20 x 2080 B = 41,600 B) */
typedef struct {
    uint32_t valid;                    /* 0x49523130 ("IR10") when valid */
    float    scale;                    /* peak scale factor: float_ir[n] = (float)pcm[n] * scale */
    char     name[24];
    int16_t  pcm[CAB_IR_SAMPLES];
} cab_ir_pool_slot_t;

void cab_ir_default_mic(cab_mic_cfg_t *m, int unit);
void cab_ir_init(void);
void cab_ir_reset(int unit);
void cab_ir_reset_all(void);

/* Load a 1024-sample int16 custom IR into active unit (0=CAB1, 1=CAB2) */
void cab_ir_load_i16(int unit, const int16_t pcm[CAB_IR_SAMPLES], float scale);
/* Blend two 1024-sample custom IRs directly into CAB 1 using cfg->mic_blend, mic2_phase & mute bits. */
void cab_ir_load_dual_i16(const int16_t pcm1[CAB_IR_SAMPLES], float scale1,
                          const int16_t pcm2[CAB_IR_SAMPLES], float scale2,
                          const cab_mic_cfg_t *cfg);

/* Long (2048-sample) IR on CAB 1, as two 1024-sample halves sharing `scale`. It uses both units'
 * memory: CAB 2 passes audio through until a 1024-sample IR or built-in cab loads into CAB 1. */
#define CAB_LONG_SAMPLES 2048u
void cab_ir_load_long(const int16_t head[CAB_IR_SAMPLES], const int16_t tail[CAB_IR_SAMPLES], float scale);
void cab_ir_load_ac200(const int16_t pcm[CAB_AC200_SAMPLES], float scale);
int  cab_ir_long_active(void);

/* Set Dual-Mic + Position config on active unit (re-synthesizes built-in cab IR in 58 us!) */
void cab_ir_set_mic_cfg(int unit, const cab_mic_cfg_t *cfg);
void cab_ir_get_mic_cfg(int unit, cab_mic_cfg_t *out);

/* Load one of the 16 built-in speaker cabs (1..16) with current Mic 1 + Mic 2 positioning */
void cab_ir_load_builtin(int unit, uint8_t model);

/* Preset switch, at 0.0 with the chain not running (dsp.c commit_step): stores the unit's mic
 * setup and queues the built-in cab it needs for block model `fx_model`, built in slices by
 * cab_ir_switch_step, so cab_ir_process finds it ready. Queue the preset's custom IRs first
 * (cab_ir_switch_begin_custom_*), and begin unit 0 before unit 1. */
COLD_TEXT void cab_ir_switch_begin(int unit, const cab_mic_cfg_t *cfg, uint8_t fx_model);
COLD_TEXT void cab_ir_switch_begin_custom_i16(int unit, const int16_t *pcm, float scale);
COLD_TEXT void cab_ir_switch_begin_custom_dual_i16(const int16_t *pcm1, float scale1,
                                                   const int16_t *pcm2, float scale2,
                                                   const cab_mic_cfg_t *cfg);
COLD_TEXT void cab_ir_switch_begin_custom_long(const int16_t *head, const int16_t *tail, float scale);
COLD_TEXT void cab_ir_switch_begin_custom_ac200(const int16_t *pcm, float scale);
COLD_TEXT void cab_ir_switch_cancel(int unit);
COLD_TEXT void cab_ir_switch_leave_long(void);
/* One slice of the queued builds (~0.25 ms at most); returns 1 when nothing is left. */
int  cab_ir_switch_step(void);
int  cab_ir_switch_busy(void);

/* Process 48-sample stereo block through Cab unit (0=CAB1, 1=CAB2):
 *   b->model: 0=Custom .wav IR, 1..16=Built-in Cab + Dual-Mic Studio Positioning
 *   b->p[0]:  Low Cut HPF (20..300 Hz)
 *   b->p[1]:  High Cut LPF (2.0..18.0 kHz)
 *   b->p[2]:  Level (-12..+12 dB, 64=0 dB)
 *   b->p[3]:  Align Delay (0.0..5.0 ms for dual-cab phase alignment / stereo width) */
void cab_ir_process(int unit, float l[DSP_MAX_BLOCK_SIZE], float r[DSP_MAX_BLOCK_SIZE], const fx_run_t *b);
COLD_TEXT void cab_ir_on_audio_mode_change(void);

#endif /* TONEX_CAB_IR_H */
