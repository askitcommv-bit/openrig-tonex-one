/* Per-Preset Envelope / Level Trigger (v1.4.4, cold SDRAM code: 0 B OCRAM / 0 B ITCM). */
#ifndef TONEX_ENV_TRIG_H
#define TONEX_ENV_TRIG_H

#include <stdint.h>
#include "dsp_block.h"
#include "cold.h"

#define ENV_TRIG_WIRE_LEN  11u
#define ENV_FLAG_ENABLED   0x01u
#define ENV_FLAG_INVERT    0x02u /* Normal: loud -> ON/max; Invert: loud -> OFF/min */
#define ENV_FLAG_LATCH     0x04u /* Block Enable only: toggle on each rising crossing */
#define ENV_FLAG_SRC_POST  0x08u /* 0 = Clean Guitar In (dry_mono), 1 = Post-Trim/Pre-Loop (in_mono) */

enum {
    ENV_TGT_BLOCK_ENABLE = 0,
    ENV_TGT_BLOCK_PARAM  = 1,
    ENV_TGT_SPLIT_BLEND  = 2
};

typedef struct {
    uint8_t flags;        /* ENV_FLAG_* (masked & 0x0F) */
    uint8_t target_kind;  /* ENV_TGT_* (0..2) */
    uint8_t target_blk;   /* 0..FX_NUM_BLOCKS-1 */
    uint8_t target_param; /* 0..3 */
    uint8_t thresh_cc;    /* 0..127 -> -60..0 dBFS */
    uint8_t sens_cc;      /* Block Enable: Hold 0..500 ms; Param/Split: Range 6..36 dB */
    uint8_t attack_cc;    /* 0..127 -> 1..250 ms exp */
    uint8_t release_cc;   /* 0..127 -> 20..2000 ms exp */
    uint8_t min_cc;       /* 0..127 */
    uint8_t max_cc;       /* 0..127 */
    uint8_t rsv;          /* 0 */
} env_trig_cfg_t;

typedef struct {
    float   gate_env[DSP_MAX_BLOCK_SIZE]; /* smooth 0..1 per-sample crossfade for BLOCK_ENABLE */
    float   mod_env[DSP_MAX_BLOCK_SIZE];  /* smooth 0..127 per-sample value for SPLIT_BLEND / BLOCK_PARAM */
    float   mod_val_f;                /* final smooth 0..127 float for SPLIT_BLEND / BLOCK_PARAM */
    uint8_t mod_cc;                   /* clamped 0..127 */
    uint8_t active;                   /* 1 if BLOCK_ENABLE has any gate_env[i] > 0.001f */
    uint8_t enabled;                  /* 1 if trigger ran */
} env_trig_out_t;

COLD_TEXT void    env_trig_sanitize(env_trig_cfg_t *c);
COLD_TEXT void    env_trig_reset(void);
COLD_TEXT void    env_trig_process_block(const env_trig_cfg_t *cfg, const float key[DSP_MAX_BLOCK_SIZE], env_trig_out_t *out);
COLD_TEXT uint8_t env_trig_take_meter_cc(void);

#endif /* TONEX_ENV_TRIG_H */
