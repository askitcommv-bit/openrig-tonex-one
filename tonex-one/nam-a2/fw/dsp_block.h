#ifndef TONEX_DSP_BLOCK_H
#define TONEX_DSP_BLOCK_H

#include <stdint.h>

#ifndef DSP_BLOCK_SIZE
#define DSP_BLOCK_SIZE 48
#endif

#define DSP_BLK_MS_SCALE ((float)DSP_BLOCK_SIZE * (1.0f / 48.0f))
#define DSP_BLK_PER_MS   (48u / (uint32_t)DSP_BLOCK_SIZE)

#endif
