#ifndef TONEX_USB_DEV_H
#define TONEX_USB_DEV_H

#include <stdint.h>

typedef void (*usb_audio_rx_cb_t)(const int16_t *stereo_in, int num_frames);
typedef void (*usb_audio_tx_cb_t)(int16_t *stereo_out, int num_frames);
typedef void (*usb_midi_rx_cb_t)(uint8_t cin, uint8_t b0, uint8_t b1, uint8_t b2);

/* USB audio mode (saved on the pedal, v1.3.53). UAC2 = High-Speed, 24-bit, the default; UAC1 =
 * Full-Speed, 16-bit, the device the pedal always was, for hosts without a UAC2 driver. */
#define USB_AUDIO_UAC2 0u
#define USB_AUDIO_UAC1 1u

/* What the host actually got (usb_stats_t.link): UAC2 needs the cold blob and a High-Speed port,
 * else the pedal comes up as UAC1 whatever the saved mode. */
#define USB_LINK_NONE 0u
#define USB_LINK_UAC1 1u
#define USB_LINK_UAC2 2u

#ifdef TONEX_PEDAL_IK129
#define USB_UAC2_IN_CHANNELS 3u
#define USB_UAC2_SERIAL_DIGIT '3' /* new capture layout; don't reuse the host's stereo device */
#else
#define USB_UAC2_IN_CHANNELS 2u
#define USB_UAC2_SERIAL_DIGIT '2'
#endif

/* The DSP's side of a UAC2 stream. Every hook runs in the USB interrupt, once per 125 us
 * microframe, so all of them must live in ITCM (EXT_ITCM). Samples are interleaved signed
 * 32-bit with the 24 valid bits at the top: L/R for playback, L/R[/DI] for capture. */
typedef struct {
    uint32_t (*in_fill)(void);                          /* frames ready for the host */
    void     (*in_take)(int32_t *samples, int frames);   /* pads with silence if fewer are ready */
    void     (*in_align)(uint32_t keep);                /* drop the oldest so at most keep remain */
    uint32_t (*out_fill)(void);                         /* host frames not yet played */
    void     (*out_put)(const int32_t *lr, int frames); /* from the host */
} usb_uac2_dsp_t;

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
    uint32_t link;           /* USB_LINK_*: the audio function the host configured */
} usb_stats_t;

void usb_dev_init(usb_audio_rx_cb_t on_audio_rx,
                  usb_audio_tx_cb_t on_audio_tx,
                  usb_midi_rx_cb_t  on_midi_rx);

/* Role switching (usb_role.c): stop = D+ pull-up off and every queue dropped; restart = back to
 * device mode after host mode (no detach delay). */
void usb_dev_stop(void);
void usb_dev_restart(void);

/* USB audio mode for the next start (usb_dev_init / usb_dev_restart): USB_AUDIO_UAC2 or _UAC1.
 * Set it before usb_dev_init; to change it live, usb_dev_stop, wait, then usb_dev_restart. */
void usb_dev_set_audio_mode(uint8_t mode);
uint8_t usb_dev_audio_mode(void);
/* Registers the DSP's UAC2 stream hooks (NULL = UAC2 unavailable, e.g. a test build). */
void usb_dev_set_uac2_dsp(const usb_uac2_dsp_t *dsp);
/* 1 if this start can offer UAC2 (mode, hooks and the cold blob's ITCM part are all there). */
int usb_dev_uac2_available(void);

/* Poll USB events (call continuously in main loop — zero IRQ re-entrancy issues with DSP!) */
void usb_dev_poll(void);

/* Queue one 4-byte USB-MIDI event packet to host (returns 1 if queued, 0 if full) */
int  usb_midi_send(uint8_t cin, uint8_t b0, uint8_t b1, uint8_t b2);

/* Convenience: send a SysEx buffer (must start with 0xF0 and end with 0xF7) */
void usb_midi_send_sysex(const uint8_t *data, int len);

/* Route SysEx replies to the originating transport (ALL = broadcast unsolicited updates). */
#define USB_MIDI_DST_ALL 0u
#define USB_MIDI_DST_USB 1u
#define USB_MIDI_DST_BLE 2u
#ifdef TONEX_ONE_PLUS
#include "cold.h"
COLD_TEXT void usb_midi_set_tx_dst(uint8_t dst);
#else
static inline void usb_midi_set_tx_dst(uint8_t dst) { (void)dst; }
#endif

/* Returns 1 when MIDI IN endpoint and TX queue are completely idle (safe for periodic meters) */
int  usb_midi_tx_idle(void);

/* Pumps ONLY MIDI IN TX completion until TX queue is drained (or timeout_ms elapses).
 * Safe to call inside a SysEx handler without triggering MIDI RX re-entrancy! */
void usb_midi_flush_tx(uint32_t timeout_ms);

/* One step of usb_midi_flush_tx: takes a finished MIDI IN transfer and starts the next batch.
 * Lets a long SysEx stream keep the line busy while the caller prepares the next message. */
void usb_midi_tx_service(void);

/* Waits until the TX queue has room for a `len`-byte SysEx (or timeout_ms elapses), without
 * draining it: the message before keeps sending meanwhile. 1 = room. */
int  usb_midi_wait_room(int len, uint32_t timeout_ms);

const usb_stats_t *usb_dev_stats(void);

#endif /* TONEX_USB_DEV_H */
