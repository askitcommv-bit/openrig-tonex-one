#include "comp.h"
#include "dsp_math.h"

/* ----------------------------------------------------------------------------
 * Two engines, chosen per model (see comp.h):
 *
 * Feed-forward (Opto, VCA Studio, CS-3, FET, Squeezer)
 *   input level (peak or mean square) + drive -> static curve (two soft-knee segments) -> gain
 *   reduction -> attack / release in dB, with a slow stage for a two-stage release ->
 *   gain = drive - GR + output (+ automatic makeup for VCA Studio) - hiss guard.
 *
 * OTA feedback (Dyna, Ross, Blend): the classic pedal loop. The input goes through the OTA (its
 *   tanh-shaped input stage gives the grit of a hard pick), the drive (Sustain / Sensitivity) and a gain
 *   cell 1 / (1 + (env / vt)^S); env follows the cell's own output with a fast charge (Attack)
 *   and a slow discharge, like the rectifier and capacitor of the originals. Because it listens
 *   to its output, the pick clicks through before it clamps and the note swells back up.
 *
 * Then the colour stage (high-pass, low-pass / tilt Tone, even and odd saturation), a ceiling
 * that rounds off the pick transient towards 0 dBFS, and the dry blend.
 *
 * Coefficients are worked out once per 48-sample block; detectors run every sample, the gain
 * computer every CTRL samples with the gain ramped in between; a block whose left and right are
 * identical (the mono guitar before any stereo effect) is processed once.
 * ---------------------------------------------------------------------------- */

#define HISS_FLOOR_DB (-60.0f) /* below this input level the added gain is withdrawn ... */
#define HISS_RATIO    2.0f     /* ... by 2 dB per dB, down to unity gain at most */
#define CTRL          4u       /* gain computer rate: every 4 samples (12 kHz) */
#define OUT_RANGE_DB  15.0f    /* pedal Output / Level knob: noon = calibrated level, +-15 dB */

typedef struct {
    uint8_t fb, rms, auto_mk;
    /* level */
    float drive_db;      /* p0 of the pedal models: gain into the circuit */
    float out_db;        /* output gain: calibration + Output / Level knob */
    float ref_db, mk;    /* VCA Studio auto makeup = mk x the GR a steady ref_db input gets */
    /* feed-forward static curve, dB: two soft-knee segments; ikN = 1 / (2 kneeN) */
    float thr1, slope1, knee1, ik1;
    float thr2, slope2, knee2, ik2;
    float det_gain_db;   /* detector offset (FET all-buttons overshoot) */
    /* feed-forward timing: det_c per sample, the rest per control step */
    float det_c, atk, rel, slow_frac, s_chg, s_rel;
    /* OTA feedback loop */
    float vt, s;         /* gain cell 1 / (1 + (env / vt)^s) */
    float fb_atk;        /* per-sample charge coefficient (Attack) */
    float fb_rel;        /* per-sample discharge multiplier (release) */
    float ota_k;         /* OTA input drive: tanh(k x) / k (0 = clean) */
    /* colour */
    float dry;           /* blend: share of the dry signal */
    float sat, sat_gr;   /* odd soft saturation drive, + per dB of gain reduction */
    float even;          /* even-harmonic amount (JFET) */
    float lp_hz;         /* low-pass on the wet signal (0 = off) */
    float tilt_db, tilt_hz; /* Tone tilt: + = brighter */
    float hp_hz;         /* high-pass on the wet signal (0 = off) */
} voicing_t;

static inline float t7(float v) { return v * (1.0f / 127.0f); }

/* base * ratio^t, for log-scaled knobs */
static inline float log_map(float base, float ratio, float t) {
    return base * fast_exp2(fast_log2(ratio) * t);
}

/* One-pole coefficient for a time constant in ms, at the gain computer's rate. */
static inline float coef_ctrl(float ms) { return 1.0f / (1.0f + ms * (48.0f / (float)CTRL)); }

