/* Host unit tests for the public SysEx Controller Protocol v1 (fw/controller_proto.c, v1.3.46):
 *   sh fw/tests/run_host_tests.sh
 * The contract is docs/sysex-protocol.md. Checked here: the exact bytes of every message the
 * protocol adds, the gate per role (what a controller may run, what answers ERROR 1 / 2 / 3 / 4),
 * session start and end, stream subscriptions and their 5 s timeout, block records (category and
 * model resolved), block change reports, preset names (parse, store limits, PRESETS) and the ack. */
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

#include "../controller_proto.c"
#include "../param_sysex.h"

static int g_fail;
#define CHECK(cond, what) do { if (!(cond)) { printf("FAIL %s:%d %s\n", __FILE__, __LINE__, what); g_fail = 1; } } while (0)

static int bytes_are(const uint8_t *got, int n, const uint8_t *want, int wn) {
    if (n != wn) { printf("  length %d, want %d\n", n, wn); return 0; }
    for (int i = 0; i < n; i++) {
        if (got[i] != want[i]) { printf("  byte %d: %02X, want %02X\n", i, got[i], want[i]); return 0; }
    }
    return 1;
}

/* ---- gate ------------------------------------------------------------------------------------ */

static const uint8_t PUBLIC[] = { 0x01, 0x0B, 0x26, 0x27, 0x28, 0x29, 0x2A, 0x2C, 0x2D, 0x30, 0x31, 0x50, 0x52, 0x6B };
static const uint8_t PRIVATE[] = { 0x02, 0x03, 0x04, 0x05, 0x06, 0x07, 0x08, 0x09, 0x0A, 0x0E, 0x10, 0x11, 0x12,
    0x13, 0x14, 0x15, 0x16, 0x17, 0x18, 0x19, 0x1A, 0x20, 0x21, 0x22, 0x23, 0x24, 0x25, 0x2B, 0x2E, 0x2F, 0x32, 0x33, 0x34, 0x35, 0x36,
    0x37, 0x38, 0x39, 0x3A, 0x3B, 0x3C, 0x3D, 0x3E, 0x3F, 0x40, 0x41, 0x42, 0x43, 0x44, 0x45, 0x46, 0x47,
    0x48, 0x49, 0x4A, 0x4B, 0x4C, 0x4D, 0x4F, 0x51, 0x53, 0x54, 0x55, 0x56, 0x57, 0x58, 0x59, 0x5A, 0x5B, 0x5C, 0x6A, 0x7F };

static int in_list(uint8_t c, const uint8_t *l, size_t n) {
    for (size_t i = 0; i < n; i++) if (l[i] == c) return 1;
    return 0;
}

static void a_controller_runs_the_public_profile_and_nothing_else(void) {
    const uint8_t roles[2] = { PROTO_ROLE_NONE, PROTO_ROLE_CONTROLLER };
    for (int r = 0; r < 2; r++) {
        for (size_t i = 0; i < sizeof PUBLIC; i++) {
            CHECK(proto_gate(PUBLIC[i], 64, roles[r], 0) == 0u, "public command runs outside an editor session");
        }
        for (size_t i = 0; i < sizeof PRIVATE; i++) {
            CHECK(proto_gate(PRIVATE[i], 200, roles[r], 0) == PROTO_ERR_ROLE, "private command answers ERROR 2");
        }
    }
    for (size_t i = 0; i < sizeof PRIVATE; i++) {
        CHECK(proto_gate(PRIVATE[i], 200, PROTO_ROLE_EDITOR, 0) == 0u, "the editor runs every private command");
    }
    CHECK(proto_gate(0x2B, 2, PROTO_ROLE_CONTROLLER, 0) == PROTO_ERR_ROLE, "PRESET_SET_NAME is editor only");
    CHECK(proto_gate(0x4D, 1, PROTO_ROLE_CONTROLLER, 0) == PROTO_ERR_ROLE, "CLEAR_SLOT is editor only");
    CHECK(proto_gate(0x51, 1, PROTO_ROLE_CONTROLLER, 0) == PROTO_ERR_ROLE, "USB_AUDIO (mode switch) is editor only");
}

static void unknown_commands_answer_error_1_in_every_role(void) {
    for (int role = PROTO_ROLE_NONE; role <= PROTO_ROLE_EDITOR; role++) {
        for (unsigned c = 0; c < 256u; c++) {
            if (c == PROTO_MSG_ERROR || in_list((uint8_t)c, PUBLIC, sizeof PUBLIC) || in_list((uint8_t)c, PRIVATE, sizeof PRIVATE)) continue;
            CHECK(proto_gate((uint8_t)c, 64, (uint8_t)role, 0) == PROTO_ERR_UNKNOWN, "unknown command answers ERROR 1");
        }
    }
    CHECK(proto_gate(PROTO_MSG_ERROR, 2, PROTO_ROLE_NONE, 0) == PROTO_GATE_IGNORE,
          "an ERROR echoed back (MIDI thru) is dropped, never answered: no error ping-pong");
    CHECK(proto_gate(PROTO_MSG_ERROR, 2, PROTO_ROLE_EDITOR, 1) == PROTO_GATE_IGNORE, "...in every role");
}

