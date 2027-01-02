/* Output modes (out_route.h): Global / Per preset per output, old presets, legacy PARAM_ROUTE,
 * and Balanced Mono output stage (v1.4.43, #202). */
#include <assert.h>
#include <math.h>
#include <stdio.h>
#include "../out_route.h"

static void old_presets_sound_as_before(void) {
    /* stereo wet: both Global, which starts at Stereo amp */
    assert(!out_route_is_own(0u, OUT_USB) && !out_route_is_own(0u, OUT_HP));
    assert(out_route_effective(0u, OUT_HP, OUT_AMP) == OUT_AMP);
    /* L wet / R dry keeps exactly that on both outputs, whatever the Global values are */
    assert(out_route_is_own(1u, OUT_USB) && out_route_is_own(1u, OUT_HP));
    assert(out_route_effective(1u, OUT_USB, OUT_DRY) == OUT_LAMP_RDRY);
    assert(out_route_effective(1u, OUT_HP, OUT_OFF) == OUT_LAMP_RDRY);
    /* the old test riff byte loads as a plain Global preset (the riff is a live switch now) */
    assert(out_route_norm(2u) == OR_NEW);
}

/* The user's example: presets 1, 2 Global (Stereo amp), preset 3 Per preset Stereo dry. */
static void the_three_preset_example(void) {
    uint8_t hp_g = OUT_AMP;
    uint8_t p1 = OR_NEW, p2 = OR_NEW;
    uint8_t p3 = out_route_set_own(OR_NEW, OUT_HP, 1, hp_g);
    p3 = out_route_set_mode(p3, OUT_HP, OUT_DRY, &hp_g);
    assert(hp_g == OUT_AMP && out_route_effective(p3, OUT_HP, hp_g) == OUT_DRY);

    /* 1. Headphones Off on preset 1 -> preset 2 is Off too, preset 3 stays Stereo dry */
    p1 = out_route_set_mode(p1, OUT_HP, OUT_OFF, &hp_g);
    assert(out_route_effective(p1, OUT_HP, hp_g) == OUT_OFF);
    assert(out_route_effective(p2, OUT_HP, hp_g) == OUT_OFF);
    assert(out_route_effective(p3, OUT_HP, hp_g) == OUT_DRY);

    /* 3. Changing preset 3 changes only preset 3 */
    p3 = out_route_set_mode(p3, OUT_HP, OUT_LAMP_RDRY, &hp_g);
    assert(hp_g == OUT_OFF && out_route_effective(p3, OUT_HP, hp_g) == OUT_LAMP_RDRY);
    assert(out_route_effective(p2, OUT_HP, hp_g) == OUT_OFF);

    /* 4. Flipping preset 3 to Global: Off now, and it follows from then on */
    p3 = out_route_set_own(p3, OUT_HP, 0, hp_g);
    assert(out_route_effective(p3, OUT_HP, hp_g) == OUT_OFF);
    p2 = out_route_set_mode(p2, OUT_HP, OUT_DRY, &hp_g);
    assert(out_route_effective(p3, OUT_HP, hp_g) == OUT_DRY);
    assert(out_route_effective(p1, OUT_HP, hp_g) == OUT_DRY);

    /* USB is untouched by all of this */
    assert(out_route_effective(p3, OUT_USB, OUT_AMP) == OUT_AMP);
}

static void per_preset_starts_from_what_plays_and_usb_can_be_off(void) {
    uint8_t usb_g = OUT_DRY;
    uint8_t b = out_route_set_own(OR_NEW, OUT_USB, 1, usb_g);
    assert(out_route_effective(b, OUT_USB, OUT_AMP) == OUT_DRY);
    b = out_route_set_mode(b, OUT_USB, OUT_OFF, &usb_g);
    assert(out_route_own(b, OUT_USB) == OUT_OFF);
    uint8_t g = OUT_AMP;
    (void)out_route_set_mode(OR_NEW, OUT_USB, OUT_OFF, &g);
    assert(g == OUT_OFF);
    /* turning Per preset on twice keeps the own mode */
    b = out_route_set_mode(b, OUT_USB, OUT_LAMP_RDRY, &usb_g);
    b = out_route_set_own(b, OUT_USB, 1, OUT_DRY);
    assert(out_route_own(b, OUT_USB) == OUT_LAMP_RDRY);
}

