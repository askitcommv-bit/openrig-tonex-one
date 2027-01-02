/* USB Audio Class 2.0 function (fw v1.3.53, usb_uac2.h).
 *
 * High-Speed composite device (bDeviceClass 0xEF: functions grouped by IAD):
 *   IAD 0..2  Audio, UAC2
 *     IF 0  Audio Control: clock 0x10 (internal, 48 kHz),
 *           IT 1 USB streaming -> OT 2 Speaker, IT 3 Line (the rig) -> OT 4 USB streaming
 *     IF 1  Audio Streaming OUT: EP 1 OUT iso async, 24-bit in 4-byte subslots, 6 frames per
 *           microframe (the host sends 5..8 as the feedback asks), EP 3 IN explicit feedback
 *     IF 2  Audio Streaming IN: EP 1 IN iso async, 6 frames per microframe, 5 or 7 now and then
 *           so the host follows the codec clock
 *   IAD 3..4  MIDI: IF 3 Audio Control (UAC1, empty) + IF 4 MIDI Streaming, bulk EP 2 at 512 B
 *
 * Timing: the main loop spends most of each 1 ms block in the DSP, far longer than a 125 us
 * microframe, so the audio endpoints run from the USB interrupt at every start-of-microframe
 * (SOF). Each SOF retires the transfers that finished, queues fresh ones (OUT 4 deep, IN 3 deep:
 * 375 us of slack for a late interrupt) and, once per ms, updates the two clock servos:
 *   OUT: the feedback value (frames per microframe, Q16.16) steers the host so the DSP's playback
 *        ring stays at U2_OUT_TARGET frames: a PI loop on the ring fill, averaged over 1 ms so the
 *        DSP's 48-frame reads do not show.
 *   IN:  packet sizes. 6 frames normally; one packet of 7 when the DSP ring's 8 ms average runs
 *        ahead of its target, one of 5 when it runs behind, at most once per ms (1000 frames/s of
 *        correction for a clock offset of ~5 frames/s: no hunting). The target starts at 1.5 ms
 *        and moves up 6 frames each time the ring runs dry (the DSP finished a block late).
 * EP0 and MIDI stay polled in usb_dev.c.
 *
 * Placement: descriptors and control requests run from SDRAM (COLD_TEXT), the interrupt from
 * ITCM (EXT_ITCM). usb_dev.c only offers UAC2 when both parts of the cold blob are loaded. */

#include "usb_uac2.h"
#include "usb_dev_priv.h"
#include "usb_desc.h"
#include "board.h"
#include "../deps/imxrt.h"

#define U2_QH_OUT        2u           /* EP 1 OUT */
#define U2_QH_IN         3u           /* EP 1 IN */
#define U2_QH_FB         7u           /* EP 3 IN */
#define U2_BIT_OUT       (1u << 1)
#define U2_BIT_IN        (1u << 17)
#define U2_BIT_FB        (1u << 19)
#define U2_OUT_FRAME_BYTES 8u         /* 2 ch x 4 B */
#define U2_IN_FRAME_BYTES (USB_UAC2_IN_CHANNELS * 4u)
#define U2_OUT_MAXPKT    (8u * U2_OUT_FRAME_BYTES)
#define U2_IN_MAXPKT     (8u * U2_IN_FRAME_BYTES)
#define U2_IN_BUF_BYTES  ((USB_UAC2_IN_CHANNELS == 3u) ? 128u : 64u)
/* The DI is not a center/surround speaker. Advertise discrete channels on the 3-channel device. */
#define U2_IN_CH_CONFIG  ((USB_UAC2_IN_CHANNELS == 3u) ? 0x00u : 0x03u)
#define U2_NOM_FRAMES    6u           /* 48 kHz / 8000 microframes */
#define U2_OUT_Q         4u
#define U2_IN_Q          3u
#define U2_IN_TARGET0    USB_UAC2_IN_TARGET_FRAMES
#define U2_IN_TARGET_MAX 144u
#define U2_IN_TRIM_FILL  224u         /* realign only near the 256-frame ring's end (host stalled) */
#define U2_OUT_TARGET    ((float)USB_UAC2_OUT_TARGET_FRAMES)
#define U2_OUT_TARGET_MAX 96.0f
#define U2_FB_NOM        (U2_NOM_FRAMES << 16)
#define U2_IRQ_PRIO      0x30u        /* below SAI1 (0x20): the codec FIFO always comes first */
#define USBSTS_SRI       (1u << 7)
#define USBINTR_SRE      (1u << 7)
#define U2_IRQ_BIT       (1u << (IRQ_USB1 - 96))