/* The minimum payloads handle_sysex has always required, so the editor's commands run as before. */
static const struct { uint8_t cmd; uint8_t min; } MIN_LEN[] = {
    { 0x01, 0 }, { 0x02, 0 }, { 0x03, 1 }, { 0x04, 3 }, { 0x05, 3 }, { 0x06, 1 }, { 0x07, 0 }, { 0x08, 0 },
    { 0x09, 0 }, { 0x0A, 0 }, { 0x0B, 0 }, { 0x0E, 1 }, { 0x10, 1 }, { 0x11, 4 }, { 0x12, 1 }, { 0x13, 2 }, { 0x14, 1 },
    { 0x15, 2 }, { 0x16, 2 }, { 0x17, 2 }, { 0x18, 2 }, { 0x19, 1 }, { 0x1A, 3 }, { 0x20, 1 }, { 0x21, 2 }, { 0x22, 0 }, { 0x23, 1 }, { 0x24, 3 },
    { 0x25, 1 }, { 0x26, 2 }, { 0x27, 1 }, { 0x28, 5 }, { 0x29, 1 }, { 0x2A, 0 }, { 0x2B, 2 }, { 0x2C, 0 }, { 0x2E, 0 }, { 0x2F, 6 },
    { 0x2D, 0 }, { 0x30, 3 }, { 0x31, 2 }, { 0x32, 14 }, { 0x33, 0 }, { 0x34, 22 }, { 0x35, 106 }, { 0x36, 1 },
    { 0x37, 2 }, { 0x38, 9 }, { 0x39, 13 }, { 0x3A, 0 }, { 0x3B, 33 }, { 0x3C, 13 }, { 0x3D, 2 }, { 0x3E, 2 },
    { 0x3F, 6 }, { 0x40, 0 }, { 0x41, 0 }, { 0x42, 7 }, { 0x43, 6 }, { 0x44, 1 }, { 0x45, 0 }, { 0x46, 3 },
    { 0x47, 0 }, { 0x48, 1 }, { 0x49, 0 }, { 0x4A, 0 }, { 0x4B, 24 }, { 0x4C, 1 }, { 0x4D, 1 }, { 0x4F, 1 }, { 0x50, 0 }, { 0x51, 0 }, { 0x52, 3 }, { 0x53, 1 }, { 0x54, 0 }, { 0x55, 1 }, { 0x56, 6 }, { 0x57, 33 }, { 0x58, 1 }, { 0x59, 10 }, { 0x5A, 1 }, { 0x5B, 5 }, { 0x5C, 1 }, { 0x6A, 3 }, { 0x6B, 2 }, { 0x7F, 3 },
};

static void too_short_payloads_answer_error_3(void) {
    CHECK(sizeof MIN_LEN / sizeof MIN_LEN[0] == sizeof PUBLIC + sizeof PRIVATE, "every known command has a minimum");
    for (size_t i = 0; i < sizeof MIN_LEN / sizeof MIN_LEN[0]; i++) {
        uint8_t c = MIN_LEN[i].cmd, m = MIN_LEN[i].min;
        CHECK(proto_gate(c, m, PROTO_ROLE_EDITOR, 0) == 0u, "runs with exactly its minimum payload");
        if (m > 0u) CHECK(proto_gate(c, m - 1, PROTO_ROLE_EDITOR, 0) == PROTO_ERR_SHORT, "one byte short: ERROR 3");
    }
    CHECK(proto_gate(0x26, 1, PROTO_ROLE_CONTROLLER, 0) == PROTO_ERR_SHORT, "SET_PARAM without a value: ERROR 3");
    CHECK(proto_gate(0x28, 4, PROTO_ROLE_NONE, 0) == PROTO_ERR_SHORT, "HELLO without name_len: ERROR 3");
    CHECK(proto_gate(0x35, 0, PROTO_ROLE_CONTROLLER, 0) == PROTO_ERR_ROLE,
          "a controller's short private command is refused for its role first (ERROR 2)");
}

static void busy_refuses_what_would_disturb_an_install(void) {
    const uint8_t mut[] = { 0x26, 0x27, 0x30, 0x31, 0x0B };
    for (size_t i = 0; i < sizeof mut; i++) {
        CHECK(proto_gate(mut[i], 8, PROTO_ROLE_CONTROLLER, 1) == PROTO_ERR_BUSY, "a controller's edit while busy: ERROR 4");
        CHECK(proto_gate(mut[i], 8, PROTO_ROLE_NONE, 1) == PROTO_ERR_BUSY, "...also before HELLO");
        CHECK(proto_gate(mut[i], 8, PROTO_ROLE_EDITOR, 1) == 0u, "the editor's own commands keep running (it drives the install)");
    }
    const uint8_t reads[] = { 0x28, 0x29, 0x2A, 0x2C, 0x2D, 0x50, 0x01 };
    for (size_t i = 0; i < sizeof reads; i++) {
        CHECK(proto_gate(reads[i], 8, PROTO_ROLE_CONTROLLER, 1) == 0u, "reads, HELLO, SUBSCRIBE and PING still run while busy");
    }
    CHECK(proto_gate(0x2B, 8, PROTO_ROLE_EDITOR, 1) == PROTO_ERR_BUSY, "PRESET_SET_NAME writes flash: ERROR 4 even for the editor");
    CHECK(proto_gate(0x46, 8, PROTO_ROLE_EDITOR, 1) == 0u, "install chunks run while the install runs");
    CHECK(proto_gate(0x46, 8, PROTO_ROLE_CONTROLLER, 1) == PROTO_ERR_ROLE, "role comes before busy");
}

