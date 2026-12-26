/* Figure-of-eight reverb tank for Reverb models 5 (Studio Plate), 6 (Cloud) and 7 (Shimmer Plate).
 *
 * Built from the block diagram and delay table in Jon Dattorro, "Effect Design, Part 1:
 * Reverberator and Other Filters", J. Audio Eng. Soc. 45(9), 1997: a bandwidth filter and four
 * input diffusers feed a tank of two cross-coupled halves (modulated allpass, delay, damping,
 * decay, allpass, delay); fourteen taps inside the tank make the stereo output.
 *
 * The tank runs at 24 kHz in 32-bit float with 2nd-order 8.5 kHz Butterworth anti-aliasing on
 * input and reconstruction on output (zero fp16 quantization hiss and zero ultrasonic mirror
 * images). The short, high-touch lines (in_ap[0..3], ap1..4, d4: 6,892 floats = 27.6 KB) reuse
 * rev_tank_t in zero-wait DTCM/OCRAM, while only the three long delays (d1..d3: 8,194 floats =
 * 32.8 KB) sit in SDRAM.
 *
 * Shimmer Plate (#63) is the Cloud-sized tank with a pitch shifter beside each half's feedback:
 * a share of what goes round is added back an interval higher (or lower), so the tail climbs in
 * octaves or fifths while it decays. Added, not blended: blending two unrelated signals loses
 * power on every pass and would cut the tail short. It stays stable because the shifted energy
 * only ever moves one way (up; down for -1 octave), so every band still decays at the tank's own
 * rate. The one way back would be aliasing (an octave up past 12 kHz folds down at 24 kHz), so a
 * ~5 kHz low-pass sits in front of each shifter, and a 150 Hz high-pass after it keeps
 * octave-down mud out. Each shifter is two crossfaded grains reading a ring in SDRAM, sin^2
 * windows whose gains always sum to 1.
 *
 * plate_block runs from ITCM via the cold blob (EXT_ITCM); plate_setup and the interval setup run
 * from cold SDRAM code (once per type switch / interval change). Neither costs boot-image space. */
#include "fx_plate.h"
#include "cold.h"

#define K_TANK 0.661268f /* 24000 / 29761 * 0.82: paper length -> samples at full 24 kHz size */
#define MODX   40u       /* ring room past a modulated allpass's base length */

/* Full-size ring lengths at 24 kHz */
enum {
    /* fast_mem (DTCM / OCRAM): 730 + 484 + 1190 + 640 + 1756 + 2092 = 6,892 floats */
    L_IN0 = 115, L_IN1 = 86, L_IN2 = 306, L_IN3 = 223,     /* input diffusers: 142, 107, 379, 277 */
    L_AP1 = 444, L_AP2 = 1190, L_AP3 = 600, L_AP4 = 1756,  /* 672, 1800, 908, 2656 */
    L_D4  = 2092,                                          /* 3163 */
    /* slow_mem (SDRAM): 2945 + 2460 + 2789 + 480 = 8,674 floats */
    L_D1  = 2945, L_D2 = 2460, L_D3 = 2789,                /* 4453, 3720, 4217 */
    L_PRE = 480                                            /* 20 ms @ 24 kHz pre-delay */
};
typedef char plate_fast_check[(L_IN0 + L_IN1 + L_IN2 + L_IN3 + L_AP1 + MODX + L_AP2 +
                               L_AP3 + MODX + L_AP4 + L_D4 <= (int)PLATE_FAST_SAMPLES) ? 1 : -1];
typedef char plate_slow_check[(L_D1 + L_D2 + L_D3 + L_PRE <= (int)PLATE_SLOW_SAMPLES) ? 1 : -1];

/* 2nd-order Butterworth LPF @ 8.5 kHz / 48 kHz (Direct Form II Transposed).
 * Suppresses 12-24 kHz input aliasing and 20-24 kHz linear-upsampling mirror images. */
#define AA_B0  0.170733f
#define AA_B1  0.341467f
#define AA_B2  0.170733f
#define AA_A1 (-0.540870f)
#define AA_A2  0.223803f

static inline float aa_step(float x, float *z1, float *z2) {
    float y = AA_B0 * x + *z1;
    *z1 = AA_B1 * x - AA_A1 * y + *z2;
    *z2 = AA_B2 * x - AA_A2 * y;
    return y;
}