/* Soft-knee gain reduction for `over` dB above threshold; ik = 1 / (2 knee). */
static inline float knee_gr(float over, float slope, float knee, float ik) {
    if (slope <= 0.0f) return 0.0f;
    float hk = 0.5f * knee;
    if (over <= -hk) return 0.0f;
    if (over >= hk) return slope * over;
    float t = over + hk;
    return slope * t * t * ik;
}

static inline float curve_gr(const voicing_t *v, float lvl_db) {
    return knee_gr(lvl_db - v->thr1, v->slope1, v->knee1, v->ik1)
         + knee_gr(lvl_db - v->thr2, v->slope2, v->knee2, v->ik2);
}

/* Tone tilt knob: 64 = flat, 0 / 127 = -/+ max_db. */
static inline float tilt_knob(float k, float max_db) {
    return (k - 64.0f) * (max_db / 63.0f);
}

/* Output / Level knob of the pedal models, around the model's calibration. */
static inline float pedal_out(float cal_db, float k3) {
    return cal_db + (k3 - 64.0f) * (OUT_RANGE_DB / 63.0f);
}

/* Calibration: Output at noon gives about the bypassed level at noon drive for a picked note
 * peaking at -14 dBFS (measured with the PC build of this file, see CHANGELOG v1.4.5). */
#define CAL_OPTO     (-6.1f)
#define CAL_DYNA     (5.5f)
#define CAL_ROSS     (2.8f)
#define CAL_BLEND    (0.0f)
#define CAL_CS3      (0.9f)
#define CAL_FET      (-5.8f)
#define CAL_SQUEEZER (-6.2f)

/* A switch within a knob, thrown between the knob's step before `at` and `at` itself: 0..1 */
static inline float over_step(float k, float at) {
    const float x = k - (at - 1.0f);
    return (x <= 0.0f) ? 0.0f : (x >= 1.0f) ? 1.0f : x;
}