/* ---- sessions -------------------------------------------------------------------------------- */

static void sessions_end_at_reset_unplug_or_suspend(void) {
    proto_session_t s;
    memset(&s, 0, sizeof s);
    proto_session_watch(&s, 1u, 7u); /* configured: the session starts (gen 7) */
    CHECK(s.role == PROTO_ROLE_NONE && s.gen == 7u, "a new session starts as none");
    proto_on_ping(&s);
    s.streams = PROTO_STREAM_METERS;
    s.shadow_valid = 1u;
    proto_session_watch(&s, 1u, 7u);
    CHECK(s.role == PROTO_ROLE_EDITOR && s.streams == PROTO_STREAM_METERS, "nothing happened: the session goes on");
    proto_session_watch(&s, 1u, 8u);
    CHECK(s.role == PROTO_ROLE_NONE && s.streams == 0u && !s.shadow_valid, "a bus reset or suspend ends it");
    proto_on_ping(&s);
    proto_session_watch(&s, 0u, 8u);
    CHECK(s.role == PROTO_ROLE_NONE, "not configured (unplugged): ended");
}

static void ping_and_hello_grant_roles(void) {
    proto_session_t s;
    memset(&s, 0, sizeof s);
    proto_on_ping(&s);
    CHECK(s.role == PROTO_ROLE_EDITOR, "legacy PING: editor (older OpenRig apps keep working)");

    memset(&s, 0, sizeof s);
    const uint8_t ctl[] = { 1, 0, 0, 5, 3, 'A', 'B', 'C' };
    CHECK(proto_on_hello(&s, ctl, sizeof ctl, 100u, 0) == PROTO_WIRE_CONTROLLER, "HELLO role 0: controller");
    CHECK(s.role == PROTO_ROLE_CONTROLLER && s.streams == (PROTO_STREAM_TUNER | PROTO_STREAM_LOOPER) && s.last_rx == 100u,
          "streams from HELLO, keep-alive clock set");
    CHECK(!proto_stream_on(&s, PROTO_STREAM_METERS) && proto_stream_on(&s, PROTO_STREAM_TUNER), "only what it subscribed to");

    const uint8_t ed[] = { 1, 0, 1, 0x7F, 0 };
    CHECK(proto_on_hello(&s, ed, sizeof ed, 200u, 0) == PROTO_WIRE_EDITOR && s.role == PROTO_ROLE_EDITOR, "HELLO role 1: editor");
    CHECK(s.streams == PROTO_STREAMS_ALL, "unknown stream bits are dropped");
    CHECK(proto_stream_on(&s, PROTO_STREAM_METERS), "the editor may always stream");

    const uint8_t odd[] = { 1, 0, 9, 0, 0 };
    CHECK(proto_on_hello(&s, odd, sizeof odd, 300u, 0) == PROTO_WIRE_CONTROLLER && s.role == PROTO_ROLE_CONTROLLER,
          "an unknown role is granted the least: controller");

    const uint8_t ed2[] = { 1, 0, 1, 0, 0 };
    CHECK(proto_on_hello(&s, ed2, sizeof ed2, 400u, 1) == -1 && s.role == PROTO_ROLE_CONTROLLER,
          "busy: a HELLO that would change the role answers ERROR 4 and changes nothing");
    CHECK(proto_on_hello(&s, ctl, sizeof ctl, 400u, 1) == PROTO_WIRE_CONTROLLER, "busy: the same role is fine (keep-alive)");
}

static void subscriptions_end_after_5_s_of_silence(void) {
    proto_session_t s;
    memset(&s, 0, sizeof s);
    proto_on_subscribe(&s, PROTO_STREAM_METERS | 0x40u, 1000u);
    CHECK(s.streams == PROTO_STREAM_METERS, "SUBSCRIBE replaces the set (unknown bits dropped)");
    CHECK(proto_streams_live(&s, 1000u + PROTO_STREAM_TIMEOUT - 1u) == PROTO_STREAM_METERS, "4.99 s: still on");
    proto_on_rx(&s, 1400u); /* any message keeps it alive */
    CHECK(proto_streams_live(&s, 1899u) == PROTO_STREAM_METERS, "kept alive by the last message");
    CHECK(proto_streams_live(&s, 1900u) == 0u && s.streams == 0u, "5 s after the last message: dropped");
    proto_on_subscribe(&s, PROTO_STREAM_TUNER, 2000u);
    CHECK(proto_streams_live(&s, 2001u) == PROTO_STREAM_TUNER, "a new SUBSCRIBE starts again");
    proto_on_subscribe(&s, 0u, 2002u);
    CHECK(proto_streams_live(&s, 2003u) == 0u, "SUBSCRIBE 0 stops them");
    proto_on_subscribe(&s, PROTO_STREAM_METERS, 0xFFFFFF00u);
    CHECK(proto_streams_live(&s, 0x000000F0u) == PROTO_STREAM_METERS, "the tick counter wrapping round changes nothing");
}

/* ---- messages -------------------------------------------------------------------------------- */