/* Output taps from the paper (29,761 Hz samples). Left: D3, D3, AP4, D4, D1, AP2, D2;
 * right: D1, D1, AP2, D2, D3, AP4, D4. Signs are applied in plate_block. */
COLD_RODATA static const uint16_t TAP_L[7] = { 266, 2974, 1913, 1996, 1990, 187, 1066 };
COLD_RODATA static const uint16_t TAP_R[7] = { 353, 3627, 1228, 2673, 2111, 335, 121 };

static inline float lfo_sin(uint32_t ph) {
    float x = (float)(int32_t)ph * (1.0f / 2147483648.0f);
    return 4.0f * x * (1.0f - ((x < 0.0f) ? -x : x));
}

/* Wide safety ceiling (+12 dB headroom in 32-bit float; guards against runaway without clipping
 * hot post-amp signals inside the tank). */
static inline float pl_clamp(float x) {
    if (x > 4.0f)  return 4.0f;
    if (x < -4.0f) return -4.0f;
    return x;
}

/* Delay: returns the sample written len steps ago, then stores x. */
static inline float pl_delay(plate_line_t *L, float *m, float x) {
    float *p = m + L->off + L->idx;
    float y = *p;
    *p = pl_clamp(x);
    if (++L->idx >= L->len) L->idx = 0u;
    return y;
}

/* Allpass, w = x + g*buf, y = buf - g*w (g < 0 inverts it, as the paper's decay diffusion 1). */
static inline float pl_allpass(plate_line_t *L, float *m, float x, float g) {
    float *p = m + L->off + L->idx;
    float b = *p;
    float w = x + g * b;
    *p = pl_clamp(w);
    if (++L->idx >= L->len) L->idx = 0u;
    return b - g * w;
}

/* Allpass whose delay d (1 < d < len) moves: linear interpolation between ring samples. */
static inline float pl_allpass_mod(plate_line_t *L, float *m, float x, float g, float d) {
    uint32_t di = (uint32_t)d;
    float fr = d - (float)di;
    uint32_t len = L->len;
    uint32_t r0 = (L->idx >= di) ? (L->idx - di) : (L->idx + len - di);
    uint32_t r1 = (r0 == 0u) ? (len - 1u) : (r0 - 1u);
    const float *base = m + L->off;
    float b = base[r0] * (1.0f - fr) + base[r1] * fr;
    float w = x + g * b;
    m[L->off + L->idx] = pl_clamp(w);
    if (++L->idx >= len) L->idx = 0u;
    return b - g * w;
}

/* The sample written d steps ago (1 <= d < len). */
static inline float pl_tap(const plate_line_t *L, const float *m, uint32_t d) {
    uint32_t p = (L->idx >= d) ? (L->idx - d) : (L->idx + L->len - d);
    return m[L->off + p];
}

/* Pitch shifter grains: 3072 (L, 128 ms) and 3328 (R, 138.7 ms) samples at 24 kHz inside a
 * PLATE_SHIM_N (4096) ring so the two halves disperse cleanly without beating. */
#define SHIM_MASK    (PLATE_SHIM_N - 1u)
#define SHIM_GRAIN   3072.0f
#define SHIM_GRAIN_R 3328.0f
#define SHIM_HP      0.9622f /* one-pole high-pass, 150 Hz at 24 kHz */
#define SHIM_LP      0.7300f /* one-pole low-pass, ~5 kHz at 24 kHz (two in a row) */
#ifndef SHIM_MAX
#define SHIM_MAX     0.40f   /* the shifted share at Shimmer 100 % */
#endif
typedef char plate_shim_check[(PLATE_SHIM_OFF >= L_D1 + L_D2 + L_D3 + L_PRE &&
                               (uint32_t)SHIM_GRAIN + 2u < PLATE_SHIM_N &&
                               (uint32_t)SHIM_GRAIN_R + 2u < PLATE_SHIM_N) ? 1 : -1];

/* The ring's sample d steps back (1 <= d <= SHIM_GRAIN + 1), between samples by linear interpolation. */
static inline float shim_read(const float *ring, uint32_t wr, float d) {
    uint32_t di = (uint32_t)d;
    float fr = d - (float)di;
    float a = ring[(wr - di) & SHIM_MASK];
    float b = ring[(wr - di - 1u) & SHIM_MASK];
    return a + fr * (b - a);
}

