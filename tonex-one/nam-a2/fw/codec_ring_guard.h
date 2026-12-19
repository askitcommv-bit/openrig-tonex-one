#ifndef TONEX_CODEC_RING_GUARD_H
#define TONEX_CODEC_RING_GUARD_H

#include <stdint.h>

static inline int codec_rx_should_trim(uint32_t rx_avail, uint32_t tx_used,
                                       uint32_t block_frames, uint32_t tx_target) {
    if (tx_used == 0u && rx_avail > block_frames) return 1;
    if (rx_avail > tx_target) return 1;
    return 0;
}

static inline uint32_t codec_tx_reprime_frames(uint32_t rx_avail, uint32_t tx_used,
                                               uint32_t block_frames, uint32_t tx_target) {
    if (tx_target <= block_frames) return 0u;
    uint32_t target_before = tx_target - block_frames;
    uint32_t pipe_before = rx_avail + tx_used;
    if (tx_used < 4u && pipe_before < target_before) {
        return target_before - pipe_before;
    }
    return 0u;
}

static inline uint32_t codec_rx_underrun_excess(uint32_t rx_avail, uint32_t tx_used,
                                                uint32_t block_frames, uint32_t tx_target) {
    if (tx_used != 0u || tx_target <= block_frames) return 0u;
    uint32_t target_before = tx_target - block_frames;
    if (rx_avail > target_before) {
        return rx_avail - target_before;
    }
    return 0u;
}

#endif
