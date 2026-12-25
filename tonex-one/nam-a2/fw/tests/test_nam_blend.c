/* Host test for nam_blend.h: gcc -Wall -Wextra -o t test_nam_blend.c && ./t */
#include <stdio.h>
#include "../nam_blend.h"

static int fails;
#define CHECK(c) do { if (!(c)) { printf("FAIL line %d: %s\n", __LINE__, #c); fails++; } } while (0)

int main(void) {
    CHECK(nam_blend_ramp(0) == 0.0f);
    CHECK(nam_blend_ramp(NAM_BLEND_LEAD) == 1.0f);
    CHECK(nam_blend_share(0) == 0.0f);
    CHECK(nam_blend_share(NAM_BLEND_LEAD) == 0.0f); /* not heard before its input is all there */
    CHECK(nam_blend_share(NAM_BLEND_SAMPLES) == 1.0f);
    CHECK(nam_blend_share(NAM_BLEND_SAMPLES + 1000) == 1.0f);
    for (int p = 1; p <= NAM_BLEND_SAMPLES + 10; p++) {
        float dr = nam_blend_ramp(p) - nam_blend_ramp(p - 1), ds = nam_blend_share(p) - nam_blend_share(p - 1);
        CHECK(dr >= 0.0f && dr < 0.005f); /* only up, and no step */
        CHECK(ds >= 0.0f && ds < 0.004f);
    }
    /* a block at 12 samples: 150,000 cycles; one NAM: 31% */
    CHECK(nam_blend_fits(60000u, 46500u, 150000u));   /* NAM + cab: 40% + 31% */
    CHECK(nam_blend_fits(84000u, 46500u, 150000u));   /* 56% + 31% */
    CHECK(!nam_blend_fits(90000u, 46500u, 150000u));  /* 60% + 31% */
    CHECK(!nam_blend_fits(150000u, 46500u, 150000u));
    printf(fails ? "nam_blend: %d FAILED\n" : "nam_blend: ok\n", fails);
    return fails != 0;
}
