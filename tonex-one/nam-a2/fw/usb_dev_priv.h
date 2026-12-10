#ifndef TONEX_USB_DEV_PRIV_H
#define TONEX_USB_DEV_PRIV_H

/* Inside the USB device stack only (usb_dev.c and the audio functions it serves): the ChipIdea
 * controller's queue structures and the EP0 helpers. */

#include <stdint.h>

/* ChipIdea / EHCI Device Queue Head (64 bytes each, table 2048-byte aligned in OCRAM2).
 * Index = endpoint * 2 + (IN ? 1 : 0). */
typedef struct __attribute__((aligned(64))) {
    volatile uint32_t capabilities;
    volatile uint32_t current;
    volatile uint32_t next;
    volatile uint32_t token;
    volatile uint32_t buffer[5];
    volatile uint32_t reserved;
    volatile uint32_t setup[2];
    volatile uint32_t pad[4];
} usb_dqh_t;

/* ChipIdea / EHCI Transfer Descriptor (32-byte aligned in OCRAM2) */
typedef struct __attribute__((aligned(32))) {
    volatile uint32_t next;
    volatile uint32_t token;
    volatile uint32_t buffer[5];
    volatile uint32_t reserved;
} usb_dtd_t;

#define USB_DTD_ACTIVE   (1u << 7)
#define USB_DTD_ERRORS   ((1u << 6) | (1u << 5) | (1u << 3)) /* halted | buffer error | transaction error */
#define USB_DTD_TERMINATE 1u

extern usb_dqh_t g_usb_dqh[16];

/* EP0: data stage IN then status OUT / status IN only / data stage OUT (then status IN) / stall. */
void usb_ep0_send(const void *data, uint32_t len, uint32_t req_len);
void usb_ep0_ack_in(void);
void usb_ep0_recv(uint32_t len);
void usb_ep0_stall(void);
uint8_t *usb_ep0_buf(void);
void usb_ep_flush(int ep, int is_in);

#endif /* TONEX_USB_DEV_PRIV_H */
