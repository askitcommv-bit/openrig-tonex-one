#ifndef TONEX_USB_ROLE_H
#define TONEX_USB_ROLE_H

/* Owner of USB1: decides, by itself and without blocking, whether the pedal's USB port is a
 * device (a computer is plugged in: exactly today's behaviour) or a host (a controller, hub or
 * powered adapter is plugged in).
 *
 *  - Boot: device mode, as before.
 *  - Device -> host: VBUS gone for 100 ms (cable pulled, or nothing plugged in), or VBUS present
 *    but no bus reset within 1.5 s (a powered adapter feeds 5 V back but never drives the bus).
 *  - Host -> device: VBUS present and nothing pulls D+ up for 600 ms (a computer: it has
 *    pull-downs, while every hub or controller pulls D+ up).
 *  - Never on bus suspend: a sleeping computer keeps VBUS and stays in device mode. */

#include "usb_dev.h"
#include "usb_host.h"

void usb_role_init(usb_audio_rx_cb_t on_audio_rx, usb_audio_tx_cb_t on_audio_tx,
                   usb_midi_rx_cb_t on_pc_midi, usb_host_midi_cb_t on_controller_midi);

/* Call continuously from the main loop (replaces usb_dev_poll). */
void usb_role_poll(void);

/* 1 while the port is a host. */
int usb_role_is_host(void);

#endif /* TONEX_USB_ROLE_H */
