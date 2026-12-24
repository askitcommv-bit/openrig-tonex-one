/* Host unit tests for the TONEX Pedal dual-gain input (fw/ik129_dualgain.h).
 * Built & run via: sh fw/tests/run_host_tests.sh
 * Input model: lo = x + noise, hi = clip(G * x + noise), no lag between them. */
#include <math.h>
#include <stdint.h>
#include <stdio.h>

#include "../ik129_dualgain.h"

static int g_failed;
#define CHECK(cond) do { if (!(cond)) { printf("  FAIL %s:%d  %s\n", __FILE__, __LINE__, #cond); g_failed = 1; } } while (0)

#define FS      48000
#define LO_RMS  5.9e-6f   /* -104.6 dBFS, left channel at rest on a real Pedal */
#define HI_RMS  8.7e-6f   /* -101.2 dBFS, right channel */

static uint32_t g_rng;
static float noise(float rms) {
    g_rng = g_rng * 1664525u + 1013904223u;
    return ((float)(g_rng >> 8) / 16777216.0f - 0.5f) * 3.4641016f * rms;
}
static float clip1(float x) { return x > 1.0f ? 1.0f : (x < -1.0f ? -1.0f : x); }

/* Decaying notes, two partials; peak = the highest level on the low-gain scale. */
static float pluck(int n, float peak) {
    float t = (float)(n % FS) / (float)FS;
    float ph = 2.0f * 3.14159265f * 110.0f * t;
    return peak * expf(-3.0f * t) * (0.7f * sinf(ph) + 0.3f * sinf(3.0f * ph + 0.4f));
}

typedef struct { ik129_dualgain_t s; float gain; } rig_t;
static void rig_reset(rig_t *r, float gain) {
    ik129_dualgain_reset(&r->s);
    r->gain = gain;
    g_rng = 12345u;
}
/* Feeds one sample. *ref = the clean input the output belongs to, *lo / *hi = its two channels. */
static float rig_step(rig_t *r, float x, float *ref, float *lo, float *hi) {
    *ref = x;
    *lo  = x + noise(LO_RMS);
    *hi  = clip1(r->gain * x + noise(HI_RMS));
    return ik129_dualgain_step(&r->s, *lo, *hi);
}

static void run(float gain) {
    printf("gain %.2fx: measured from quiet playing, no level change, less noise, no clipping\n", (double)gain);
    rig_t r;
    float ref, lo, hi;
    rig_reset(&r, gain);

    /* quiet playing: exactly the low-gain channel until the gain is known, then a smooth take-over */
    float max_err = 0.0f;
    for (int n = 0; n < 8 * FS; n++) {
        int measured = (r.s.gain != 0.0f);
        float y = rig_step(&r, pluck(n, 0.5f / gain), &ref, &lo, &hi);
        if (!measured) CHECK(y == lo);
        float e = fabsf(y - ref);
        if (e > max_err) max_err = e;
    }
    CHECK(fabsf(r.s.gain / gain - 1.0f) < 0.001f);
    CHECK(max_err < 1e-4f);

    /* hard playing, 9 dB over the high-gain channel's clipping point */
    int clipped = 0;
    max_err = 0.0f;
    for (int n = 0; n < 4 * FS; n++) {
        float y = rig_step(&r, pluck(n, 2.8f / gain), &ref, &lo, &hi);
        if (fabsf(hi) >= 1.0f) clipped++;
        float e = fabsf(y - ref);
        if (e > max_err) max_err = e;
    }
    CHECK(clipped > 1000);
    CHECK(max_err < 1e-3f * 2.8f / gain);

    /* silence again: the output noise is the high-gain channel's, scaled down */
    double p_out = 0.0, p_lo = 0.0;
    for (int n = 0; n < FS; n++) {
        float y = rig_step(&r, 0.0f, &ref, &lo, &hi);
        if (n < FS / 2) continue;
        p_out += (double)y * y;
        p_lo  += (double)lo * lo;
    }
    double drop = 10.0 * log10(p_lo / p_out);
    printf("  noise at rest %.1f dB lower\n", drop);
    CHECK(fabs(drop - 20.0 * log10((double)(gain * LO_RMS / HI_RMS))) < 0.5);
}

static void test_hard_playing_calibrates_too(void) {
    printf("hard playing from the first note: the gain is still right, taken from the note tails\n");
    rig_t r;
    float ref, lo, hi;
    rig_reset(&r, 10.949f);
    int n = 0;
    while (r.s.gain == 0.0f && n < 30 * FS) { (void)rig_step(&r, pluck(n, 3.5f / 10.949f), &ref, &lo, &hi); n++; }
    printf("  measured after %.1f s\n", (double)n / FS);
    CHECK(fabsf(r.s.gain / 10.949f - 1.0f) < 0.002f);
}