static void error_and_hello_reply_bytes(void) {
    uint8_t m[32];
    const uint8_t err[] = { 0xF0, 0x7D, 0x4E, 0x32, 0x5F, 0x35, 0x02, 0xF7 };
    CHECK(bytes_are(m, proto_error_msg(m, 0x35, PROTO_ERR_ROLE), err, sizeof err), "ERROR <cmd> <code>");

    proto_hello_info_t h = { PROTO_WIRE_CONTROLLER, 1, 3, 46, 3, 0x1F, 1 };
    /* the spec's example session (fw 1.3.46, preset 4, every feature, installed) */
    const uint8_t hr[] = { 0xF0, 0x7D, 0x4E, 0x32, 0x65, 0x01, 0x00, 0x00, 0x01, 0x03, 0x2E, 0x10, 0x03, 0x0E, 0x1F, 0x00, 0x01, 0xF7 };
    CHECK(bytes_are(m, proto_hello_reply_msg(m, &h), hr, sizeof hr), "HELLO_REPLY");
    h.role = PROTO_WIRE_EDITOR; h.features = 0x0Eu; h.installed = 0u; h.active_slot = 15u;
    int n = proto_hello_reply_msg(m, &h);
    CHECK(n == (int)PROTO_HELLO_REPLY_LEN && m[7] == 1u && m[12] == 15u && m[14] == 0x0Eu && m[16] == 0u,
          "HELLO_REPLY: editor, no looper (SDRAM missing), RAM boot");
    h.features = (uint16_t)(PROTO_FEAT_OUT_PHASE_INV | PROTO_FEAT_OUT_BAL_MONO | PROTO_FEAT_USB_DI);
    n = proto_hello_reply_msg(m, &h);
    CHECK(n == (int)PROTO_HELLO_REPLY_LEN && m[14] == 0x00u && m[15] == 0x52u,
          "HELLO_REPLY encodes high feature bits (OUT_PHASE_INV 0x100 | OUT_BAL_MONO 0x800 | USB_DI 0x2000) in byte 15");
    CHECK(PROTO_FEAT_MIDI_MAP_V2 == 0x1000u && PROTO_FEAT_USB_DI == 0x2000u,
          "PROTO_FEAT_USB_DI sits at bit 13 after PROTO_FEAT_MIDI_MAP_V2 (bit 12)");
}

static void params_bytes(void) {
    uint8_t v[PROTO_PARAM_COUNT], m[64];
    for (int k = 0; k < (int)PROTO_PARAM_COUNT; k++) v[k] = (uint8_t)(k * 5);
    v[0] = 0xFF; /* masked to 7 bits */
    int n = proto_params_msg(m, v);
    CHECK(n == 46 && n == (int)PROTO_PARAMS_LEN, "PARAMS is 46 bytes (v1.4.45: 14..51)");
    const uint8_t head[] = { 0xF0, 0x7D, 0x4E, 0x32, 0x77, 0x0E, 0x26 };
    CHECK(memcmp(m, head, sizeof head) == 0 && m[7] == 0x7F && m[8] == 5 && m[44] == ((37 * 5) & 0x7F) && m[45] == 0xF7,
          "PARAMS <first=14> <count=38> <values, id 14 first>");
    CHECK(PROTO_PARAM_FIRST == PARAM_FIRST && PROTO_PARAM_FIRST + PROTO_PARAM_COUNT - 1u == PARAM_LAST,
          "PARAMS covers the SET_PARAM ids 14..51");
}

static void parameter_values_read_back_as_the_same_setting(void) {
    for (uint8_t mode = 0; mode <= 4u; mode++) {
        CHECK(param_stomp_mode_from_value(param_stomp_mode_value(mode)) == mode, "footswitch mode value round trip");
    }
    CHECK(param_stomp_mode_from_value(29) == 0 && param_stomp_mode_from_value(30) == 1 && param_stomp_mode_from_value(59) == 1 &&
          param_stomp_mode_from_value(60) == 2 && param_stomp_mode_from_value(88) == 3 && param_stomp_mode_from_value(114) == 4,
          "footswitch mode thresholds as documented");
    for (uint8_t r = 0; r <= 2u; r++) CHECK(param_route_from_value(param_route_value(r)) == r, "routing value round trip");
    CHECK(param_route_from_value(31) == 0 && param_route_from_value(32) == 1 && param_route_from_value(95) == 1 &&
          param_route_from_value(96) == 2, "routing thresholds as documented");
}

