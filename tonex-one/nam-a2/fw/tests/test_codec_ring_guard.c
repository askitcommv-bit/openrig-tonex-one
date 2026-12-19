#include <assert.h>
#include <stdint.h>
#include <stdio.h>
#include "../codec_ring_guard.h"

typedef struct {
    uint32_t rx_wr, rx_rd;
    uint32_t tx_wr, tx_rd;
    uint32_t underruns;
    uint32_t pad_events;
    uint32_t pad_frames;
    uint32_t tx_target;
} sim_ring_t;

static void sim_init(sim_ring_t *r, uint32_t tx_target) {
    r->rx_wr = r->rx_rd = 0u;
    r->tx_rd = 0u;
    r->tx_wr = tx_target;
    r->underruns = 0u;
    r->pad_events = 0u;
    r->pad_frames = 0u;
    r->tx_target = tx_target;
}

static void sim_advance_sai(sim_ring_t *r, uint32_t frames) {
    for (uint32_t i = 0; i < frames; i++) {
        r->rx_wr++;
        if (r->tx_wr != r->tx_rd) {
            r->tx_rd++;
        } else {
            r->underruns++;
        }
    }
}

static void sim_process_block_n(sim_ring_t *r, uint32_t blk, uint32_t dsp_frames) {
    uint32_t rx_avail = r->rx_wr - r->rx_rd;
    uint32_t tx_used  = r->tx_wr - r->tx_rd;
    if (codec_rx_should_trim(rx_avail, tx_used, blk, r->tx_target)) {
        r->rx_rd = r->rx_wr - blk;
    }
    r->rx_rd += blk;

    sim_advance_sai(r, dsp_frames);

    rx_avail = r->rx_wr - r->rx_rd;
    tx_used  = r->tx_wr - r->tx_rd;
    uint32_t excess = codec_rx_underrun_excess(rx_avail, tx_used, blk, r->tx_target);
    if (excess > 0u) {
        r->rx_rd += excess;
        rx_avail = r->rx_wr - r->rx_rd;
    }
    uint32_t pad = codec_tx_reprime_frames(rx_avail, tx_used, blk, r->tx_target);
    if (pad > 0u) {
        r->tx_wr += pad;
        r->pad_events++;
        r->pad_frames += pad;
    }
    r->tx_wr += blk;
}

static void sim_process_block(sim_ring_t *r, uint32_t dsp_frames) {
    sim_process_block_n(r, 48u, dsp_frames);
}

static uint32_t sim_pipe_depth(const sim_ring_t *r) {
    return (r->rx_wr - r->rx_rd) + (r->tx_wr - r->tx_rd);
}

int main(void) {
    sim_ring_t r;

    /* 1. Healthy steady state (including 86% CPU = 42 frames): zero underruns, zero pads, exact pipe==96 */
    sim_init(&r, 96u);
    for (int b = 0; b < 200; b++) {
        while ((r.rx_wr - r.rx_rd) < 48u) sim_advance_sai(&r, 2u);
        sim_process_block(&r, 42u);
        assert(sim_pipe_depth(&r) == 96u);
    }
    assert(r.underruns == 0u);
    assert(r.pad_events == 0u);

    /* 2. Transient near-miss (tx_used dips to 2 without underrun): zero pad, zero latency creep */
    sim_init(&r, 96u);
    sim_advance_sai(&r, 56u); /* 8 frames late jitter -> rx_avail=56, tx_used=40 */
    sim_process_block(&r, 38u); /* tx_used hits 2 right before write, rx_avail=46, pipe_before=48 */
    assert(r.underruns == 0u);
    assert(r.pad_events == 0u);
    assert(sim_pipe_depth(&r) == 96u);

    /* 3. Mid-block DSP overrun (e.g. 1093 us = 53 frames spike causing 5 underruns):
     *    excess RX trimmed on the underrun boundary -> exact pipe==96, zero permanent creep! */
    sim_init(&r, 96u);
    sim_advance_sai(&r, 48u);
    sim_process_block(&r, 53u);
    assert(r.underruns == 5u);
    assert(sim_pipe_depth(&r) == 96u);

    /* 4. Moderate 2.5 ms stall: self-heals back to exact tx_target=96 */
    sim_init(&r, 96u);
    sim_advance_sai(&r, 120u); /* 24 underruns */
    assert(r.underruns == 24u);
    sim_process_block(&r, 18u);
    assert(r.pad_events == 1u);
    assert(r.pad_frames == 30u);
    assert(sim_pipe_depth(&r) == 96u);

    /* Following 100 heavy blocks run cleanly with zero further underruns or pads */
    uint32_t und_after = r.underruns;
    uint32_t pad_after = r.pad_events;
    for (int b = 0; b < 100; b++) {
        while ((r.rx_wr - r.rx_rd) < 48u) sim_advance_sai(&r, 2u);
        sim_process_block(&r, 42u);
        assert(sim_pipe_depth(&r) == 96u);
    }
    assert(r.underruns == und_after);
    assert(r.pad_events == pad_after);

    /* 5. Massive 69 ms stall (e.g. CODEC_DIAG I2C storm): self-heals to exact tx_target=96 */
    sim_init(&r, 96u);
    sim_advance_sai(&r, 3312u);
    sim_process_block(&r, 18u);
    assert(sim_pipe_depth(&r) == 96u);
    assert(r.pad_frames == 30u);

    /* 6. Tiny 2-frame underrun: self-heals back to exact tx_target=96 */
    sim_init(&r, 96u);
    sim_advance_sai(&r, 98u);
    assert(r.underruns == 2u);
    sim_process_block(&r, 18u);
    assert(sim_pipe_depth(&r) == 96u);

    /* 7. DSP_BLOCK_SIZE=24, tx_target=48: steady heavy 70% (17 fr), stall recovery, zero creep */
    sim_init(&r, 48u);
    for (int b = 0; b < 200; b++) {
        while ((r.rx_wr - r.rx_rd) < 24u) sim_advance_sai(&r, 2u);
        sim_process_block_n(&r, 24u, 17u);
        assert(sim_pipe_depth(&r) == 48u);
    }
    assert(r.underruns == 0u);
    assert(r.pad_events == 0u);
    sim_advance_sai(&r, 3312u); /* 69 ms stall */
    sim_process_block_n(&r, 24u, 9u);
    assert(sim_pipe_depth(&r) == 48u);

    /* 8. ik129 Tier 1 tx_target=88: steady 75% (36 fr) + stall recovery, exact pipe==88 */
    sim_init(&r, 88u);
    for (int b = 0; b < 200; b++) {
        while ((r.rx_wr - r.rx_rd) < 48u) sim_advance_sai(&r, 2u);
        sim_process_block(&r, 36u);
        assert(sim_pipe_depth(&r) == 88u);
    }
    assert(r.underruns == 0u);
    assert(r.pad_events == 0u);
    sim_advance_sai(&r, 3312u);
    sim_process_block(&r, 18u);
    assert(sim_pipe_depth(&r) == 88u);

    printf("test_codec_ring_guard: all 8 scenarios passed.\n");
    return 0;
}
