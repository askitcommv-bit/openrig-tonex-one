/* Host unit tests for the ik129 5-pin DIN MIDI byte-stream parser (fw/din_midi.h):
 *   sh fw/tests/run_host_tests.sh */
#include <stdio.h>
#include <string.h>

#include "../din_midi.h"

typedef struct {
    uint8_t cin, b0, b1, b2;
} midi_evt_t;

static midi_evt_t g_evts[32];
static int g_evt_count;
static int g_failed;

#define CHECK(cond) do { if (!(cond)) { printf("  FAIL %s:%d  %s\n", __FILE__, __LINE__, #cond); g_failed = 1; } } while (0)

static void on_evt(uint8_t cin, uint8_t b0, uint8_t b1, uint8_t b2) {
    if (g_evt_count < (int)(sizeof(g_evts) / sizeof(g_evts[0]))) {
        g_evts[g_evt_count++] = (midi_evt_t){ cin, b0, b1, b2 };
    }
}

static void feed_bytes(din_midi_parser_t *p, const uint8_t *buf, size_t len) {
    for (size_t i = 0; i < len; i++) {
        din_midi_feed_byte(p, buf[i], on_evt);
    }
}

static void reset_capture(din_midi_parser_t *p) {
    din_midi_reset(p);
    g_evt_count = 0;
    memset(g_evts, 0, sizeof(g_evts));
}

static void parses_channel_messages_and_running_status(void) {
    printf("parses_channel_messages_and_running_status\n");
    din_midi_parser_t p;
    reset_capture(&p);

    const uint8_t stream[] = {
        0xC0u, 0x03u, 0x07u,                   /* PC ch1 = 3, running status PC ch1 = 7 */
        0xB2u, 0x07u, 0x64u, 0x0Bu, 0x7Fu,     /* CC ch3 #7=100, running status CC ch3 #11=127 */
        0x90u, 0x3Cu, 0x7Fu, 0x3Cu, 0x00u,     /* Note On C4 vel 127, running status vel 0 */
        0xD1u, 0x55u,                          /* Channel pressure ch2 = 85 */
        0xE4u, 0x00u, 0x40u                    /* Pitch bend ch5 center */
    };
    feed_bytes(&p, stream, sizeof(stream));

    CHECK(g_evt_count == 8);
    CHECK(g_evts[0].cin == 0x0Cu && g_evts[0].b0 == 0xC0u && g_evts[0].b1 == 0x03u && g_evts[0].b2 == 0x00u);
    CHECK(g_evts[1].cin == 0x0Cu && g_evts[1].b0 == 0xC0u && g_evts[1].b1 == 0x07u && g_evts[1].b2 == 0x00u);
    CHECK(g_evts[2].cin == 0x0Bu && g_evts[2].b0 == 0xB2u && g_evts[2].b1 == 0x07u && g_evts[2].b2 == 0x64u);
    CHECK(g_evts[3].cin == 0x0Bu && g_evts[3].b0 == 0xB2u && g_evts[3].b1 == 0x0Bu && g_evts[3].b2 == 0x7Fu);
    CHECK(g_evts[4].cin == 0x09u && g_evts[4].b0 == 0x90u && g_evts[4].b1 == 0x3Cu && g_evts[4].b2 == 0x7Fu);
    CHECK(g_evts[5].cin == 0x09u && g_evts[5].b0 == 0x90u && g_evts[5].b1 == 0x3Cu && g_evts[5].b2 == 0x00u);
    CHECK(g_evts[6].cin == 0x0Du && g_evts[6].b0 == 0xD1u && g_evts[6].b1 == 0x55u && g_evts[6].b2 == 0x00u);
    CHECK(g_evts[7].cin == 0x0Eu && g_evts[7].b0 == 0xE4u && g_evts[7].b1 == 0x00u && g_evts[7].b2 == 0x40u);
}