static void block_records_resolve_category_and_model(void) {
    uint8_t r[PROTO_BLOCK_REC_LEN];
    fx_block_t b = { 1, 1, { 84, 46, 36, 72 } };
    proto_block_record(r, FX_DELAY, &b, 0, 0);
    const uint8_t dly[] = { 7, 0x03, 9, 1, 84, 46, 36, 72 };
    CHECK(memcmp(r, dly, 8) == 0, "Delay slot, default category: cat 9 (Delay), model 1 (Ping-Pong), on + loaded");

    b = (fx_block_t){ 0, (uint8_t)((FXCAT_DRIVE2 << 3) | 2u), { 1, 2, 3, 0xFF } };
    proto_block_record(r, FX_GATE, &b, 0, 0);
    const uint8_t fuzz[] = { 0, 0x02, 13, 2, 1, 2, 3, 0x7F };
    CHECK(memcmp(r, fuzz, 8) == 0, "Gate slot running Boost / Fuzz: cat 13, model 2 (Fuzz Face Si), off");

    b = (fx_block_t){ 1, (uint8_t)((FXCAT_FEEDBACK << 3) | 6u), { 0, 0, 0, 0 } };
    proto_block_record(r, FX_MOD2, &b, 0, 0);
    CHECK(r[2] == 14 && r[3] == 6, "Feedbacker: model = harmonic bits + Hold bit (bits 0..2)");

    b = (fx_block_t){ 1, FX_MODEL_DYNEQ, { 127, 64, 64, 0 } };
    proto_block_record(r, FX_EQ, &b, 0, 0);
    CHECK(r[2] == FXCAT_EXT && r[3] == FXEXT_DYNEQ, "Dynamic EQ in the EQ slot: cat 15 (extended), model 0");

    b = (fx_block_t){ 1, 0, { 64, 64, 127, 0 } };
    proto_block_record(r, FX_NAM1, &b, 1, 0);
    CHECK(r[0] == 3 && r[1] == 0x03 && r[2] == PROTO_CAT_AMP && r[3] == 0, "Amp 1, NAM capture loaded: cat 32, model 0");
    proto_block_record(r, FX_NAM2, &b, 0, 0);
    CHECK(r[0] == 4 && r[1] == 0x01 && r[2] == PROTO_CAT_AMP, "Amp 2 without a capture: not loaded");
    b.model = 9u;
    proto_block_record(r, FX_NAM2, &b, 0, 0);
    CHECK(r[1] == 0x03 && r[3] == 9, "a built-in amp (model 9) is always loaded");

    b = (fx_block_t){ 1, 0, { 36, 98, 64, 0 } };
    proto_block_record(r, FX_CAB1, &b, 1, 1);
    CHECK(r[0] == 12 && r[1] == (PROTO_BLK_ON | PROTO_BLK_LOADED | PROTO_BLK_LONG_IR) && r[2] == PROTO_CAT_CAB && r[3] == 0,
          "Cab 1 on a long custom IR: cat 33, model 0, flags on + loaded + long");
    proto_block_record(r, FX_CAB2, &b, 1, 1);
    CHECK(r[1] == (PROTO_BLK_ON | PROTO_BLK_LOADED), "the long IR flag is Cab 1's only");
    b.model = 2u;
    proto_block_record(r, FX_CAB1, &b, 0, 1);
    CHECK(r[1] == (PROTO_BLK_ON | PROTO_BLK_LOADED) && r[3] == 2, "a built-in cab: loaded, no long IR");

    uint8_t m[PROTO_BLOCK_LEN];
    const uint8_t blk[] = { 0xF0, 0x7D, 0x4E, 0x32, 0x71, 12, 0x03, 33, 2, 36, 98, 64, 0, 0xF7 };
    CHECK(bytes_are(m, proto_block_msg(m, r), blk, sizeof blk), "BLOCK <record>");
}

static void blocks_go_out_in_signal_chain_order(void) {
    uint8_t recs[PROTO_BLOCKS][PROTO_BLOCK_REC_LEN];
    for (uint8_t id = 0; id < PROTO_BLOCKS; id++) {
        for (uint8_t k = 0; k < PROTO_BLOCK_REC_LEN; k++) recs[id][k] = (uint8_t)(id * 8u + k);
        recs[id][0] = id;
    }
    const uint8_t order[PROTO_BLOCKS] = { 0, 1, 9, 10, 2, 4, 3, 12, 13, 5, 6, 11, 7, 8 };
    uint8_t m[PROTO_BLOCKS_LEN];
    int n = proto_blocks_msg(m, 5u, recs, order);
    CHECK(n == 120 && n == (int)PROTO_BLOCKS_LEN, "BLOCKS is 120 bytes");
    CHECK(m[4] == 0x70 && m[5] == 5 && m[6] == 14 && m[n - 1] == 0xF7, "BLOCKS <active_slot> <count=14>");
    int ok = 1;
    for (int i = 0; i < (int)PROTO_BLOCKS; i++) {
        if (memcmp(&m[7 + i * 8], recs[order[i]], 8) != 0) ok = 0;
    }
    CHECK(ok, "records follow chain_order");
}

