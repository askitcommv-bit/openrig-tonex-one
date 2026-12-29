#include "acoustic.h"
#include "dsp_math.h"
#include "cold.h"

#ifdef __arm__
COLD_TEXT __attribute__((flatten)) static float ac_exp2(float x) { return fast_exp2(x); }
#define fast_exp2 ac_exp2
#endif

#include <stddef.h>

extern void *memset(void *dst, int c, size_t n);

/* Electric guitar -> acoustic guitar body + 12-string engine (v1.3.23).
 *
 * Four stages, all in zero-wait ITCM/DTCM:
 *   1. De-pickup EQ (cuts magnetic low-mid thickness + 2.3 kHz coil resonance,
 *      restores rolled-off 6-10 kHz string air) + 8-band modal body EQ.
 *   2. Fast/slow envelope pick-attack transient shaper on a >2.2 kHz tap so
 *      electric sustain gets woody bronze/nylon string snap.
 *   3. 3-tap prime-spaced damped wood-body micro-chamber (1.65 / 2.85 / 4.65 ms)
 *      for real soundbox time resonance without sounding like reverb.
 *   4. Band-split 12-string course generator (voices 4 & 5, reworked v1.3.34):
 *      - Low courses (<~990 Hz, E2..G3) -> waveform-locked SOLA + Catmull-Rom
 *        +1 octave companion strings, HP/LP shaped like thin bronze strings.
 *      - Upper courses (>~380 Hz, B3/E4) -> pitch-pure tight pick-offset stereo
 *        paired unison (1.9/3.3 ms, +/-0.2c micro-drift, zero chorus warble). */

#define ACOUSTIC_BANDS   8
#define ACOUSTIC_VOICES  6

#define WOOD_LEN         256u
#define WOOD_MASK        (WOOD_LEN - 1u)
#define OCT_BUF_LEN      2048u
#define OCT_BUF_MASK     (OCT_BUF_LEN - 1u)
#define UNI_BUF_LEN      1024u
#define UNI_BUF_MASK     (UNI_BUF_LEN - 1u)

enum {
    BAND_PEAK   = 0,
    BAND_HPF    = 1,
    BAND_LPF    = 2,
    BAND_HSHELF = 3
};

typedef struct {
    float   hz;
    float   q;
    float   db;    /* gain at Tone = 64 and Piezo/12-Str = 0 */
    float   tone;  /* dB added at Tone = 127 (subtracted at Tone = 0) */
    float   piezo; /* dB added at Piezo/12-Str = 127 */
    uint8_t kind;
} ac_band_def_t;

typedef struct {
    float b0, b1, b2, a1, a2;
} ac_bq_t;

typedef struct {
    ac_bq_t  bq[ACOUSTIC_BANDS];
    float    z[2][ACOUSTIC_BANDS][2]; /* [ch][band][z1, z2] */
    /* Pick-attack transient & body-bloom envelope shaper state */
    float    env_fast;
    float    env_slow;
    float    bloom_env;
    float    snap_lp;
    /* Wood micro-chamber filter state (6-tap damped body-box matrix) */
    float    wood_lp[3];
    uint8_t  ext_depth_cc;  /* v1.6 (#77): fx_ext_p[blk][0]; 0 = default 50%, 1..127 = 0..100% */
    uint8_t  ext_attack_cc; /* v1.6 (#77): fx_ext_p[blk][1]; 0 = default 100%, 1..127 = 0..200% */
    /* 12-string low-course split & shimmer filter state */
    float    split_lp1;
    float    oct_lp;
    float    oct_hp_x;
    float    oct_hp_y;
    float    oct_air_lp;
    float    uni_hp_x;
    float    uni_hp_y;
    float    tone, piezo; /* the knobs the body EQ was made for */
    uint8_t  designed;
    uint8_t  voice;
} acoustic_slot_t;

/* Shared zero-wait time buffers in .noinit_itcm (~7.5 KB total, 0 DTCM / 0 OCRAM).
 * Cleared automatically on slot switch or acoustic_reset_slot(). */
typedef struct {
    float    wood_buf[3][WOOD_LEN];
    int16_t  oct_buf[OCT_BUF_LEN];
    int16_t  uni_buf[UNI_BUF_LEN];
    uint32_t wood_wr;
    uint32_t oct_wr;
    uint32_t uni_wr;
    fx_pitch_voice_t oct_v;
    float    lfo_ph1;
    float    lfo_ph2;
    int8_t   owner_slot;
    uint8_t  inited;
} acoustic_shared_t;

