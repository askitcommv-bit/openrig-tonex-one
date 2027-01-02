/* Host unit tests for TONEX Pedal per-preset Stomp Mode footswitch assignments (fw/pedal_fs.h). */
#include <stdio.h>
#include <string.h>

#include "../pedal_fs.h"
#include "../preset_store.h"
#include "../controller_proto.h"

_Static_assert(sizeof(preset_v2_t) == PRESET_V2_SLOT_BYTES, "preset_v2_t stays 2048 bytes");
_Static_assert(PROTO_FEAT_PEDAL_FS == 0x200u, "PROTO_FEAT_PEDAL_FS is bit 9");

static int g_failed = 0;
#define CHECK(cond) do { \
    if (!(cond)) { \
        printf("  FAIL %s:%d: %s\n", __FILE__, __LINE__, #cond); \
        g_failed = 1; \
    } \
} while (0)

static void test_defaults_and_sanitize(void) {
    pedal_fs_cfg_t def;
    pedal_fs_default(&def);
    CHECK(def.act[0] == PEDAL_FS_TOGGLE_BLOCK && def.arg[0] == FX_DRIVE);
    CHECK(def.act[1] == PEDAL_FS_TOGGLE_BLOCK && def.arg[1] == FX_DELAY);
    CHECK(def.act[2] == PEDAL_FS_TOGGLE_BLOCK && def.arg[2] == FX_REVERB);

    pedal_fs_cfg_t raw, clean;
    raw.act[0] = PEDAL_FS_TOGGLE_BLOCK; raw.arg[0] = FX_NAM2;
    raw.act[1] = PEDAL_FS_TOGGLE_BLOCK; raw.arg[1] = FX_NUM_BLOCKS; /* OOB -> NONE */
    raw.act[2] = PEDAL_FS_SAVE;         raw.arg[2] = 99u;           /* non-block -> arg cleared to 0 */
    pedal_fs_sanitize(&clean, &raw);
    CHECK(clean.act[0] == PEDAL_FS_TOGGLE_BLOCK && clean.arg[0] == FX_NAM2);
    CHECK(clean.act[1] == PEDAL_FS_NONE && clean.arg[1] == 0u);
    CHECK(clean.act[2] == PEDAL_FS_SAVE && clean.arg[2] == 0u);

    /* Unknown action + high bits stripped cleanly */
    raw.act[0] = 0x80u | PEDAL_FS_FREEZE; raw.arg[0] = 7u;
    raw.act[1] = PEDAL_FS_ACT_MAX + 1u;   raw.arg[1] = 3u;
    raw.act[2] = PEDAL_FS_OUT_PHASE;      raw.arg[2] = 127u;
    pedal_fs_sanitize(&clean, &raw);
    CHECK(clean.act[0] == PEDAL_FS_FREEZE && clean.arg[0] == 0u);
    CHECK(clean.act[1] == PEDAL_FS_NONE && clean.arg[1] == 0u);
    CHECK(clean.act[2] == PEDAL_FS_OUT_PHASE && clean.arg[2] == 0u);

    /* NULL src falls back to defaults */
    pedal_fs_sanitize(&clean, NULL);
    CHECK(pedal_fs_equal(&clean, &def));
}