static __attribute__((optimize("Os", "fast-math"))) void voice(uint8_t model, const float k[4], voicing_t *v) {
    float t0 = t7(k[0]), t1 = t7(k[1]), t2 = t7(k[2]);
    *v = (voicing_t){ 0 };
    v->det_c = 1.0f - coef_ms(20.0f);
    v->tilt_hz = 1500.0f;

    switch (model) {
    case COMP_OPTO:
    default:
        /* Optical (vactrol): soft 18 dB knee, ~4:1 rising to ~10:1, 10 ms cell attack; half the
         * gain comes back in 40-150 ms (Speed), the rest over 0.3-2 s. */
        v->drive_db = 30.0f * t0;
        v->thr1 = -26.0f; v->slope1 = 0.75f; v->knee1 = 18.0f;
        v->thr2 = -14.0f; v->slope2 = 0.15f; v->knee2 = 12.0f;
        v->rms = 1u; v->det_c = coef_ms(5.0f);
        v->atk = coef_ctrl(10.0f);
        v->rel = coef_ctrl(log_map(150.0f, 40.0f / 150.0f, t1));
        v->slow_frac = 0.4f;
        v->s_chg = coef_ctrl(250.0f);
        v->s_rel = coef_ctrl(log_map(2000.0f, 0.15f, t1));
        v->dry = t2;
        v->sat = 0.5f;
        v->out_db = pedal_out(CAL_OPTO, k[3]);
        break;

    case COMP_VCA: {
        /* Studio VCA: 6 dB knee, 1.5:1..20:1, full right = limiter with a slow tail; 0.3-60 ms
         * attack (slow lets the pick through before it clamps); auto release; auto makeup. */
        float ratio = 1.5f + 18.5f * t1 * t1;
        const float lim = over_step(k[1], 127.0f);
        v->thr1 = -10.0f - 40.0f * t0;
        v->slope1 = 1.0f - (1.0f - lim) / ratio;
        v->knee1 = 6.0f - 3.0f * lim;
        v->atk = coef_ctrl(log_map(0.3f, 200.0f, t2));
        v->rel = coef_ctrl(80.0f);
        v->slow_frac = 0.6f + 0.1f * lim;
        v->s_chg = coef_ctrl(300.0f);
        v->s_rel = coef_ctrl(700.0f + 800.0f * lim);
        v->auto_mk = 1u; v->ref_db = -20.0f; v->mk = 0.85f;
        v->out_db = (k[3] - 64.0f) * (12.0f / 63.0f);
        v->sat = 0.0f;
        break;
    }

    case COMP_DYNA:
        /* MXR Dyna Comp: CA3080 feedback loop, ~11:1, ~1 s swell-back, the pick pops through
         * for a few ms (Attack, stock ~5 ms at noon), OTA grit on hard picks; dark stock tone,
         * Tone opens it up (0 = stock). */
        v->fb = 1u;
        v->drive_db = 30.0f * t0;
        v->vt = 0.035f; v->s = 10.0f;
        v->fb_atk = coef_ms(log_map(1.0f, 25.0f, t1));
        v->fb_rel = 1.0f - coef_ms(1000.0f);
        v->ota_k = 1.5f;
        v->lp_hz = log_map(4500.0f, 12000.0f / 4500.0f, t2);
        v->sat = 0.3f;
        v->out_db = pedal_out(CAL_DYNA, k[3]);
        break;

    case COMP_ROSS:
        /* Ross: the same loop, smoother and fuller: softer attack, a bit less squash and grit,
         * less treble loss. */
        v->fb = 1u;
        v->drive_db = 30.0f * t0;
        v->vt = 0.04f; v->s = 7.0f;
        v->fb_atk = coef_ms(log_map(1.0f, 25.0f, t1));
        v->fb_rel = 1.0f - coef_ms(700.0f);
        v->ota_k = 0.8f;
        v->lp_hz = log_map(6000.0f, 14000.0f / 6000.0f, t2);
        v->sat = 0.2f;
        v->out_db = pedal_out(CAL_ROSS, k[3]);
        break;

    case COMP_BLEND:
        /* Keeley Compressor Plus / Wampler Ego / Xotic SP: Ross-style loop with a clean, wide
         * gain cell and a dry Blend; Tone tilts the treble (+-8 dB). */
        v->fb = 1u;
        v->drive_db = 30.0f * t0;
        v->vt = 0.045f; v->s = 6.0f;
        v->fb_atk = coef_ms(10.0f);
        v->fb_rel = 1.0f - coef_ms(450.0f);
        v->ota_k = 0.3f;
        v->dry = t1;
        v->tilt_db = tilt_knob(k[2], 8.0f); v->tilt_hz = 1800.0f;
        v->out_db = pedal_out(CAL_BLEND, k[3]);
        break;

    case COMP_CS3:
        /* Boss CS-3: VCA pedal, ~10:1, Sustain drives into it, 0.5-40 ms Attack (fast gives its
         * tick), moderate release, treble Tone (+-10 dB). */
        v->drive_db = 36.0f * t0;
        v->thr1 = -24.0f; v->slope1 = 0.9f; v->knee1 = 4.0f;
        v->det_c = 1.0f - coef_ms(10.0f);
        v->atk = coef_ctrl(log_map(0.5f, 80.0f, t1));
        v->rel = coef_ctrl(200.0f);
        v->slow_frac = 0.5f;
        v->s_chg = coef_ctrl(300.0f);
        v->s_rel = coef_ctrl(600.0f);
        v->tilt_db = tilt_knob(k[2], 10.0f); v->tilt_hz = 2000.0f;
        v->sat = 0.5f;
        v->out_db = pedal_out(CAL_CS3, k[3]);
        break;

    case COMP_FET: {
        /* Origin Cali76 (1176): Input drives into a fixed threshold; 4 / 8 / 12 / 20 / All;
         * 250 us attack, 50-1100 ms release; harmonics grow with gain reduction. */
        static const float slopes[5] = { 1.0f - 1.0f / 4.0f, 1.0f - 1.0f / 8.0f, 1.0f - 1.0f / 12.0f,
                                         1.0f - 1.0f / 20.0f, 1.0f - 1.0f / 20.0f };
        static const float knees[5]  = { 6.0f, 4.0f, 3.0f, 2.0f, 0.5f };
        const float all = over_step(k[1], 103.0f);
        const float at  = over_step(k[1], 26.0f) + over_step(k[1], 52.0f) + over_step(k[1], 77.0f) + all;
        const int   z   = (at < 4.0f) ? (int)at : 3;
        v->drive_db = 36.0f * t0;
        v->thr1 = -18.0f - 3.0f * all;
        v->slope1 = slopes[z] + (at - (float)z) * (slopes[z + 1] - slopes[z]);
        v->knee1 = knees[z] + (at - (float)z) * (knees[z + 1] - knees[z]);
        v->det_gain_db = 2.0f * all;
        v->det_c = 1.0f - coef_ms(10.0f);
        v->atk = coef_ctrl(0.25f - 0.1f * all);
        v->rel = coef_ctrl(log_map(50.0f, 22.0f, t2));
        v->sat = 0.4f + 0.4f * all;
        v->sat_gr = 0.04f + 0.04f * all;
        v->out_db = pedal_out(CAL_FET, k[3]);
        break;
    }

    case COMP_SQUEEZER:
        /* Dan Armstrong Orange Squeezer: JFET, gentle ~2.5:1 with a wide knee, slow and smooth,
         * mid-forward (lows trimmed, Tone sets the top 2.5-10 kHz), a touch of even harmonics. */
        v->drive_db = 24.0f * t0;
        v->thr1 = -22.0f; v->slope1 = 0.6f; v->knee1 = 12.0f;
        v->rms = 1u; v->det_c = coef_ms(10.0f);
        v->atk = coef_ctrl(15.0f);
        v->rel = coef_ctrl(400.0f);
        v->lp_hz = log_map(2500.0f, 4.0f, t1);
        v->hp_hz = 150.0f;
        v->dry = t2;
        v->even = 0.3f;
        v->sat = 0.6f;
        v->out_db = pedal_out(CAL_SQUEEZER, k[3]);
        break;
    }
    if (v->knee1 < 0.1f) v->knee1 = 0.1f;
    if (v->knee2 < 0.1f) v->knee2 = 0.1f;
    v->ik1 = 0.5f / v->knee1;
    v->ik2 = 0.5f / v->knee2;
    if (v->auto_mk) v->out_db += v->mk * curve_gr(v, v->ref_db);
}