static void realtime_bytes_do_not_break_running_or_partial_messages(void) {
    printf("realtime_bytes_do_not_break_running_or_partial_messages\n");
    din_midi_parser_t p;
    reset_capture(&p);

    const uint8_t stream[] = {
        0xB0u, 0xF8u, 0x10u, 0xFEu, 0x40u,     /* Clock (forwarded as CIN 0x0F) + Active Sensing (ignored) mid-CC */
        0xF8u, 0x11u, 0xFAu, 0x20u,            /* Running status CC across Clock + Start */
        0xFBu, 0xFCu                           /* Continue + Stop forwarded as CIN 0x0F */
    };
    feed_bytes(&p, stream, sizeof(stream));

    CHECK(g_evt_count == 7);
    CHECK(g_evts[0].cin == 0x0Fu && g_evts[0].b0 == 0xF8u && g_evts[0].b1 == 0x00u && g_evts[0].b2 == 0x00u);
    CHECK(g_evts[1].cin == 0x0Bu && g_evts[1].b0 == 0xB0u && g_evts[1].b1 == 0x10u && g_evts[1].b2 == 0x40u);
    CHECK(g_evts[2].cin == 0x0Fu && g_evts[2].b0 == 0xF8u && g_evts[2].b1 == 0x00u && g_evts[2].b2 == 0x00u);
    CHECK(g_evts[3].cin == 0x0Fu && g_evts[3].b0 == 0xFAu && g_evts[3].b1 == 0x00u && g_evts[3].b2 == 0x00u);
    CHECK(g_evts[4].cin == 0x0Bu && g_evts[4].b0 == 0xB0u && g_evts[4].b1 == 0x11u && g_evts[4].b2 == 0x20u);
    CHECK(g_evts[5].cin == 0x0Fu && g_evts[5].b0 == 0xFBu && g_evts[5].b1 == 0x00u && g_evts[5].b2 == 0x00u);
    CHECK(g_evts[6].cin == 0x0Fu && g_evts[6].b0 == 0xFCu && g_evts[6].b1 == 0x00u && g_evts[6].b2 == 0x00u);
}

static void sysex_and_system_common_are_ignored_and_clear_running_status(void) {
    printf("sysex_and_system_common_are_ignored_and_clear_running_status\n");
    din_midi_parser_t p;
    reset_capture(&p);

    const uint8_t stream[] = {
        0xC0u, 0x01u,                          /* Establish running status */
        0xF0u, 0x7Du, 0x4Eu, 0xF8u, 0x32u, 0xF7u, /* SysEx ignored; embedded 0xF8 clock still forwarded */
        0x02u,                                 /* Orphan data byte after SysEx: must be ignored */
        0xC0u, 0x04u,                          /* Fresh PC works */
        0xF2u, 0x10u, 0x20u,                   /* Song Position Pointer clears running status */
        0x05u,                                 /* Orphan data byte after F2: ignored */
        0xF0u, 0x01u, 0x02u,                   /* Unterminated SysEx terminated by channel status */
        0x80u, 0x40u, 0x00u                    /* Note Off must still parse cleanly */
    };
    feed_bytes(&p, stream, sizeof(stream));

    CHECK(g_evt_count == 4);
    CHECK(g_evts[0].cin == 0x0Cu && g_evts[0].b0 == 0xC0u && g_evts[0].b1 == 0x01u);
    CHECK(g_evts[1].cin == 0x0Fu && g_evts[1].b0 == 0xF8u && g_evts[1].b1 == 0x00u && g_evts[1].b2 == 0x00u);
    CHECK(g_evts[2].cin == 0x0Cu && g_evts[2].b0 == 0xC0u && g_evts[2].b1 == 0x04u);
    CHECK(g_evts[3].cin == 0x08u && g_evts[3].b0 == 0x80u && g_evts[3].b1 == 0x40u && g_evts[3].b2 == 0x00u);
}

int main(void) {
    parses_channel_messages_and_running_status();
    realtime_bytes_do_not_break_running_or_partial_messages();
    sysex_and_system_common_are_ignored_and_clear_running_status();
    if (g_failed) { printf("test_din_midi: FAILED\n"); return 1; }
    printf("test_din_midi: all passed\n");
    return 0;
}