/* One sample through a shifter: stores x, returns it shifted. Two grains half a period apart;
 * each fades out (sin^2) where its delay jumps, and their gains always sum to 1. */
static inline float shim_step(float *ring, uint32_t wr, uint32_t *ph, int32_t inc, float grain, float x) {
    ring[wr & SHIM_MASK] = x;
    const uint32_t p1 = *ph, p2 = p1 + 0x80000000u;
    *ph = p1 + (uint32_t)inc;
    const float d1 = 1.0f + (float)p1 * (grain / 4294967296.0f);
    const float d2 = 1.0f + (float)p2 * (grain / 4294967296.0f);
    const float s = lfo_sin(p1 >> 1); /* sin(pi * phase): 0 where grain 1 jumps */
    const float w1 = s * s;
    return w1 * shim_read(ring, wr, d1) + (1.0f - w1) * shim_read(ring, wr, d2);
}

/* Phase steps for `interval` (REV_SHIM_*): left half, right half. +1 oct & +5th puts the octave
 * in one half and the fifth in the other; the cross-coupled tank mixes them. */
COLD_TEXT static void shim_set_interval(plate_t *P, uint8_t interval) {
    COLD_RODATA static const float RATIO[4][2] = {
        { 2.0f, 2.0f },          /* +1 octave */
        { 1.4983071f, 1.4983071f }, /* +5th (7 semitones) */
        { 2.0f, 1.4983071f },    /* +1 octave & +5th */
        { 0.5f, 0.5f },          /* -1 octave */
    };
    const uint8_t iv = interval & 3u;
    COLD_RODATA static const float GRAIN[2] = { SHIM_GRAIN, SHIM_GRAIN_R };
    for (int h = 0; h < 2; h++) {
        P->shim_inc[h] = (int32_t)((1.0f - RATIO[iv][h]) * (4294967296.0f / GRAIN[h]));
    }
    P->shim_iv = iv;
}

static uint16_t pl_len(uint32_t full, float size) {
    uint32_t n = (uint32_t)((float)full * size + 0.5f);
    return (uint16_t)((n < 2u) ? 2u : n);
}

