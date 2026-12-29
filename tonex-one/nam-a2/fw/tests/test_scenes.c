/* Host unit tests for per-preset gapless Scenes (fw/scenes.h, preset_v2_t layout, 7-bit packing). */
#include <stdio.h>
#include <string.h>

#include "../preset_store.h"
#include "../scenes.c"
#include "../controller_proto.h"
#include "../pedal_fs.h"

void fx_eq_ext_default(eq_ext_cfg_t *cfg) {
    memset(cfg, 0, sizeof(*cfg));
    for (int i = 0; i < EQ_EXT_MAX_BANDS; i++) {
        cfg->bands[i].freq_cc = 64u;
        cfg->bands[i].gain_cc = 64u;
        cfg->bands[i].q_cc    = 42u;
    }
    cfg->level_cc = 64u;
    cfg->flags = EQ_FLAG_VALID;
}

_Static_assert(sizeof(scene_snap_t) == SCENE_SNAP_BYTES, "scene_snap_t is 272 bytes");
_Static_assert(sizeof(preset_v2_t) == PRESET_V2_SLOT_BYTES, "preset_v2_t stays 2048 bytes");
_Static_assert(PROTO_FEAT_SCENES == 0x400u, "PROTO_FEAT_SCENES is bit 10");

static int g_failed = 0;
#define CHECK(cond) do { \
    if (!(cond)) { \
        printf("  FAIL %s:%d: %s\n", __FILE__, __LINE__, #cond); \
        g_failed = 1; \
    } \
} while (0)

static void test_pack_order_lanes_tempo(void) {
    uint8_t ord_in[FX_NUM_BLOCKS] = { 13, 12, 11, 10, 9, 8, 7, 6, 5, 4, 3, 2, 1, 0 };
    uint8_t p_ord[SCENE_ORDER_PACKED];
    uint8_t ord_out[FX_NUM_BLOCKS];
    scene_pack_order(p_ord, ord_in);
    scene_unpack_order(ord_out, p_ord);
    CHECK(memcmp(ord_in, ord_out, FX_NUM_BLOCKS) == 0);

    /* Corrupt order falls back to identity 0..13 */
    uint8_t bad_ord[SCENE_ORDER_PACKED] = { 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF };
    scene_unpack_order(ord_out, bad_ord);
    for (int i = 0; i < FX_NUM_BLOCKS; i++) CHECK(ord_out[i] == (uint8_t)i);

    uint8_t lanes_in[FX_NUM_BLOCKS] = { 0, 1, 2, 3, 1, 2, 0, 3, 2, 1, 0, 3, 1, 2 };
    uint8_t p_lanes[SCENE_LANE_PACKED];
    uint8_t lanes_out[FX_NUM_BLOCKS];
    scene_pack_lanes(p_lanes, lanes_in);
    scene_unpack_lanes(lanes_out, p_lanes);
    CHECK(memcmp(lanes_in, lanes_out, FX_NUM_BLOCKS) == 0);

    tempo_cfg_t tin, tout;
    memset(&tin, 0, sizeof(tin));
    tin.magic = TEMPO_CFG_MAGIC;
    for (int i = 0; i < FX_NUM_BLOCKS; i++) tin.div[i] = (uint8_t)(i % TEMPO_DIV_COUNT);
    uint8_t p_tmp[SCENE_TEMPO_PACKED];
    scene_pack_tempo(p_tmp, &tin);
    scene_unpack_tempo(&tout, p_tmp);
    CHECK(tout.magic == TEMPO_CFG_MAGIC);
    CHECK(memcmp(tin.div, tout.div, FX_NUM_BLOCKS) == 0);
}

static void test_7bit_wire_roundtrip(void) {
    uint8_t raw[SCENE_PART_RAW];
    for (uint32_t i = 0u; i < SCENE_PART_RAW; i++) raw[i] = (uint8_t)((i * 37u + 13u) & 0xFFu);
    uint8_t wire[SCENE_PART_WIRE];
    uint32_t wlen = scene_pack_7bit(raw, SCENE_PART_RAW, wire);
    CHECK(wlen == SCENE_PART_WIRE);
    for (uint32_t i = 0u; i < wlen; i++) CHECK((wire[i] & 0x80u) == 0u);

    uint8_t out[SCENE_PART_RAW];
    memset(out, 0, sizeof(out));
    CHECK(scene_unpack_7bit(wire, wlen, out, SCENE_PART_RAW) == 1);
    CHECK(memcmp(raw, out, SCENE_PART_RAW) == 0);

    /* Short wire rejected cleanly */
    CHECK(scene_unpack_7bit(wire, wlen - 1u, out, SCENE_PART_RAW) == 0);
}