void comp_reset(comp_state_t *st) {
    *st = (comp_state_t){ 0 };
    st->g = 1.0f;
}

/* Cubic soft saturation, unity gain for small signals: (u - u^3/3) / k with u = k x, flat at
 * +-2/(3k). No division (ik = 1/k). */
static inline float sat_odd(float x, float k, float ik) {
    float u = x * k;
    if (u > 1.0f) u = 1.0f;
    if (u < -1.0f) u = -1.0f;
    return (u - u * u * u * (1.0f / 3.0f)) * ik;
}

/* Transparent below -3 dBFS, then rounds off towards 0 dBFS: the pick transient (and a pedal
 * model's drive) must not hit the next block (usually the amp) far above full scale. */
#define CEIL_KNEE 0.7f
static inline float ceiling(float x) {
    float a = f_abs(x);
    if (a <= CEIL_KNEE) return x;
    float y = CEIL_KNEE + (1.0f - CEIL_KNEE) * fast_tanh((a - CEIL_KNEE) * (1.0f / (1.0f - CEIL_KNEE)));
    return (x < 0.0f) ? -y : y;
}

/* OTA input stage: the CA3080's tanh-shaped transfer, as a cubic (no division), ik = 1/k. */
static inline float ota(float x, float k, float ik) {
    return (k > 0.0f) ? sat_odd(x, k, ik) : x;
}

