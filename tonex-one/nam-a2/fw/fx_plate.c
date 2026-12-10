/* Figure-of-eight reverb tank for Reverb models 5 (Studio Plate) and 6 (Cloud).
 *
 * Built from the block diagram and delay table in Jon Dattorro, "Effect Design, Part 1:
 * Reverberator and Other Filters", J. Audio Eng. Soc. 45(9), 1997: a bandwidth filter and four
 * input diffusers feed a tank of two cross-coupled halves (modulated allpass, delay, damping,
 * decay, allpass, delay); fourteen taps inside the tank make the stereo output.
 *
 * The paper's lengths are for 29,761 Hz. The tank here runs at 24 kHz (every second sample in,
 * linear interpolation out), and its largest size is 0.82 of the paper's, so the whole tank fits
 * in the 15,104 half floats one Freeverb tank already has, in DTCM / OCRAM. Studio Plate uses
 * 0.72 of that with the paper's light modulation; Cloud uses all of it, with deep slow
 * modulation, stronger diffusion, a darker input and decay up to near-infinite.
 *
 * plate_block runs from ITCM via the cold blob (EXT_ITCM): it costs no boot-image space. */
#include "fx_plate.h"
#include "cold.h"

#define K_TANK 0.661268f /* 24000 / 29761 * 0.82: paper length -> samples at full size */
#define MODX   40u       /* ring room past a modulated allpass's base length */

/* Full-size ring lengths at 24 kHz, in layout order */
enum {
    L_IN0 = 115, L_IN1 = 86, L_IN2 = 306, L_IN3 = 223, /* input diffusers: 142, 107, 379, 277 */
    L_AP1 = 444, L_D1 = 2945, L_AP2 = 1190, L_D2 = 2460, /* 672, 4453, 1800, 3720 */
    L_AP3 = 600, L_D3 = 2789, L_AP4 = 1756, L_D4 = 2092  /* 908, 4217, 2656, 3163 */
};
typedef char plate_mem_check[(L_IN0 + L_IN1 + L_IN2 + L_IN3 + L_AP1 + MODX + L_D1 + L_AP2 + L_D2 +
                              L_AP3 + MODX + L_D3 + L_AP4 + L_D4 <= (int)PLATE_MEM_SAMPLES) ? 1 : -1];

/* Output taps from the paper (29,761 Hz samples). Left: D3, D3, AP4, D4, D1, AP2, D2;
 * right: D1, D1, AP2, D2, D3, AP4, D4. Signs are applied in plate_block. */
EXT_ITCM_RO static const uint16_t TAP_L[7] = { 266, 2974, 1913, 1996, 1990, 187, 1066 };
EXT_ITCM_RO static const uint16_t TAP_R[7] = { 353, 3627, 1228, 2673, 2111, 335, 121 };

static inline float lfo_sin(uint32_t ph) {
    float x = (float)(int32_t)ph * (1.0f / 2147483648.0f);
    return 4.0f * x * (1.0f - ((x < 0.0f) ? -x : x));
}

/* Delay: returns the sample written len steps ago, then stores x. */
static inline float pl_delay(plate_line_t *L, fxs_t *m, float x) {
    fxs_t *p = m + L->off + L->idx;
    float y = fxs_ld(*p);
    *p = fxs_st(x);
    if (++L->idx >= L->len) L->idx = 0u;
    return y;
}

/* Allpass, w = x + g*buf, y = buf - g*w (g < 0 inverts it, as the paper's decay diffusion 1). */
static inline float pl_allpass(plate_line_t *L, fxs_t *m, float x, float g) {
    fxs_t *p = m + L->off + L->idx;
    float b = fxs_ld(*p);
    float w = x + g * b;
    *p = fxs_st(w);
    if (++L->idx >= L->len) L->idx = 0u;
    return b - g * w;
}