/* ---------------------------------------------------------------- descriptors */

COLD_RODATA static const uint8_t U2_DEV_DESC[18] = {
    18, 0x01,
    0x00, 0x02,                 /* bcdUSB 2.00 */
    0xEF, 0x02, 0x01,           /* Miscellaneous / Common / Interface Association */
    64,
    (uint8_t)(USB_VID & 0xFFu), (uint8_t)(USB_VID >> 8),
    (uint8_t)(USB_PID & 0xFFu), (uint8_t)(USB_PID >> 8),
    0x00, 0x02,                 /* bcdDevice 2.00 (UAC1 mode is 0.02) */
    1, 2, 3,                    /* manufacturer, product, serial */
    1
};

#define U2_CFG_LEN 318u
COLD_RODATA static const uint8_t U2_CFG_DESC[U2_CFG_LEN] = {
    9, 0x02, (uint8_t)(U2_CFG_LEN & 0xFFu), (uint8_t)(U2_CFG_LEN >> 8),
    5, 1, 0, 0x80, 250,                         /* 5 interfaces, bus powered, 500 mA */

    /* IAD: audio function, IF 0..2, UAC2 (8) */
    8, 0x0B, 0, 3, 0x01, 0x00, 0x20, 0,
    /* IF 0 Audio Control (9) */
    9, 0x04, 0, 0, 0, 0x01, 0x01, 0x20, 0,
    /* AC header (9): bcdADC 2.00, category musical instrument, wTotalLength 75 */
    9, 0x24, 0x01, 0x00, 0x02, 0x09, 75, 0, 0x00,
    /* Clock source 0x10 (8): internal fixed, frequency host-readable/settable (48 kHz only),
     * validity readable */
    8, 0x24, 0x0A, 0x10, 0x01, 0x07, 0, 0,
    /* IT 1 USB streaming (17): clock 0x10, 2 ch FL+FR */
    17, 0x24, 0x02, 1, 0x01, 0x01, 0, 0x10, 2, 0x03, 0x00, 0x00, 0x00, 0, 0x00, 0x00, 0,
    /* OT 2 Speaker (12): from IT 1 ("Speakers (ToneX One)") */
    12, 0x24, 0x03, 2, 0x01, 0x03, 0, 1, 0x10, 0x00, 0x00, 0,
    /* IT 3 Line connector (17): the rig ("Line (ToneX One)") */
    17, 0x24, 0x02, 3, 0x03, 0x06, 0, 0x10, USB_UAC2_IN_CHANNELS, U2_IN_CH_CONFIG, 0, 0, 0, 0, 0, 0, 0,
    /* OT 4 USB streaming (12): from IT 3 */
    12, 0x24, 0x03, 4, 0x01, 0x01, 0, 3, 0x10, 0x00, 0x00, 0,

    /* IF 1 Audio Streaming OUT (host -> pedal) */
    9, 0x04, 1, 0, 0, 0x01, 0x02, 0x20, 0,     /* alt 0: idle */
    9, 0x04, 1, 1, 2, 0x01, 0x02, 0x20, 0,     /* alt 1: data + feedback */
    /* AS general (16): terminal 1, PCM, 2 ch FL+FR */
    16, 0x24, 0x01, 1, 0x00, 0x01, 0x01, 0x00, 0x00, 0x00, 2, 0x03, 0x00, 0x00, 0x00, 0,
    /* Format type I (6): 4-byte subslot, 24 bits */
    6, 0x24, 0x02, 0x01, 4, 24,
    /* EP 1 OUT (7): iso async, 64 B, every microframe */
    7, 0x05, 0x01, 0x05, (uint8_t)U2_OUT_MAXPKT, 0, 1,
    /* CS iso EP (8) */
    8, 0x25, 0x01, 0x00, 0x00, 0x00, 0x00, 0x00,
    /* EP 3 IN feedback (7): iso, usage feedback, 4 B, every 8 microframes (1 ms) */
    7, 0x05, 0x83, 0x11, 4, 0, 4,

    /* IF 2 Audio Streaming IN (pedal -> host) */
    9, 0x04, 2, 0, 0, 0x01, 0x02, 0x20, 0,     /* alt 0: idle */
    9, 0x04, 2, 1, 1, 0x01, 0x02, 0x20, 0,     /* alt 1: data */
    16, 0x24, 0x01, 4, 0x00, 0x01, 0x01, 0, 0, 0, USB_UAC2_IN_CHANNELS, U2_IN_CH_CONFIG, 0, 0, 0, 0,
    6, 0x24, 0x02, 0x01, 4, 24,
    /* EP 1 IN (7): iso async, every microframe */
    7, 0x05, 0x81, 0x05, (uint8_t)U2_IN_MAXPKT, 0, 1,
    8, 0x25, 0x01, 0x00, 0x00, 0x00, 0x00, 0x00,

    /* IAD: MIDI function, IF 3..4 (8) */
    8, 0x0B, 3, 2, 0x01, 0x01, 0x00, 0,
    /* IF 3 Audio Control, UAC1, no units (9) + header (9) listing IF 4 */
    9, 0x04, 3, 0, 0, 0x01, 0x01, 0x00, 0,
    9, 0x24, 0x01, 0x00, 0x01, 9, 0, 1, 4,
    /* IF 4 MIDI Streaming (9), same jacks as the UAC1 device */
    9, 0x04, 4, 0, 2, 0x01, 0x03, 0x00, 0,
    7, 0x24, 0x01, 0x00, 0x01, 65, 0,
    6, 0x24, 0x02, 0x01, 1, 0,
    6, 0x24, 0x02, 0x02, 2, 0,
    9, 0x24, 0x03, 0x01, 3, 1, 2, 1, 0,
    9, 0x24, 0x03, 0x02, 4, 1, 1, 1, 0,
    9, 0x05, EP_MIDI_OUT, 0x02, 0x00, 0x02, 0, 0, 0,   /* bulk 512 B (High-Speed) */
    5, 0x25, 0x01, 1, 1,
    9, 0x05, EP_MIDI_IN, 0x02, 0x00, 0x02, 0, 0, 0,
    5, 0x25, 0x01, 1, 3,
};