static void test_mismatch_keeps_low_gain(void) {
    printf("silence, or a right channel that is not a hotter copy: low-gain channel only\n");
    for (int k = 0; k < 5; k++) {
        ik129_dualgain_t s;
        ik129_dualgain_reset(&s);
        g_rng = 1u;
        for (int n = 0; n < 5 * FS; n++) {
            float lo = pluck(n, 0.05f), hi = 0.0f;
            if (k == 0) { lo = noise(LO_RMS); hi = noise(HI_RMS); }        /* silence */
            if (k == 1) hi = noise(0.2f);                                   /* unrelated */
            if (k == 2) hi = -10.0f * lo;                                   /* inverted */
            if (k == 3) { lo = pluck(n, 0.5f); hi = lo; }                   /* same gain */
            if (k == 4) hi = 0.0f;                                          /* not connected */
            float y = ik129_dualgain_step(&s, lo, hi);
            if (y != lo || s.gain != 0.0f) { printf("  case %d, sample %d\n", k, n); CHECK(0); break; }
        }
    }
}

static void test_holdoff_after_calibration(void) {
    printf("holdoff after calibration: stays on low-gain channel while holdoff > 0\n");
    ik129_dualgain_t s;
    ik129_dualgain_reset(&s);
    s.gain = 10.0f;
    s.inv_gain = 0.1f;
    s.holdoff = 4u;
    for (int i = 0; i < 4; i++) {
        float lo = (i + 1) * 0.1f;
        float hi = 0.5f; /* deliberately mismatched high-gain sample */
        float y = ik129_dualgain_step(&s, lo, hi);
        CHECK(y == lo);
        CHECK(s.hdr.env == HDR_ADC_ENV_CAP);
    }
    CHECK(s.holdoff == 0u);
}

/* The preamp of the high-gain channel sits in front of the pad and overloads at `preamp` (1 = where the
 * converter does without the pad): a chord at any level comes out clean, and the gain is still measured
 * right. Judged behind the pad, medium chords came from the overloaded channel (up to 35 % off). */
static void test_pad_on_keeps_an_overloaded_preamp_out(float preamp) {
    printf("input pad on, preamp overloads at %.1f: no level distorts\n", (double)preamp);
    const float pad = 1.0f / IK129_PAD_PRE, gain = 10.95f;
    ik129_dualgain_t s;
    ik129_dualgain_reset(&s);
    s.hdr.pre_pad = IK129_PAD_PRE;
    g_rng = 12345u;
    for (int db = -36; db <= 9; db += 3) {
        const float peak = powf(10.0f, (float)db / 20.0f);
        float max_err = 0.0f;
        for (int n = 0; n < 2 * FS; n++) {
            const float t = 2.0f * 3.14159265f * (float)(n % FS) / (float)FS;
            const float x = peak * (0.5f * sinf(110.0f * t) + 0.3f * sinf(165.0f * t) + 0.2f * sinf(220.0f * t));
            float over = gain * x;
            over = over > preamp ? preamp : (over < -preamp ? -preamp : over);
            const float y = ik129_dualgain_step(&s, clip1(x * pad + noise(LO_RMS)), clip1(over * pad + noise(HI_RMS)));
            const float e = fabsf(y - x * pad);
            if (e > max_err) max_err = e;
        }
        CHECK(max_err < 1e-3f * peak * pad + 6.0f * LO_RMS);
    }
    CHECK(s.gain != 0.0f && fabsf(s.gain / gain - 1.0f) < 0.002f);
}

/* Loud playing first, with the pad on: the gain must not be measured from an overloaded channel. */
static void test_pad_on_measures_no_overloaded_samples(void) {
    printf("input pad on, loud playing first: the gain is still measured right\n");
    const float pad = 1.0f / IK129_PAD_PRE, gain = 10.95f, preamp = 1.12f;
    ik129_dualgain_t s;
    ik129_dualgain_reset(&s);
    s.hdr.pre_pad = IK129_PAD_PRE;
    g_rng = 12345u;
    for (int n = 0; n < 6 * FS; n++) {
        const float t = 2.0f * 3.14159265f * (float)(n % FS) / (float)FS;
        const float peak = (n < 3 * FS ? 1.41f : 0.4f) / gain;
        const float x = peak * (0.5f * sinf(110.0f * t) + 0.3f * sinf(165.0f * t) + 0.2f * sinf(220.0f * t));
        float over = gain * x;
        over = over > preamp ? preamp : (over < -preamp ? -preamp : over);
        (void)ik129_dualgain_step(&s, clip1(x * pad + noise(LO_RMS)), clip1(over * pad + noise(HI_RMS)));
    }
    CHECK(s.gain != 0.0f && fabsf(s.gain / gain - 1.0f) < 0.002f);
}

int main(void) {
    run(10.949f);   /* +20.8 dB, measured on a Pedal without 0x2C */
    run(6.683f);    /* +16.5 dB */
    test_hard_playing_calibrates_too();
    test_mismatch_keeps_low_gain();
    test_holdoff_after_calibration();
    test_pad_on_measures_no_overloaded_samples();
    test_pad_on_keeps_an_overloaded_preamp_out(1.0f);
    test_pad_on_keeps_an_overloaded_preamp_out(1.5f);
    test_pad_on_keeps_an_overloaded_preamp_out(3.0f);
    if (g_failed) return 1;
    printf("test_ik129_dualgain: OK\n");
    return 0;
}