static acoustic_slot_t   g_ac[FX_ASSIGNABLE_SLOTS] __attribute__((section(".dtcm")));
static acoustic_shared_t g_ac_sh __attribute__((section(".noinit_itcm")));

/* 8 bands per voice:
 *   0: Sub HPF           (tighten bottom to cavity roll-off)
 *   1: De-Pickup Mid Cut (remove humbucker/pickup low-mid boxiness)
 *   2: De-Pickup Coil Dip(remove magnetic pickup 2.1-2.5 kHz nasal peak)
 *   3: Body Air (A0)     (Helmholtz cavity peak)
 *   4: Body Top (T1)     (spruce/cedar main top dipole)
 *   5: Bridge / String   (acoustic bronze/nylon upper-mid presence)
 *   6: De-Pickup Air Shf (recover >5.5 kHz harmonics lost by pickup inductance, or LPF on Nylon)
 *   7: Sparkle / Piezo   (9 kHz string sheen) */
static const ac_band_def_t k_voice[ACOUSTIC_VOICES][ACOUSTIC_BANDS] = {
    { /* 0 Dreadnought */
        {  95.0f, 0.707f,  0.0f,  0.0f,  0.0f, BAND_HPF },
        { 480.0f, 0.65f, -11.5f,  2.0f,  0.0f, BAND_PEAK },
        { 2250.0f, 1.80f, -5.5f,  1.5f,  0.0f, BAND_PEAK },
        { 102.0f, 2.70f,  11.5f, -6.5f,  0.0f, BAND_PEAK },
        { 200.0f, 3.00f,   8.5f, -3.5f,  0.0f, BAND_PEAK },
        { 3400.0f, 1.35f,  7.5f,  5.5f,  2.5f, BAND_PEAK },
        { 6000.0f, 0.70f,  5.5f,  4.5f,  9.5f, BAND_HSHELF },
        { 9400.0f, 1.10f,  2.5f,  2.5f,  4.5f, BAND_PEAK },
    },
    { /* 1 Jumbo: deeper A0 cavity, big lush wood top */
        {  72.0f, 0.707f,  0.0f,  0.0f,  0.0f, BAND_HPF },
        { 410.0f, 0.62f, -10.5f,  2.0f,  0.0f, BAND_PEAK },
        { 2150.0f, 1.70f, -5.0f,  1.5f,  0.0f, BAND_PEAK },
        {  84.0f, 2.30f,  13.0f, -7.0f,  0.0f, BAND_PEAK },
        { 168.0f, 2.70f,   9.5f, -3.5f,  0.0f, BAND_PEAK },
        { 2900.0f, 1.20f,  6.5f,  5.0f,  2.0f, BAND_PEAK },
        { 5400.0f, 0.70f,  4.5f,  4.0f,  8.5f, BAND_HSHELF },
        { 8800.0f, 1.00f,  2.0f,  2.0f,  4.0f, BAND_PEAK },
    },
    { /* 2 Parlor: smaller vintage box, higher cavity & crisp woody snap */
        { 125.0f, 0.707f,  0.0f,  0.0f,  0.0f, BAND_HPF },
        { 680.0f, 0.72f,  -9.5f,  1.5f,  0.0f, BAND_PEAK },
        { 2450.0f, 1.85f, -4.5f,  1.0f,  0.0f, BAND_PEAK },
        { 195.0f, 2.90f,  11.0f, -5.0f,  0.0f, BAND_PEAK },
        { 385.0f, 2.50f,   6.0f, -2.0f,  0.0f, BAND_PEAK },
        { 3700.0f, 1.30f,  8.0f,  5.5f,  2.5f, BAND_PEAK },
        { 6400.0f, 0.70f,  5.0f,  4.0f,  7.5f, BAND_HSHELF },
        { 9800.0f, 1.10f,  2.0f,  2.0f,  3.5f, BAND_PEAK },
    },
    { /* 3 Nylon: warm cedar classical body, rounded top, no metallic piezo fizz */
        {  88.0f, 0.707f,  0.0f,  0.0f,  0.0f, BAND_HPF },
        { 580.0f, 0.75f,  -8.5f,  1.0f,  0.0f, BAND_PEAK },
        { 2300.0f, 1.60f, -6.5f,  1.0f,  0.0f, BAND_PEAK },
        { 132.0f, 2.00f,  10.5f, -4.5f,  0.0f, BAND_PEAK },
        { 268.0f, 2.20f,   6.5f, -2.0f,  0.0f, BAND_PEAK },
        { 1550.0f, 0.95f,  4.5f,  3.5f,  1.5f, BAND_PEAK },
        { 4600.0f, 0.707f, 0.0f,  0.0f,  0.0f, BAND_LPF },
        { 3200.0f, 1.00f,  0.0f,  2.5f,  3.0f, BAND_PEAK },
    },
    { /* 4 12-String Dread: tight low-mid so octave courses stay crystal clear */
        { 102.0f, 0.707f,  0.0f,  0.0f,  0.0f, BAND_HPF },
        { 490.0f, 0.65f, -12.0f,  2.0f,  0.0f, BAND_PEAK },
        { 2250.0f, 1.85f, -6.0f,  1.5f,  0.0f, BAND_PEAK },
        { 104.0f, 2.60f,  10.0f, -6.0f,  0.0f, BAND_PEAK },
        { 205.0f, 2.90f,   7.5f, -3.0f,  0.0f, BAND_PEAK },
        { 3600.0f, 1.35f,  8.0f,  5.5f,  2.0f, BAND_PEAK },
        { 6200.0f, 0.70f,  6.5f,  4.5f,  5.0f, BAND_HSHELF },
        { 9800.0f, 1.05f,  3.5f,  2.5f,  3.0f, BAND_PEAK },
    },
    { /* 5 12-String Jumbo: wide ringing big-body 12-string */
        {  78.0f, 0.707f,  0.0f,  0.0f,  0.0f, BAND_HPF },
        { 420.0f, 0.62f, -11.5f,  2.0f,  0.0f, BAND_PEAK },
        { 2150.0f, 1.75f, -5.5f,  1.5f,  0.0f, BAND_PEAK },
        {  86.0f, 2.30f,  11.5f, -6.5f,  0.0f, BAND_PEAK },
        { 172.0f, 2.70f,   8.5f, -3.0f,  0.0f, BAND_PEAK },
        { 3200.0f, 1.25f,  7.0f,  5.0f,  2.0f, BAND_PEAK },
        { 5800.0f, 0.70f,  5.5f,  4.0f,  4.5f, BAND_HSHELF },
        { 9200.0f, 1.00f,  3.0f,  2.0f,  3.0f, BAND_PEAK },
    },
};

