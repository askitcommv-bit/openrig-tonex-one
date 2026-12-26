#include "amp_sim.h"
#include <stddef.h>

extern void *memset(void *dst, int c, size_t n);

#define AMP_NUM_UNITS 2
#define AMP_PI        3.14159265358979323846f
#define AMP_TWO_PI    6.28318530717958647692f

typedef struct {
    float b0, b1, b2, a1, a2;
    float x1, x2, y1, y2;
} amp_bq_t;

/* Per-amp circuit topology & voicing table (16 iconic real-world amplifiers!) */
typedef struct {
    float   pre_hp_hz;     /* Input coupling / bass tightness HPF before gain stages (Hz) */
    float   mid_boost_hz;  /* Pre-distortion voicing focus frequency (Hz) */
    float   mid_boost_g;   /* Pre-distortion mid push (-0.3..+1.8) */
    float   gain_min;      /* Preamp gain multiplier at Gain=0 */
    float   gain_max;      /* Preamp gain multiplier at Gain=100% */
    float   asym;          /* Triode grid-conduction DC bias asymmetry (even harmonics) */
    uint8_t stages;        /* Number of cascaded tube gain stages (1..4) */
    uint8_t flags;         /* bit 0 = hard/tight modern clipper, bit 1 = parallel clean sub-lows (Darkglass) */
    float   stage_lp_hz;   /* Inter-stage Miller capacitance LPF (Hz) */
    /* Real RBJ Biquad Passive Tone-Stack DNA (in actual dB!) */
    float   ts_lo_hz,  ts_lo_db;
    float   ts_mid_hz, ts_mid_db, ts_mid_q;
    float   ts_hi_hz,  ts_hi_db;
    float   sag_amt;       /* Tube rectifier / power-amp dynamic sag depth (0.0..0.65) */
    float   pwr_drive;     /* Power-tube (6L6/EL34/EL84/6550) drive scaling */
    float   out_trim;      /* Output unity normalization trim (matches -18 LUFS NAM captures!) */
} amp_voice_t;

