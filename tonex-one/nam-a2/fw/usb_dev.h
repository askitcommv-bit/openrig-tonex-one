#ifndef TONEX_USB_DEV_H
#define TONEX_USB_DEV_H

#include <stdint.h>

typedef void (*usb_audio_rx_cb_t)(const int16_t *stereo_in, int num_frames);
typedef void (*usb_audio_tx_cb_t)(int16_t *stereo_out, int num_frames);
typedef void (*usb_midi_rx_cb_t)(uint8_t cin, uint8_t b0, uint8_t b1, uint8_t b2);

typedef struct {
    uint32_t configured;
    uint32_t audio_out_active;
    uint32_t audio_in_active;
    uint32_t audio_rx_pkts;
    uint32_t audio_tx_pkts;
    uint32_t midi_rx_pkts;
    uint32_t midi_tx_pkts;
    uint32_t last_aud_out_len;
    uint32_t last_aud_out_tok;
    uint32_t aud_out_reheals;
    uint32_t bus_resets;     /* since boot: a PC is (or was) driving the bus */
    uint32_t suspends;       /* bus suspends (SLI) since the device started: a host session ended */
} usb_stats_t;

void usb_dev_init(usb_audio_rx_cb_t on_audio_rx,
                  usb_audio_tx_cb_t on_audio_tx,
                  usb_midi_rx_cb_t  on_midi_rx);

/* Role switching (usb_role.c): stop = D+ pull-up off and every queue dropped; restart = back to
 * device mode after host mode (no detach delay). */
void usb_dev_stop(void);
void usb_dev_restart(void);

/* Poll USB events (call continuously in main loop — zero IRQ re-entrancy issues with DSP!) */
void usb_dev_poll(void);

/* Queue one 4-byte USB-MIDI event packet to host (returns 1 if queued, 0 if full) */
int  usb_midi_send(uint8_t cin, uint8_t b0, uint8_t b1, uint8_t b2);

/* Convenience: send a SysEx buffer (must start with 0xF0 and end with 0xF7) */
void usb_midi_send_sysex(const uint8_t *data, int len);

/* Returns 1 when MIDI IN endpoint and TX queue are completely idle (safe for periodic meters) */
int  usb_midi_tx_idle(void);

/* Pumps ONLY MIDI IN TX completion until TX queue is drained (or timeout_ms elapses).
 * Safe to call inside a SysEx handler without triggering MIDI RX re-entrancy! */
void usb_midi_flush_tx(uint32_t timeout_ms);

const usb_stats_t *usb_dev_stats(void);

#endif /* TONEX_USB_DEV_H */