/* Allpass whose delay d (1 < d < len) moves: linear interpolation between ring samples. */
static inline float pl_allpass_mod(plate_line_t *L, fxs_t *m, float x, float g, float d) {
    uint32_t di = (uint32_t)d;
    float fr = d - (float)di;
    uint32_t len = L->len;
    uint32_t r0 = (L->idx >= di) ? (L->idx - di) : (L->idx + len - di);
    uint32_t r1 = (r0 == 0u) ? (len - 1u) : (r0 - 1u);
    const fxs_t *base = m + L->off;
    float b = fxs_ld(base[r0]) * (1.0f - fr) + fxs_ld(base[r1]) * fr;
    float w = x + g * b;
    m[L->off + L->idx] = fxs_st(w);
    if (++L->idx >= len) L->idx = 0u;
    return b - g * w;
}

/* The sample written d steps ago (1 <= d < len). */
static inline float pl_tap(const plate_line_t *L, const fxs_t *m, uint32_t d) {
    uint32_t p = (L->idx >= d) ? (L->idx - d) : (L->idx + L->len - d);
    return fxs_ld(m[L->off + p]);
}

static uint16_t pl_len(uint32_t full, float size) {
    uint32_t n = (uint32_t)((float)full * size + 0.5f);
    return (uint16_t)((n < 2u) ? 2u : n);
}

EXT_ITCM void plate_setup(plate_t *P, int cloud) {
    const float s = cloud ? 1.0f : 0.72f;
    plate_line_t *lines[12] = { &P->in_ap[0], &P->in_ap[1], &P->in_ap[2], &P->in_ap[3],
                                &P->ap1, &P->d1, &P->ap2, &P->d2, &P->ap3, &P->d3, &P->ap4, &P->d4 };
    EXT_ITCM_RO static const uint16_t full[12] = { L_IN0, L_IN1, L_IN2, L_IN3, L_AP1 + MODX, L_D1, L_AP2, L_D2,
                                       L_AP3 + MODX, L_D3, L_AP4, L_D4 };
    uint32_t off = 0u;
    for (int i = 0; i < 12; i++) {
        lines[i]->off = (uint16_t)off;
        lines[i]->idx = 0u;
        /* the input diffusers keep their length; the tank scales with the size */
        lines[i]->len = (i < 4) ? full[i] : pl_len(full[i], s);
        off += full[i];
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
        P->mod_exc = 17.0f;                 /* +-0.7 ms: a slow, wide swirl */
        P->lfo1_inc = 55477u;               /* 0.31 Hz */
        P->lfo3_inc = 76951u;               /* 0.43 Hz */
        P->in_g1 = 0.82f; P->in_g2 = 0.72f; /* thicker diffusion: no early echoes, just wash */
        P->bw = 0.45f;                      /* darker input */
        P->dec_lo = 0.62f; P->dec_span = 0.365f; /* 0.62 .. 0.985 */
        P->damp_lo = 0.12f;
        P->out_g = 12.0f;
    } else {
        P->mod_exc = 6.0f;                  /* the paper's ~0.5 ms excursion */
        P->lfo1_inc = 178957u;              /* 1.0 Hz */
        P->lfo3_inc = 166430u;              /* 0.93 Hz */
        P->in_g1 = 0.75f; P->in_g2 = 0.625f;
        P->bw = 0.80f;
        P->dec_lo = 0.25f; P->dec_span = 0.68f;  /* 0.25 .. 0.93 */
        P->damp_lo = 0.0005f;
        P->out_g = 11.0f;
    }
    P->lfo1 = 0u;
    P->lfo3 = 0x40000000u;
    P->bw_lp = P->damp_l = P->damp_r = 0.0f;
    P->tail_l = P->tail_r = P->prev_l = P->prev_r = 0.0f;
    P->mode = cloud ? 2u : 1u;
}