static void legacy_route_param_and_wire(void) {
    uint8_t ug = OUT_AMP, hg = OUT_AMP;
    uint8_t b = out_route_set_legacy(OR_NEW, 1u, &ug, &hg);
    assert(ug == OUT_LAMP_RDRY && hg == OUT_LAMP_RDRY && b == OR_NEW);
    assert(out_route_legacy_view(b, hg) == 1u);
    b = out_route_set_own(b, OUT_HP, 1, hg);
    assert(out_route_wire(b, OUT_HP, hg) == (OUT_LAMP_RDRY | 4u));
    assert(out_route_wire(b, OUT_USB, ug) == OUT_LAMP_RDRY);
    float wl, wr;
    out_mode_wet(OUT_LAMP_RDRY, &wl, &wr); assert(wl == 1.0f && wr == 0.0f);
    out_mode_wet(OUT_DRY, &wl, &wr);       assert(wl == 0.0f && wr == 0.0f);
}

static void balanced_mono_output_stage(void) {
    float bal_g = 0.0f;

    /* 1. Stereo steady-state: bit-exact pass-through, bal_g stays 0. */
    float l[48], r[48];
    for (int i = 0; i < 48; i++) {
        l[i] = 0.6f;
        r[i] = -0.2f;
    }
    out_bal_mono_apply(l, r, 48, 0u, &bal_g);
    assert(bal_g == 0.0f);
    for (int i = 0; i < 48; i++) {
        assert(l[i] == 0.6f && r[i] == -0.2f);
    }

    /* 2. Ramp 0 -> 1 over 240 samples (5.0 ms @ 48 kHz) in both 48-sample and 12-sample blocks:
     *    stays strictly bounded in [-1, 1], monotonic, no step jump > 2/240. */
    float prev_l = 0.8f, prev_r = -0.4f;
    for (int blk = 0; blk < 20; blk++) {
        float bl[12], br[12];
        for (int i = 0; i < 12; i++) {
            bl[i] = 0.8f;
            br[i] = -0.4f;
        }
        out_bal_mono_apply(bl, br, 12, 1u, &bal_g);
        for (int i = 0; i < 12; i++) {
            assert(fabsf(bl[i]) <= 1.0f && fabsf(br[i]) <= 1.0f);
            assert(fabsf(bl[i] - prev_l) <= 0.01f);
            assert(fabsf(br[i] - prev_r) <= 0.01f);
            prev_l = bl[i];
            prev_r = br[i];
        }
    }
    assert(bal_g == 1.0f);
    /* End of ramp: m = 0.5 * (0.8 - 0.4) = 0.2 -> L = +0.2, R = -0.2 */
    assert(fabsf(prev_l - 0.2f) < 1e-6f && fabsf(prev_r + 0.2f) < 1e-6f);

    /* 3. Balanced mono steady-state: exact differential output L = +m, R = -m, L+R = 0, L-R = l+r. */
    for (int i = 0; i < 48; i++) {
        l[i] = 0.7f * sinf(0.13f * (float)i);
        r[i] = 0.5f * cosf(0.21f * (float)i);
    }
    float sum_ref[48];
    for (int i = 0; i < 48; i++) sum_ref[i] = l[i] + r[i];
    out_bal_mono_apply(l, r, 48, 1u, &bal_g);
    assert(bal_g == 1.0f);
    for (int i = 0; i < 48; i++) {
        assert(fabsf(l[i] + r[i]) < 1e-6f);
        assert(fabsf((l[i] - r[i]) - sum_ref[i]) < 1e-5f);
        assert(fabsf(l[i]) <= 1.0f && fabsf(r[i]) <= 1.0f);
    }

    /* 4. Silence (OUT_OFF / tuner mute) stays exact zero. */
    for (int i = 0; i < 48; i++) {
        l[i] = 0.0f;
        r[i] = 0.0f;
    }
    out_bal_mono_apply(l, r, 48, 1u, &bal_g);
    for (int i = 0; i < 48; i++) {
        assert(l[i] == 0.0f && r[i] == 0.0f);
    }

    /* 5. Mid-ramp reversal (1.0 -> ~0.8 -> back to 1.0), then full ramp back to 0 (stereo),
     *    then 48-sample up-ramp with mid-ramp reversal back to 0. */
    for (int i = 0; i < 48; i++) {
        l[i] = 0.9f;
        r[i] = 0.3f;
    }
    out_bal_mono_apply(l, r, 48, 0u, &bal_g); /* 48 samples down: bal_g ~ 0.8 */
    assert(bal_g > 0.75f && bal_g < 0.85f);
    float rev_prev_l = l[47], rev_prev_r = r[47];
    for (int i = 0; i < 48; i++) {
        l[i] = 0.9f;
        r[i] = 0.3f;
    }
    out_bal_mono_apply(l, r, 48, 1u, &bal_g); /* reverse back up to 1.0 without step jump */
    assert(fabsf(l[0] - rev_prev_l) <= 0.01f && fabsf(r[0] - rev_prev_r) <= 0.01f);
    assert(bal_g == 1.0f);

    /* Ramp all the way down to 0.0 over 5 x 48 = 240 samples. */
    for (int blk = 0; blk < 5; blk++) {
        for (int i = 0; i < 48; i++) {
            l[i] = 0.9f;
            r[i] = 0.3f;
        }
        out_bal_mono_apply(l, r, 48, 0u, &bal_g);
    }
    assert(bal_g == 0.0f);
    assert(l[47] == 0.9f && r[47] == 0.3f);

    /* 48-sample up-ramp (0 -> ~0.2 -> reverse back to 0, then full 5 x 48 up-ramp to 1.0). */
    for (int i = 0; i < 48; i++) {
        l[i] = 0.5f;
        r[i] = -0.1f;
    }
    out_bal_mono_apply(l, r, 48, 1u, &bal_g);
    assert(bal_g > 0.15f && bal_g < 0.25f);
    rev_prev_l = l[47];
    rev_prev_r = r[47];
    for (int i = 0; i < 48; i++) {
        l[i] = 0.5f;
        r[i] = -0.1f;
    }
    out_bal_mono_apply(l, r, 48, 0u, &bal_g);
    assert(fabsf(l[0] - rev_prev_l) <= 0.01f && fabsf(r[0] - rev_prev_r) <= 0.01f);
    assert(bal_g == 0.0f);

    for (int blk = 0; blk < 5; blk++) {
        for (int i = 0; i < 48; i++) {
            l[i] = 0.5f;
            r[i] = -0.1f;
        }
        out_bal_mono_apply(l, r, 48, 1u, &bal_g);
    }
    assert(bal_g == 1.0f);
    assert(fabsf(l[47] - 0.2f) < 1e-6f && fabsf(r[47] + 0.2f) < 1e-6f);
}