COLD_TEXT const uint8_t *usb_uac2_device_desc(uint32_t *len) {
    *len = sizeof(U2_DEV_DESC);
    return U2_DEV_DESC;
}

COLD_TEXT const uint8_t *usb_uac2_config_desc(uint32_t *len) {
    *len = sizeof(U2_CFG_DESC);
    return U2_CFG_DESC;
}

/* ---------------------------------------------------------------- state */

/* DMA memory (OCRAM2). Pad each row to its alignment so no packet crosses a 4 KB page. */
static usb_dtd_t s_out_dtd[U2_OUT_Q] __attribute__((section(".usbdma"), aligned(32)));
static usb_dtd_t s_in_dtd[U2_IN_Q]   __attribute__((section(".usbdma"), aligned(32)));
static usb_dtd_t s_fb_dtd            __attribute__((section(".usbdma"), aligned(32)));
static uint32_t  s_out_buf[U2_OUT_Q][U2_OUT_MAXPKT / 4u] __attribute__((section(".usbdma"), aligned(64)));
static uint32_t  s_in_buf[U2_IN_Q][U2_IN_BUF_BYTES / 4u] __attribute__((section(".usbdma"), aligned(U2_IN_BUF_BYTES)));
static uint32_t  s_fb_buf                            __attribute__((section(".usbdma"), aligned(32)));

typedef struct {
    uint8_t head;   /* oldest queued transfer */
    uint8_t count;  /* queued, not yet retired */
} u2q_t;

static const usb_uac2_dsp_t *s_dsp;
static volatile uint8_t s_out_on, s_in_on, s_hold;
static uint8_t  s_alt_out, s_alt_in;
static u2q_t    s_outq, s_inq;
static uint8_t  s_fb_busy;
/* OUT servo */
static uint32_t s_out_sum;
static uint8_t  s_out_n;
static uint8_t  s_out_low;
static uint8_t  s_out_got;
static uint16_t s_out_clean_ms;
static uint16_t s_out_bump_cd;
static float    s_out_target = 36.0f;
static float    s_out_avg, s_fb_int;
static uint32_t s_fb_ms;      /* ms since the OUT stream started (feedback min / max wait 200) */
/* IN pacing */
static uint32_t s_in_sum;
static uint8_t  s_in_n;
static int8_t   s_in_adj;
static int32_t  s_in_avg_q8;
static uint16_t s_in_clean_ms;
static uint32_t s_frindex;
static usb_uac2_stats_t s_st;

