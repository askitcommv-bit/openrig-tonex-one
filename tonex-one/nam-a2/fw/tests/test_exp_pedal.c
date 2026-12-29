#include <assert.h>
#include <math.h>
#include <stdio.h>
#include <stdint.h>
#include "../exp_pedal.h"

static void run_ticks(exp_pedal_t *e, int plug, uint16_t tip, uint16_t ring, int n, int *emits, float *last_out) {
    for (int i = 0; i < n; i++) {
        float pos = -1.0f;
        if (exp_pedal_step(e, plug, tip, ring, 1u, &pos)) {
            if (emits) (*emits)++;
            if (last_out) *last_out = pos;
        }
    }
}

static void assert_probe_rejected(uint16_t r_sup_a, uint16_t t_wip_a, uint16_t t_sup_b, uint16_t r_wip_b) {
    uint8_t pol = 99u;
    uint16_t wip = 0u, sup = 0u;
    assert(exp_pedal_probe_pick(r_sup_a, t_wip_a, t_sup_b, r_wip_b, &pol, &wip, &sup) == 0);
}

int main(void) {
    exp_pedal_t e;
    exp_pedal_init(&e);

    /* 1. Empty jack with floating drift up to ~2130 must never connect or emit. */
    int emits = 0;
    float out = -1.0f;
    run_ticks(&e, 0, 2130u, 2130u, 100, &emits, &out);
    assert(e.connected == 0u);
    assert(emits == 0);

    /* 2. TS mono plug & dual TRS footswitch measurements from 0x2C board (#183) must NEVER connect. */
    assert_probe_rejected(4092u, 4092u, 4091u, 4092u); /* Ampero TRS idle */
    assert_probe_rejected(4091u, 571u,  571u,  4091u); /* Ampero Left (Tip -> Sleeve) */
    assert_probe_rejected(551u,  4089u, 4089u, 551u);  /* Ampero Right (Ring -> Sleeve) */
    assert_probe_rejected(555u,  571u,  571u,  555u);  /* Ampero Both held */
    assert_probe_rejected(560u,  4091u, 4091u, 20u);   /* TS mono open */
    assert_probe_rejected(554u,  562u,  562u,  554u);  /* TS mono shorted */

    /* Direct step against shorted floor (562) must never connect even after 100 ticks. */
    run_ticks(&e, 1, 30u, 562u, 100, &emits, &out);
    assert(e.connected == 0u);
    assert(emits == 0);

    /* 3. Open ring (ring ~4000) must never connect. */
    run_ticks(&e, 1, 500u, 4000u, 100, &emits, &out);
    assert(e.connected == 0u);
    assert(emits == 0);

    /* 4. Invalid tip (tip > ring + 160) must never connect. */
    run_ticks(&e, 1, 1800u, 1533u, 100, &emits, &out);
    assert(e.connected == 0u);
    assert(emits == 0);

    /* 5. Auto-polarity pick: both Roland/Boss/IK (Ring=+V) and Yamaha/M-Audio (Tip=+V). */
    uint8_t pol = 99u;
    uint16_t wip = 0u, sup = 0u;
    /* Polarity 1 (Ring=+V, Tip=wiper) at heel, mid, toe */
    assert(exp_pedal_probe_pick(1533u, 3u,    560u,  1533u, &pol, &wip, &sup) == 1);
    assert(pol == EXP_POL_RING_SUP && sup == 1533u && wip == 3u);
    assert(exp_pedal_probe_pick(1533u, 766u,  1122u, 1122u, &pol, &wip, &sup) == 1);
    assert(pol == EXP_POL_RING_SUP && sup == 1533u && wip == 766u);
    assert(exp_pedal_probe_pick(1533u, 1530u, 1533u, 1533u, &pol, &wip, &sup) == 1);
    assert(pol == EXP_POL_RING_SUP);

    /* Polarity 2 (Tip=+V, Ring=wiper, @baumgarte pedal) at heel and mid */
    assert(exp_pedal_probe_pick(560u,  1533u, 1533u, 3u,    &pol, &wip, &sup) == 1);
    assert(pol == EXP_POL_TIP_SUP && sup == 1533u && wip == 3u);
    assert(exp_pedal_probe_pick(1122u, 1122u, 1533u, 766u,  &pol, &wip, &sup) == 1);
    assert(pol == EXP_POL_TIP_SUP && sup == 1533u && wip == 766u);

    /* 6. Real 13 kOhm pedal (sup=1533, wip=3..1122): 300 ms debounce, zero jump on connect. */
    run_ticks(&e, 1, 560u, 1533u, 29, &emits, &out);
    assert(e.connected == 0u);
    assert(emits == 0);
    run_ticks(&e, 1, 560u, 1533u, 1, &emits, &out);
    assert(e.connected == 1u);
    assert(emits == 0);

    /* +/-2 ADC noise while resting must be suppressed by deadband. */
    for (int i = 0; i < 60; i++) {
        uint16_t tip = (uint16_t)(560 + ((i & 1) ? 2 : -2));
        uint16_t ring = (uint16_t)(1533 + ((i % 3 == 0) ? 1 : -1));
        run_ticks(&e, 1, tip, ring, 1, &emits, &out);
    }
    assert(emits == 0);

    /* Sweep heel -> toe -> heel: monotonic, exact 0.0 and 1.0 endpoints. */
    float prev = -1.0f;
    for (int tip = 560; tip >= 3; tip -= 20) {
        float pos = -1.0f;
        if (exp_pedal_step(&e, 1, (uint16_t)tip, 1533u, 1u, &pos)) {
            if (prev >= 0.0f) assert(pos <= prev + 1e-6f);
            prev = pos;
        }
    }
    run_ticks(&e, 1, 3u, 1533u, 40, &emits, &out);
    assert(out == 0.0f);

    prev = 0.0f;
    for (int tip = 3; tip <= 1122; tip += 20) {
        float pos = -1.0f;
        if (exp_pedal_step(&e, 1, (uint16_t)tip, 1533u, 1u, &pos)) {
            assert(pos >= prev - 1e-6f);
            prev = pos;
        }
    }
    run_ticks(&e, 1, 1122u, 1533u, 40, &emits, &out);
    assert(out == 1.0f);

    /* 7. Unplug resets immediately and resets max_ratio and pol. */
    float unplug_out = -1.0f;
    assert(exp_pedal_step(&e, 0, 1122u, 1533u, 1u, &unplug_out) == 0);
    assert(e.connected == 0u);
    assert(fabsf(e.max_ratio - EXP_MAX_RATIO_DEFAULT) < 1e-6f);

    /* 8. High-travel 50 kOhm pedal (ring=2844, tip=10..2700) auto-widens max_ratio cleanly. */
    emits = 0;
    out = -1.0f;
    run_ticks(&e, 1, 10u, 2844u, 30, &emits, &out);
    assert(e.connected == 1u);
    assert(emits == 0);
    run_ticks(&e, 1, 1400u, 2844u, 30, &emits, &out);
    assert(emits > 0 && out > 0.4f && out < 0.9f);
    run_ticks(&e, 1, 10u, 2844u, 40, &emits, &out);
    assert(out == 0.0f);
    run_ticks(&e, 1, 2700u, 2844u, 60, &emits, &out);
    assert(out == 1.0f);
    assert(e.max_ratio > 0.90f && e.max_ratio <= EXP_MAX_RATIO_CEIL);

    /* 9. Unplug resets max_ratio so a lower-travel 10 kOhm pedal still reaches exact 1.0. */
    assert(exp_pedal_step(&e, 0, 0u, 0u, 1u, &unplug_out) == 0);
    emits = 0;
    out = -1.0f;
    run_ticks(&e, 1, 4u, 1280u, 30, &emits, &out);
    assert(e.connected == 1u);
    assert(emits == 0);
    run_ticks(&e, 1, 940u, 1280u, 60, &emits, &out);
    assert(emits > 0 && out == 1.0f);
    run_ticks(&e, 1, 4u, 1280u, 60, &emits, &out);
    assert(out == 0.0f);

    /* 10. Ring-loss hysteresis against shorted floor (560): 4 ticks connected, 5th disconnects. */
    emits = 0;
    run_ticks(&e, 1, 10u, 560u, 4, &emits, &out);
    assert(e.connected == 1u);
    assert(emits == 0);
    run_ticks(&e, 1, 10u, 560u, 1, &emits, &out);
    assert(e.connected == 0u);
    assert(emits == 0);

    /* 11. Wrong-polarity toe-tie recovery with real 3.4 kOhm PCB series resistor drop. */
    /* 10 kOhm Tip=+V pedal (@baumgarte): toe 1533/1122 -> mid 1132/674 (ratio 59.5%). */
    emits = 0;
    for (int i = 0; i < 30; i++) {
        assert(exp_pedal_step_pol(&e, 1, EXP_POL_RING_SUP, 1122u, 1533u, 1u, &out) == 0);
    }
    assert(e.connected == 1u);
    for (int i = 0; i < 4; i++) {
        assert(exp_pedal_step_pol(&e, 1, EXP_POL_RING_SUP, 674u, 1132u, 1u, &out) == 0);
    }
    assert(e.connected == 1u);
    assert(exp_pedal_step_pol(&e, 1, EXP_POL_RING_SUP, 674u, 1132u, 1u, &out) == 0);
    assert(e.connected == 0u);

    /* 50 kOhm Tip=+V pedal (Yamaha FC7): toe 2900/2716 -> rocked down 2307/2031. */
    for (int i = 0; i < 30; i++) {
        assert(exp_pedal_step_pol(&e, 1, EXP_POL_RING_SUP, 2716u, 2900u, 1u, &out) == 0);
    }
    assert(e.connected == 1u);
    for (int i = 0; i < 4; i++) {
        assert(exp_pedal_step_pol(&e, 1, EXP_POL_RING_SUP, 2031u, 2307u, 1u, &out) == 0);
    }
    assert(e.connected == 1u);
    assert(exp_pedal_step_pol(&e, 1, EXP_POL_RING_SUP, 2031u, 2307u, 1u, &out) == 0);
    assert(e.connected == 0u);

    /* 12. Single-tick upward EMI glitch on sup_adc must not latch sup_ref +250 high. */
    for (int i = 0; i < 30; i++) {
        assert(exp_pedal_step_pol(&e, 1, EXP_POL_RING_SUP, 700u, 1533u, 1u, &out) == 0);
    }
    assert(e.connected == 1u);
    uint16_t ref_before = e.sup_ref;
    (void)exp_pedal_step_pol(&e, 1, EXP_POL_RING_SUP, 700u, 1950u, 1u, &out);
    assert(e.sup_ref < ref_before + 50u);
    for (int i = 0; i < 10; i++) {
        (void)exp_pedal_step_pol(&e, 1, EXP_POL_RING_SUP, 700u, 1533u, 1u, &out);
    }
    assert(e.connected == 1u);

    /* 13. External Single Footswitch (Momentary NO, TS mono plug with Ring shorted ~560). */
    ext_sw_t sw;
    ext_sw_init(&sw);
    uint8_t pm = 0u, rm = 0u;
    /* Plug-in settle (150 ms): resting open Tip=4091, Ring=560 must NEVER false-fire. */
    for (int i = 0; i < 20; i++) {
        ext_sw_step(&sw, EXT_JACK_SW1_NO, 1, 4091u, 560u, 1u, &pm, &rm);
        assert(pm == 0u && rm == 0u);
    }
    /* Single 10 ms bounce glitch must be rejected. */
    ext_sw_step(&sw, EXT_JACK_SW1_NO, 1, 562u, 554u, 1u, &pm, &rm);
    assert(pm == 0u && rm == 0u);
    ext_sw_step(&sw, EXT_JACK_SW1_NO, 1, 4091u, 560u, 1u, &pm, &rm);
    assert(pm == 0u && rm == 0u);
    /* Sustained press (20 ms) fires Tip (bit 0) once; holding does not re-fire; release fires rm. */
    ext_sw_step(&sw, EXT_JACK_SW1_NO, 1, 562u, 554u, 1u, &pm, &rm);
    assert(pm == 0u);
    ext_sw_step(&sw, EXT_JACK_SW1_NO, 1, 562u, 554u, 1u, &pm, &rm);
    assert(pm == 1u && rm == 0u);
    ext_sw_step(&sw, EXT_JACK_SW1_NO, 1, 562u, 554u, 1u, &pm, &rm);
    assert(pm == 0u && rm == 0u);
    ext_sw_step(&sw, EXT_JACK_SW1_NO, 1, 4091u, 560u, 1u, &pm, &rm);
    assert(rm == 0u);
    ext_sw_step(&sw, EXT_JACK_SW1_NO, 1, 4091u, 560u, 1u, &pm, &rm);
    assert(pm == 0u && rm == 1u);

    /* 14. External Single Footswitch (Momentary NC, resting closed Tip=562 -> opens to 4091). */
    for (int i = 0; i < 20; i++) {
        ext_sw_step(&sw, EXT_JACK_SW1_NC, 1, 562u, 554u, 1u, &pm, &rm);
        assert(pm == 0u && rm == 0u);
    }
    ext_sw_step(&sw, EXT_JACK_SW1_NC, 1, 4091u, 560u, 1u, &pm, &rm);
    ext_sw_step(&sw, EXT_JACK_SW1_NC, 1, 4091u, 560u, 1u, &pm, &rm);
    assert(pm == 1u && rm == 0u);
    /* Unplugging while held must emit release mask so Freeze never sticks! */
    ext_sw_step(&sw, EXT_JACK_SW1_NC, 0, 4091u, 560u, 1u, &pm, &rm);
    assert(pm == 0u && rm == 1u);

    /* 15. External Single Latching Footswitch: every debounced edge triggers press bit 0. */
    for (int i = 0; i < 20; i++) {
        ext_sw_step(&sw, EXT_JACK_SW1_LATCH, 1, 4091u, 560u, 1u, &pm, &rm);
        assert(pm == 0u && rm == 0u);
    }
    ext_sw_step(&sw, EXT_JACK_SW1_LATCH, 1, 562u, 554u, 1u, &pm, &rm);
    ext_sw_step(&sw, EXT_JACK_SW1_LATCH, 1, 562u, 554u, 1u, &pm, &rm);
    assert(pm == 1u && rm == 0u);
    ext_sw_step(&sw, EXT_JACK_SW1_LATCH, 1, 4091u, 560u, 1u, &pm, &rm);
    ext_sw_step(&sw, EXT_JACK_SW1_LATCH, 1, 4091u, 560u, 1u, &pm, &rm);
    assert(pm == 1u && rm == 0u);
    /* Leaving latching mode (unplug or switching mode) emits release mask so latched Freeze clears! */
    ext_sw_step(&sw, EXT_JACK_SW1_LATCH, 0, 4091u, 560u, 1u, &pm, &rm);
    assert(pm == 0u && rm == 1u);
    for (int i = 0; i < 10; i++) {
        ext_sw_step(&sw, EXT_JACK_SW2_LATCH, 1, 4091u, 4092u, 2u, &pm, &rm);
    }
    ext_sw_step(&sw, EXT_JACK_SW2_NO, 1, 4091u, 4092u, 2u, &pm, &rm);
    assert(pm == 0u && rm == 3u);

    /* 16. External Dual TRS Footswitch (Ampero exact ADC measurements, dt=2 -> 50 Hz pair poll). */
    for (int i = 0; i < 10; i++) {
        ext_sw_step(&sw, EXT_JACK_SW2_NO, 1, 4091u, 4092u, 2u, &pm, &rm);
        assert(pm == 0u && rm == 0u);
    }
    /* Left (Tip=571, Ring=4091) requires 2 consecutive samples (40 ms) to fire bit 0;
     * Right (Tip=571, Ring=555) requires 2 consecutive samples to fire bit 1 independently. */
    ext_sw_step(&sw, EXT_JACK_SW2_NO, 1, 571u, 4091u, 2u, &pm, &rm);
    assert(pm == 0u && rm == 0u);
    ext_sw_step(&sw, EXT_JACK_SW2_NO, 1, 571u, 4091u, 2u, &pm, &rm);
    assert(pm == 1u && rm == 0u);
    ext_sw_step(&sw, EXT_JACK_SW2_NO, 1, 571u, 555u, 2u, &pm, &rm);
    assert(pm == 0u && rm == 0u);
    ext_sw_step(&sw, EXT_JACK_SW2_NO, 1, 571u, 555u, 2u, &pm, &rm);
    assert(pm == 2u && rm == 0u);
    ext_sw_step(&sw, EXT_JACK_SW2_NO, 1, 4091u, 4092u, 2u, &pm, &rm);
    assert(pm == 0u && rm == 0u);
    ext_sw_step(&sw, EXT_JACK_SW2_NO, 1, 4091u, 4092u, 2u, &pm, &rm);
    assert(pm == 0u && rm == 3u);

    printf("test_exp_pedal: PASS\n");
    return 0;
}
