#ifndef TONEX_USB_HOST_H
#define TONEX_USB_HOST_H

/* USB host on USB1 (full speed): USB-MIDI controllers plugged into the pedal, directly or behind
 * full-speed hubs (nested up to five deep, as USB allows). Polled and non-blocking: every call
 * returns within microseconds, so the audio loop never waits on USB. Only usb_role.c starts and
 * stops it; while it runs, the USB device side (usb_dev.c) is off. */

#include <stdint.h>

#define USB_HOST_MAX_MIDI 4 /* MIDI devices read at once */

/* One USB-MIDI event packet from a controller (cable number already stripped from cin). */
typedef void (*usb_host_midi_cb_t)(uint8_t cin, uint8_t b0, uint8_t b1, uint8_t b2);

typedef struct {
    uint32_t attaches;      /* devices attached to the pedal's port since boot */
    uint32_t enumerated;    /* devices enumerated (hubs included) */
    uint32_t midi_devices;  /* MIDI devices configured since boot */
    uint32_t midi_events;   /* MIDI events received from controllers */
    uint32_t errors;        /* failed transfers (each one retried or the device dropped) */
    uint16_t last_vid, last_pid; /* last MIDI device configured */
    uint8_t  last_fail_stage;    /* see usb_host.c (0 = none) */
    uint8_t  hubs_now, midi_now; /* currently attached */
    uint8_t  last_name[24];      /* last MIDI device's product name (ASCII, 0-terminated) */
} usb_host_info_t;

void usb_host_start(usb_host_midi_cb_t on_midi);
void usb_host_stop(void);
void usb_host_poll(void);

/* 1 while anything (device or hub) is attached to the pedal's port. */
int usb_host_attached(void);

/* Counts up every time a MIDI device is configured: a change means "send controller LEDs again". */
uint32_t usb_host_midi_generation(void);

/* Queues one USB-MIDI event to every attached MIDI device with an OUT endpoint (LED feedback).
 * Returns 0 if nothing could take it (no device, or every queue full). */
int usb_host_midi_send(uint8_t cin, uint8_t b0, uint8_t b1, uint8_t b2);

const usb_host_info_t *usb_host_info(void);

#endif /* TONEX_USB_HOST_H */