EXT_ITCM void plate_block(plate_t *P, fxs_t *mem, const float in[48], float out_l[48], float out_r[48],
                          float decay, float damping) {
    const float dec   = P->dec_lo + decay * P->dec_span;
    const float damp  = P->damp_lo + damping * 0.62f;
    const float dd2   = (dec + 0.15f > 0.5f) ? 0.5f : ((dec + 0.15f < 0.25f) ? 0.25f : dec + 0.15f);
    const float g1 = P->in_g1, g2 = P->in_g2, bw = P->bw, exc = P->mod_exc;
    float bw_lp = P->bw_lp, dl = P->damp_l, dr = P->damp_r;
    float tl = P->tail_l, tr = P->tail_r, pl = P->prev_l, pr = P->prev_r;
    uint32_t lfo1 = P->lfo1, lfo3 = P->lfo3;

    for (int j = 0; j < 24; j++) {
        /* in at half rate: the mean of each pair, then the bandwidth filter */
        float x = 0.5f * (in[2 * j] + in[2 * j + 1]);
        bw_lp += bw * (x - bw_lp);
        x = pl_allpass(&P->in_ap[0], mem, bw_lp, g1);
        x = pl_allpass(&P->in_ap[1], mem, x, g1);
        x = pl_allpass(&P->in_ap[2], mem, x, g2);
        x = pl_allpass(&P->in_ap[3], mem, x, g2);

        /* the tank: each half takes the input plus the other half's tail */
        float a = x + dec * tr;
        float b = x + dec * tl;
        a = pl_allpass_mod(&P->ap1, mem, a, -0.70f, P->mod_base1 + exc * lfo_sin(lfo1));
        b = pl_allpass_mod(&P->ap3, mem, b, -0.70f, P->mod_base3 + exc * lfo_sin(lfo3));
        lfo1 += P->lfo1_inc;
        lfo3 += P->lfo3_inc;
        a = pl_delay(&P->d1, mem, a);
        b = pl_delay(&P->d3, mem, b);
        dl += (1.0f - damp) * (a - dl);
        dr += (1.0f - damp) * (b - dr);
        a = pl_allpass(&P->ap2, mem, dl * dec, dd2);
        b = pl_allpass(&P->ap4, mem, dr * dec, dd2);
        tl = pl_delay(&P->d2, mem, a);
        tr = pl_delay(&P->d4, mem, b);

        /* the paper's output taps */
        const uint16_t *L = P->tap_l, *R = P->tap_r;
        float yl = pl_tap(&P->d3, mem, L[0]) + pl_tap(&P->d3, mem, L[1]) - pl_tap(&P->ap4, mem, L[2])
                 + pl_tap(&P->d4, mem, L[3]) - pl_tap(&P->d1, mem, L[4]) - pl_tap(&P->ap2, mem, L[5])
                 - pl_tap(&P->d2, mem, L[6]);
        float yr = pl_tap(&P->d1, mem, R[0]) + pl_tap(&P->d1, mem, R[1]) - pl_tap(&P->ap2, mem, R[2])
                 + pl_tap(&P->d2, mem, R[3]) - pl_tap(&P->d3, mem, R[4]) - pl_tap(&P->ap4, mem, R[5])
                 - pl_tap(&P->d4, mem, R[6]);
        /* the paper's 0.6 per tap, and the gain that puts it level with the classic types (outside
         * the tank, whose half-float memory saturates at +-1) */
        yl *= 0.6f * P->out_g;
        yr *= 0.6f * P->out_g;

        /* back to 48 kHz: halfway, then the new sample */
        out_l[2 * j]     = 0.5f * (pl + yl);
        out_r[2 * j]     = 0.5f * (pr + yr);
        out_l[2 * j + 1] = yl;
        out_r[2 * j + 1] = yr;
        pl = yl;
        pr = yr;
    }
    P->bw_lp = bw_lp; P->damp_l = dl; P->damp_r = dr;
    P->tail_l = tl; P->tail_r = tr; P->prev_l = pl; P->prev_r = pr;
    P->lfo1 = lfo1; P->lfo3 = lfo3;
}
