#include "usb_dev.h"
#include "usb_dev_priv.h"
#include "usb_desc.h"
#include "usb_uac2.h"
#include "chip_uid.h"
#include "board.h"
#include "bt_cybt.h"
#include "cold.h"
#include "../deps/imxrt.h"
#include <stddef.h>

extern void *memcpy(void *dst, const void *src, size_t n);

/* USB_ANALOG_USB1_CHRG_DETECT_SET (not in imxrt.h): bit 20 EN_B, bit 19 CHK_CHRG_B. */
#define USB_ANALOG_USB1_CHRG_DETECT_SET (*(volatile uint32_t *)0x400D81B4u)
extern void *memset(void *dst, int c, size_t n);

/* All USB DMA structures placed in OCRAM2 (.usbdma at 0x20242000, see link_fw.ld).
 * The audio function in use: UAC1 (below, polled) or UAC2 (usb_uac2.c, from the USB interrupt). */
usb_dqh_t g_usb_dqh[16] __attribute__((section(".usbdma.dqh"), aligned(2048)));
#define g_dqh g_usb_dqh
static usb_dtd_t g_dtd_ep0_out __attribute__((section(".usbdma"), aligned(32)));
static usb_dtd_t g_dtd_ep0_in  __attribute__((section(".usbdma"), aligned(32)));
static usb_dtd_t g_dtd_aud_out[2] __attribute__((section(".usbdma"), aligned(32)));
static usb_dtd_t g_dtd_aud_in  __attribute__((section(".usbdma"), aligned(32)));
static usb_dtd_t g_dtd_mid_out __attribute__((section(".usbdma"), aligned(32)));
static usb_dtd_t g_dtd_mid_in  __attribute__((section(".usbdma"), aligned(32)));

static uint8_t g_ep0_buf[320]  __attribute__((section(".usbdma"), aligned(32))); /* UAC2 config: 318 B */
static uint8_t g_aud_rx[2][256] __attribute__((section(".usbdma"), aligned(32)));
static uint8_t g_aud_tx[2][256] __attribute__((section(".usbdma"), aligned(32)));
static uint8_t g_mid_rx[512]      __attribute__((section(".usbdma"), aligned(32))); /* 512 B bulk at High-Speed */
static uint8_t g_mid_rx_copy[512] __attribute__((section(".usbdma"), aligned(4)));  /* non-reentrant poll copy (keeps 512 B off stack) */
static uint8_t g_mid_tx[2048]     __attribute__((section(".usbdma"), aligned(32)));
static uint8_t g_aud_rx_cur = 0;
static uint8_t g_aud_tx_cur = 0;

static usb_audio_rx_cb_t g_cb_aud_rx;
static usb_audio_tx_cb_t g_cb_aud_tx;
static usb_midi_rx_cb_t  g_cb_mid_rx;
static usb_stats_t       g_stats;

/* USB audio mode (usb_dev.h). g_uac2_ok: this start can offer UAC2; the host gets it on a
 * High-Speed link (a Full-Speed-only port gets the UAC1 device instead). */
static uint8_t  g_audio_mode = USB_AUDIO_UAC2;
static uint8_t  g_uac2_ok = 0;
static const usb_uac2_dsp_t *g_uac2_dsp;
static uint32_t g_mid_maxpkt = EP_MIDI_MAXPKT;

static uint8_t g_alt_if1 = 0;
static uint8_t g_alt_if2 = 0;
static int     g_mid_tx_busy = 0;
static uint8_t  g_aud_out_idle_polls = 0;
static uint8_t  g_aud_in_idle_polls  = 0;
static uint16_t g_mid_out_idle_polls = 0;

/* MIDI TX queue (512 x 4-byte USB-MIDI packets = 2048 bytes in DTCM — fits a full 1 KB SysEx in 1 DMA!) */
#define MIDI_TX_Q_MASK 511u
static uint32_t g_mid_tx_q[512];
static uint32_t g_mid_tx_head = 0;
static uint32_t g_mid_tx_tail = 0;

static void ep_prime(int ep, int is_in, usb_dtd_t *dtd, void *buf, uint32_t len) {
    int idx = ep * 2 + (is_in ? 1 : 0);
    uint32_t bit = is_in ? (1u << (16 + ep)) : (1u << ep);
    uint32_t addr = (uint32_t)buf;

    dtd->next  = 1u; /* Terminate */
    dtd->token = (len << 16) | (1u << 15) | (1u << 7); /* IOC | ACTIVE */
    dtd->buffer[0] = addr;
    dtd->buffer[1] = (addr + 4096u) & ~0xFFFu;
    dtd->buffer[2] = (addr + 8192u) & ~0xFFFu;
    dtd->buffer[3] = (addr + 12288u) & ~0xFFFu;
    dtd->buffer[4] = (addr + 16384u) & ~0xFFFu;

    g_dqh[idx].next  = (uint32_t)dtd;
    g_dqh[idx].token = 0u;
    __asm__ volatile("dsb" ::: "memory");
    USB1_ENDPTPRIME = bit;
    while (USB1_ENDPTPRIME & bit) {}
}

void usb_ep_flush(int ep, int is_in) {
    uint32_t bit = is_in ? (1u << (16 + ep)) : (1u << ep);
    USB1_ENDPTFLUSH = bit;
    while (USB1_ENDPTFLUSH & bit) {}
}

