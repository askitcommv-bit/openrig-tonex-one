/* Figure-of-eight reverb tank for Reverb models 5 (Studio Plate) and 6 (Cloud).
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
 * plate_block runs from ITCM via the cold blob (EXT_ITCM): it costs no boot-image space. */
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
    /* slow_mem (SDRAM): 2945 + 2460 + 2789 = 8,194 floats */
    L_D1  = 2945, L_D2 = 2460, L_D3 = 2789                 /* 4453, 3720, 4217 */
};
typedef char plate_fast_check[(L_IN0 + L_IN1 + L_IN2 + L_IN3 + L_AP1 + MODX + L_AP2 +
                               L_AP3 + MODX + L_AP4 + L_D4 <= (int)PLATE_FAST_SAMPLES) ? 1 : -1];
typedef char plate_slow_check[(L_D1 + L_D2 + L_D3 <= (int)PLATE_SLOW_SAMPLES) ? 1 : -1];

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
EXT_ITCM_RO static const uint16_t TAP_L[7] = { 266, 2974, 1913, 1996, 1990, 187, 1066 };
EXT_ITCM_RO static const uint16_t TAP_R[7] = { 353, 3627, 1228, 2673, 2111, 335, 121 };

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

static uint16_t pl_len(uint32_t full, float size) {
    uint32_t n = (uint32_t)((float)full * size + 0.5f);
    return (uint16_t)((n < 2u) ? 2u : n);
}

EXT_ITCM void plate_setup(plate_t *P, int cloud) {
    const float s = cloud ? 1.0f : 0.72f;
    /* fast_mem layout (DTCM / OCRAM) */
    plate_line_t *flines[9] = { &P->in_ap[0], &P->in_ap[1], &P->in_ap[2], &P->in_ap[3],
                                &P->ap1, &P->ap2, &P->ap3, &P->ap4, &P->d4 };
    EXT_ITCM_RO static const uint16_t ffull[9] = {
        L_IN0, L_IN1, L_IN2, L_IN3, L_AP1 + MODX, L_AP2, L_AP3 + MODX, L_AP4, L_D4
    };
    uint32_t off = 0u;
    for (int i = 0; i < 9; i++) {
        flines[i]->off = (uint16_t)off;
        flines[i]->idx = 0u;
        flines[i]->len = (i < 4) ? ffull[i] : pl_len(ffull[i], s);
        off += ffull[i];
    }
    /* slow_mem layout (SDRAM): d1, d2, d3 */
    plate_line_t *slines[3] = { &P->d1, &P->d2, &P->d3 };
    EXT_ITCM_RO static const uint16_t sfull[3] = { L_D1, L_D2, L_D3 };
    off = 0u;
    for (int i = 0; i < 3; i++) {
        slines[i]->off = (uint16_t)off;
        slines[i]->idx = 0u;
        slines[i]->len = pl_len(sfull[i], s);
        off += sfull[i];
    }
    /* modulated allpasses: their base delay, with MODX of room around it at any size */
    P->ap1.len = (uint16_t)(pl_len(L_AP1, s) + MODX);
    P->ap3.len = (uint16_t)(pl_len(L_AP3, s) + MODX);
    P->mod_base1 = (float)pl_len(L_AP1, s) + 0.5f * (float)MODX;
    P->mod_base3 = (float)pl_len(L_AP3, s) + 0.5f * (float)MODX;
    for (int i = 0; i < 7; i++) {
        P->tap_l[i] = pl_len(TAP_L[i], K_TANK * s);
        P->tap_r[i] = pl_len(TAP_R[i], K_TANK * s);
    }
    if (cloud) {
        P->mod_exc = 6.0f;                  /* +-0.25 ms: lush slow swirl without 1.5-4 kHz FM hiss */
        P->lfo1_inc = 42950u;               /* 0.24 Hz @ 24 kHz */
        P->lfo3_inc = 59056u;               /* 0.33 Hz @ 24 kHz */
        P->in_g1 = 0.80f; P->in_g2 = 0.70f; /* thick diffusion, smooth wash */
        P->bw = 0.34f;                      /* warm ~2.0 kHz input bandwidth */
        P->dec_lo = 0.62f; P->dec_span = 0.365f; /* 0.62 .. 0.985 */
        P->damp_lo = 0.22f; P->damp_span = 0.60f;
        P->out_g = 10.0f;
    } else {
        P->mod_exc = 2.0f;                  /* +-0.08 ms: silky plate motion without 1.5-4 kHz FM hiss */
        P->lfo1_inc = 116322u;              /* 0.65 Hz @ 24 kHz */
        P->lfo3_inc = 105585u;              /* 0.59 Hz @ 24 kHz */
        P->in_g1 = 0.75f; P->in_g2 = 0.625f;
        P->bw = 0.55f;                      /* natural EMT plate ~4.1 kHz input bandwidth */
        P->dec_lo = 0.25f; P->dec_span = 0.68f;  /* 0.25 .. 0.93 */
        P->damp_lo = 0.12f; P->damp_span = 0.66f;
        P->out_g = 9.5f;
    }
    P->lfo1 = 0u;
    P->lfo3 = 0x40000000u;
    P->bw_lp = P->damp_l = P->damp_r = 0.0f;
    P->tail_l = P->tail_r = P->prev_l = P->prev_r = 0.0f;
    P->aa_in_z1 = P->aa_in_z2 = 0.0f;
    P->aa_ol_z1 = P->aa_ol_z2 = 0.0f;
    P->aa_or_z1 = P->aa_or_z2 = 0.0f;
    P->mode = cloud ? 2u : 1u;
}

EXT_ITCM void plate_block(plate_t *P, float *fast_mem, float *slow_mem,
                          const float in[48], float out_l[48], float out_r[48],
                          float decay, float damping) {
    const float dec   = P->dec_lo + decay * P->dec_span;
    const float damp  = P->damp_lo + damping * P->damp_span;
    const float dd2   = (dec + 0.15f > 0.5f) ? 0.5f : ((dec + 0.15f < 0.25f) ? 0.25f : dec + 0.15f);
    const float g1 = P->in_g1, g2 = P->in_g2, bw = P->bw, exc = P->mod_exc;
    const float out_scale = 0.6f * P->out_g;
    float bw_lp = P->bw_lp, dl = P->damp_l, dr = P->damp_r;
    float tl = P->tail_l, tr = P->tail_r, pl = P->prev_l, pr = P->prev_r;
    float iz1 = P->aa_in_z1, iz2 = P->aa_in_z2;
    float olz1 = P->aa_ol_z1, olz2 = P->aa_ol_z2;
    float orz1 = P->aa_or_z1, orz2 = P->aa_or_z2;
    uint32_t lfo1 = P->lfo1, lfo3 = P->lfo3;

    for (int j = 0; j < 24; j++) {
        /* Anti-aliased 48 -> 24 kHz decimation (2nd-order 8.5 kHz Butterworth) */
        (void)aa_step(in[2 * j], &iz1, &iz2);
        float x = aa_step(in[2 * j + 1], &iz1, &iz2);

        bw_lp += bw * (x - bw_lp);
        x = pl_allpass(&P->in_ap[0], fast_mem, bw_lp, g1);
        x = pl_allpass(&P->in_ap[1], fast_mem, x, g1);
        x = pl_allpass(&P->in_ap[2], fast_mem, x, g2);
        x = pl_allpass(&P->in_ap[3], fast_mem, x, g2);

        /* the tank: each half takes the input plus the other half's tail */
        float a = x + dec * tr;
        float b = x + dec * tl;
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
    P->lfo1 = lfo1; P->lfo3 = lfo3;
}
