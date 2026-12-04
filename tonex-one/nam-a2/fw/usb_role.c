/* USB1 role arbitration: device (computer) or host (controllers). Rules in usb_role.h. */

#include "usb_role.h"
#include "board.h"

#define USB1_VBUS_DETECT_STAT (*(volatile uint32_t *)0x400D81C0u) /* bit 3: VBUS_VALID */

#define VBUS_GONE_MS        100u
#define DEVICE_NO_RESET_MS  1500u
#define HOST_NO_DEVICE_MS   600u

static usb_host_midi_cb_t g_on_controller;
static int      g_host;
static uint32_t g_since;          /* when the current condition started (ms) */
static uint32_t g_resets_at_entry;

static uint32_t g_ms, g_ms_cyc, g_ms_rem;
static uint32_t now_ms(void) {
    uint32_t c = board_cycles();
    g_ms_rem += c - g_ms_cyc;
    g_ms_cyc = c;
    g_ms += g_ms_rem / 600000u;
    g_ms_rem %= 600000u;
    return g_ms;
}

static int vbus_valid(void) { return (USB1_VBUS_DETECT_STAT & 8u) != 0u; }

static void to_host(void) {
    usb_dev_stop();
    usb_host_start(g_on_controller);
    g_host = 1;
    g_since = now_ms();
}

static void to_device(void) {
    usb_host_stop();
    usb_dev_restart();
    g_resets_at_entry = usb_dev_stats()->bus_resets;
    g_host = 0;
    g_since = now_ms();
}

void usb_role_init(usb_audio_rx_cb_t on_audio_rx, usb_audio_tx_cb_t on_audio_tx,
                   usb_midi_rx_cb_t on_pc_midi, usb_host_midi_cb_t on_controller_midi) {
    g_on_controller = on_controller_midi;
    usb_dev_init(on_audio_rx, on_audio_tx, on_pc_midi);
    g_ms_cyc = board_cycles();
    g_resets_at_entry = usb_dev_stats()->bus_resets;
    g_host = 0;
    g_since = now_ms();
}

void usb_role_poll(void) {
    uint32_t now = now_ms();
    if (!g_host) {
        usb_dev_poll();
        const usb_stats_t *s = usb_dev_stats();
        if (s->configured || s->bus_resets != g_resets_at_entry) {
            /* a computer drives the bus: stay until the cable is pulled */
            if (vbus_valid()) { g_since = now; return; }
            if (now - g_since >= VBUS_GONE_MS) to_host();
            return;
        }
        if (!vbus_valid()) {
            if (now - g_since >= VBUS_GONE_MS) to_host();
            return;
        }
        if (now - g_since >= DEVICE_NO_RESET_MS) to_host(); /* 5 V but nobody drives the bus */
        return;
    }
    usb_host_poll();
    if (!vbus_valid() || usb_host_attached()) { g_since = now; return; }
    if (now - g_since >= HOST_NO_DEVICE_MS) to_device(); /* 5 V and nothing attached: a computer */
}

int usb_role_is_host(void) { return g_host; }