static void test_wire_roundtrip(void) {
    pedal_fs_cfg_t src, dst;
    src.act[0] = PEDAL_FS_TOGGLE_BLOCK; src.arg[0] = FX_CAB2;
    src.act[1] = PEDAL_FS_TAP_TEMPO;    src.arg[1] = 0u;
    src.act[2] = PEDAL_FS_FREEZE;       src.arg[2] = 0u;
    uint8_t wire[PEDAL_FS_WIRE_LEN];
    pedal_fs_to_wire(&src, wire);
    for (unsigned i = 0u; i < PEDAL_FS_WIRE_LEN; i++) {
        CHECK((wire[i] & 0x80u) == 0u);
    }
    pedal_fs_from_wire(&dst, wire);
    CHECK(pedal_fs_equal(&src, &dst));

    /* All valid actions 0..PEDAL_FS_ACT_MAX round-trip cleanly */
    for (uint8_t a = 0u; a <= PEDAL_FS_ACT_MAX; a++) {
        pedal_fs_cfg_t t = (a == PEDAL_FS_SCENE)
            ? (pedal_fs_cfg_t){ { a, a, a }, { 0u, 1u, 3u } }
            : (pedal_fs_cfg_t){ { a, a, a }, { FX_NAM1, FX_MOD2, FX_REVERB } };
        uint8_t w[PEDAL_FS_WIRE_LEN];
        pedal_fs_cfg_t out;
        pedal_fs_to_wire(&t, w);
        pedal_fs_from_wire(&out, w);
        CHECK(out.act[0] == a && out.act[1] == a && out.act[2] == a);
        if (a == PEDAL_FS_TOGGLE_BLOCK) {
            CHECK(out.arg[0] == FX_NAM1 && out.arg[1] == FX_MOD2 && out.arg[2] == FX_REVERB);
        } else if (a == PEDAL_FS_SCENE) {
            CHECK(out.arg[0] == 0u && out.arg[1] == 1u && out.arg[2] == 3u);
        } else {
            CHECK(out.arg[0] == 0u && out.arg[1] == 0u && out.arg[2] == 0u);
        }
    }
}

static void test_ik129_mode_cycle(void) {
    CHECK(pedal_fs_ik129_next_mode(0u) == 1u); /* Preset -> Stomp */
    CHECK(pedal_fs_ik129_next_mode(1u) == 3u); /* Stomp -> Looper */
    CHECK(pedal_fs_ik129_next_mode(3u) == 0u); /* Looper -> Preset */
    CHECK(pedal_fs_ik129_next_mode(2u) == 0u); /* ToneX One-only modes return to Preset */
    CHECK(pedal_fs_ik129_next_mode(4u) == 0u);
}

static void test_toggle_stomp_mode(void) {
    /* Sanitization: PEDAL_FS_TOGGLE_STOMP_MODE (16) is valid and clamps arg to 0 */
    pedal_fs_cfg_t raw, clean;
    raw.act[0] = PEDAL_FS_TOGGLE_STOMP_MODE;         raw.arg[0] = 42u;
    raw.act[1] = 0x80u | PEDAL_FS_TOGGLE_STOMP_MODE; raw.arg[1] = 0x7Fu;
    raw.act[2] = PEDAL_FS_TOGGLE_STOMP_MODE + 1u;    raw.arg[2] = 5u; /* OOB -> NONE */
    pedal_fs_sanitize(&clean, &raw);
    CHECK(clean.act[0] == PEDAL_FS_TOGGLE_STOMP_MODE && clean.arg[0] == 0u);
    CHECK(clean.act[1] == PEDAL_FS_TOGGLE_STOMP_MODE && clean.arg[1] == 0u);
    CHECK(clean.act[2] == PEDAL_FS_NONE && clean.arg[2] == 0u);

    /* Ext FS also accepts PEDAL_FS_TOGGLE_STOMP_MODE and clamps arg to 0 */
    ext_fs_cfg_t eraw = { { PEDAL_FS_TOGGLE_STOMP_MODE, PEDAL_FS_NONE }, { 9u, 3u } };
    ext_fs_cfg_t eclean;
    ext_fs_sanitize(&eclean, &eraw);
    CHECK(eclean.act[0] == PEDAL_FS_TOGGLE_STOMP_MODE && eclean.arg[0] == 0u);
    CHECK(eclean.act[1] == PEDAL_FS_NONE && eclean.arg[1] == 0u);

    /* Mode toggle helper: Preset (0) <-> Stomp (1), Looper (3) -> Preset (0) */
    CHECK(pedal_fs_ik129_toggle_stomp(0u) == 1u);
    CHECK(pedal_fs_ik129_toggle_stomp(1u) == 0u);
    CHECK(pedal_fs_ik129_toggle_stomp(3u) == 0u);
    CHECK(pedal_fs_ik129_toggle_stomp(2u) == 0u);
    CHECK(pedal_fs_ik129_toggle_stomp(4u) == 0u);
}

int main(void) {
    test_defaults_and_sanitize();
    test_wire_roundtrip();
    test_ik129_mode_cycle();
    test_toggle_stomp_mode();
    if (g_failed) return 1;
    printf("test_pedal_fs: ALL PASSED\n");
    return 0;
}