void usb_ep0_send(const void *data, uint32_t len, uint32_t req_len) {
    if (len > req_len) len = req_len;
    if (len > sizeof(g_ep0_buf)) len = sizeof(g_ep0_buf);
    if (len > 0 && data != g_ep0_buf) memcpy(g_ep0_buf, data, len);
    ep_prime(0, 1, &g_dtd_ep0_in, g_ep0_buf, len);
    /* Status stage OUT ZLP */
    ep_prime(0, 0, &g_dtd_ep0_out, g_ep0_buf, 0);
}

void usb_ep0_ack_in(void) {
    ep_prime(0, 1, &g_dtd_ep0_in, g_ep0_buf, 0);
}

void usb_ep0_stall(void) {
    USB1_ENDPTCTRL0 |= USB_ENDPTCTRL_TXS | USB_ENDPTCTRL_RXS;
}

void usb_ep0_recv(uint32_t len) {
    ep_prime(0, 0, &g_dtd_ep0_out, g_ep0_buf, len);
}

uint8_t *usb_ep0_buf(void) {
    return g_ep0_buf;
}

/* High-Speed link: PORTSC1.PSPD == 2 once the reset handshake is done. */
static int link_hs(void) {
    return ((USB1_PORTSC1 >> 26) & 3u) == 2u;
}

/* The host is (being) given the UAC2 function. */
static int uac2_now(void) {
    return g_uac2_ok && link_hs();
}

void usb_dev_set_audio_mode(uint8_t mode) {
    g_audio_mode = (mode == USB_AUDIO_UAC1) ? USB_AUDIO_UAC1 : USB_AUDIO_UAC2;
}

uint8_t usb_dev_audio_mode(void) {
    return g_audio_mode;
}

void usb_dev_set_uac2_dsp(const usb_uac2_dsp_t *dsp) {
    g_uac2_dsp = dsp;
}

int usb_dev_uac2_available(void) {
    return (g_audio_mode == USB_AUDIO_UAC2 && g_uac2_dsp && cold_code_ready() && ext_itcm_ready()) ? 1 : 0;
}

static uint32_t make_str_desc(const char *ascii) {
    uint32_t n = 0;
    while (ascii[n] && n < 60u) n++;
    g_ep0_buf[0] = (uint8_t)(2u + n * 2u);
    g_ep0_buf[1] = 0x03u;
    for (uint32_t i = 0; i < n; i++) {
        g_ep0_buf[2u + i * 2u] = (uint8_t)ascii[i];
        g_ep0_buf[3u + i * 2u] = 0u;
    }
    return 2u + n * 2u;
}

static void prime_audio_out(void) {
    g_aud_rx_cur ^= 1u;
    ep_prime(1, 0, &g_dtd_aud_out[g_aud_rx_cur], g_aud_rx[g_aud_rx_cur], EP_AUDIO_MAXPKT);
}

static void fill_audio_in_buf(uint8_t idx) {
    if (g_cb_aud_tx) {
        g_cb_aud_tx((int16_t *)g_aud_tx[idx], 48);
    } else {
        memset(g_aud_tx[idx], 0, 192);
    }
}

static void start_audio_in(void) {
    g_aud_tx_cur = 0;
    fill_audio_in_buf(0);
    ep_prime(1, 1, &g_dtd_aud_in, g_aud_tx[0], 192u);
    /* Pre-render next packet so the next completion re-primes in < 2 microseconds! */
    fill_audio_in_buf(1);
}

static void prime_audio_in(void) {
    uint8_t next = g_aud_tx_cur ^ 1u;
    ep_prime(1, 1, &g_dtd_aud_in, g_aud_tx[next], 192u);
    /* Now fill the just-completed buffer for the following 1ms USB frame */
    fill_audio_in_buf(g_aud_tx_cur);
    g_aud_tx_cur = next;
}

static void prime_midi_out(void) {
    ep_prime(2, 0, &g_dtd_mid_out, g_mid_rx, g_mid_maxpkt);
}

static void pump_midi_in(void) {
    if (g_mid_tx_busy || !g_stats.configured) return;
    uint32_t n = 0;
    /* Batch up to 512 USB-MIDI packets (2048 bytes) into ONE ChipIdea EHCI DMA transfer!
     * Hardware splits into back-to-back 64-byte Bulk packets (~10x faster backup streaming!). */
    while (g_mid_tx_tail != g_mid_tx_head && n < 512u) {
        uint32_t pkt = g_mid_tx_q[g_mid_tx_tail & MIDI_TX_Q_MASK];
        g_mid_tx_tail++;
        g_mid_tx[n * 4u + 0u] = (uint8_t)(pkt & 0xFFu);
        g_mid_tx[n * 4u + 1u] = (uint8_t)((pkt >> 8) & 0xFFu);
        g_mid_tx[n * 4u + 2u] = (uint8_t)((pkt >> 16) & 0xFFu);
        g_mid_tx[n * 4u + 3u] = (uint8_t)((pkt >> 24) & 0xFFu);
        n++;
    }
    if (n > 0) {
        g_mid_tx_busy = 1;
        ep_prime(2, 1, &g_dtd_mid_in, g_mid_tx, n * 4u);
    }
}