static inline void irq_off(void) {
    NVIC_ICER3 = U2_IRQ_BIT;
    __asm__ volatile("dsb\nisb" ::: "memory");
}

static inline void irq_on(void) {
    NVIC_ISER3 = U2_IRQ_BIT;
}

/* ---------------------------------------------------------------- interrupt (ITCM) */

EXT_ITCM static void dtd_set(usb_dtd_t *d, const void *buf, uint32_t len) {
    uint32_t a = (uint32_t)buf;
    d->next = USB_DTD_TERMINATE;
    d->token = (len << 16) | USB_DTD_ACTIVE; /* no IOC: the next SOF retires it */
    d->buffer[0] = a;
    d->buffer[1] = (a + 4096u) & ~0xFFFu;
}

/* Appends d behind prev (the queue's tail, NULL if empty) on a live endpoint: the ChipIdea
 * add-to-list procedure, with the ATDTW tripwire telling whether the controller had already
 * walked off the end of the list (then the endpoint is primed again, at d). */
EXT_ITCM static void q_link(uint32_t qh, uint32_t bit, usb_dtd_t *prev, usb_dtd_t *d) {
    __asm__ volatile("dsb" ::: "memory");
    if (prev) {
        prev->next = (uint32_t)d;
        __asm__ volatile("dsb" ::: "memory");
        if (USB1_ENDPTPRIME & bit) return;
        uint32_t live;
        do {
            USB1_USBCMD |= USB_USBCMD_ATDTW;
            live = USB1_ENDPTSTATUS & bit;
        } while (!(USB1_USBCMD & USB_USBCMD_ATDTW));
        USB1_USBCMD &= ~USB_USBCMD_ATDTW;
        if (live) return;
    }
    g_usb_dqh[qh].next = (uint32_t)d;
    g_usb_dqh[qh].token = 0u;
    __asm__ volatile("dsb" ::: "memory");
    USB1_ENDPTPRIME = bit;
}

/* An endpoint that is neither primed nor running while its oldest transfer still waits lost its
 * list (a flush, or interrupts held off across a flash write): start the queue over. PRIME is
 * read before STATUS so a prime completing in between is not mistaken for a lost list. */
EXT_ITCM static int q_lost(uint32_t bit) {
    if (USB1_ENDPTPRIME & bit) return 0;
    return (USB1_ENDPTSTATUS & bit) ? 0 : 1;
}

