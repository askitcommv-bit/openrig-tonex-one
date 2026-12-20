#ifndef TONEX_FX_STORE_H
#define TONEX_FX_STORE_H

/* Delay lines and reverb tanks store 16-bit floats (v1.3.46): the same memory as int16, but the
 * rounding error follows the signal instead of sitting at a fixed -78 dBFS floor. With int16 and
 * truncation inside the feedback loops a quiet guitar got audible hiss (about 40 dB below the
 * playing) and tails died early; with half floats the error stays ~70 dB below the signal at any
 * level, and tails decay as they should. The M7 converts f16 <-> f32 in one instruction (VCVTB).
 * All-zero bits are 0.0, so memset still clears them. */
#if defined(__ARM_FP16_FORMAT_IEEE)
typedef __fp16 fxs_t;
#else
typedef _Float16 fxs_t; /* host unit tests */
#endif

/* The same +/-0.999 ceiling as f_to_q15, so loud signals saturate exactly as with int16 and only
 * the resolution changed. */
#if defined(__GNUC__)
#define FXS_ALWAYS_INLINE __attribute__((always_inline))
#else
#define FXS_ALWAYS_INLINE
#endif

static inline FXS_ALWAYS_INLINE float fxs_ld(fxs_t s) {
    return (float)s;
}

static inline FXS_ALWAYS_INLINE fxs_t fxs_st(float x) {
    if (x > 0.999f)  x = 0.999f;
    if (x < -0.999f) x = -0.999f;
    return (fxs_t)x;
}

#endif /* TONEX_FX_STORE_H */