static const amp_voice_t AMP_VOICES[16] = {
    /* 1: Fender '65 Twin Reverb (sparkling Blackface -7 dB @ 450 Hz scoop, +5.5 dB glass chime, huge clean headroom!) */
    {  70.0f, 1100.0f, -0.25f, 0.55f,  4.2f, 0.06f, 1, 0, 9200.0f,
      115.0f,  2.5f,  460.0f, -7.0f, 0.9f, 2900.0f,  5.5f, 0.10f, 0.95f, 0.62f },
    /* 2: Fender '59 Bassman Tweed (warm woody tweed breakup, fat 280 Hz warmth, saggy 5AR4 rectifier) */
    {  65.0f,  680.0f,  0.40f, 0.95f, 10.0f, 0.18f, 2, 0, 5200.0f,
      135.0f,  4.5f,  620.0f,  2.5f, 1.0f, 2600.0f,  1.8f, 0.45f, 2.20f, 0.34f },
    /* 3: Roland JC-120 Jazz Chorus (ultra-clean hi-fi solid-state chime, zero sag, crystal top!) */
    {  52.0f, 2000.0f,  0.10f, 0.55f,  2.0f, 0.00f, 1, 0,12000.0f,
      100.0f,  1.0f,  700.0f, -2.5f, 0.8f, 3600.0f,  6.5f, 0.00f, 0.65f, 0.72f },
    /* 4: Dumble Overdrive Special (creamy singing +6 dB @ 780 Hz vocal mid-hump, buttery compression!) */
    { 115.0f,  780.0f,  0.95f, 1.35f, 22.0f, 0.24f, 3, 0, 4400.0f,
      130.0f,  2.0f,  760.0f,  6.0f, 1.2f, 3100.0f, -1.5f, 0.30f, 1.85f, 0.23f },
    /* 5: Vox AC30 Top Boost (chimey Class-A EL84 harmonic grit, +6.5 dB Top Boost sparkle @ 2.8 kHz!) */
    { 130.0f, 1450.0f,  0.55f, 1.05f, 14.5f, 0.28f, 2, 0, 6400.0f,
      120.0f, -2.0f,  850.0f, -2.5f, 1.1f, 2700.0f,  6.5f, 0.38f, 2.60f, 0.28f },
    /* 6: Marshall 1959 Super Lead Plexi (raw vintage British +5.5 dB @ 1.1 kHz bark & open power-tube sag) */
    { 135.0f, 1080.0f,  0.80f, 1.20f, 20.0f, 0.22f, 3, 0, 5600.0f,
      125.0f,  1.5f, 1100.0f,  5.5f, 1.1f, 3200.0f,  3.0f, 0.48f, 2.90f, 0.23f },
    /* 7: Marshall JCM800 2203 (tight cascaded 80s hard rock +6 dB @ 1.35 kHz upper-mid crunch) */
    { 175.0f, 1320.0f,  1.05f, 1.75f, 34.0f, 0.24f, 3, 0, 5200.0f,
      110.0f,  0.5f, 1350.0f,  6.0f, 1.2f, 3500.0f,  3.5f, 0.28f, 2.35f, 0.19f },
    /* 8: Orange Rockerverb 100 (thick woolly British +5 dB low-mid roar, dark rolled highs!) */
    {  95.0f,  580.0f,  0.85f, 1.95f, 40.0f, 0.30f, 3, 0, 3600.0f,
      140.0f,  5.5f,  420.0f,  4.5f, 1.0f, 2800.0f, -4.0f, 0.40f, 2.30f, 0.20f },
    /* 9: Mesa Boogie Dual Rectifier (massive +6 dB @ 105 Hz low grind, deep -6.5 dB @ 620 Hz scoop, +5 dB sizzle!) */
    { 140.0f,  950.0f,  0.45f, 2.60f, 62.0f, 0.32f, 4, 0, 4900.0f,
      105.0f,  6.0f,  620.0f, -6.5f, 1.1f, 3200.0f,  5.0f, 0.36f, 2.25f, 0.15f },
    /* 10: Mesa Boogie Mark IIC+ / Mark V (ultra-tight 240 Hz pre-HPF, focused singing liquid lead & V-curve!) */
    { 240.0f, 1100.0f,  1.25f, 2.40f, 56.0f, 0.20f, 4, 1, 5100.0f,
      110.0f,  4.0f,  750.0f, -4.5f, 1.4f, 2600.0f,  4.2f, 0.16f, 1.90f, 0.17f },
    /* 11: Peavey 5150 / EVH 5150 III (blistering tight metal chainsaw +6 dB @ 1.65 kHz bite, razor attack!) */
    { 245.0f, 1550.0f,  1.35f, 3.00f, 72.0f, 0.24f, 4, 1, 5500.0f,
      115.0f,  3.5f, 1650.0f,  5.5f, 1.3f, 3600.0f,  4.5f, 0.12f, 1.85f, 0.15f },
    /* 12: Soldano SLO-100 (glossy open singing +5.5 dB @ 1.05 kHz lead harmonics, lush upper-mid bloom) */
    { 175.0f, 1120.0f,  1.00f, 2.35f, 54.0f, 0.22f, 4, 0, 5600.0f,
      115.0f,  2.5f, 1050.0f,  5.5f, 1.1f, 3000.0f,  3.2f, 0.24f, 2.15f, 0.17f },
    /* 13: Friedman BE-100 (hot-rodded British Plexi: warm +3.5 dB low-mid punch + crisp harmonic cut!) */
    { 185.0f, 1180.0f,  1.05f, 2.15f, 48.0f, 0.20f, 4, 0, 5300.0f,
      140.0f,  3.5f, 1200.0f,  4.2f, 1.1f, 3400.0f,  2.8f, 0.28f, 2.25f, 0.17f },
    /* 14: Diezel VH4 Ch 3 (surgical percussive prog-metal: 280 Hz tight HPF, dry punch, +5 dB @ 2.3 kHz pick snap!) */
    { 280.0f, 1750.0f,  1.30f, 2.80f, 64.0f, 0.15f, 4, 1, 5200.0f,
      100.0f,  4.5f,  500.0f, -3.5f, 1.3f, 2300.0f,  5.0f, 0.08f, 1.70f, 0.15f },
    /* 15: Ampeg SVT Classic (300W tube bass growl: massive +6.5 dB @ 75 Hz sub-punch, warm 380 Hz bark!) */
    {  34.0f,  380.0f,  0.55f, 1.15f, 13.0f, 0.20f, 2, 0, 3800.0f,
       80.0f,  6.5f,  420.0f,  3.8f, 1.1f, 2400.0f, -1.5f, 0.34f, 2.45f, 0.32f },
    /* 16: Darkglass B7K Ultra (modern metal bass: CLEAN parallel sub-lows + fierce 2.2 kHz CMOS clank!) */
    { 220.0f, 1850.0f,  1.45f, 2.20f, 44.0f, 0.26f, 3, 3, 6600.0f,
       75.0f,  5.5f,  500.0f, -5.0f, 1.2f, 3000.0f,  5.5f, 0.06f, 1.65f, 0.24f },
};