static void handle_bus_reset(void) {
    USB1_ENDPTSETUPSTAT = USB1_ENDPTSETUPSTAT;
    USB1_ENDPTCOMPLETE  = USB1_ENDPTCOMPLETE;
    while (USB1_ENDPTPRIME) {}
    USB1_ENDPTFLUSH = 0xFFFFFFFFu;
    while (USB1_ENDPTFLUSH) {}
    USB1_DEVICEADDR = 0u;
    if (g_uac2_ok) usb_uac2_reset();
    g_stats.link = USB_LINK_NONE;
    g_stats.configured = 0;
    g_stats.audio_out_active = 0;
    g_stats.audio_in_active = 0;
    g_alt_if1 = 0;
    g_alt_if2 = 0;
    g_mid_tx_busy = 0;
    g_mid_tx_head = 0;
    g_mid_tx_tail = 0;
}

static void handle_setup(void) {
    uint32_t s0, s1;
    /* The UAC2 interrupt also read-modify-writes USBCMD (ATDTW): hold it off across the tripwire. */
    NVIC_ICER3 = 1u << (IRQ_USB1 - 96);
    __asm__ volatile("dsb\nisb" ::: "memory");
    do {
        USB1_USBCMD |= USB_USBCMD_SUTW;
        s0 = g_dqh[0].setup[0];
        s1 = g_dqh[0].setup[1];
    } while (!(USB1_USBCMD & USB_USBCMD_SUTW));
    USB1_USBCMD &= ~USB_USBCMD_SUTW;
    if (USB1_USBINTR) NVIC_ISER3 = 1u << (IRQ_USB1 - 96);
    USB1_ENDPTSETUPSTAT = 1u;

    usb_ep_flush(0, 0);
    usb_ep_flush(0, 1);

    uint8_t  bmReqType = (uint8_t)(s0 & 0xFFu);
    uint8_t  bRequest  = (uint8_t)((s0 >> 8) & 0xFFu);
    uint16_t wValue    = (uint16_t)((s0 >> 16) & 0xFFFFu);
    uint16_t wIndex    = (uint16_t)(s1 & 0xFFFFu);
    uint16_t wLength   = (uint16_t)((s1 >> 16) & 0xFFFFu);

    uint8_t req_kind = bmReqType & 0x60u;

    if (req_kind == 0x00u) { /* Standard Request */
        switch (bRequest) {
        case 0x00u: /* GET_STATUS */
            g_ep0_buf[0] = 0; g_ep0_buf[1] = 0;
            usb_ep0_send(g_ep0_buf, 2, wLength);
            return;
        case 0x01u: /* CLEAR_FEATURE */
        case 0x03u: /* SET_FEATURE */
            usb_ep0_ack_in();
            return;
        case 0x05u: /* SET_ADDRESS */
            USB1_DEVICEADDR = USB_DEVICEADDR_USBADRA | USB_DEVICEADDR_USBADR(wValue & 0x7Fu);
            usb_ep0_ack_in();
            return;
        case 0x06u: { /* GET_DESCRIPTOR */
            uint8_t dtype = (uint8_t)(wValue >> 8);
            uint8_t didx  = (uint8_t)(wValue & 0xFFu);
            if (dtype == 0x01u) {
                if (uac2_now()) {
                    uint32_t n;
                    const uint8_t *d = usb_uac2_device_desc(&n);
                    usb_ep0_send(d, n, wLength);
                } else {
                    usb_ep0_send(USB_DEV_DESC, sizeof(USB_DEV_DESC), wLength);
                }
                return;
            }
            if (dtype == 0x02u || (dtype == 0x07u && g_uac2_ok)) {
                /* 0x07 OTHER_SPEED_CONFIGURATION: the config of the other speed, retyped. */
                int u2 = (dtype == 0x07u) ? !link_hs() : uac2_now();
                uint32_t n = sizeof(USB_CFG_DESC);
                const uint8_t *d = USB_CFG_DESC;
                if (u2) d = usb_uac2_config_desc(&n);
                if (n > sizeof(g_ep0_buf)) n = sizeof(g_ep0_buf);
                memcpy(g_ep0_buf, d, n);
                g_ep0_buf[1] = dtype;
                usb_ep0_send(g_ep0_buf, n, wLength);
                return;
            }
            if (dtype == 0x06u && g_uac2_ok) {
                /* DEVICE_QUALIFIER (High-Speed capable): the device at the other speed. */
                int other_u2 = !link_hs();
                g_ep0_buf[0] = 10; g_ep0_buf[1] = 0x06; g_ep0_buf[2] = 0x00; g_ep0_buf[3] = 0x02;
                g_ep0_buf[4] = (uint8_t)(other_u2 ? 0xEFu : 0x00u);
                g_ep0_buf[5] = (uint8_t)(other_u2 ? 0x02u : 0x00u);
                g_ep0_buf[6] = (uint8_t)(other_u2 ? 0x01u : 0x00u);
                g_ep0_buf[7] = 64; g_ep0_buf[8] = 1; g_ep0_buf[9] = 0;
                usb_ep0_send(g_ep0_buf, 10u, wLength);
                return;
            }
            if (dtype == 0x03u) {
                if (didx == 0u) {
                    static const uint8_t LANG[4] = { 4, 0x03, 0x09, 0x04 };
                    usb_ep0_send(LANG, 4, wLength);
                    return;
                } else if (didx == 1u) {
                    usb_ep0_send(g_ep0_buf, make_str_desc("OpenToneX"), wLength);
                    return;
                } else if (didx == 2u) {
                    usb_ep0_send(g_ep0_buf, make_str_desc(board_info()->usb_product), wLength);
                    return;
                } else if (didx == 3u) {
                    /* The board's serial plus this chip's unique ID: two pedals never share one,
                     * of the same model either (chip_uid.h). The UAC2 capture layout gets
                     * its own suffix so the host doesn't reuse settings from a different layout. */
                    char serial[48];
                    char uid[CHIP_UID_HEX_LEN + 1u];
                    const char *s = board_info()->usb_serial;
                    unsigned n = 0u;
                    while (s[n] != '\0' && n < sizeof(serial) - (CHIP_UID_HEX_LEN + 5u)) { serial[n] = s[n]; n++; }
                    chip_uid_hex(uid);
                    serial[n++] = '-';
                    for (unsigned i = 0u; i < CHIP_UID_HEX_LEN; i++) serial[n++] = uid[i];
                    if (uac2_now()) { serial[n++] = '-'; serial[n++] = 'U'; serial[n++] = USB_UAC2_SERIAL_DIGIT; }
                    serial[n] = '\0';
                    usb_ep0_send(g_ep0_buf, make_str_desc(serial), wLength);
                    return;
                }
            }
            usb_ep0_stall();
            return;
        }
        case 0x08u: /* GET_CONFIGURATION */
            g_ep0_buf[0] = (uint8_t)g_stats.configured;
            usb_ep0_send(g_ep0_buf, 1, wLength);
            return;
        case 0x09u: /* SET_CONFIGURATION */
            g_stats.configured = (wValue != 0u) ? 1u : 0u;
            g_stats.link = USB_LINK_NONE;
            if (g_stats.configured && uac2_now()) {
                g_stats.link = USB_LINK_UAC2;
                usb_uac2_configure(g_uac2_dsp);
                g_mid_maxpkt = 512u;
                g_dqh[4].capabilities = (512u << 16) | (1u << 29);
                g_dqh[4].next = 1u;
                g_dqh[5].capabilities = (512u << 16) | (1u << 29);
                g_dqh[5].next = 1u;
                USB1_ENDPTCTRL2 = USB_ENDPTCTRL_RXE | USB_ENDPTCTRL_RXR | USB_ENDPTCTRL_RXT(2) |
                                  USB_ENDPTCTRL_TXE | USB_ENDPTCTRL_TXR | USB_ENDPTCTRL_TXT(2);
                g_mid_tx_busy = 0;
                prime_midi_out();
            } else if (g_stats.configured) {
                g_stats.link = USB_LINK_UAC1;
                g_mid_maxpkt = EP_MIDI_MAXPKT;
                /* EP1 OUT & IN: Isochronous (type=1), maxpkt=200, MULT=1 on BOTH OUT and IN! */
                g_dqh[2].capabilities = (1u << 30) | (EP_AUDIO_MAXPKT << 16) | (1u << 29);
                g_dqh[2].next = 1u;
                g_dqh[3].capabilities = (1u << 30) | (EP_AUDIO_MAXPKT << 16) | (1u << 29);
                g_dqh[3].next = 1u;
                USB1_ENDPTCTRL1 = USB_ENDPTCTRL_RXE | USB_ENDPTCTRL_RXR | USB_ENDPTCTRL_RXT(1) |
                                  USB_ENDPTCTRL_TXE | USB_ENDPTCTRL_TXR | USB_ENDPTCTRL_TXT(1);

                /* EP2 OUT & IN: Bulk MIDI (type=2), maxpkt=64 */
                g_dqh[4].capabilities = (EP_MIDI_MAXPKT << 16) | (1u << 29);
                g_dqh[4].next = 1u;
                g_dqh[5].capabilities = (EP_MIDI_MAXPKT << 16) | (1u << 29);
                g_dqh[5].next = 1u;
                USB1_ENDPTCTRL2 = USB_ENDPTCTRL_RXE | USB_ENDPTCTRL_RXR | USB_ENDPTCTRL_RXT(2) |
                                  USB_ENDPTCTRL_TXE | USB_ENDPTCTRL_TXR | USB_ENDPTCTRL_TXT(2);

                g_mid_tx_busy = 0;
                prime_midi_out();
            }
            usb_ep0_ack_in();
            return;
        case 0x0Au: /* GET_INTERFACE */
            if (g_stats.link == USB_LINK_UAC2) g_ep0_buf[0] = usb_uac2_get_interface(wIndex);
            else if (wIndex == 1u) g_ep0_buf[0] = g_alt_if1;
            else if (wIndex == 2u) g_ep0_buf[0] = g_alt_if2;
            else g_ep0_buf[0] = 0u;
            usb_ep0_send(g_ep0_buf, 1, wLength);
            return;
        case 0x0Bu: /* SET_INTERFACE */
            if (g_stats.link == USB_LINK_UAC2) {
                uint8_t alt = (uint8_t)(wValue & 0xFFu);
                usb_uac2_set_interface(wIndex, alt);
                if (wIndex == 1u) g_stats.audio_out_active = (alt == 1u) ? 1u : 0u;
                if (wIndex == 2u) g_stats.audio_in_active = (alt == 1u) ? 1u : 0u;
            } else if (wIndex == 1u) {
                g_alt_if1 = (uint8_t)(wValue & 0xFFu);
                usb_ep_flush(1, 0);
                g_stats.audio_out_active = (g_alt_if1 == 1u) ? 1u : 0u;
                if (g_stats.audio_out_active) prime_audio_out();
            } else if (wIndex == 2u) {
                g_alt_if2 = (uint8_t)(wValue & 0xFFu);
                usb_ep_flush(1, 1);
                g_stats.audio_in_active = (g_alt_if2 == 1u) ? 1u : 0u;
                if (g_stats.audio_in_active) start_audio_in();
            }
            usb_ep0_ack_in();
            return;
        default:
            usb_ep0_stall();
            return;
        }
    } else if (req_kind == 0x20u && g_stats.link == USB_LINK_UAC2) { /* UAC2: the clock source */
        if (!usb_uac2_class_request(bmReqType, bRequest, wValue, wIndex, wLength)) usb_ep0_stall();
        return;
    } else if (req_kind == 0x20u) { /* UAC1 Class-Specific Request (e.g. sampling freq) */
        if (bmReqType & 0x80u) {
            /* Return 48000 Hz (0x00BB80) for any GET_CUR / GET_MIN / GET_MAX */
            g_ep0_buf[0] = 0x80u; g_ep0_buf[1] = 0xBBu; g_ep0_buf[2] = 0x00u; g_ep0_buf[3] = 0x00u;
            usb_ep0_send(g_ep0_buf, (wLength < 4u) ? wLength : 4u, wLength);
        } else {
            if (wLength > 0u) {
                ep_prime(0, 0, &g_dtd_ep0_out, g_ep0_buf, (wLength > 64u) ? 64u : wLength);
            }
            usb_ep0_ack_in();
        }
        return;
    }

    usb_ep0_stall();
}

