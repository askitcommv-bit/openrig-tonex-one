#ifndef FX_RUN_H
#define FX_RUN_H
/* A block's knobs on their way (fx_run_t, fx.h), apart so the host tests run it
 * (tests/test_knob_glide.c). */
#include "dsp_block.h"
#include "fx.h"

/* Two steps of ~5 ms each, once per audio block */
#define FX_RUN_STEP ((float)DSP_BLOCK_SIZE / ((float)DSP_BLOCK_SIZE + 240.0f))
/* Closer than this a knob is there: far below what a 7-bit step does */
#define FX_RUN_THERE 0.01f

/* 1 when the block stands as `b` asks, every knob in place: what it finds in nearly every audio block */
static inline int fx_run_there(const fx_run_t *r, const fx_block_t *b) {
    uint32_t have, want;
    uint16_t have2, want2;
    __builtin_memcpy(&have, &r->set, 4u);
    __builtin_memcpy(&want, b, 4u);
    __builtin_memcpy(&have2, (const uint8_t *)&r->set + 4, 2u);
    __builtin_memcpy(&want2, (const uint8_t *)b + 4, 2u);
    return !r->moving && have == want && have2 == want2;
}
_Static_assert(sizeof(fx_block_t) == 6u, "fx_run_there compares all of it");

/* The block with every knob in place: one that starts, or that nobody hears */
static inline void fx_run_set(fx_run_t *r, const fx_block_t *b) {
    r->set = *b;
    r->moving = 0u;
    for (int n = 0; n < 4; n++) r->k[n] = r->lead[n] = (float)(b->p[n] & 0x7Fu);
}

/* One audio block further towards `b`, a block of the same type that plays on */
static inline void fx_run_follow(fx_run_t *r, const fx_block_t *b) {
    r->enabled = b->enabled;
    for (uint8_t n = 0u; n < 4u; n++) {
        if (r->p[n] != b->p[n]) r->moving |= (uint8_t)(1u << n);
        r->p[n] = b->p[n];
    }
    if (!r->moving) return;
    for (uint8_t n = 0u; n < 4u; n++) {
        if (!((r->moving >> n) & 1u)) continue;
        const float to = (float)(r->p[n] & 0x7Fu);
        r->lead[n] += FX_RUN_STEP * (to - r->lead[n]);
        r->k[n]    += FX_RUN_STEP * (r->lead[n] - r->k[n]);
        const float off = to - r->k[n], ahead = to - r->lead[n];
        if (off < FX_RUN_THERE && off > -FX_RUN_THERE && ahead < FX_RUN_THERE && ahead > -FX_RUN_THERE) {
            r->k[n] = r->lead[n] = to;
            r->moving &= (uint8_t)~(1u << n);
        }
    }
}

#endif