EXT_ITCM static void out_service(const usb_uac2_dsp_t *dsp) {
    while (s_outq.count) {
        uint32_t h = s_outq.head;
        uint32_t tok = s_out_dtd[h].token;
        if (tok & USB_DTD_ACTIVE) {
            if (q_lost(U2_BIT_OUT)) s_outq.count = 0;
            break;
        }
        uint32_t rem = (tok >> 16) & 0x7FFFu;
        uint32_t got = (rem <= U2_OUT_MAXPKT) ? (U2_OUT_MAXPKT - rem) : 0u;
        if (tok & USB_DTD_ERRORS) {
            s_st.out_errs++;
        } else if (got >= U2_OUT_FRAME_BYTES) {
            if (!s_hold) {
                dsp->out_put((const int32_t *)s_out_buf[h], (int)(got / U2_OUT_FRAME_BYTES));
                s_out_got = 1u;
            }
            s_st.out_pkts++;
        }
        s_outq.head = (uint8_t)((h + 1u) % U2_OUT_Q);
        s_outq.count--;
    }
    while (s_outq.count < U2_OUT_Q) {
        uint32_t i = (s_outq.head + s_outq.count) % U2_OUT_Q;
        usb_dtd_t *prev = s_outq.count ? &s_out_dtd[(i + U2_OUT_Q - 1u) % U2_OUT_Q] : 0;
        dtd_set(&s_out_dtd[i], s_out_buf[i], U2_OUT_MAXPKT);
        q_link(U2_QH_OUT, U2_BIT_OUT, prev, &s_out_dtd[i]);
        s_outq.count++;
    }

    /* Feedback servo, once per ms on the 1 ms average of the playback ring (frozen while held). */
    if (!s_hold) {
        uint32_t out_f = dsp->out_fill();
        if (s_fb_ms >= 200u && s_out_got && out_f < U2_NOM_FRAMES) s_out_low = 1u;
        s_out_sum += out_f;
        if (++s_out_n >= 8u) {
            uint8_t active_out = s_out_got;
            s_out_got = 0u;
            float avg = (float)s_out_sum * 0.125f;
            s_out_sum = 0u;
            s_out_n = 0u;
            s_out_avg += 0.125f * (avg - s_out_avg);
            if (s_out_bump_cd > 0u) s_out_bump_cd--;
            if (s_out_low && active_out) {
                s_out_low = 0u;
                s_out_clean_ms = 0u;
                if (s_out_bump_cd == 0u) {
                    if (s_out_target + 6.0f <= U2_OUT_TARGET_MAX) s_out_target += 6.0f;
                    s_out_bump_cd = 200u;
                }
            } else {
                s_out_low = 0u;
                if (active_out && s_out_target > U2_OUT_TARGET) {
                    if (++s_out_clean_ms >= 4000u) {
                        s_out_clean_ms = 0u;
                        s_out_target -= 6.0f;
                        if (s_out_target < U2_OUT_TARGET) s_out_target = U2_OUT_TARGET;
                    }
                }
            }
            float e = s_out_target - s_out_avg;           /* frames short of target */
            s_fb_int += 3.0e-7f * e;                      /* ~2 s: the clocks' steady offset */
            if (s_fb_int > 0.06f) s_fb_int = 0.06f;
            if (s_fb_int < -0.06f) s_fb_int = -0.06f;
            float f = (float)U2_NOM_FRAMES + s_fb_int + 6.25e-4f * e; /* ~200 ms back to target */
            if (f > 6.5f) f = 6.5f;
            if (f < 5.5f) f = 5.5f;
            s_st.fb_value = (uint32_t)(f * 65536.0f + 0.5f);
            s_st.out_fill_q8 = (uint32_t)(s_out_avg * 256.0f);
            if (s_fb_ms < 200u) {
                s_fb_ms++;
            } else {
                if (s_st.fb_value < s_st.fb_min) s_st.fb_min = s_st.fb_value;
                if (s_st.fb_value > s_st.fb_max) s_st.fb_max = s_st.fb_value;
            }
        }
    }
    if (s_fb_busy && !(s_fb_dtd.token & USB_DTD_ACTIVE)) s_fb_busy = 0u;
    if (s_fb_busy && q_lost(U2_BIT_FB)) s_fb_busy = 0u;
    if (!s_fb_busy) {
        s_fb_buf = s_st.fb_value;
        dtd_set(&s_fb_dtd, &s_fb_buf, 4u);
        q_link(U2_QH_FB, U2_BIT_FB, 0, &s_fb_dtd);
        s_fb_busy = 1u;
    }
}