static inline float onepole_a(float hz) {
    float w = 6.2831853f * hz * (1.0f / 48000.0f);
    return w / (1.0f + w);
}

/* Colour stage settings for one block. */
typedef struct {
    float even, hp_a, lp_a, tilt_a, tilt_lo, tilt_hi, k, ik;
} colour_t;

static inline float colour(const colour_t *c, float w, float *z1, float *z2) {
    if (c->even > 0.0f) w += c->even * w * w;     /* DC this adds is removed by the high-pass */
    if (c->hp_a > 0.0f) { *z2 += c->hp_a * (w - *z2); w -= *z2; }
    if (c->lp_a > 0.0f) {
        *z1 += c->lp_a * (w - *z1);
        w = *z1;
    } else if (c->tilt_a > 0.0f) {
        *z1 += c->tilt_a * (w - *z1);
        w = *z1 * c->tilt_lo + (w - *z1) * c->tilt_hi;
    }
    if (c->k > 0.0f) w = sat_odd(w, c->k, c->ik);
    return ceiling(w);
}

static __attribute__((noinline, optimize("Os", "fast-math"))) void comp_update_cache(comp_state_t *st, uint8_t model, const float k[4]) {
    voicing_t v;
    voice(model, k, &v);
    st->cache_model   = model;
    st->cache_k[0]    = k[0];
    st->cache_k[1]    = k[1];
    st->cache_k[2]    = k[2];
    st->cache_k[3]    = k[3];
    st->v_fb          = v.fb;
    st->v_rms         = v.rms;
    st->v_drive_db    = v.drive_db;
    st->v_out_db      = v.out_db;
    st->v_thr1        = v.thr1;
    st->v_slope1      = v.slope1;
    st->v_knee1       = v.knee1;
    st->v_ik1         = v.ik1;
    st->v_thr2        = v.thr2;
    st->v_slope2      = v.slope2;
    st->v_knee2       = v.knee2;
    st->v_ik2         = v.ik2;
    st->v_det_gain_db = v.det_gain_db;
    st->v_det_c       = v.det_c;
    st->v_atk         = v.atk;
    st->v_rel         = v.rel;
    st->v_slow_frac   = v.slow_frac;
    st->v_s_chg       = v.s_chg;
    st->v_s_rel       = v.s_rel;
    st->v_s           = v.s;
    st->v_fb_atk      = v.fb_atk;
    st->v_fb_rel      = v.fb_rel;
    st->v_ota_k       = v.ota_k;
    st->v_dry         = v.dry;
    st->v_sat         = v.sat;
    st->v_sat_gr      = v.sat_gr;
    st->v_even        = v.even;
    st->v_boost       = v.drive_db + v.out_db;
    st->v_wet_g       = 1.0f - v.dry;
    st->v_pre         = db_to_lin_approx(v.drive_db);
    st->v_ota_ik      = (v.ota_k > 0.0f) ? (1.0f / v.ota_k) : 0.0f;
    st->v_log2_ivt    = (v.vt > 0.0f) ? -fast_log2(v.vt) : 0.0f;
    st->v_hp_a        = (v.hp_hz > 0.0f) ? onepole_a(v.hp_hz) : 0.0f;
    st->v_lp_a        = (v.lp_hz > 0.0f) ? onepole_a(v.lp_hz) : 0.0f;
    if (v.tilt_db > 0.05f || v.tilt_db < -0.05f) {
        st->v_tilt_lo = db_to_lin_approx(-0.5f * v.tilt_db);
        st->v_tilt_hi = db_to_lin_approx(0.5f * v.tilt_db);
        st->v_tilt_a  = onepole_a(v.tilt_hz);
    } else {
        st->v_tilt_lo = 0.0f;
        st->v_tilt_hi = 0.0f;
        st->v_tilt_a  = 0.0f;
    }
    st->cache_valid = 1u;
}

