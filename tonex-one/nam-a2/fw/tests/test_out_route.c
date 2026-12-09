/* Output modes (out_route.h): Global / Per preset per output, old presets, legacy PARAM_ROUTE. */
#include <assert.h>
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

int main(void) {
    old_presets_sound_as_before();
    the_three_preset_example();
    per_preset_starts_from_what_plays_and_usb_can_be_off();
    legacy_route_param_and_wire();
    printf("test_out_route: OK\n");
    return 0;
}