/* Once per type switch: cold code in SDRAM, keeping ITCM for what runs per sample. */
COLD_TEXT void plate_setup(plate_t *P, int kind) {
    const int cloud = (kind != PLATE_STUDIO); /* Shimmer Plate: the Cloud-sized tank */
    const float s = cloud ? 1.0f : 0.72f;
    /* fast_mem layout (DTCM / OCRAM) */
    plate_line_t *flines[9] = { &P->in_ap[0], &P->in_ap[1], &P->in_ap[2], &P->in_ap[3],
                                &P->ap1, &P->ap2, &P->ap3, &P->ap4, &P->d4 };
    COLD_RODATA static const uint16_t ffull[9] = {
        L_IN0, L_IN1, L_IN2, L_IN3, L_AP1 + MODX, L_AP2, L_AP3 + MODX, L_AP4, L_D4
    };
    uint32_t off = 0u;
    for (int i = 0; i < 9; i++) {
        flines[i]->off = (uint16_t)off;
        flines[i]->idx = 0u;
        flines[i]->len = (i < 4) ? ffull[i] : pl_len(ffull[i], s);
        off += ffull[i];
    }
    /* slow_mem layout (SDRAM): d1, d2, d3, pre_dly */
    plate_line_t *slines[3] = { &P->d1, &P->d2, &P->d3 };
    COLD_RODATA static const uint16_t sfull[3] = { L_D1, L_D2, L_D3 };
    off = 0u;
    for (int i = 0; i < 3; i++) {
        slines[i]->off = (uint16_t)off;
        slines[i]->idx = 0u;
        slines[i]->len = pl_len(sfull[i], s);
        off += sfull[i];
    }
    P->pre_dly.off = (uint16_t)off;
    P->pre_dly.idx = 0u;
    P->pre_dly.len = cloud ? 480u : 360u; /* 20 ms Cloud, 15 ms Studio Plate @ 24 kHz */
    /* modulated allpasses: their base delay, with MODX of room around it at any size */
    P->ap1.len = (uint16_t)(pl_len(L_AP1, s) + MODX);
    P->ap3.len = (uint16_t)(pl_len(L_AP3, s) + MODX);
    P->mod_base1 = (float)pl_len(L_AP1, s) + 0.5f * (float)MODX;
    P->mod_base3 = (float)pl_len(L_AP3, s) + 0.5f * (float)MODX;
    for (int i = 0; i < 7; i++) {
        P->tap_l[i] = pl_len(TAP_L[i], K_TANK * s);
        P->tap_r[i] = pl_len(TAP_R[i], K_TANK * s);
    }
    if (kind == PLATE_SHIMMER) {
        P->mod_exc = 3.0f;                  /* gentle motion: the shifters already move the tail */
        P->lfo1_inc = 53687u;               /* 0.30 Hz @ 24 kHz */
        P->lfo3_inc = 71583u;               /* 0.40 Hz @ 24 kHz */
        P->in_g1 = 0.78f; P->in_g2 = 0.68f; /* smooth onset, no flutter for the octaves to copy */
        P->bw = 0.50f;                      /* ~3.4 kHz input: room for the shimmer to sparkle */
        P->dec_lo = 0.60f; P->dec_span = 0.385f; /* 0.60 .. 0.985 */
        P->damp_lo = 0.10f; P->damp_span = 0.60f;
        P->out_g = 4.4f;
    } else if (cloud) {
        P->mod_exc = 6.0f;                  /* +-0.25 ms: lush slow swirl without 1.5-4 kHz FM hiss */
        P->lfo1_inc = 42950u;               /* 0.24 Hz @ 24 kHz */
        P->lfo3_inc = 59056u;               /* 0.33 Hz @ 24 kHz */
        P->in_g1 = 0.80f; P->in_g2 = 0.70f; /* thick diffusion, smooth wash */
        P->bw = 0.34f;                      /* warm ~2.0 kHz input bandwidth */
        P->dec_lo = 0.62f; P->dec_span = 0.365f; /* 0.62 .. 0.985 */
        P->damp_lo = 0.22f; P->damp_span = 0.60f;
        P->out_g = 4.6f;
    } else {
        P->mod_exc = 2.0f;                  /* +-0.08 ms: silky plate motion without 1.5-4 kHz FM hiss */
        P->lfo1_inc = 116322u;              /* 0.65 Hz @ 24 kHz */
        P->lfo3_inc = 105585u;              /* 0.59 Hz @ 24 kHz */
        P->in_g1 = 0.75f; P->in_g2 = 0.625f;
        P->bw = 0.55f;                      /* natural EMT plate ~4.1 kHz input bandwidth */
        P->dec_lo = 0.25f; P->dec_span = 0.68f;  /* 0.25 .. 0.93 */
        P->damp_lo = 0.12f; P->damp_span = 0.66f;
        P->out_g = 4.2f;
    }
    P->lfo1 = 0u;
    P->lfo3 = 0x40000000u;
    P->bw_lp = P->damp_l = P->damp_r = 0.0f;
    P->tail_l = P->tail_r = P->prev_l = P->prev_r = 0.0f;
    P->aa_in_z1 = P->aa_in_z2 = 0.0f;
    P->aa_ol_z1 = P->aa_ol_z2 = 0.0f;
    P->aa_or_z1 = P->aa_or_z2 = 0.0f;
    P->shim_ph[0] = 0u;
    P->shim_ph[1] = 0x40000000u; /* the halves' grains out of step: no shared flutter */
    P->shim_hx[0] = P->shim_hx[1] = P->shim_hy[0] = P->shim_hy[1] = 0.0f;
    P->shim_hx2[0] = P->shim_hx2[1] = P->shim_hy2[0] = P->shim_hy2[1] = 0.0f;
    P->shim_lp[0][0] = P->shim_lp[0][1] = P->shim_lp[1][0] = P->shim_lp[1][1] = 0.0f;
    P->shim_wr = 0u;
    P->shim_iv = 0xFFu;
    P->mod_slew = -1.0f;
    P->mode = (uint8_t)(kind + 1);
}