static int g_running = 0;

/* Controller + PHY reset, device mode, EP0, D+ pull-up on. */
static void dev_hw_start(void) {
    uint32_t resets = g_stats.bus_resets;
    memset(&g_stats, 0, sizeof(g_stats));
    g_stats.bus_resets = resets;
    memset(g_dqh, 0, sizeof(g_dqh));
    g_alt_if1 = 0;
    g_alt_if2 = 0;
    g_mid_tx_busy = 0;
    g_mid_tx_head = 0;
    g_mid_tx_tail = 0;

    /* Reset USB1 controller */
    USB1_USBCMD = USB_USBCMD_RST;
    while (USB1_USBCMD & USB_USBCMD_RST) {}

    /* Reset & power up USBPHY1 */
    USBPHY1_CTRL_SET = (1u << 31); /* SFTRST */
    board_delay_ms(1);
    USBPHY1_CTRL_CLR = (1u << 31) | (1u << 30); /* clear SFTRST & CLKGATE */
    USBPHY1_PWD = 0u; /* power on all PHY blocks */

    /* UAC2 mode: High-Speed (480 Mbps). The PHY gets NXP's High-Speed eye settings (TX D_CAL 0xC,
     * 45 ohm trims 6) and charger detection off (it loads D+/D- during the chirp handshake). */
    g_uac2_ok = (uint8_t)usb_dev_uac2_available();
    g_mid_maxpkt = EP_MIDI_MAXPKT;
    if (g_uac2_ok) {
        USBPHY1_TX = (USBPHY1_TX & ~0x000F0F0Fu) | 0x0006060Cu;
        USB_ANALOG_USB1_CHRG_DETECT_SET = (1u << 20) | (1u << 19); /* EN_B | CHK_CHRG_B */
    }

    /* Configure Device Mode + Setup Lockout Off. UAC1 mode forces Full-Speed (12 Mbps), as always. */
    USB1_USBMODE = USB_USBMODE_CM(2) | USB_USBMODE_SLOM;
    if (g_uac2_ok) USB1_PORTSC1 &= ~USB_PORTSC1_PFSC;
    else USB1_PORTSC1 |= USB_PORTSC1_PFSC;
    USB1_USBCMD = USB_USBCMD_ITC(0); /* immediate interrupt threshold */
    USB1_USBINTR = 0u;               /* polled; UAC2 enables its SOF interrupt per stream */

    /* Init EP0 OUT (idx 0) & EP0 IN (idx 1) queue heads */
    g_dqh[0].capabilities = (64u << 16) | (1u << 29) | (1u << 15); /* maxpkt=64, ZLT=1, IOS=1 */
    g_dqh[0].next = 1u;
    g_dqh[1].capabilities = (64u << 16) | (1u << 29);              /* maxpkt=64, ZLT=1 */
    g_dqh[1].next = 1u;

    __asm__ volatile("dsb" ::: "memory");
    USB1_ENDPOINTLISTADDR = (uint32_t)g_dqh;
    USB1_USBSTS = USB1_USBSTS;

    /* Connect D+ pull-up! */
    USB1_USBCMD |= USB_USBCMD_RS;
    g_running = 1;
}