static void chain_topology_msg_and_features(void) {
    CHECK(PROTO_CMD_CHAIN_GET == 0x50u && PROTO_MSG_CHAIN == 0x4Fu && PROTO_FEAT_CHAIN == 0x20u,
          "CHAIN_GET / CHAIN / PROTO_FEAT_CHAIN opcodes and bit 5");
    CHECK(proto_gate(PROTO_CMD_CHAIN_GET, 0, PROTO_ROLE_NONE, 0) == 0u
          && proto_gate(PROTO_CMD_CHAIN_GET, 0, PROTO_ROLE_CONTROLLER, 1) == 0u,
          "CHAIN_GET is read-only public even while busy");

    proto_hello_info_t h = { PROTO_WIRE_CONTROLLER, 1, 3, 77, 2,
                             (uint16_t)(PROTO_FEAT_TUNER | PROTO_FEAT_BLOCKS | PROTO_FEAT_CHAIN), 1 };
    uint8_t hm[PROTO_HELLO_REPLY_LEN];
    CHECK(proto_hello_reply_msg(hm, &h) == (int)PROTO_HELLO_REPLY_LEN
          && (hm[14] & PROTO_FEAT_CHAIN) == PROTO_FEAT_CHAIN,
          "HELLO_REPLY advertises PROTO_FEAT_CHAIN in features_lo7");

    const uint8_t order[PROTO_BLOCKS] = { 0, 1, 9, 10, 2, 4, 3, 12, 13, 5, 6, 11, 7, 8 };
    const uint8_t lanes[PROTO_BLOCKS] = { 0, 0, 1, 1, 2, 3, 1, 3, 3, 0, 1, 2, 1, 2 };
    const proto_split_t sp = { 1u, 1u, 45u, 96u, 102u, 32u, 96u, 1u, 64u };
    uint8_t m[PROTO_CHAIN_LEN];
    int n = proto_chain_msg(m, 5u, order, lanes, &sp);
    const uint8_t want[PROTO_CHAIN_LEN] = {
        0xF0, 0x7D, 0x4E, 0x32, 0x4F, 5, 14,
        0, 1, 9, 10, 2, 4, 3, 12, 13, 5, 6, 11, 7, 8,
        0, 0, 1, 1, 2, 3, 1, 3, 3, 0, 1, 2, 1, 2,
        1, 1, 45, 96, 102, 32, 96, 1, 64,
        0xF7
    };
    CHECK(n == 45 && bytes_are(m, n, want, sizeof want), "CHAIN carries slot, order, lanes and split config");
    for (int i = 5; i < n - 1; i++) CHECK(m[i] < 0x80u, "CHAIN payload bytes stay 7-bit clean");

    uint8_t bad_order[PROTO_BLOCKS], bad_lanes[PROTO_BLOCKS];
    for (uint8_t i = 0; i < PROTO_BLOCKS; i++) { bad_order[i] = (uint8_t)(20u + i); bad_lanes[i] = 0xFFu; }
    const proto_split_t bad_sp = { 0xFFu, 0xFFu, 0xFFu, 0x80u, 0xFFu, 0x81u, 0xFFu, 0xFFu, 0xFFu };
    n = proto_chain_msg(m, 0xFFu, bad_order, bad_lanes, &bad_sp);
    CHECK(n == (int)PROTO_CHAIN_LEN && m[0] == 0xF0u && m[4] == 0x4Fu && m[5] == 0x7Fu && m[6] == PROTO_BLOCKS
          && m[n - 1] == 0xF7u, "out-of-range active_slot and framing are clamped");
    for (uint8_t i = 0; i < PROTO_BLOCKS; i++) {
        CHECK(m[7u + i] == i, "out-of-range chain_order falls back to block index");
        CHECK(m[7u + PROTO_BLOCKS + i] == 3u, "lanes masked to 0..3");
    }
    CHECK(m[35] == 1u && m[36] == 1u && m[37] == 0x7Fu && m[38] == 0u && m[39] == 0x7Fu
          && m[40] == 1u && m[41] == 0x7Fu && m[42] == 0x7Fu && m[43] == 0x7Fu,
          "split fields masked cleanly");

    n = proto_chain_msg(m, 1u, NULL, NULL, NULL);
    CHECK(n == (int)PROTO_CHAIN_LEN && m[5] == 1u && m[7] == 0u && m[20] == 13u
          && m[21] == 0u && m[35] == 0u && m[43] == 0u && m[n - 1] == 0xF7u,
          "NULL order/lanes/split fall back to serial defaults");
}

static void block_reports_name_only_what_changed(void) {
    proto_session_t s;
    memset(&s, 0, sizeof s);
    uint8_t recs[PROTO_BLOCKS][PROTO_BLOCK_REC_LEN];
    memset(recs, 0, sizeof recs);
    s.blocks_dirty = 1u;
    CHECK(proto_shadow_update(&s, recs) == 0u && s.shadow_valid && !s.blocks_dirty,
          "first look: nothing to report, the host hasn't heard anything yet");
    CHECK(proto_shadow_update(&s, recs) == 0u, "no change, no report");
    recs[3][1] ^= PROTO_BLK_ON;
    recs[13][7] = 99u;
    CHECK(proto_shadow_update(&s, recs) == ((1u << 3) | (1u << 13)), "the blocks that changed");
    CHECK(proto_shadow_update(&s, recs) == 0u, "reported once");
}