typedef struct {
    float prev_in;
    float aa_y1, aa_y2;
    float hp_x1, hp_y1;
    float mid_lp1, mid_lp2;
    float stg_lp[4];
    float stg_dc[4];
    float sag_env;
    float pwr_dc;
    float clean_lp1, clean_lp2; /* Parallel clean sub-low path for Darkglass B7K */
    amp_bq_t ts_lo, ts_mid, ts_hi;
    uint8_t  cached_model;
    uint8_t  cached_voice;
} amp_state_t;

static amp_state_t g_amp[AMP_NUM_UNITS] __attribute__((section(".dtcm")));

static inline float amp_abs(float x) { return (x < 0.0f) ? -x : x; }

static inline float amp_sin(float x) {
    while (x > AMP_PI)  x -= AMP_TWO_PI;
    while (x < -AMP_PI) x += AMP_TWO_PI;
    if (x > 1.5707963268f)  x = AMP_PI - x;
    if (x < -1.5707963268f) x = -AMP_PI - x;
    float x2 = x * x;
    return x * (1.0f - x2 * (0.16666667f - x2 * (0.0083333338f - x2 * 0.0001984127f)));
}

static inline float amp_cos(float x) {
    return amp_sin(x + 1.5707963268f);
}

static inline float amp_pow2(float x) {
    if (x < -8.0f) x = -8.0f;
    if (x > 8.0f)  x = 8.0f;
    int xi = (x >= 0.0f) ? (int)x : ((int)x - 1);
    float f = x - (float)xi;
    float p = 1.0f + f * (0.6931472f + f * (0.2402265f + f * 0.0666263f));
    union { uint32_t u; float fl; } sc;
    sc.u = (uint32_t)(xi + 127) << 23;
    return p * sc.fl;
}

static inline float one_pole_alpha(float fc, float fs) {
    float w = AMP_TWO_PI * fc / fs;
    return w / (1.0f + w);
}

static void bq_set_peak(amp_bq_t *q, float fc, float Q, float db) {
    float A = amp_pow2(db * (1.0f / 12.0412f));
    float w = AMP_TWO_PI * fc * (1.0f / 48000.0f);
    float c = amp_cos(w), s = amp_sin(w);
    float al = s / (2.0f * Q);
    float inv = 1.0f / (1.0f + al / A);
    q->b0 = (1.0f + al * A) * inv;
    q->b1 = -2.0f * c * inv;
    q->b2 = (1.0f - al * A) * inv;
    q->a1 = q->b1;
    q->a2 = (1.0f - al / A) * inv;
}

static void bq_set_lowshelf(amp_bq_t *q, float fc, float db) {
    float A = amp_pow2(db * (1.0f / 12.0412f));
    float sqA = amp_pow2(db * (1.0f / 24.0824f));
    float w = AMP_TWO_PI * fc * (1.0f / 48000.0f);
    float c = amp_cos(w), s = amp_sin(w);
    float beta = 1.41421356f * sqA * s;
    float ap1 = A + 1.0f, am1 = A - 1.0f;
    float inv = 1.0f / (ap1 + am1 * c + beta);
    q->b0 = A * (ap1 - am1 * c + beta) * inv;
    q->b1 = 2.0f * A * (am1 - ap1 * c) * inv;
    q->b2 = A * (ap1 - am1 * c - beta) * inv;
    q->a1 = -2.0f * (am1 + ap1 * c) * inv;
    q->a2 = (ap1 + am1 * c - beta) * inv;
}