void usb_dev_init(usb_audio_rx_cb_t on_audio_rx,
                  usb_audio_tx_cb_t on_audio_tx,
                  usb_midi_rx_cb_t  on_midi_rx) {
    g_cb_aud_rx = on_audio_rx;
    g_cb_aud_tx = on_audio_tx;
    g_cb_mid_rx = on_midi_rx;

    /* Enable USB1 480 MHz PLL3 */
    CCM_ANALOG_PLL_USB1_CLR = CCM_ANALOG_PLL_USB1_BYPASS;
    CCM_ANALOG_PLL_USB1_SET = CCM_ANALOG_PLL_USB1_ENABLE | CCM_ANALOG_PLL_USB1_POWER | CCM_ANALOG_PLL_USB1_EN_USB_CLKS;
    while (!(CCM_ANALOG_PLL_USB1 & CCM_ANALOG_PLL_USB1_LOCK)) {}

    /* Detach cleanly from ROM SDP so Windows drops 1FC9:0135 and enumerates our new device */
    USB1_USBCMD &= ~USB_USBCMD_RS;
    board_delay_ms(60);

    dev_hw_start();
}

void usb_dev_restart(void) {
    /* Coming from host mode: the D+ pull-up was off, so no detach delay is needed. */
    dev_hw_start();
}

