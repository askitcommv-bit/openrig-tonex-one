#ifndef TONEX_BT_CYBT_H
#define TONEX_BT_CYBT_H

#include <stdint.h>
#include "cold.h"

/* CYBT-343026-01 Bluetooth LE driver for IK Multimedia TONEX ONE+
 * (PCB IK222-204-1-02, CYW20706A2).
 *
 * Default build (TONEX_ONE_PLUS): drives stock IK BLE FW v2.0.2 (LPUART3 control + raw
 * LPUART7 data) exposing OpenRig App GATT peripheral 19438ac1-3f08-4e1a-86b8-8b4e9b6d0db5
 * (write 9a47e9d3 / notify 7c600189).
 *
 * Opt-in build (TONEX_ONE_PLUS_BLE_CENTRAL): when a verified RAM-only dual-role .hcd image
 * is staged in SDRAM, boots CYBT into ROM HCI download mode (B1_12=LOW, CTS=LOW across XRES),
 * streams the RAM-only firmware over LPUART7 at 115,200 bps (zero SFLASH writes), then runs a
 * multiplexed 919,540 bps frame link providing BOTH the OpenRig App GATT peripheral and direct
 * BLE-MIDI Central for wireless foot controllers. Falls back automatically to stock IK BLE FW
 * v2.0.2 whenever no staged .hcd is present. */

#if defined(TONEX_ONE_PLUS_BLE_CENTRAL) && !defined(TONEX_ONE_PLUS)
#error "TONEX_ONE_PLUS_BLE_CENTRAL requires TONEX_ONE_PLUS"
#endif

typedef void (*bt_sysex_cb_t)(const uint8_t *buf, int len);
typedef void (*bt_midi_cb_t)(uint8_t cin, uint8_t b0, uint8_t b1, uint8_t b2);

#ifdef TONEX_ONE_PLUS

COLD_TEXT void     bt_cybt_init(void);
COLD_TEXT void     bt_cybt_shutdown(void);
COLD_TEXT void     bt_cybt_tick_100hz(void);
#ifdef TONEX_ONE_PLUS_BLE_CENTRAL
COLD_TEXT void     bt_cybt_poll(bt_sysex_cb_t on_sysex, bt_midi_cb_t on_midi, bt_midi_cb_t on_ctrl_midi);
#else
COLD_TEXT void     bt_cybt_poll(bt_sysex_cb_t on_sysex, bt_midi_cb_t on_midi);
#endif

COLD_TEXT int      bt_cybt_connected(void);
COLD_TEXT uint32_t bt_cybt_disconnect_gen(void);
COLD_TEXT uint32_t bt_cybt_rx_err_gen(void);

COLD_TEXT int      bt_cybt_send_sysex(const uint8_t *data, int len);
COLD_TEXT int      bt_cybt_tx_idle(void);
COLD_TEXT int      bt_cybt_tx_has_room(int len);
COLD_TEXT void     bt_cybt_tx_pump(void);

#else

static inline void     bt_cybt_init(void) {}
static inline void     bt_cybt_shutdown(void) {}
static inline void     bt_cybt_tick_100hz(void) {}
static inline void     bt_cybt_poll(bt_sysex_cb_t on_sysex, bt_midi_cb_t on_midi) { (void)on_sysex; (void)on_midi; }
static inline int      bt_cybt_connected(void) { return 0; }
static inline uint32_t bt_cybt_disconnect_gen(void) { return 0u; }
static inline uint32_t bt_cybt_rx_err_gen(void) { return 0u; }
static inline int      bt_cybt_send_sysex(const uint8_t *data, int len) { (void)data; (void)len; return 0; }
static inline int      bt_cybt_tx_idle(void) { return 1; }
static inline int      bt_cybt_tx_has_room(int len) { (void)len; return 1; }
static inline void     bt_cybt_tx_pump(void) {}

#endif

#ifdef TONEX_ONE_PLUS_BLE_CENTRAL

COLD_TEXT int      bt_cybt_ctrl_connected(void);
COLD_TEXT uint32_t bt_cybt_ctrl_generation(void);
COLD_TEXT int      bt_cybt_ctrl_send_midi(const uint8_t *msg, int len);
COLD_TEXT int      bt_cybt_ctrl_ping(void);
COLD_TEXT int      bt_cybt_ctrl_radar_scan(void);
COLD_TEXT int      bt_cybt_get_diag(uint8_t *out, int max_len);
COLD_TEXT int      bt_cybt_get_radar(uint8_t idx, uint8_t *out, int max_len, uint8_t *count_out);

#else

static inline int      bt_cybt_ctrl_connected(void) { return 0; }
static inline uint32_t bt_cybt_ctrl_generation(void) { return 0u; }
static inline int      bt_cybt_ctrl_send_midi(const uint8_t *msg, int len) { (void)msg; (void)len; return 0; }
static inline int      bt_cybt_ctrl_ping(void) { return 0; }
static inline int      bt_cybt_ctrl_radar_scan(void) { return 0; }
static inline int      bt_cybt_get_diag(uint8_t *out, int max_len) { (void)out; (void)max_len; return 0; }
static inline int      bt_cybt_get_radar(uint8_t idx, uint8_t *out, int max_len, uint8_t *count_out) { (void)idx; (void)out; (void)max_len; if (count_out) *count_out = 0u; return 0; }

#endif

#endif /* TONEX_BT_CYBT_H */