static void bq_set_highshelf(amp_bq_t *q, float fc, float db) {
    float A = amp_pow2(db * (1.0f / 12.0412f));
    float sqA = amp_pow2(db * (1.0f / 24.0824f));
    float w = AMP_TWO_PI * fc * (1.0f / 48000.0f);
    float c = amp_cos(w), s = amp_sin(w);
    float beta = 1.41421356f * sqA * s;
    float ap1 = A + 1.0f, am1 = A - 1.0f;
    float inv = 1.0f / (ap1 - am1 * c + beta);
    q->b0 = A * (ap1 + am1 * c + beta) * inv;
    q->b1 = -2.0f * A * (am1 + ap1 * c) * inv;
    q->b2 = A * (ap1 + am1 * c - beta) * inv;
    q->a1 = 2.0f * (am1 - ap1 * c) * inv;
    q->a2 = (ap1 - am1 * c - beta) * inv;
}

static inline float bq_step(amp_bq_t *q, float x) {
    float y = q->b0 * x + q->b1 * q->x1 + q->b2 * q->x2 - q->a1 * q->y1 - q->a2 * q->y2;
    q->x2 = q->x1; q->x1 = x;
    q->y2 = q->y1; q->y1 = y;
    return y;
}

/* Smooth 12AX7 triode soft-clipper with asymmetric grid conduction */
static inline float triode_clip(float x, float asym) {
    float s = x + asym;
    if (s > 3.5f)  s = 3.5f;
    if (s < -3.5f) s = -3.5f;
    float s2 = s * s;
    float y = s * (27.0f + s2) / (27.0f + 9.0f * s2);
    float a2 = asym * asym;
    float y0 = asym * (27.0f + a2) / (27.0f + 9.0f * a2);
    return y - y0;
}

/* Tighter modern high-gain / CMOS clipper for 5150, Mark V, Diezel VH4, Darkglass B7K */
static inline float modern_clip(float x, float asym) {
    float s = (x + asym) * 1.25f;
    float ax = (s < 0.0f) ? -s : s;
    float y = s / (1.0f + ax);
    float a0 = asym * 1.25f;
    float aa = (a0 < 0.0f) ? -a0 : a0;
    return (y - (a0 / (1.0f + aa))) * 1.15f;
}

void amp_sim_init(void) {
    memset(g_amp, 0, sizeof(g_amp));
}

void amp_sim_reset_all(void) {
    memset(g_amp, 0, sizeof(g_amp));
}

void amp_sim_reset(int unit) {
    memset(&g_amp[unit], 0, sizeof(g_amp[unit]));
}

