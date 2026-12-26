#ifndef TONEX_BT_CYBT_H
#define TONEX_BT_CYBT_H

#include <stdint.h>
#include "cold.h"

/* CYBT-343026-01 Bluetooth LE serial bridge driver for IK Multimedia TONEX ONE+
 * (PCB IK222-204-1-02, IK BLE FW v2.0.2).
 *
 * Control UART: LPUART3 on B0_08 (TX) / B0_09 (RX), ALT3, DAISY=2, 919,540 bps 8N1.
 * Data UART:    LPUART7 on SD_B1_08 (TX) / SD_B1_09 (RX), ALT2, DAISY=0, 919,540 bps 8N1,
 *               with SD_B1_06 = CYBT RTS (input, active-LOW = ready to receive) and
 *               SD_B1_07 = CYBT CTS (output, driven LOW after ready to allow CYBT TX).
 * Power / RST:  B0_07 = VDDIN P-FET (active-LOW), B1_02 = XRES (active-LOW).
 *
 * GATT service 19438ac1-3f08-4e1a-86b8-8b4e9b6d0db5 (write 9a47e9d3 / notify 7c600189)
 * is raw byte-transparent, carrying native OpenRig SysEx (F0 7D 4E 32 ... F7) and
 * standard MIDI channel messages directly with zero extra framing. */

typedef void (*bt_sysex_cb_t)(const uint8_t *buf, int len);
typedef void (*bt_midi_cb_t)(uint8_t cin, uint8_t b0, uint8_t b1, uint8_t b2);

#ifdef TONEX_ONE_PLUS

COLD_TEXT void     bt_cybt_init(void);
COLD_TEXT void     bt_cybt_shutdown(void);
COLD_TEXT void     bt_cybt_tick_100hz(void);
COLD_TEXT void     bt_cybt_poll(bt_sysex_cb_t on_sysex, bt_midi_cb_t on_midi);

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

#endif /* TONEX_BT_CYBT_H */