static void presets_carry_names_and_flags(void) {
    proto_preset_t ps[PROTO_SLOTS];
    memset(ps, 0, sizeof ps);
    char twenty[21] = "ABCDEFGHIJKLMNOPQRST"; /* 20 chars: only 19 go out */
    char raw[20] = { 'C', 'l', 'e', 'a', 'n', 0x07, (char)0x7F, 0 };
    ps[0] = (proto_preset_t){ PROTO_PRESET_FILLED | PROTO_PRESET_EDITED, "Plexi" };
    ps[1] = (proto_preset_t){ PROTO_PRESET_FILLED, twenty };
    ps[2] = (proto_preset_t){ PROTO_PRESET_FILLED, raw };
    ps[3] = (proto_preset_t){ 0, "Stale" };           /* empty slot: no name even if one is left */
    ps[4] = (proto_preset_t){ PROTO_PRESET_FILLED, NULL };
    ps[5] = (proto_preset_t){ PROTO_PRESET_FILLED | 0x40u, "" };
    uint8_t m[PROTO_PRESETS_MAX];
    int n = proto_presets_msg(m, 0u, ps);
    const uint8_t want[] = { 0xF0, 0x7D, 0x4E, 0x32, 0x66, 0x00, 0x10,
        0x03, 5, 'P', 'l', 'e', 'x', 'i',
        0x01, 19, 'A', 'B', 'C', 'D', 'E', 'F', 'G', 'H', 'I', 'J', 'K', 'L', 'M', 'N', 'O', 'P', 'Q', 'R', 'S',
        0x01, 7, 'C', 'l', 'e', 'a', 'n', '?', '?',
        0x00, 0,
        0x01, 0,
        0x01, 0,
        0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0,
        0xF7 };
    CHECK(bytes_are(m, n, want, sizeof want), "PRESETS: flags, 19-char names, printable ASCII, empty slots unnamed");

    static char full[PROTO_SLOTS][20];
    for (int k = 0; k < (int)PROTO_SLOTS; k++) {
        memset(full[k], 'x', 19);
        ps[k] = (proto_preset_t){ PROTO_PRESET_FILLED, full[k] };
    }
    n = proto_presets_msg(m, 15u, ps);
    CHECK(n == (int)PROTO_PRESETS_MAX && n == 344 && m[5] == 15u, "the largest PRESETS: 344 bytes (spec says 330)");
}

static void preset_names_parse_and_ack(void) {
    uint8_t slot = 0xEE;
    char name[PROTO_NAME_MAX + 1u];
    const uint8_t ok[] = { 4, 5, 'C', 'r', 'u', 'n', 'c' };
    CHECK(proto_parse_set_name(ok, sizeof ok, &slot, name) == 0 && slot == 4 && strcmp(name, "Crunc") == 0,
          "<slot> <name_len> <name>");
    CHECK(name[PROTO_NAME_MAX] == '\0', "always NUL-terminated in 20 bytes");
    const uint8_t extra[] = { 4, 2, 'O', 'K', 'x', 'y' };
    CHECK(proto_parse_set_name(extra, sizeof extra, &slot, name) == 0 && strcmp(name, "OK") == 0,
          "bytes after the name are ignored (extension rule)");
    const uint8_t clear[] = { 9, 0 };
    CHECK(proto_parse_set_name(clear, sizeof clear, &slot, name) == 0 && slot == 9 && name[0] == '\0', "name_len 0 clears it");
    const uint8_t shortp[] = { 4, 6, 'A', 'B' };
    CHECK(proto_parse_set_name(shortp, sizeof shortp, &slot, name) == -1, "fewer name bytes than name_len: ERROR 3");
    uint8_t lng[2 + 25];
    lng[0] = 1; lng[1] = 25;
    for (int i = 0; i < 25; i++) lng[2 + i] = (uint8_t)('a' + i);
    CHECK(proto_parse_set_name(lng, sizeof lng, &slot, name) == 0 && strlen(name) == PROTO_NAME_MAX &&
          name[18] == 's', "longer than 19: cut to 19 (preset_slot_t.name[20])");
    const uint8_t bad[] = { 2, 3, 'a', 0x01, 0x7F };
    CHECK(proto_parse_set_name(bad, sizeof bad, &slot, name) == 0 && strcmp(name, "a??") == 0,
          "bytes outside 0x20..0x7E are stored as '?'");

    uint8_t m[PROTO_NAME_ACK_LEN];
    const uint8_t ack[] = { 0xF0, 0x7D, 0x4E, 0x32, 0x67, 0x04, 0x03, 0xF7 };
    CHECK(bytes_are(m, proto_name_ack_msg(m, 4, PROTO_NAME_NOT_INSTALLED), ack, sizeof ack),
          "PRESET_NAME_ACK <slot> <status 3 = RAM test boot>");
}

/* Every command main.c's handle_sysex_cmd / handle_proto_cmd answers must be in the gate's table, or
 * the gate refuses it as unknown before it gets there (tap tempo's 0x4F was, v1.3.52). Reads main.c. */
static void every_command_main_handles_passes_the_gate(void) {
    FILE *f = fopen("../main.c", "rb");
    CHECK(f != NULL, "main.c opens");
    if (!f) return;
    static char src[400000];
    size_t n = fread(src, 1, sizeof src - 1, f);
    fclose(f);
    src[n] = 0;
    int seen = 0;
    for (const char *q = src; (q = strstr(q, "cmd == 0x")) != NULL; q += 9) {
        unsigned c = (unsigned)strtoul(q + 7, NULL, 16);
        if (c >= 128u || c == PROTO_MSG_ERROR) continue;
        /* Board-only commands: handled and gated under the same #ifdef, so a ToneX One build has neither.
         * 0x0C = IK125_DIAG (TONEX_PEDAL_IK129). */
        if (c == 0x0Cu) continue;
        seen++;
        if (proto_gate((uint8_t)c, 400, PROTO_ROLE_EDITOR, 0) != 0u) {
            printf("  command 0x%02X is handled in main.c but the gate refuses it\n", c);
            CHECK(0, "a handled command passes the gate");
        }
    }
    CHECK(seen > 40, "main.c's commands were found");
}