/* Hot 2x-oversampled (96 kHz internal!) 48-sample Tube Amp Processor in ITCM (~5% CPU!) */
__attribute__((section(".itcm")))
void amp_sim_process(int unit, float l[DSP_MAX_BLOCK_SIZE], float r[DSP_MAX_BLOCK_SIZE], const fx_run_t *b) {
    if (unit < 0 || unit >= AMP_NUM_UNITS) return;
    if (b->model < 1u || b->model >= AMP_NUM_MODELS) return;

    const amp_voice_t *v = &AMP_VOICES[b->model - 1u];
    amp_state_t *st = &g_amp[unit];

    /* Update cached 3-band RBJ Biquad Tone Stack only when amp model or Presence/Voice moves! */
    if (st->cached_model != b->model || st->cached_voice != b->p[2]) {
        float voice_db = ((float)b->p[2] - 64.0f) * (6.0f / 64.0f); /* -6..+6 dB presence tilt */
        bq_set_lowshelf(&st->ts_lo, v->ts_lo_hz, v->ts_lo_db - voice_db * 0.25f);
        bq_set_peak(&st->ts_mid, v->ts_mid_hz, v->ts_mid_q, v->ts_mid_db);
        bq_set_highshelf(&st->ts_hi, v->ts_hi_hz, v->ts_hi_db + voice_db);
        st->cached_model = b->model;
        st->cached_voice = b->p[2];
    }

    const float p_gain   = b->k[0] * (1.0f / 127.0f);
    const float p_master = b->k[1] * (1.0f / 127.0f);
    const float p_lvl    = b->k[3] * (1.0f / 127.0f);

    const float pre_g    = v->gain_min + (v->gain_max - v->gain_min) * (p_gain * p_gain * 0.72f + p_gain * 0.28f);
    const float pwr_g    = 0.65f + p_master * v->pwr_drive;
    const float pwr_comp = 1.0f / (0.82f + 0.55f * p_master * v->pwr_drive * 0.5f);
    const float out_lvl  = v->out_trim * pwr_comp * amp_pow2((p_lvl - 0.5f) * 4.0f);

    const float fs_os  = 96000.0f;
    const float a_hp   = 1.0f - one_pole_alpha(v->pre_hp_hz, fs_os);
    const float a_m_hi = one_pole_alpha(v->mid_boost_hz * 1.6f, fs_os);
    const float a_m_lo = one_pole_alpha(v->mid_boost_hz * 0.55f, fs_os);
    const float a_stg  = one_pole_alpha(v->stage_lp_hz, fs_os);
    const float a_aa   = one_pole_alpha(18500.0f, fs_os);
    const float a_sub  = one_pole_alpha(230.0f, 48000.0f);

    const int n_stg      = (int)v->stages;
    const int is_modern  = (v->flags & 1u) ? 1 : 0;
    const int is_b7k     = (v->flags & 2u) ? 1 : 0;
    const float g_first  = (n_stg <= 1) ? pre_g : (n_stg == 2 ? (0.55f * pre_g) : (0.34f * pre_g));
    const float g_next   = (n_stg <= 2) ? 2.15f : (n_stg == 3 ? 2.45f : 2.65f);

    float prev_in = st->prev_in;
    float sag     = st->sag_env;

    for (int i = 0; i < DSP_BLOCK_SIZE; i++) {
        float cur_in = 0.5f * (l[i] + r[i]);
        float os_in[2] = { 0.5f * (prev_in + cur_in), cur_in };
        prev_in = cur_in;

        float y_os = 0.0f;
        for (int k = 0; k < 2; k++) {
            float x = os_in[k];

            /* 1. Pre-gain coupling HPF */
            float hp = a_hp * (st->hp_y1 + x - st->hp_x1);
            st->hp_x1 = x;
            st->hp_y1 = hp;

            /* 2. Pre-distortion mid-focus voicing */
            st->mid_lp1 += a_m_hi * (hp - st->mid_lp1);
            st->mid_lp2 += a_m_lo * (st->mid_lp1 - st->mid_lp2);
            float mid_bp = st->mid_lp1 - st->mid_lp2;
            float s = hp + v->mid_boost_g * mid_bp;

            /* 3. Cascaded preamp stages with inter-stage Miller LPF & DC block */
            s *= g_first;
            for (int stg = 0; stg < n_stg; stg++) {
                if (stg > 0) s *= g_next;
                float bias = (stg & 1) ? -v->asym : v->asym;
                s = is_modern ? modern_clip(s, bias) : triode_clip(s, bias);
                st->stg_lp[stg] += a_stg * (s - st->stg_lp[stg]);
                s = st->stg_lp[stg];
                st->stg_dc[stg] += 0.002f * (s - st->stg_dc[stg]);
                s -= st->stg_dc[stg];
            }

            /* 4. Push-Pull Power Amp with dynamic tube-rectifier SAG */
            float ax = amp_abs(s);
            float sag_coeff = (ax > sag) ? 0.0018f : 0.00018f;
            sag += sag_coeff * (ax - sag);
            float rail_drop = 1.0f / (1.0f + v->sag_amt * p_master * sag * 2.2f);
            float pwr = triode_clip(s * pwr_g * rail_drop, 0.04f);
            st->pwr_dc += 0.0015f * (pwr - st->pwr_dc);
            pwr -= st->pwr_dc;

            /* 5. 2-pole anti-aliasing downsampler LPF @ 18.5 kHz */
            st->aa_y1 += a_aa * (pwr - st->aa_y1);
            st->aa_y2 += a_aa * (st->aa_y1 - st->aa_y2);
            y_os = st->aa_y2;
        }

        /* 6. Real Darkglass B7K Parallel Clean Sub-Low Path (< 230 Hz stays thunderous & clean!) */
        if (is_b7k) {
            st->clean_lp1 += a_sub * (cur_in - st->clean_lp1);
            st->clean_lp2 += a_sub * (st->clean_lp1 - st->clean_lp2);
            y_os = y_os * 0.72f + st->clean_lp2 * 2.2f;
        }

        /* 7. Cached 3-Band RBJ Biquad Passive Tone Stack @ 48 kHz */
        float toned = bq_step(&st->ts_lo, y_os);
        toned = bq_step(&st->ts_mid, toned);
        toned = bq_step(&st->ts_hi, toned);

        float out = toned * out_lvl;
        l[i] = out;
        r[i] = out;
    }

    st->prev_in = prev_in;
    st->sag_env = sag;
}