void usb_dev_stop(void) {
    if (g_uac2_ok) usb_uac2_reset();
    USB1_USBINTR = 0u;
    USB1_USBCMD &= ~USB_USBCMD_RS; /* D+ pull-up off: the PC sees an unplug */
    g_running = 0;
    g_stats.link = USB_LINK_NONE;
    g_stats.configured = 0;
    g_stats.audio_out_active = 0;
    g_stats.audio_in_active = 0;
    g_mid_tx_busy = 0;
    g_mid_tx_head = 0;
    g_mid_tx_tail = 0;
}

void usb_dev_poll(void) {
    if (!g_running) return;
    uint32_t sts = USB1_USBSTS;
    if (sts & (1u << 6)) { /* URI: USB Bus Reset */
        USB1_USBSTS = (1u << 6);
        g_stats.bus_resets++;
        handle_bus_reset();
    }
    if (sts & (1u << 2)) { /* PCI: Port Change */
        USB1_USBSTS = (1u << 2);
    }
    if (sts & (1u << 8)) { /* SLI: the bus went idle (host asleep or gone) */
        USB1_USBSTS = (1u << 8);
        g_stats.suspends++;
    }
    if (sts & 1u) { /* UI: USB Interrupt (transfer complete / setup) */
        USB1_USBSTS = 1u;
    }

    if (USB1_ENDPTSETUPSTAT & 1u) {
        handle_setup();
    }

    /* On a UAC2 link the audio endpoints (EP 1, EP 3 IN) belong to the USB interrupt. */
    const int uac1 = (g_stats.link != USB_LINK_UAC2);
    uint32_t comp = USB1_ENDPTCOMPLETE;
    if (!uac1) comp &= ~((1u << 1) | (1u << 17) | (1u << 19));
    if (comp) {
        USB1_ENDPTCOMPLETE = comp;

        /* EP1 OUT: Isochronous Audio OUT from Host/DAW (48 stereo 16-bit frames = 192 bytes) */
        if (uac1 && (comp & (1u << 1))) {
            uint8_t done_idx = g_aud_rx_cur;
            uint32_t tok = g_dtd_aud_out[done_idx].token;
            uint32_t rem = (tok >> 16) & 0x7FFFu;
            uint32_t got = (rem <= EP_AUDIO_MAXPKT) ? (EP_AUDIO_MAXPKT - rem) : 0u;
            g_stats.last_aud_out_tok = tok;
            g_stats.last_aud_out_len = got;
            if (tok & 0x08u) {
                /* Recover cleanly from any ISO OUT transaction error */
                usb_ep_flush(1, 0);
            }
            /* Re-prime the OTHER buffer immediately before processing completed buffer! */
            if (g_stats.audio_out_active) prime_audio_out();
            g_stats.audio_rx_pkts++;
            uint32_t nframes = got / 4u;
            if (nframes > 50u) nframes = 50u;
            if (nframes > 0u && !(tok & 0x08u) && g_cb_aud_rx) {
                g_cb_aud_rx((const int16_t *)g_aud_rx[done_idx], (int)nframes);
            }
        }

        /* EP1 IN: Isochronous Audio IN to Host/DAW (48 stereo 16-bit frames = 192 bytes) */
        if (uac1 && (comp & (1u << 17))) {
            g_stats.audio_tx_pkts++;
            if (g_stats.audio_in_active) prime_audio_in();
        }

        /* EP2 IN: Bulk USB-MIDI TX complete. Before EP2 OUT: the RX callback below can run a whole
         * command that sends many replies (a backup request), and the completion bit is already
         * cleared in hardware above, so usb_midi_tx_service() could never see it. TX then stalled
         * 200 ms per reply and dropped them whenever a request arrived while a reply was in flight. */
        if (comp & (1u << 18)) {
            g_stats.midi_tx_pkts++;
            g_mid_tx_busy = 0;
        }

        /* EP2 OUT: Bulk USB-MIDI from Host/DAW/Line6-POD-HD-PRO */
        if (comp & (1u << 2)) {
            g_mid_out_idle_polls = 0;
            uint32_t rem = (g_dtd_mid_out.token >> 16) & 0x7FFFu;
            uint32_t got = (rem <= g_mid_maxpkt) ? (g_mid_maxpkt - rem) : 0u;
            if (got > sizeof(g_mid_rx_copy)) got = sizeof(g_mid_rx_copy);
            if (got > 0u) memcpy(g_mid_rx_copy, g_mid_rx, got);
            prime_midi_out();
            g_stats.midi_rx_pkts++;
            if (g_cb_mid_rx) {
                for (uint32_t i = 0; i + 4u <= got; i += 4u) {
                    g_cb_mid_rx(g_mid_rx_copy[i] & 0x0Fu, g_mid_rx_copy[i + 1u], g_mid_rx_copy[i + 2u], g_mid_rx_copy[i + 3u]);
                }
            }
        }

    }

    /* Self-heal Isochronous OUT/IN ONLY if genuinely unprimed AND no completion is pending!
     * Checking USB1_ENDPTCOMPLETE prevents stealing a valid packet that completed right after line 381. */
    if (uac1 && g_stats.audio_out_active &&
        !(USB1_ENDPTCOMPLETE & (1u << 1)) &&
        !(USB1_ENDPTSTATUS & (1u << 1)) &&
        !(USB1_ENDPTPRIME & (1u << 1))) {
        if (++g_aud_out_idle_polls >= 4u) {
            g_aud_out_idle_polls = 0;
            g_stats.aud_out_reheals++;
            prime_audio_out();
        }
    } else {
        g_aud_out_idle_polls = 0;
    }
    if (uac1 && g_stats.audio_in_active &&
        !(USB1_ENDPTCOMPLETE & (1u << 17)) &&
        !(USB1_ENDPTSTATUS & (1u << 17)) &&
        !(USB1_ENDPTPRIME & (1u << 17))) {
        if (++g_aud_in_idle_polls >= 4u) {
            g_aud_in_idle_polls = 0;
            prime_audio_in();
        }
    } else {
        g_aud_in_idle_polls = 0;
    }
    /* Self-heal EP2 OUT (USB-MIDI RX) ONLY after 500 consecutive idle polls unprimed!
     * Without debounce, a Bulk OUT packet completing between reading ENDPTCOMPLETE and ENDPTSTATUS
     * would be silently overwritten during high-speed SysEx streams (flash write / NAM upload). */
    if (g_stats.configured &&
        !(USB1_ENDPTSTATUS & (1u << 2)) &&
        !(USB1_ENDPTPRIME & (1u << 2)) &&
        !(USB1_ENDPTCOMPLETE & (1u << 2))) {
        if (++g_mid_out_idle_polls >= 500u) {
            g_mid_out_idle_polls = 0;
            if (!(USB1_ENDPTCOMPLETE & (1u << 2))) {
                prime_midi_out();
            }
        }
    } else {
        g_mid_out_idle_polls = 0;
    }

    pump_midi_in();
}