static void slots_150_page_and_slot_ext(void) {
    CHECK(PROTO_FEAT_SLOTS_150 == 0x40u, "PROTO_FEAT_SLOTS_150 is bit 6");
    CHECK(proto_gate(PROTO_CMD_PRESETS_PAGE_GET, 3, PROTO_ROLE_CONTROLLER, 0) == 0u, "0x52 allowed for controller");
    CHECK(proto_gate(PROTO_CMD_PRESETS_PAGE_GET, 3, PROTO_ROLE_EDITOR, 0) == 0u, "0x52 allowed for editor");
    CHECK(proto_gate(PROTO_CMD_PRESETS_PAGE_GET, 2, PROTO_ROLE_CONTROLLER, 0) == PROTO_ERR_SHORT, "0x52 needs 3 bytes");
    CHECK(proto_gate(PROTO_CMD_SLOT_EXT, 3, PROTO_ROLE_CONTROLLER, 0) == PROTO_ERR_ROLE, "0x6A editor only");
    CHECK(proto_gate(PROTO_CMD_SLOT_EXT, 3, PROTO_ROLE_EDITOR, 0) == 0u, "0x6A allowed for editor");
    CHECK(proto_gate(PROTO_CMD_SLOT_EXT, 2, PROTO_ROLE_EDITOR, 0) == PROTO_ERR_SHORT, "0x6A needs 3 bytes");
    CHECK(proto_gate(SYSEX_V16_CMD, 1, PROTO_ROLE_CONTROLLER, 0) == PROTO_ERR_SHORT, "0x6B needs 2 bytes");
    CHECK(proto_gate(SYSEX_V16_CMD, 2, PROTO_ROLE_CONTROLLER, 0) == 0u, "0x6B allowed for controller (main.c gates writes)");
    CHECK(proto_gate(SYSEX_V16_CMD, 2, PROTO_ROLE_EDITOR, 0) == 0u, "0x6B allowed for editor");

    proto_preset_t page[3] = {
        { PROTO_PRESET_FILLED, "Slot128" },
        { 0u, NULL },
        { PROTO_PRESET_FILLED | PROTO_PRESET_EDITED, "Slot130" },
    };
    uint8_t msg[PROTO_PRESETS_PAGE_MAX];
    int n = proto_presets_page_msg(msg, 130u, 150u, 128u, 3u, page);
    CHECK(msg[0] == 0xF0u && msg[1] == 0x7Du && msg[2] == 0x4Eu && msg[3] == 0x32u && msg[4] == PROTO_MSG_PRESETS_PAGE,
          "PRESETS_PAGE header 0x0F");
    CHECK(msg[5] == 2u && msg[6] == 1u, "active=130 encoded lo7/hi7");
    CHECK(msg[7] == 22u && msg[8] == 1u, "total=150 encoded lo7/hi7");
    CHECK(msg[9] == 0u && msg[10] == 1u, "start=128 encoded lo7/hi7");
    CHECK(msg[11] == 3u, "count=3");
    CHECK(msg[12] == PROTO_PRESET_FILLED && msg[13] == 7u && memcmp(&msg[14], "Slot128", 7) == 0, "entry 128");
    CHECK(msg[21] == 0u && msg[22] == 0u, "entry 129 empty");
    CHECK(msg[23] == (PROTO_PRESET_FILLED | PROTO_PRESET_EDITED) && msg[24] == 7u && memcmp(&msg[25], "Slot130", 7) == 0,
          "entry 130 edited");
    CHECK(msg[32] == 0xF7u && n == 33, "PRESETS_PAGE exact length and F7");

    uint8_t ack[PROTO_NAME_ACK_MAX_LEN];
    CHECK(proto_name_ack_msg_ext(ack, 127u, PROTO_NAME_STORED) == 8 && ack[5] == 127u && ack[6] == 0u && ack[7] == 0xF7u,
          "NAME_ACK 8 bytes for slot < 128");
    CHECK(proto_name_ack_msg_ext(ack, 149u, PROTO_NAME_STORED) == 9 && ack[5] == 21u && ack[6] == 0u && ack[7] == 1u && ack[8] == 0xF7u,
          "NAME_ACK 9 bytes with trailing hi7 for slot >= 128");
}

int main(void) {
    every_command_main_handles_passes_the_gate();
    a_controller_runs_the_public_profile_and_nothing_else();
    unknown_commands_answer_error_1_in_every_role();
    too_short_payloads_answer_error_3();
    busy_refuses_what_would_disturb_an_install();
    sessions_end_at_reset_unplug_or_suspend();
    ping_and_hello_grant_roles();
    subscriptions_end_after_5_s_of_silence();
    error_and_hello_reply_bytes();
    params_bytes();
    parameter_values_read_back_as_the_same_setting();
    block_records_resolve_category_and_model();
    blocks_go_out_in_signal_chain_order();
    block_reports_name_only_what_changed();
    presets_carry_names_and_flags();
    preset_names_parse_and_ack();
    chain_topology_msg_and_features();
    slots_150_page_and_slot_ext();
    if (g_fail) {
        printf("test_controller_proto: FAILED\n");
        return 1;
    }
    printf("test_controller_proto: all passed\n");
    return 0;
}