static void sin_cos_pos(float w, float *out_s, float *out_c) {
    const float k_pi = 3.14159265f;
    const float k_half_pi = 1.57079633f;
    float sign_c = 1.0f;
    float x = w;
    if (x > k_half_pi) {
        x = k_pi - x;
        sign_c = -1.0f;
    }
    float x2 = x * x;
    *out_s = x * (1.0f + x2 * (-0.16666667f + x2 * (0.00833333f - x2 * 0.00019841f)));
    *out_c = sign_c * (1.0f + x2 * (-0.5f + x2 * (0.04166667f + x2 * (-0.00138889f + x2 * 0.00002480f))));
}

static void design_one(ac_bq_t *bq, const ac_band_def_t *def, float db) {
    float f0 = def->hz;
    if (f0 < 40.0f) f0 = 40.0f;
    if (f0 > 16000.0f) f0 = 16000.0f;
    float q = def->q;
    if (q < 0.5f) q = 0.5f;
    if (q > 8.0f) q = 8.0f;

    if (def->kind == BAND_PEAK && f_abs(db) < 0.15f) {
        bq->b0 = 1.0f;
        bq->b1 = 0.0f;
        bq->b2 = 0.0f;
        bq->a1 = 0.0f;
        bq->a2 = 0.0f;
        return;
    }

    float w0 = (6.2831853f / 48000.0f) * f0;
    float s, c;
    sin_cos_pos(w0, &s, &c);
    float alpha = s / (2.0f * q);
    float b0, b1, b2, a0, a1, a2;

    if (def->kind == BAND_HPF) {
        float k = 1.0f + c;
        b0 = 0.5f * k;
        b1 = -k;
        b2 = 0.5f * k;
        a0 = 1.0f + alpha;
        a1 = -2.0f * c;
        a2 = 1.0f - alpha;
    } else if (def->kind == BAND_LPF) {
        float k = 1.0f - c;
        b0 = 0.5f * k;
        b1 = k;
        b2 = 0.5f * k;
        a0 = 1.0f + alpha;
        a1 = -2.0f * c;
        a2 = 1.0f - alpha;
    } else if (def->kind == BAND_HSHELF) {
        float A = fast_exp2(db * 0.08304820f);
        float beta = 2.0f * fast_exp2(db * 0.04152410f) * alpha;
        b0 = A * ((A + 1.0f) + (A - 1.0f) * c + beta);
        b1 = -2.0f * A * ((A - 1.0f) + (A + 1.0f) * c);
        b2 = A * ((A + 1.0f) + (A - 1.0f) * c - beta);
        a0 = (A + 1.0f) - (A - 1.0f) * c + beta;
        a1 = 2.0f * ((A - 1.0f) - (A + 1.0f) * c);
        a2 = (A + 1.0f) - (A - 1.0f) * c - beta;
    } else {
        float A = fast_exp2(db * 0.08304820f);
        b0 = 1.0f + alpha * A;
        b1 = -2.0f * c;
        b2 = 1.0f - alpha * A;
        a0 = 1.0f + alpha / A;
        a1 = -2.0f * c;
        a2 = 1.0f - alpha / A;
    }

    float inv = 1.0f / a0;
    bq->b0 = b0 * inv;
    bq->b1 = b1 * inv;
    bq->b2 = b2 * inv;
    bq->a1 = a1 * inv;
    bq->a2 = a2 * inv;
}