int usb_midi_send(uint8_t cin, uint8_t b0, uint8_t b1, uint8_t b2) {
    if (!g_stats.configured) return 0;
    if ((uint32_t)(g_mid_tx_head - g_mid_tx_tail) >= 504u) return 0;
    uint32_t pkt = (uint32_t)(cin & 0x0Fu) |
                   ((uint32_t)b0 << 8) |
                   ((uint32_t)b1 << 16) |
                   ((uint32_t)b2 << 24);
    g_mid_tx_q[g_mid_tx_head & MIDI_TX_Q_MASK] = pkt;
    g_mid_tx_head++;
    return 1;
}

#ifdef TONEX_ONE_PLUS
static uint8_t g_midi_tx_dst = USB_MIDI_DST_ALL;

COLD_TEXT void usb_midi_set_tx_dst(uint8_t dst) {
    g_midi_tx_dst = dst;
}
#endif

int usb_midi_tx_idle(void) {
#ifdef TONEX_ONE_PLUS
    int u_idle = g_stats.configured && !g_mid_tx_busy && g_mid_tx_head == g_mid_tx_tail;
    int b_idle = cold_code_ready() && bt_cybt_connected() && bt_cybt_tx_idle();
    if (g_midi_tx_dst == USB_MIDI_DST_USB) return u_idle ? 1 : 0;
    if (g_midi_tx_dst == USB_MIDI_DST_BLE) return b_idle ? 1 : 0;
    return (u_idle || b_idle) ? 1 : 0;
#else
    return (g_stats.configured && !g_mid_tx_busy && g_mid_tx_head == g_mid_tx_tail) ? 1 : 0;
#endif
}

#ifdef TONEX_ONE_PLUS
COLD_TEXT static void usb_midi_flush_tx_cold(uint32_t timeout_ms) {
    int want_u = (g_midi_tx_dst != USB_MIDI_DST_BLE) && g_stats.configured;
    int want_b = (g_midi_tx_dst != USB_MIDI_DST_USB) && bt_cybt_connected();
    if (!want_u && !want_b) return;
    uint32_t start = ARM_DWT_CYCCNT;
    uint32_t limit = timeout_ms * 600000u; /* 600 MHz CPU cycles */
    while ((want_u && (g_mid_tx_busy || g_mid_tx_head != g_mid_tx_tail)) ||
           (want_b && bt_cybt_connected() && !bt_cybt_tx_idle())) {
        if (want_u && (USB1_USBSTS & (USB_USBSTS_URI | USB_USBSTS_SLI))) {
            want_u = 0;
        }
        usb_midi_tx_service();
        board_led_pwm_tick();
        if ((uint32_t)(ARM_DWT_CYCCNT - start) >= limit) break;
    }
}