EXT_ITCM static void in_service(const usb_uac2_dsp_t *dsp) {
    while (s_inq.count) {
        uint32_t tok = s_in_dtd[s_inq.head].token;
        if (tok & USB_DTD_ACTIVE) {
            if (q_lost(U2_BIT_IN)) s_inq.count = 0;
            break;
        }
        if (tok & USB_DTD_ERRORS) s_st.out_errs++;
        s_inq.head = (uint8_t)((s_inq.head + 1u) % U2_IN_Q);
        s_inq.count--;
    }
    if (s_inq.count == 0u && s_st.in_pkts) s_st.in_q_empty++;

    if (s_hold) {
        /* Flash write in progress: stream unbroken constant-rate 48.000 kHz digital silence and
         * keep IN pacing / target frozen so the host's async clock PLL never sees a disturbance. */
        while (s_inq.count < U2_IN_Q) {
            uint32_t i = (s_inq.head + s_inq.count) % U2_IN_Q;
            usb_dtd_t *prev = s_inq.count ? &s_in_dtd[(i + U2_IN_Q - 1u) % U2_IN_Q] : 0;
            for (uint32_t k = 0u; k < U2_NOM_FRAMES * USB_UAC2_IN_CHANNELS; k++) s_in_buf[i][k] = 0u;
            dtd_set(&s_in_dtd[i], s_in_buf[i], U2_NOM_FRAMES * U2_IN_FRAME_BYTES);
            q_link(U2_QH_IN, U2_BIT_IN, prev, &s_in_dtd[i]);
            s_inq.count++;
            s_st.in_pkts++;
        }
        return;
    }

    uint32_t fill = dsp->in_fill();
    s_in_sum += fill;
    if (++s_in_n >= 8u) {
        int32_t avg_q8 = (int32_t)(s_in_sum << 5); /* sum / 8 x 256 */
        s_in_sum = 0u;
        s_in_n = 0u;
        s_in_avg_q8 += (avg_q8 - s_in_avg_q8) >> 3;
        if (s_st.in_target > U2_IN_TARGET0) {
            if (++s_in_clean_ms >= 500u) {
                s_in_clean_ms = 0u;
                s_st.in_target = (s_st.in_target >= U2_IN_TARGET0 + 6u)
                               ? (s_st.in_target - 6u) : U2_IN_TARGET0;
            }
        } else {
            s_in_clean_ms = 0u;
        }
        int32_t e = s_in_avg_q8 - (int32_t)(s_st.in_target << 8);
        s_in_adj = (int8_t)((e > (3 << 8)) ? 1 : (e < -(3 << 8)) ? -1 : 0);
        s_st.in_fill_q8 = (uint32_t)s_in_avg_q8;
        if (fill > U2_IN_TRIM_FILL) {
            dsp->in_align(s_st.in_target + (U2_IN_Q - s_inq.count) * U2_NOM_FRAMES);
            fill = dsp->in_fill();
            s_in_avg_q8 = (int32_t)(s_st.in_target << 8);
            s_st.in_trims++;
        }
    }

    while (s_inq.count < U2_IN_Q) {
        uint32_t n = (uint32_t)((int32_t)U2_NOM_FRAMES + s_in_adj);
        uint32_t i = (s_inq.head + s_inq.count) % U2_IN_Q;
        usb_dtd_t *prev = s_inq.count ? &s_in_dtd[(i + U2_IN_Q - 1u) % U2_IN_Q] : 0;
        if (fill < s_st.in_fill_min) s_st.in_fill_min = fill;
        if (fill < n) {
            s_st.in_short++;
            s_in_clean_ms = 0u;
            if (s_st.in_target + 6u <= U2_IN_TARGET_MAX) s_st.in_target += 6u;
        }
        dsp->in_take((int32_t *)s_in_buf[i], (int)n);
        s_in_adj = 0; /* one corrected packet per decision */
        fill = (fill > n) ? (fill - n) : 0u;
        if (n > U2_NOM_FRAMES) s_st.in_adj += 1u;
        else if (n < U2_NOM_FRAMES) s_st.in_adj += 0x10000u;
        dtd_set(&s_in_dtd[i], s_in_buf[i], n * U2_IN_FRAME_BYTES);
        q_link(U2_QH_IN, U2_BIT_IN, prev, &s_in_dtd[i]);
        s_inq.count++;
        s_st.in_pkts++;
    }
}

EXT_ITCM static void u2_isr(void) {
    USB1_USBSTS = USBSTS_SRI; /* write-1-to-clear: the main loop's status bits stay */
    const usb_uac2_dsp_t *dsp = s_dsp;
    if (!dsp) return;
    s_st.sofs++;
    uint32_t fi = USB1_FRINDEX & 0x3FFFu;
    uint32_t gap = (fi - s_frindex) & 0x3FFFu;
    if (s_st.sofs > 1u && gap > 1u && gap < 0x2000u) s_st.sof_missed += gap - 1u;
    s_frindex = fi;
    if (s_out_on) out_service(dsp);
    if (s_in_on) in_service(dsp);
}

/* ---------------------------------------------------------------- control (SDRAM) */

COLD_TEXT void usb_uac2_reset(void) {
    irq_off();
    USB1_USBINTR &= ~USBINTR_SRE;
    s_out_on = 0u;
    s_in_on = 0u;
    s_hold = 0u;
    s_alt_out = 0u;
    s_alt_in = 0u;
    s_outq.head = 0u; s_outq.count = 0u;
    s_inq.head = 0u;  s_inq.count = 0u;
    s_fb_busy = 0u;
}