COLD_TEXT __attribute__((noinline))
static void acoustic_design(acoustic_slot_t *s, uint8_t voice, float tone, float piezo) {
    float t = (tone - 64.0f) / 63.0f;
    float z = piezo * (1.0f / 127.0f);
    const ac_band_def_t *def = k_voice[voice];
    for (int i = 0; i < ACOUSTIC_BANDS; i++) {
        float db = def[i].db + def[i].tone * t + def[i].piezo * z;
        if (db > 18.0f) db = 18.0f;
        if (db < -18.0f) db = -18.0f;
        design_one(&s->bq[i], &def[i], db);
    }
}

static void acoustic_clear_shared(int slot_idx) {
    memset(&g_ac_sh, 0, sizeof(g_ac_sh));
    g_ac_sh.owner_slot = (int8_t)slot_idx;
    g_ac_sh.inited = 1u;
    g_ac_sh.lfo_ph2 = 0.25f; /* quadrature right-channel LFO */
}

void acoustic_reset_slot(int slot_idx) {
    if (slot_idx < 0 || slot_idx >= FX_ASSIGNABLE_SLOTS) return;
    uint8_t saved_depth = g_ac[slot_idx].ext_depth_cc;
    uint8_t saved_attack = g_ac[slot_idx].ext_attack_cc;
    memset(&g_ac[slot_idx], 0, sizeof(g_ac[slot_idx]));
    g_ac[slot_idx].ext_depth_cc = saved_depth;
    g_ac[slot_idx].ext_attack_cc = saved_attack;
    if (!g_ac_sh.inited || g_ac_sh.owner_slot == (int8_t)slot_idx) {
        acoustic_clear_shared(-1);
    }
}

void acoustic_set_ext_p(int slot_idx, uint8_t depth_cc, uint8_t attack_cc) {
    if (slot_idx < 0 || slot_idx >= FX_ASSIGNABLE_SLOTS) return;
    g_ac[slot_idx].ext_depth_cc = depth_cc & 0x7Fu;
    g_ac[slot_idx].ext_attack_cc = attack_cc & 0x7Fu;
}

static inline float tick(const ac_bq_t *b, float *z1, float *z2, float x) {
    float y = b->b0 * x + *z1;
    *z1 = b->b1 * x - b->a1 * y + *z2;
    *z2 = b->b2 * x - b->a2 * y;
    return y;
}

static inline int16_t ac_to_q15(float x) {
    if (x > 0.9999f) x = 0.9999f;
    if (x < -0.9999f) x = -0.9999f;
    return (int16_t)(x * 32767.0f);
}