COLD_TEXT static int usb_midi_wait_room_cold(int len, uint32_t timeout_ms) {
    int want_u = (g_midi_tx_dst != USB_MIDI_DST_BLE) && g_stats.configured;
    int want_b = (g_midi_tx_dst != USB_MIDI_DST_USB) && bt_cybt_connected();
    if (!want_u && !want_b) return 0;
    uint32_t needed = (uint32_t)((len + 2) / 3);
    uint32_t start = ARM_DWT_CYCCNT;
    uint32_t limit = timeout_ms * 600000u; /* 600 MHz CPU cycles */
    while ((want_u && (uint32_t)(g_mid_tx_head - g_mid_tx_tail) + needed > 504u) ||
           (want_b && bt_cybt_connected() && !bt_cybt_tx_has_room(len))) {
        if (want_u && (USB1_USBSTS & (USB_USBSTS_URI | USB_USBSTS_SLI))) {
            want_u = 0;
        }
        usb_midi_tx_service();
        board_led_pwm_tick();
        if ((uint32_t)(ARM_DWT_CYCCNT - start) >= limit) return 0;
    }
    int u_ok = want_u && g_stats.configured && ((uint32_t)(g_mid_tx_head - g_mid_tx_tail) + needed <= 504u);
    int b_ok = want_b && bt_cybt_connected() && bt_cybt_tx_has_room(len);
    return (u_ok || b_ok) ? 1 : 0;
}
#endif

void usb_midi_flush_tx(uint32_t timeout_ms) {
#ifdef TONEX_ONE_PLUS
    if (cold_code_ready()) usb_midi_flush_tx_cold(timeout_ms);
#else
    if (!g_stats.configured) return;
    uint32_t start = ARM_DWT_CYCCNT;
    uint32_t limit = timeout_ms * 600000u; /* 600 MHz CPU cycles */
    while (!usb_midi_tx_idle()) {
        if (USB1_ENDPTCOMPLETE & (1u << 18)) {
            USB1_ENDPTCOMPLETE = (1u << 18);
            g_stats.midi_tx_pkts++;
            g_mid_tx_busy = 0;
        }
        pump_midi_in();
        board_led_pwm_tick();
        if ((uint32_t)(ARM_DWT_CYCCNT - start) >= limit) break;
    }
#endif
}

void usb_midi_send_sysex(const uint8_t *data, int len) {
    if (len <= 0) return;
#ifdef TONEX_ONE_PLUS
    if (cold_code_ready()) {
        if (g_midi_tx_dst == USB_MIDI_DST_BLE) {
            if (bt_cybt_connected()) (void)bt_cybt_send_sysex(data, len);
            return;
        }
        if (g_midi_tx_dst == USB_MIDI_DST_ALL && bt_cybt_connected() && bt_cybt_tx_has_room(len + 2048)) {
            /* Reserve 2 KB of BLE TX ring for command replies so 25 Hz meters/spectrum never starve BLE. */
            (void)bt_cybt_send_sysex(data, len);
        }
    }
#endif
    if (!g_stats.configured) return;
    uint32_t needed = (uint32_t)((len + 2) / 3);
    if ((uint32_t)(g_mid_tx_head - g_mid_tx_tail) + needed > 504u) return;
    int i = 0;
    while (i < len) {
        int rem = len - i;
        if (rem > 3) {
            usb_midi_send(0x04u, data[i], data[i + 1], data[i + 2]);
            i += 3;
        } else if (rem == 3) {
            usb_midi_send(0x07u, data[i], data[i + 1], data[i + 2]);
            break;
        } else if (rem == 2) {
            usb_midi_send(0x06u, data[i], data[i + 1], 0u);
            break;
        } else {
            usb_midi_send(0x05u, data[i], 0u, 0u);
            break;
        }
    }
}

void usb_midi_tx_service(void) {
#ifdef TONEX_ONE_PLUS
    if (cold_code_ready() && bt_cybt_connected()) bt_cybt_tx_pump();
#endif
    if (!g_stats.configured) return;
    if (USB1_ENDPTCOMPLETE & (1u << 18)) {
        USB1_ENDPTCOMPLETE = (1u << 18);
        g_stats.midi_tx_pkts++;
        g_mid_tx_busy = 0;
    }
    pump_midi_in();
}

int usb_midi_wait_room(int len, uint32_t timeout_ms) {
    if (len <= 0) return 0;
#ifdef TONEX_ONE_PLUS
    return cold_code_ready() ? usb_midi_wait_room_cold(len, timeout_ms) : 0;
#else
    if (!g_stats.configured) return 0;
    uint32_t needed = (uint32_t)((len + 2) / 3);
    uint32_t start = ARM_DWT_CYCCNT;
    uint32_t limit = timeout_ms * 600000u; /* 600 MHz CPU cycles */
    while ((uint32_t)(g_mid_tx_head - g_mid_tx_tail) + needed > 504u) {
        usb_midi_tx_service();
        board_led_pwm_tick();
        if ((uint32_t)(ARM_DWT_CYCCNT - start) >= limit) return 0;
    }
    return 1;
#endif
}

const usb_stats_t *usb_dev_stats(void) {
    return &g_stats;
}
