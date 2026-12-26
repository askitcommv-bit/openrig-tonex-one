/* codec_hiir.h - Shared 2x / 4x polyphase allpass HIIR half-band resampler.
 *
 * Used by both ToneX One (codec.c, AK4619VN TDM128) and TONEX Pedal (codec_ik129.c, PCM1863/PCM1789)
 * so both boards share identical filter coefficients, ordering, and phase response. */
#ifndef CODEC_HIIR_H
#define CODEC_HIIR_H

#ifndef CODEC_OSR
#define CODEC_OSR 1u
#endif
#ifndef CODEC_HIIR_ORDER
#define CODEC_HIIR_ORDER 6u
#endif

#if defined(DSP_RUNTIME_AUDIO_MODE) || (CODEC_OSR >= 2u)

typedef struct { float z; } ap1_t;

static inline __attribute__((always_inline)) float ap1_step(ap1_t *s, float c, float x) {
    float y = s->z + c * x;
    s->z = x - c * y;
    return y;
}

typedef struct { ap1_t a0[3]; ap1_t a1[3]; } hiir_s1_t;

static inline __attribute__((always_inline)) float hiir_s1_dec(hiir_s1_t *s, float x_even, float x_odd) {
#if CODEC_HIIR_ORDER == 5u
    float v0 = ap1_step(&s->a0[0], 0.0610907f, x_odd);
    v0 = ap1_step(&s->a0[1], 0.4304638f, v0);
    v0 = ap1_step(&s->a0[2], 0.8766567f, v0);
    float v1 = ap1_step(&s->a1[0], 0.2210652f, x_even);
    v1 = ap1_step(&s->a1[1], 0.6509648f, v1);
    return 0.5f * (v0 + v1);
#else
    float v0 = ap1_step(&s->a0[0], 0.0441819f, x_odd);
    v0 = ap1_step(&s->a0[1], 0.3307442f, v0);
    v0 = ap1_step(&s->a0[2], 0.7020529f, v0);
    float v1 = ap1_step(&s->a1[0], 0.1641889f, x_even);
    v1 = ap1_step(&s->a1[1], 0.5150869f, v1);
    v1 = ap1_step(&s->a1[2], 0.8948896f, v1);
    return 0.5f * (v0 + v1);
#endif
}

static inline __attribute__((always_inline)) void hiir_s1_int(hiir_s1_t *s, float x, float *y_even, float *y_odd) {
#if CODEC_HIIR_ORDER == 5u
    float v0 = ap1_step(&s->a0[0], 0.0610907f, x);
    v0 = ap1_step(&s->a0[1], 0.4304638f, v0);
    v0 = ap1_step(&s->a0[2], 0.8766567f, v0);
    float v1 = ap1_step(&s->a1[0], 0.2210652f, x);
    v1 = ap1_step(&s->a1[1], 0.6509648f, v1);
    *y_even = v0;
    *y_odd = v1;
#else
    float v0 = ap1_step(&s->a0[0], 0.0441819f, x);
    v0 = ap1_step(&s->a0[1], 0.3307442f, v0);
    v0 = ap1_step(&s->a0[2], 0.7020529f, v0);
    float v1 = ap1_step(&s->a1[0], 0.1641889f, x);
    v1 = ap1_step(&s->a1[1], 0.5150869f, v1);
    v1 = ap1_step(&s->a1[2], 0.8948896f, v1);
    *y_even = v0;
    *y_odd = v1;
#endif
}

#if defined(DSP_RUNTIME_AUDIO_MODE) || (CODEC_OSR == 4u)

typedef struct { ap1_t a0[2]; ap1_t a1[2]; } hiir_s2_t;

static inline __attribute__((always_inline)) float hiir_s2_dec(hiir_s2_t *s, float x_even, float x_odd) {
#if CODEC_HIIR_ORDER == 5u
    float v0 = ap1_step(&s->a0[0], 0.0792218f, x_odd);
    v0 = ap1_step(&s->a0[1], 0.7050347f, v0);
    float v1 = ap1_step(&s->a1[0], 0.3097571f, x_even);
    return 0.5f * (v0 + v1);
#else
    float v0 = ap1_step(&s->a0[0], 0.0481486f, x_odd);
    v0 = ap1_step(&s->a0[1], 0.4203417f, v0);
    float v1 = ap1_step(&s->a1[0], 0.1891165f, x_even);
    v1 = ap1_step(&s->a1[1], 0.7630743f, v1);
    return 0.5f * (v0 + v1);
#endif
}

static inline __attribute__((always_inline)) void hiir_s2_int(hiir_s2_t *s, float x, float *y_even, float *y_odd) {
#if CODEC_HIIR_ORDER == 5u
    float v0 = ap1_step(&s->a0[0], 0.0792218f, x);
    v0 = ap1_step(&s->a0[1], 0.7050347f, v0);
    float v1 = ap1_step(&s->a1[0], 0.3097571f, x);
    *y_even = v0;
    *y_odd = v1;
#else
    float v0 = ap1_step(&s->a0[0], 0.0481486f, x);
    v0 = ap1_step(&s->a0[1], 0.4203417f, v0);
    float v1 = ap1_step(&s->a1[0], 0.1891165f, x);
    v1 = ap1_step(&s->a1[1], 0.7630743f, v1);
    *y_even = v0;
    *y_odd = v1;
#endif
}

#endif /* CODEC_OSR == 4u */
#endif /* CODEC_OSR >= 2u */

#endif /* CODEC_HIIR_H */