static inline DSP_ALWAYS_INLINE float ac_read_q15(const int16_t *buf, uint32_t mask, uint32_t wr, float delay) {
    int id = (int)delay;
    float fr = delay - (float)id;
    uint32_t p0 = (wr - (uint32_t)id) & mask;
    uint32_t p1 = (p0 - 1u) & mask;
    float s0 = (float)buf[p0];
    float s1 = (float)buf[p1];
    return (s0 + fr * (s1 - s0)) * (1.0f / 32768.0f);
}

/* Smooth C1 parabolic sine in [-1, +1] for phase in [0, 1) — zero sharp triangle corners. */
static inline float ac_sin_lfo(float ph) {
    float x = 2.0f * ph - 1.0f;
    return 4.0f * x * (1.0f - f_abs(x));
}

static inline DSP_ALWAYS_INLINE float ac_soft_limit(float x) {
    float a = f_abs(x);
    if (a <= 0.90f) return x;
    float excess = a - 0.90f;
    float y = 0.90f + excess / (1.0f + 4.0f * excess);
    return (x < 0.0f) ? -y : y;
}

EXT_ITCM void acoustic_process(int slot_idx, float l[DSP_MAX_BLOCK_SIZE], float r[DSP_MAX_BLOCK_SIZE], const fx_run_t *b) {
    if (slot_idx < 0 || slot_idx >= FX_ASSIGNABLE_SLOTS || !b) return;
    acoustic_slot_t *s = &g_ac[slot_idx];
    uint8_t voice = fx_sub_model(b->model);
    if (voice >= ACOUSTIC_VOICES) voice = 0u;
    const float tone = b->k[1], piezo = b->k[2];
    int is_12str = (voice >= 4u);
    int is_nylon = (voice == 3u);

    if (!g_ac_sh.inited || g_ac_sh.owner_slot != (int8_t)slot_idx) {
        acoustic_clear_shared(slot_idx);
    }

    if (!s->designed || s->voice != voice || s->tone != tone || s->piezo != piezo) {
        if (s->designed && s->voice != voice) {
            memset(s->z, 0, sizeof(s->z));
            s->wood_lp[0] = s->wood_lp[1] = s->wood_lp[2] = 0.0f;
            s->split_lp1 = s->oct_lp = 0.0f;
            s->oct_hp_x = s->oct_hp_y = s->oct_air_lp = 0.0f;
            s->uni_hp_x = s->uni_hp_y = 0.0f;
            g_ac_sh.oct_v.inited = 0u;
        }
        if (cold_code_ready()) {
            acoustic_design(s, voice, tone, piezo);
            s->voice = voice;
            s->tone = tone;
            s->piezo = piezo;
            s->designed = 1u;
        }
    }
    if (!s->designed) return;

    /* Body: dry electric at 0 -> full acoustic body early (default 110 ~ 95%). */
    float t = b->k[0] * (1.0f / 127.0f);
    float mix = t * t * (3.0f - 2.0f * t);
    float dry = 1.0f - mix;
    float z = (float)piezo * (1.0f / 127.0f);

    float lvl = 1.0f;
    const float lv = b->k[3] - 64.0f;
    if (lv != 0.0f) {
        float db = lv * ((lv < 0.0f) ? (12.0f / 64.0f) : (12.0f / 63.0f));
        lvl = db_to_lin_approx(db);
    }
    float wet_g = mix * lvl;
    float dry_g = dry * lvl;

    /* Pick-attack transient snap amount: crisper on steel/12-string, gentle on nylon.
     * Scaled by fx_ext_p[blk][1]: 0 = default 100%, 1..127 = 0..200%. */
    const float atk_scale = (s->ext_attack_cc == 0u) ? 1.0f : ((float)(s->ext_attack_cc - 1u) * (2.0f / 126.0f));
    float snap_amt = (is_nylon ? (0.14f + 0.16f * z) : (0.30f + 0.36f * z)) * atk_scale;

    /* 6-tap prime-spaced damped early-reflection body-box matrix (v1.6, #77).
     * Scaled by fx_ext_p[blk][0]: 0 = default 50%, 1..127 = 0..100%. */
    const uint32_t d0 = is_nylon ? 83u : 79u;
    const uint32_t d1 = (voice == 1u || voice == 5u) ? 149u : ((voice == 2u) ? 113u : 137u);
    const uint32_t d2 = (voice == 1u || voice == 5u) ? 239u : ((voice == 2u) ? 181u : 223u);
    const uint32_t d3 = is_nylon ? 53u : ((voice == 2u) ? 43u : 47u);
    const uint32_t d4 = (voice == 1u || voice == 5u) ? 109u : ((voice == 2u) ? 89u : 97u);
    const uint32_t d5 = (voice == 1u || voice == 5u) ? 199u : ((voice == 2u) ? 151u : 173u);
    const float wood_fb  = (voice == 1u || voice == 5u) ? 0.32f : (is_nylon ? 0.25f : 0.29f);
    const float box_depth = (s->ext_depth_cc == 0u) ? 0.50f : ((float)(s->ext_depth_cc - 1u) * (1.0f / 126.0f));
    const float wood_mix = 0.06f + 0.22f * box_depth; /* 0.17 at default 50%, 0.06..0.28 full range */
    const float wood_lpc = is_nylon ? 0.16f : 0.22f; /* warm wood-wall absorption */

    /* 12-string shimmer blend (active immediately on voices 4 & 5, scaled by 12-String knob). */
    float shimmer   = is_12str ? (0.36f + 0.64f * z) : 0.0f;
    float oct_gain  = 0.68f * shimmer;
    float uni_gain  = 0.15f * shimmer;

    acoustic_shared_t *sh = &g_ac_sh;
    float env_f = s->env_fast;
    float env_s = s->env_slow;
    float env_b = s->bloom_env;
    float snap_lp = s->snap_lp;
    float wl0 = s->wood_lp[0], wl1 = s->wood_lp[1], wl2 = s->wood_lp[2];
    float sp1 = s->split_lp1, olp = s->oct_lp;
    float ohx = s->oct_hp_x, ohy = s->oct_hp_y, oair = s->oct_air_lp;
    float uhx = s->uni_hp_x, uhy = s->uni_hp_y;

    for (int i = 0; i < DSP_BLOCK_SIZE; i++) {
        float in_l = l[i];
        float in_r = r[i];
        float mono = 0.5f * (in_l + in_r);

        /* 1. Velocity-sensitive pick-attack & body-bloom envelope shaper (>2.2 kHz snap + warm bloom). */
        float am = f_abs(mono);
        env_f += ((am > env_f) ? 0.020f : 0.0018f) * (am - env_f);
        env_s += ((am > env_s) ? 0.0014f : 0.00035f) * (am - env_s);
        env_b += ((am > env_b) ? 0.0009f : 0.00028f) * (am - env_b);
        snap_lp += 0.26f * (mono - snap_lp);
        float trans = (env_f - env_s) / (env_s + 0.015f);
        if (trans < 0.0f) trans = 0.0f;
        if (trans > 1.4f) trans = 1.4f;
        float vel = (env_f * 3.0f);
        if (vel > 1.0f) vel = 1.0f;
        float snap = (mono - snap_lp) * (trans * snap_amt * (0.65f + 0.55f * vel));
        float bloom = 1.0f + 0.10f * (env_b / (env_b + 0.12f));

        float yl = in_l * bloom + snap;
        float yr = in_r * bloom + snap;

        /* 2. 8-band De-Pickup + Modal Body EQ (stereo). */
        for (int n = 0; n < ACOUSTIC_BANDS; n++) {
            yl = tick(&s->bq[n], &s->z[0][n][0], &s->z[0][n][1], yl);
            yr = tick(&s->bq[n], &s->z[1][n][0], &s->z[1][n][1], yr);
        }

        /* 3. 6-tap wooden body-box early-reflection matrix (stereo complementary reflections). */
        uint32_t wwr = sh->wood_wr;
        float bm = 0.5f * (yl + yr);
        float r0 = sh->wood_buf[0][(wwr - d0) & WOOD_MASK];
        float r1 = sh->wood_buf[1][(wwr - d1) & WOOD_MASK];
        float r2 = sh->wood_buf[2][(wwr - d2) & WOOD_MASK];
        float e3 = sh->wood_buf[0][(wwr - d3) & WOOD_MASK];
        float e4 = sh->wood_buf[1][(wwr - d4) & WOOD_MASK];
        float e5 = sh->wood_buf[2][(wwr - d5) & WOOD_MASK];
        wl0 += wood_lpc * (r0 - wl0);
        wl1 += wood_lpc * (r1 - wl1);
        wl2 += wood_lpc * (r2 - wl2);
        sh->wood_buf[0][wwr & WOOD_MASK] = bm - wl0 * wood_fb;
        sh->wood_buf[1][wwr & WOOD_MASK] = bm + wl1 * wood_fb;
        sh->wood_buf[2][wwr & WOOD_MASK] = bm - wl2 * wood_fb;
        sh->wood_wr = wwr + 1u;

        float body_l = yl + wood_mix * (0.72f * wl0 - 0.58f * wl1 + 0.46f * wl2 + 0.34f * e3 - 0.28f * e4 + 0.22f * e5);
        float body_r = yr + wood_mix * (-0.72f * wl0 + 0.58f * wl1 + 0.46f * wl2 - 0.34f * e3 + 0.28f * e4 - 0.22f * e5);

        /* 4. Band-split 12-String Acoustic courses (voices 4 & 5). */
        if (is_12str) {
            float post_m = 0.5f * (body_l + body_r);
            /* Gentle 1-pole ~990 Hz LP passes E2..G3 fundamentals + bronze overtones cleanly
             * while taming upper E4 screech before doubling to +1 octave. */
            sp1 += 0.115f * (post_m - sp1);
            sh->oct_wr++;
            sh->oct_buf[sh->oct_wr & OCT_BUF_MASK] = ac_to_q15(sp1);
            /* Waveform-locked SOLA + Catmull-Rom +1 octave (zero 62.5 Hz comb warble!) */
            float oct_raw = fx_pitch_voice_step(sh->oct_buf, OCT_BUF_MASK, sh->oct_wr,
                                                &sh->oct_v, 768.0f, 2.0f);

            /* Thin phosphor-bronze octave string shaping: ~260 Hz HP, ~7.5 kHz silky LP, subtle presence */
            float oct_hp = 0.966f * (ohy + oct_raw - ohx);
            ohx = oct_raw;
            ohy = oct_hp;
            olp += 0.62f * (oct_hp - olp);
            oair += 0.28f * (olp - oair);
            float oct_bright = olp + 0.25f * (olp - oair);

            /* High-passed (>~380 Hz) paired upper-course unison (B3/E4): tight pick-strike offset
             * (1.9 / 3.3 ms) with +/-0.2c micro-drift — natural string shimmer, zero detuned chorus! */
            float uni_hp = 0.951f * (uhy + post_m - uhx);
            uhx = post_m;
            uhy = uni_hp;
            sh->uni_wr++;
            sh->uni_buf[sh->uni_wr & UNI_BUF_MASK] = ac_to_q15(uni_hp);
            sh->lfo_ph1 += (0.19f / 48000.0f);
            if (sh->lfo_ph1 >= 1.0f) sh->lfo_ph1 -= 1.0f;
            sh->lfo_ph2 += (0.27f / 48000.0f);
            if (sh->lfo_ph2 >= 1.0f) sh->lfo_ph2 -= 1.0f;

            float dl =  91.0f + 3.5f * ac_sin_lfo(sh->lfo_ph1); /* 1.90 ms +/- 0.07 ms */
            float dr = 157.0f + 3.5f * ac_sin_lfo(sh->lfo_ph2); /* 3.27 ms +/- 0.07 ms */
            float ul = ac_read_q15(sh->uni_buf, UNI_BUF_MASK, sh->uni_wr, dl);
            float ur = ac_read_q15(sh->uni_buf, UNI_BUF_MASK, sh->uni_wr, dr);

            /* Mono-compatible octave course + subtle stereo upper-course sparkle */
            float dry_keep = 1.0f - 0.14f * shimmer;
            body_l = body_l * dry_keep + oct_bright * (oct_gain * 1.04f) + ul * uni_gain;
            body_r = body_r * dry_keep + oct_bright * (oct_gain * 0.96f) + ur * uni_gain;
        }

        l[i] = ac_soft_limit(body_l * wet_g + in_l * dry_g);
        r[i] = ac_soft_limit(body_r * wet_g + in_r * dry_g);
    }

    s->env_fast   = env_f;
    s->env_slow   = env_s;
    s->bloom_env  = env_b;
    s->snap_lp    = snap_lp;
    s->wood_lp[0] = wl0;
    s->wood_lp[1] = wl1;
    s->wood_lp[2] = wl2;
    s->split_lp1  = sp1;
    s->oct_lp     = olp;
    s->oct_hp_x   = ohx;
    s->oct_hp_y   = ohy;
    s->oct_air_lp = oair;
    s->uni_hp_x   = uhx;
    s->uni_hp_y   = uhy;
}