COLD_TEXT void usb_uac2_configure(const usb_uac2_dsp_t *dsp) {
    usb_uac2_reset();
    s_dsp = dsp;
    /* EP 1 OUT / IN: isochronous, one transaction per microframe; EP 3 IN: the feedback */
    g_usb_dqh[U2_QH_OUT].capabilities = (1u << 30) | (U2_OUT_MAXPKT << 16) | (1u << 29);
    g_usb_dqh[U2_QH_OUT].next = USB_DTD_TERMINATE;
    g_usb_dqh[U2_QH_IN].capabilities = (1u << 30) | (U2_IN_MAXPKT << 16) | (1u << 29);
    g_usb_dqh[U2_QH_IN].next = USB_DTD_TERMINATE;
    g_usb_dqh[U2_QH_FB].capabilities = (1u << 30) | (4u << 16) | (1u << 29);
    g_usb_dqh[U2_QH_FB].next = USB_DTD_TERMINATE;
    USB1_ENDPTCTRL1 = USB_ENDPTCTRL_RXE | USB_ENDPTCTRL_RXR | USB_ENDPTCTRL_RXT(1) |
                      USB_ENDPTCTRL_TXE | USB_ENDPTCTRL_TXR | USB_ENDPTCTRL_TXT(1);
    /* The unused OUT half of EP 3 must not stay a control type (ChipIdea): bulk, disabled. */
    USB1_ENDPTCTRL3 = USB_ENDPTCTRL_TXE | USB_ENDPTCTRL_TXR | USB_ENDPTCTRL_TXT(1) |
                      USB_ENDPTCTRL_RXT(2);
    board_irq_attach(IRQ_USB1, u2_isr, U2_IRQ_PRIO);
}

COLD_TEXT void usb_uac2_set_interface(uint16_t iface, uint8_t alt) {
    if (iface != 1u && iface != 2u) return;
    irq_off();
    if (iface == 1u) {
        s_out_on = 0u;
        s_alt_out = alt;
        usb_ep_flush(1, 0);
        usb_ep_flush(3, 1);
        s_outq.head = 0u; s_outq.count = 0u;
        s_fb_busy = 0u;
        if (alt == 1u) {
            s_out_sum = 0u;
            s_out_n = 0u;
            s_out_low = 0u;
            s_out_got = 0u;
            s_out_clean_ms = 0u;
            s_out_bump_cd = 0u;
            s_out_target = U2_OUT_TARGET;
            s_out_avg = U2_OUT_TARGET;
            s_fb_int = 0.0f;
            s_fb_ms = 0u;
            s_st.fb_value = U2_FB_NOM;
            s_st.fb_min = 0xFFFFFFFFu;
            s_st.fb_max = 0u;
            s_out_on = 1u;
        }
    } else {
        s_in_on = 0u;
        s_alt_in = alt;
        usb_ep_flush(1, 1);
        s_inq.head = 0u; s_inq.count = 0u;
        if (alt == 1u) {
            s_st.in_target = U2_IN_TARGET0;
            s_st.in_fill_min = 0xFFFFFFFFu;
            s_in_avg_q8 = (int32_t)(U2_IN_TARGET0 << 8);
            s_in_adj = 0;
            s_in_sum = 0u;
            s_in_n = 0u;
            s_in_clean_ms = 0u;
            s_dsp->in_align(U2_IN_TARGET0 + U2_IN_Q * U2_NOM_FRAMES); /* cover initial eager TX queue fill */
            s_in_on = 1u;
        }
    }
    if (s_out_on || s_in_on) {
        USB1_USBINTR |= USBINTR_SRE;
        irq_on();
    } else {
        USB1_USBINTR &= ~USBINTR_SRE;
    }
}

COLD_TEXT uint8_t usb_uac2_get_interface(uint16_t iface) {
    if (iface == 1u) return s_alt_out;
    if (iface == 2u) return s_alt_in;
    return 0u;
}

/* Only the clock source has controls: its frequency (48 kHz, the one rate) and validity. Every
 * other request stalls, as UAC2 asks for controls a function does not have. */