static void separate_lr_output_levels(void) {
    /* 1. Gain curve endpoints, exact unity, +6 dB top, strict monotonicity across 0..127 */
    assert(out_lr_cc_to_gain(0u) == 0.0f);
    assert(out_lr_cc_to_gain(PARAM_OUT_LR_UNITY_CC) == 1.0f);
    assert(fabsf(out_lr_cc_to_gain(48u) - powf(10.0f, -18.0f / 20.0f)) < 0.002f);
    assert(fabsf(out_lr_cc_to_gain(127u) - powf(10.0f, 6.0f / 20.0f)) < 0.01f);
    float prev_g = -1.0f;
    for (int cc = 0; cc <= 127; cc++) {
        float g = out_lr_cc_to_gain((uint8_t)cc);
        assert(g > prev_g);
        prev_g = g;
    }

    /* 2. Fast-path unity: inactive or active at (96, 96) is bit-exact pass-through */
    float gl = 1.0f, gr = 1.0f;
    float l[48], r[48];
    for (int i = 0; i < 48; i++) {
        l[i] = 0.73f * sinf(0.17f * (float)i);
        r[i] = -0.41f * cosf(0.23f * (float)i);
    }
    float l_ref[48], r_ref[48];
    for (int i = 0; i < 48; i++) { l_ref[i] = l[i]; r_ref[i] = r[i]; }
    out_lr_trim_apply(l, r, 48, 0u, 0u, 127u, &gl, &gr);
    assert(gl == 1.0f && gr == 1.0f);
    for (int i = 0; i < 48; i++) assert(l[i] == l_ref[i] && r[i] == r_ref[i]);
    out_lr_trim_apply(l, r, 48, 1u, 96u, 96u, &gl, &gr);
    assert(gl == 1.0f && gr == 1.0f);
    for (int i = 0; i < 48; i++) assert(l[i] == l_ref[i] && r[i] == r_ref[i]);

    /* 3. Clickless 5 ms ramp from unity -> L muted (0), R at -18 dB (48) */
    float prev_l = 0.5f, prev_r = 0.5f;
    for (int blk = 0; blk < 5; blk++) {
        for (int i = 0; i < 48; i++) { l[i] = 0.5f; r[i] = 0.5f; }
        out_lr_trim_apply(l, r, 48, 1u, 0u, 48u, &gl, &gr);
        for (int i = 0; i < 48; i++) {
            assert(fabsf(l[i] - prev_l) <= 0.003f);
            assert(fabsf(r[i] - prev_r) <= 0.003f);
            prev_l = l[i];
            prev_r = r[i];
        }
    }
    assert(gl == 0.0f);
    assert(fabsf(gr - out_lr_cc_to_gain(48u)) < 1e-6f);
    assert(l[47] == 0.0f && fabsf(r[47] - 0.5f * out_lr_cc_to_gain(48u)) < 1e-5f);

    /* 4. Independent L/R scaling + boost (+6 dB on L, unity on R) with soft-clip DAC protection */
    gl = 1.0f; gr = 1.0f;
    for (int blk = 0; blk < 6; blk++) {
        for (int i = 0; i < 48; i++) { l[i] = 0.8f; r[i] = -0.3f; }
        out_lr_trim_apply(l, r, 48, 1u, 127u, 96u, &gl, &gr);
    }
    assert(fabsf(gl - out_lr_cc_to_gain(127u)) < 1e-5f && gr == 1.0f);
    /* 0.8 * ~2.0 = 1.6 -> soft-clipped smoothly strictly within (0.90, 1.0); R untouched at -0.3 */
    assert(l[47] > 0.90f && l[47] < 1.0f);
    assert(r[47] == -0.3f);
    /* Small signals under boost stay transparent (below 0.90 knee) */
    for (int i = 0; i < 48; i++) { l[i] = 0.25f; r[i] = -0.25f; }
    out_lr_trim_apply(l, r, 48, 1u, 127u, 96u, &gl, &gr);
    assert(fabsf(l[0] - 0.25f * gl) < 1e-6f && r[0] == -0.25f);

    /* 5. Deactivation (active = 0, e.g. Linked or Balanced Mono) ramps smoothly back to unity 1.0 */
    float before_deact_l = 0.4f * gl;
    for (int blk = 0; blk < 6; blk++) {
        for (int i = 0; i < 48; i++) { l[i] = 0.4f; r[i] = 0.4f; }
        out_lr_trim_apply(l, r, 48, 0u, 127u, 0u, &gl, &gr);
        if (blk == 0) assert(fabsf(l[0] - before_deact_l) <= 0.005f);
    }
    assert(gl == 1.0f && gr == 1.0f);
    assert(l[47] == 0.4f && r[47] == 0.4f);
}

int main(void) {
    old_presets_sound_as_before();
    the_three_preset_example();
    per_preset_starts_from_what_plays_and_usb_can_be_off();
    legacy_route_param_and_wire();
    balanced_mono_output_stage();
    separate_lr_output_levels();
    printf("test_out_route: OK\n");
    return 0;
}