EXT_ITCM void plate_block(plate_t *P, float *fast_mem, float *slow_mem,
                          const float in[DSP_MAX_BLOCK_SIZE], float out_l[DSP_MAX_BLOCK_SIZE], float out_r[DSP_MAX_BLOCK_SIZE],
                          float decay, float damping, float shimmer, uint8_t interval, uint8_t mod_cc) {
    const float dec   = P->dec_lo + decay * P->dec_span;
    const float damp  = P->damp_lo + damping * P->damp_span;
    const float dd2   = (dec + 0.15f > 0.5f) ? 0.5f : ((dec + 0.15f < 0.25f) ? 0.25f : dec + 0.15f);
    const float g1 = P->in_g1, g2 = P->in_g2, bw = P->bw;
    const float exc_to = (mod_cc == 0u) ? P->mod_exc : (((float)((mod_cc & 0x7Fu) - 1u) * (1.0f / 126.0f)) * 16.0f);
    float exc = (P->mod_slew < 0.0f) ? exc_to : P->mod_slew;
    const float out_scale = 0.6f * P->out_g;
    float bw_lp = P->bw_lp, dl = P->damp_l, dr = P->damp_r;
    float tl = P->tail_l, tr = P->tail_r, pl = P->prev_l, pr = P->prev_r;
    float iz1 = P->aa_in_z1, iz2 = P->aa_in_z2;
    float olz1 = P->aa_ol_z1, olz2 = P->aa_ol_z2;
    float orz1 = P->aa_or_z1, orz2 = P->aa_or_z2;
    uint32_t lfo1 = P->lfo1, lfo3 = P->lfo3;
    /* Shimmer Plate: how much of each half's feedback goes through its shifter. The shifters run
     * at Shimmer 0 too, so turning it up later starts from the tail, not old ring contents. */
    const int shim = (P->mode == (uint8_t)(PLATE_SHIMMER + 1));
    if (shim && P->shim_iv != (interval & 3u)) shim_set_interval(P, interval);
    const float amt = shimmer * SHIM_MAX;
    float *ring_l = slow_mem + PLATE_SHIM_OFF, *ring_r = ring_l + PLATE_SHIM_N;
    uint32_t swr = P->shim_wr, sph0 = P->shim_ph[0], sph1 = P->shim_ph[1];
    const int32_t sinc0 = P->shim_inc[0], sinc1 = P->shim_inc[1];
    float hx0 = P->shim_hx[0], hy0 = P->shim_hy[0], hx1 = P->shim_hx[1], hy1 = P->shim_hy[1];
    float gx0 = P->shim_hx2[0], gy0 = P->shim_hy2[0], gx1 = P->shim_hx2[1], gy1 = P->shim_hy2[1];
    float la0 = P->shim_lp[0][0], lb0 = P->shim_lp[0][1], la1 = P->shim_lp[1][0], lb1 = P->shim_lp[1][1];

    for (int j = 0; j < (DSP_BLOCK_SIZE / 2); j++) {
        /* Anti-aliased 48 -> 24 kHz decimation (2nd-order 8.5 kHz Butterworth) + natural pre-delay */
        (void)aa_step(in[2 * j], &iz1, &iz2);
        float x = aa_step(in[2 * j + 1], &iz1, &iz2);
        x = pl_delay(&P->pre_dly, slow_mem, x);

        bw_lp += bw * (x - bw_lp);
        x = pl_allpass(&P->in_ap[0], fast_mem, bw_lp, g1);
        x = pl_allpass(&P->in_ap[1], fast_mem, x, g1);
        x = pl_allpass(&P->in_ap[2], fast_mem, x, g2);
        x = pl_allpass(&P->in_ap[3], fast_mem, x, g2);

        /* the tank: each half takes the input plus the other half's tail (Shimmer Plate: part of
         * that tail pitch-shifted first) */
        float fl = tl, fr = tr;
        if (shim) {
            la0 += SHIM_LP * (tl - la0); lb0 += SHIM_LP * (la0 - lb0);
            la1 += SHIM_LP * (tr - la1); lb1 += SHIM_LP * (la1 - lb1);
            const float sl = shim_step(ring_l, swr, &sph0, sinc0, SHIM_GRAIN, lb0);
            const float sr = shim_step(ring_r, swr, &sph1, sinc1, SHIM_GRAIN_R, lb1);
            swr++;
            hy0 = SHIM_HP * (hy0 + sl - hx0); hx0 = sl;
            hy1 = SHIM_HP * (hy1 + sr - hx1); hx1 = sr;
            /* second stage: 12 dB/oct, so -1 octave can't pile energy into the lows, where the
             * tank loses least (measured on the pedal: one stage held a -1 octave tail for ever) */
            gy0 = SHIM_HP * (gy0 + hy0 - gx0); gx0 = hy0;
            gy1 = SHIM_HP * (gy1 + hy1 - gx1); gx1 = hy1;
            fl += amt * gy0;
            fr += amt * gy1;
        }
        exc += 0.0014f * (exc_to - exc); /* 30 ms: it is a length, so a step is a click */
        float a = x + dec * fr;
        float b = x + dec * fl;
        a = pl_allpass_mod(&P->ap1, fast_mem, a, -0.70f, P->mod_base1 + exc * lfo_sin(lfo1));
        b = pl_allpass_mod(&P->ap3, fast_mem, b, -0.70f, P->mod_base3 + exc * lfo_sin(lfo3));
        lfo1 += P->lfo1_inc;
        lfo3 += P->lfo3_inc;
        a = pl_delay(&P->d1, slow_mem, a);
        b = pl_delay(&P->d3, slow_mem, b);
        dl += (1.0f - damp) * (a - dl);
        dr += (1.0f - damp) * (b - dr);
        a = pl_allpass(&P->ap2, fast_mem, dl * dec, dd2);
        b = pl_allpass(&P->ap4, fast_mem, dr * dec, dd2);
        tl = pl_delay(&P->d2, slow_mem, a);
        tr = pl_delay(&P->d4, fast_mem, b);

        /* the paper's output taps */
        const uint16_t *L = P->tap_l, *R = P->tap_r;
        float yl = pl_tap(&P->d3, slow_mem, L[0]) + pl_tap(&P->d3, slow_mem, L[1]) - pl_tap(&P->ap4, fast_mem, L[2])
                 + pl_tap(&P->d4, fast_mem, L[3]) - pl_tap(&P->d1, slow_mem, L[4]) - pl_tap(&P->ap2, fast_mem, L[5])
                 - pl_tap(&P->d2, slow_mem, L[6]);
        float yr = pl_tap(&P->d1, slow_mem, R[0]) + pl_tap(&P->d1, slow_mem, R[1]) - pl_tap(&P->ap2, fast_mem, R[2])
                 + pl_tap(&P->d2, slow_mem, R[3]) - pl_tap(&P->d3, slow_mem, R[4]) - pl_tap(&P->ap4, fast_mem, R[5])
                 - pl_tap(&P->d4, fast_mem, R[6]);
        yl *= out_scale;
        yr *= out_scale;

        /* Clean 24 -> 48 kHz reconstruction: linear interp + 2nd-order 8.5 kHz Butterworth */
        out_l[2 * j]     = aa_step(0.5f * (pl + yl), &olz1, &olz2);
        out_r[2 * j]     = aa_step(0.5f * (pr + yr), &orz1, &orz2);
        out_l[2 * j + 1] = aa_step(yl, &olz1, &olz2);
        out_r[2 * j + 1] = aa_step(yr, &orz1, &orz2);
        pl = yl;
        pr = yr;
    }
    P->bw_lp = bw_lp; P->damp_l = dl; P->damp_r = dr;
    P->tail_l = tl; P->tail_r = tr; P->prev_l = pl; P->prev_r = pr;
    P->aa_in_z1 = iz1; P->aa_in_z2 = iz2;
    P->aa_ol_z1 = olz1; P->aa_ol_z2 = olz2;
    P->aa_or_z1 = orz1; P->aa_or_z2 = orz2;
    P->mod_slew = exc;
    P->lfo1 = lfo1; P->lfo3 = lfo3;
    P->shim_wr = (uint16_t)(swr & SHIM_MASK);
    P->shim_ph[0] = sph0; P->shim_ph[1] = sph1;
    P->shim_hx[0] = hx0; P->shim_hy[0] = hy0; P->shim_hx[1] = hx1; P->shim_hy[1] = hy1;
    P->shim_hx2[0] = gx0; P->shim_hy2[0] = gy0; P->shim_hx2[1] = gx1; P->shim_hy2[1] = gy1;
    P->shim_lp[0][0] = la0; P->shim_lp[0][1] = lb0; P->shim_lp[1][0] = la1; P->shim_lp[1][1] = lb1;
}