COLD_TEXT int usb_uac2_class_request(uint8_t bm, uint8_t req, uint16_t value, uint16_t index,
                                     uint16_t length) {
    uint8_t entity = (uint8_t)(index >> 8);
    uint8_t iface  = (uint8_t)(index & 0xFFu);
    uint8_t cs     = (uint8_t)(value >> 8);
    if ((bm & 0x1Fu) != 0x01u || iface != 0u || entity != 0x10u) return 0;
    uint8_t *b = usb_ep0_buf();
    if (bm & 0x80u) {
        if (cs == 0x01u && req == 0x01u) {          /* SAM_FREQ CUR */
            b[0] = 0x80u; b[1] = 0xBBu; b[2] = 0x00u; b[3] = 0x00u;
            usb_ep0_send(b, 4u, length);
            return 1;
        }
        if (cs == 0x01u && req == 0x02u) {          /* SAM_FREQ RANGE: one range, 48000..48000 */
            COLD_RODATA static const uint8_t r[14] = { 1, 0, 0x80, 0xBB, 0, 0, 0x80, 0xBB, 0, 0, 0, 0, 0, 0 };
            usb_ep0_send(r, sizeof(r), length);
            return 1;
        }
        if (cs == 0x02u && req == 0x01u) {          /* CLOCK_VALID CUR */
            b[0] = 1u;
            usb_ep0_send(b, 1u, length);
            return 1;
        }
        return 0;
    }
    if (cs == 0x01u && req == 0x01u) {              /* SAM_FREQ SET CUR: 48 kHz is all there is */
        if (length > 0u) usb_ep0_recv(length > 64u ? 64u : length);
        usb_ep0_ack_in();
        return 1;
    }
    return 0;
}

COLD_TEXT void usb_uac2_set_hold(int hold) {
    irq_off();
    if (hold) {
        if (s_hold == 0u) {
            float f = (float)U2_NOM_FRAMES + s_fb_int;
            if (f > 6.5f) f = 6.5f;
            if (f < 5.5f) f = 5.5f;
            s_st.fb_value = (uint32_t)(f * 65536.0f + 0.5f);
        }
        if (s_hold < 255u) s_hold++;
    } else if (s_hold > 0u) {
        if (--s_hold == 0u) {
            if (s_dsp && s_in_on) s_dsp->in_align(s_st.in_target);
            s_in_sum = 0u;
            s_in_n = 0u;
            s_in_adj = 0;
            s_in_avg_q8 = (int32_t)(s_st.in_target << 8);
            s_out_sum = 0u;
            s_out_n = 0u;
            s_out_low = 0u;
            s_out_got = 0u;
            s_out_bump_cd = 250u;
            s_out_avg = s_out_target;
        }
    }
    if (s_out_on || s_in_on) irq_on();
}

COLD_TEXT void usb_uac2_on_audio_mode_change(void) {
    irq_off();
    s_out_target = U2_OUT_TARGET;
    s_out_avg = U2_OUT_TARGET;
    s_out_sum = 0u;
    s_out_n = 0u;
    s_out_low = 0u;
    s_out_clean_ms = 0u;
    s_st.in_target = U2_IN_TARGET0;
    s_in_avg_q8 = (int32_t)(U2_IN_TARGET0 << 8);
    s_in_sum = 0u;
    s_in_n = 0u;
    s_in_adj = 0;
    s_in_clean_ms = 0u;
    if (s_out_on || s_in_on) irq_on();
}

COLD_TEXT const usb_uac2_stats_t *usb_uac2_stats(void) {
    return &s_st;
}

COLD_TEXT void usb_uac2_stats_clear(void) {
    irq_off();
    uint32_t fb = s_st.fb_value, tgt = s_st.in_target, inq = s_st.in_fill_q8, outq = s_st.out_fill_q8;
    for (uint32_t i = 0; i < sizeof(s_st) / 4u; i++) ((uint32_t *)&s_st)[i] = 0u;
    s_st.fb_value = fb;
    s_st.in_target = tgt;
    s_st.in_fill_q8 = inq;
    s_st.out_fill_q8 = outq;
    s_st.in_fill_min = 0xFFFFFFFFu;
    s_st.fb_min = 0xFFFFFFFFu;
    if (s_out_on || s_in_on) irq_on();
}
