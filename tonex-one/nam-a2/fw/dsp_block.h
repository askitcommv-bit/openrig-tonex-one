#ifndef TONEX_DSP_BLOCK_H
#define TONEX_DSP_BLOCK_H

#include <stdint.h>

enum {
    AUDIO_MODE_LOW_LATENCY   = 0u, /* 12-sample DSP block @ 192 kHz codec (OSR=4), 48-frame TX cushion */
    AUDIO_MODE_HIGH_HEADROOM = 1u  /* 48-sample DSP block @ 48 kHz codec (OSR=1), 144-frame TX cushion */
};

#ifdef DSP_RUNTIME_AUDIO_MODE

#define DSP_MAX_BLOCK_SIZE 48

extern uint8_t  g_dsp_audio_mode;
extern uint32_t g_dsp_block_size;
extern uint32_t g_dsp_blk_per_ms;
extern float    g_dsp_blk_ms_scale;
extern float    g_dsp_blk_inv;

#define DSP_BLOCK_SIZE     ((int)g_dsp_block_size)
#define DSP_BLK_MS_SCALE   (g_dsp_blk_ms_scale)
#define DSP_BLK_PER_MS     (g_dsp_blk_per_ms)
#define DSP_BLK_INV        (g_dsp_blk_inv)
#define DSP_AUDIO_MODE     (g_dsp_audio_mode)
#define DSP_IS_LOW_LATENCY (g_dsp_audio_mode == AUDIO_MODE_LOW_LATENCY)
#define DSP_HAS_SMALL_BLOCK 1
#define DSP_NUPC_MOD6       1

static inline uint8_t dsp_audio_mode_supported_mask(void) {
    return 0x03u; /* bit 0 = Low Latency (12/OSR4), bit 1 = High Headroom (48/OSR1) */
}

void dsp_audio_mode_set_vars(uint8_t mode);

#else

#ifndef DSP_BLOCK_SIZE
#define DSP_BLOCK_SIZE 48
#endif
#define DSP_MAX_BLOCK_SIZE DSP_BLOCK_SIZE

#if (DSP_BLOCK_SIZE < 8) || (DSP_BLOCK_SIZE > 48) || ((48 % DSP_BLOCK_SIZE) != 0) || ((DSP_BLOCK_SIZE % 4) != 0)
#error "DSP_BLOCK_SIZE must divide 48, be a multiple of 4, and be in [8, 48] (8, 12, 16, 24, or 48)"
#endif

#define DSP_BLK_MS_SCALE   ((float)DSP_BLOCK_SIZE * (1.0f / 48.0f))
#define DSP_BLK_PER_MS     (48u / (uint32_t)DSP_BLOCK_SIZE)
#define DSP_BLK_INV        (1.0f / (float)DSP_BLOCK_SIZE)
#define DSP_IS_LOW_LATENCY (DSP_BLOCK_SIZE <= 12)
#define DSP_AUDIO_MODE     (DSP_IS_LOW_LATENCY ? AUDIO_MODE_LOW_LATENCY : AUDIO_MODE_HIGH_HEADROOM)
#if DSP_BLOCK_SIZE <= 24
#define DSP_HAS_SMALL_BLOCK 1
#else
#define DSP_HAS_SMALL_BLOCK 0
#endif
#if (DSP_BLOCK_SIZE % 6) == 0
#define DSP_NUPC_MOD6 1
#else
#define DSP_NUPC_MOD6 0
#endif

static inline uint8_t dsp_audio_mode_supported_mask(void) {
    return (DSP_BLOCK_SIZE <= 12) ? 0x01u : 0x02u;
}

#endif

#endif