static void test_name_and_knob_mapping(void) {
    char name[SCENE_NAME_LEN + 1u];
    scene_name_sanitize(name, "Lead Boost!  ", 20u);
    CHECK(strcmp(name, "Lead Boost!") == 0);
    scene_name_sanitize(name, "Clean\x01\x7F   ", 10u);
    CHECK(strcmp(name, "Clean") == 0);

    CHECK(scene_from_knob_cc(0u, 1u) == 0u);
    CHECK(scene_from_knob_cc(127u, 1u) == 0u);
    CHECK(scene_from_knob_cc(0u, 2u) == 0u);
    CHECK(scene_from_knob_cc(63u, 2u) == 0u);
    CHECK(scene_from_knob_cc(64u, 2u) == 1u);
    CHECK(scene_from_knob_cc(0u, 4u) == 0u);
    CHECK(scene_from_knob_cc(32u, 4u) == 1u);
    CHECK(scene_from_knob_cc(64u, 4u) == 2u);
    CHECK(scene_from_knob_cc(96u, 4u) == 3u);
    CHECK(scene_from_knob_cc(127u, 4u) == 3u);

    /* Hysteresis around 2-scene boundary (64) and 4-scene boundaries (32, 64, 96) */
    CHECK(scene_from_knob_cc_hyst(64u, 2u, 0u) == 0u);
    CHECK(scene_from_knob_cc_hyst(65u, 2u, 0u) == 0u);
    CHECK(scene_from_knob_cc_hyst(66u, 2u, 0u) == 1u);
    CHECK(scene_from_knob_cc_hyst(63u, 2u, 1u) == 1u);
    CHECK(scene_from_knob_cc_hyst(62u, 2u, 1u) == 1u);
    CHECK(scene_from_knob_cc_hyst(61u, 2u, 1u) == 0u);
    CHECK(scene_from_knob_cc_hyst(0u, 4u, 3u) == 0u);
    CHECK(scene_from_knob_cc_hyst(127u, 4u, 0u) == 3u);

    /* scene_snap_sanitize masks high bits, restores magic, defaults invalid eq_ext, syncs legacy knobs */
    scene_snap_t sn;
    memset(&sn, 0xFF, sizeof(sn));
    sn.gain_cc = 0x80u | 90u;
    sn.bass_cc = 0x80u | 40u;
    sn.mid_cc  = 0x80u | 55u;
    sn.treble_cc = 0x80u | 70u;
    sn.eq_ext.flags = 0u; /* invalid -> should trigger fx_eq_ext_default */
    scene_snap_sanitize(&sn);
    CHECK(sn.fx_tone.magic == FX_TONE_MAGIC);
    CHECK(sn.eq_cut.magic == EQ_CUT_MAGIC);
    CHECK(sn.eq_cut.reserved == 0u);
    CHECK(sn.fx[FX_NAM1].p[0] == 90u);
    CHECK(sn.fx[FX_EQ].p[0] == 40u);
    CHECK(sn.fx[FX_EQ].p[1] == 55u);
    CHECK(sn.fx[FX_EQ].p[2] == 70u);
    CHECK((sn.eq_ext.flags & EQ_FLAG_VALID) != 0u);
    CHECK(sn.rsv[0] == 0u && sn.rsv[1] == 0u && sn.rsv[2] == 0u);

    /* Pedal FS scene action sanitize */
    uint8_t a = PEDAL_FS_SCENE, g = 3u;
    pedal_fs_sanitize_one(&a, &g);
    CHECK(a == PEDAL_FS_SCENE && g == 3u);
    a = PEDAL_FS_SCENE; g = 4u;
    pedal_fs_sanitize_one(&a, &g);
    CHECK(a == PEDAL_FS_NONE && g == 0u);
}

int main(void) {
    test_pack_order_lanes_tempo();
    test_7bit_wire_roundtrip();
    test_name_and_knob_mapping();
    if (g_failed) return 1;
    printf("test_scenes: ALL PASSED (scene_snap_t=%zu B, preset_v2_t=%zu B, free=%zu B)\n",
           sizeof(scene_snap_t), sizeof(preset_v2_t),
           sizeof(((preset_v2_t *)0)->reserved));
    return 0;
}