__attribute__((section(".itcm")))
void comp_process(comp_state_t *st, uint8_t model, const float k[4], uint8_t hiss_guard,
                  float l[DSP_MAX_BLOCK_SIZE], float r[DSP_MAX_BLOCK_SIZE]) {
    if (!st->cache_valid || st->cache_model != model ||
        st->cache_k[0] != k[0] || st->cache_k[1] != k[1] ||
        st->cache_k[2] != k[2] || st->cache_k[3] != k[3]) {
        comp_update_cache(st, model, k);
    }

    int mono = 1;
    float m_pk = 0.0f, m_e = 0.0f;
    for (unsigned i = 0; i < COMP_BLOCK; i++) {
        if (l[i] != r[i]) mono = 0;
        float a = f_abs(l[i]);
        if (a > m_pk) m_pk = a;
        m_e += l[i] * l[i];
    }
    st->m_in_pk = m_pk;
    st->m_in_e = m_e;

    float env = st->env, fb_env = st->fb_env, gf = st->gf, gs = st->gs, gx = hiss_guard ? st->gx : 0.0f, g_prev = st->g;
    float z1l = st->z1_l, z1r = st->z1_r, z2l = st->z2_l, z2r = st->z2_r;
    float gr_max = 0.0f;
    const float boost = st->v_boost;
    const float wet_g = st->v_wet_g;
    const float dry_g = st->v_dry;
    const float x_chg = coef_ctrl(80.0f), x_open = coef_ctrl(2.0f);
    const float in_rel = 1.0f - coef_ms(20.0f);
    const float pre = st->v_pre;
    const float ota_k = st->v_ota_k;
    const float ota_ik = st->v_ota_ik;
    const float log2_ivt = st->v_log2_ivt;

    colour_t c;
    c.even    = st->v_even;
    c.hp_a    = st->v_hp_a;
    c.lp_a    = st->v_lp_a;
    c.tilt_a  = st->v_tilt_a;
    c.tilt_lo = st->v_tilt_lo;
    c.tilt_hi = st->v_tilt_hi;
    c.k       = st->v_sat + st->v_sat_gr * st->gr_max;
    c.ik      = (c.k > 0.0f) ? 1.0f / c.k : 0.0f;

    const uint8_t is_fb  = st->v_fb;
    const uint8_t is_rms = st->v_rms;
    const float   det_c  = st->v_det_c;

    for (unsigned i0 = 0; i0 < COMP_BLOCK; i0 += CTRL) {
        /* input detector, every sample */
        for (unsigned i = i0; i < i0 + CTRL; i++) {
            float pk = f_abs(l[i]);
            if (!mono) {
                float ar = f_abs(r[i]);
                if (ar > pk) pk = ar;
            }
            if (is_rms) env += det_c * (pk * pk - env);
            else if (is_fb) env = (pk > env) ? pk : env * in_rel;
            else            env = (pk > env) ? pk : env * det_c;
        }
        float in_db = is_rms ? 3.0103f * fast_log2(env + 1e-12f) : lin_to_db_approx(env + 1e-9f);

        /* hiss guard (both engines) */
        if (hiss_guard) {
            float gx_t = 0.0f;
            if (in_db < HISS_FLOOR_DB && boost > 0.0f) {
                gx_t = (HISS_FLOOR_DB - in_db) * HISS_RATIO;
                if (gx_t > boost) gx_t = boost;
            }
            gx += ((gx_t > gx) ? x_chg : x_open) * (gx_t - gx);
        } else {
            gx = 0.0f;
        }

        if (is_fb) {
            /* gain cell from the loop's envelope, then run the loop sample by sample */
            float e = fb_env;
            float pw = (e > 1e-6f) ? fast_exp2(st->v_s * (fast_log2(e) + log2_ivt)) : 0.0f;
            if (pw > 1e6f) pw = 1e6f;
            float gcell = 1.0f / (1.0f + pw);
            float gr = -lin_to_db_approx(gcell);
            if (gr > gr_max) gr_max = gr;
            float dg = (gcell - g_prev) * (1.0f / (float)CTRL);
            float gc = g_prev;
            float og = db_to_lin_approx(st->v_out_db - gx);
            const float fb_atk = st->v_fb_atk;
            const float fb_rel = st->v_fb_rel;
            for (unsigned i = i0; i < i0 + CTRL; i++) {
                gc += dg;
                float xl = l[i];
                float yl = ota(xl, ota_k, ota_ik) * pre * gc;
                float ay = f_abs(yl);
                float yr = 0.0f;
                if (!mono) {
                    yr = ota(r[i], ota_k, ota_ik) * pre * gc;
                    float ar = f_abs(yr);
                    if (ar > ay) ay = ar;
                }
                fb_env = (ay > fb_env) ? fb_env + fb_atk * (ay - fb_env) : fb_env * fb_rel;
                float wl = colour(&c, yl * og, &z1l, &z2l);
                if (mono) {
                    if (wet_g > 0.0f) l[i] = r[i] = wl * wet_g + xl * dry_g;
                } else {
                    float xr = r[i];
                    float wr = colour(&c, yr * og, &z1r, &z2r);
                    if (wet_g > 0.0f) {
                        l[i] = wl * wet_g + xl * dry_g;
                        r[i] = wr * wet_g + xr * dry_g;
                    }
                }
            }
            g_prev = gcell;
            continue;
        }

        /* feed-forward gain computer */
        float lvl_db = in_db + st->v_drive_db + st->v_det_gain_db;
        float target = knee_gr(lvl_db - st->v_thr1, st->v_slope1, st->v_knee1, st->v_ik1)
                     + knee_gr(lvl_db - st->v_thr2, st->v_slope2, st->v_knee2, st->v_ik2);
        gf += ((target > gf) ? st->v_atk : st->v_rel) * (target - gf);
        float gr = gf;
        if (st->v_slow_frac > 0.0f) {
            float ts = st->v_slow_frac * gf;
            gs += ((ts > gs) ? st->v_s_chg : st->v_s_rel) * (ts - gs);
            if (gs > gr) gr = gs;
        }
        if (gr > gr_max) gr_max = gr;

        float g_new = db_to_lin_approx(boost - gr - gx);
        float dg = (g_new - g_prev) * (1.0f / (float)CTRL);
        float g = g_prev;
        for (unsigned i = i0; i < i0 + CTRL; i++) {
            g += dg;
            float xl = l[i];
            float wl = colour(&c, xl * g, &z1l, &z2l);
            if (mono) {
                if (wet_g > 0.0f) l[i] = r[i] = wl * wet_g + xl * dry_g;
            } else {
                float xr = r[i];
                float wr = colour(&c, xr * g, &z1r, &z2r);
                if (wet_g > 0.0f) {
                    l[i] = wl * wet_g + xl * dry_g;
                    r[i] = wr * wet_g + xr * dry_g;
                }
            }
        }
        g_prev = g_new;
    }
    if (mono) { z1r = z1l; z2r = z2l; }

    m_pk = 0.0f; m_e = 0.0f;
    for (unsigned i = 0; i < COMP_BLOCK; i++) {
        float a = f_abs(l[i]);
        if (a > m_pk) m_pk = a;
        m_e += l[i] * l[i];
    }
    st->m_out_pk = m_pk;
    st->m_out_e = m_e;

    st->env = env; st->fb_env = fb_env; st->gf = gf; st->gs = gs; st->gx = gx; st->g = g_prev;
    st->z1_l = z1l; st->z1_r = z1r; st->z2_l = z2l; st->z2_r = z2r;
    st->gr_max = gr_max;
}
