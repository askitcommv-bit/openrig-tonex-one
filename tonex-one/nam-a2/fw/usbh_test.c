/* OpenRig for ToneX One — USB host feasibility test (RAM-only test firmware, never installed).
 *
 * Question it answers: can the pedal's USB port act as a USB host for a MIDI controller that is
 * powered separately (5 V injected into the controller's VBUS by a custom cable)?
 *
 * No audio engine: board setup, the normal USB device code (so the PC can trigger the test and
 * read the log), and a minimal EHCI host on USB1 (forced full speed, one async queue head, one
 * full-speed hubs, nested up to five deep: powered OTG adapters often hide one or two hub chips). The pedal must stay powered (9 V adapter) while cables are swapped, or this RAM
 * firmware is gone.
 *
 * Flow:
 *   1. Device mode: the PC sees a USB-MIDI device. SysEx 0x63 (or the PC going away after it had
 *      configured us) switches to host mode.
 *   2. Host mode: wait (up to 120 s) for a device, reset it, read its descriptors. A hub is
 *      configured, its ports powered and polled; the device found on a hub port is reset and
 *      enumerated the same way. Find a USB-MIDI streaming interface, configure it and read its MIDI
 *      packets until it is unplugged.
 *   3. Back to device mode: plug the PC in again and read the log (SysEx 0x60).
 * Every step goes to a RAM log with a millisecond timestamp.
 *
 * LEDs (Bass, Mid, Treble, ALT): device mode = ALT dim green. Host mode: Bass blue = waiting,
 * Bass green = device connected, Mid blue = hub ready and waiting for a device on it, Mid green =
 * device descriptors read, Treble green = MIDI interface configured, ALT flashes white per MIDI
 * packet. A failing step lights its LED red.
 *
 * SysEx (F0 7D 4E 32 cmd ... F7):
 *   0x01 ping           -> 0x41 'U' 'H' <log_len lo7> <log_len hi7>
 *   0x60 <chunk>        -> 0x61 <chunk> <packed 7-bit log bytes [chunk*112, +112)>
 *   0x62 clear log      -> 0x62 ack
 *   0x63 go host now    (no reply: the device disappears)
 *   0x7F 'S' 'D' 'P'    reboot into the boot ROM's SDP loader */

#include <stdint.h>
#include <stddef.h>
#include "../deps/imxrt.h"
#include "board.h"
#include "usb_dev.h"

extern uint32_t __itcm_start, __itcm_end, __itcm_lma;
extern uint32_t __data_start, __data_end, __data_lma;
extern uint32_t __bss_start, __bss_end;

void *memcpy(void *dst, const void *src, size_t n) {
    uint8_t *d = (uint8_t *)dst;
    const uint8_t *s = (const uint8_t *)src;
    while (n--) *d++ = *s++;
    return dst;
}

void *memset(void *dst, int c, size_t n) {
    uint8_t *d = (uint8_t *)dst;
    while (n--) *d++ = (uint8_t)c;
    return dst;
}

int memcmp(const void *a, const void *b, size_t n) {
    const uint8_t *p = (const uint8_t *)a, *q = (const uint8_t *)b;
    while (n--) {
        if (*p != *q) return (int)*p - (int)*q;
        p++; q++;
    }
    return 0;
}

/* ── Time ───────────────────────────────────────────────────────────────────── */

static uint32_t g_ms, g_ms_last_cyc, g_ms_rem;

/* Milliseconds since boot (call at least every few seconds: the cycle counter wraps every 7 s). */
static uint32_t ms_now(void) {
    uint32_t c = board_cycles();
    g_ms_rem += c - g_ms_last_cyc;
    g_ms_last_cyc = c;
    g_ms += g_ms_rem / 600000u;
    g_ms_rem %= 600000u;
    return g_ms;
}

/* ── Log ────────────────────────────────────────────────────────────────────── */

/* Entries: <ms u32 LE> <code> <n> <n data bytes>. Stops (and marks itself full) when out of room. */
#define LOG_CAP 4096u
static uint8_t  g_log[LOG_CAP];
static uint32_t g_log_len;

enum {
    L_BOOT = 1, L_DEV_CONFIGURED, L_TO_HOST, L_HOST_ON, L_CONNECT, L_RESET_DONE, L_DEV_DESC8,
    L_SET_ADDRESS, L_DEV_DESC, L_CONFIG_DESC, L_PRODUCT, L_MIDI_IFACE, L_CONFIGURED, L_MIDI_PKT,
    L_DISCONNECT, L_TO_DEVICE, L_VBUS, L_NO_DEVICE, L_HUB, L_HUB_PORT, L_HUB_CHILD_GONE,
    L_FAIL = 0x40, L_FULL = 0x7F
};

static void log_add(uint8_t code, const void *data, uint32_t n) {
    if (n > 255u) n = 255u;
    if (g_log_len + 6u + n > LOG_CAP) {
        if (g_log_len + 6u <= LOG_CAP) {
            uint32_t t = ms_now();
            memcpy(&g_log[g_log_len], &t, 4);
            g_log[g_log_len + 4] = L_FULL;
            g_log[g_log_len + 5] = 0;
            g_log_len += 6u;
        }
        return;
    }
    uint32_t t = ms_now();
    memcpy(&g_log[g_log_len], &t, 4);
    g_log[g_log_len + 4] = code;
    g_log[g_log_len + 5] = (uint8_t)n;
    if (n) memcpy(&g_log[g_log_len + 6], data, n);
    g_log_len += 6u + n;
}

static void log_u32s(uint8_t code, uint32_t a, uint32_t b) {
    uint32_t v[2] = { a, b };
    log_add(code, v, 8);
}

/* ── LEDs ───────────────────────────────────────────────────────────────────── */

static void leds_off(void) {
    for (int l = 0; l < 4; l++) board_led_set_rgb15(l, 0, 0, 0);
}

static void led_green(int l) { board_led_set_rgb15(l, 0, 40, 0); }
static void led_red(int l)   { board_led_set_rgb15(l, 63, 0, 0); }
static void led_blue(int l)  { board_led_set_rgb15(l, 0, 0, 50); }

/* Busy-wait that keeps the LED PWM and the clock running. */
static void wait_ms(uint32_t ms) {
    uint32_t end = ms_now() + ms;
    while ((int32_t)(ms_now() - end) < 0) board_led_pwm_tick();
}

/* ── VBUS (logged only: the role switch doesn't depend on it) ───────────────── */

#define USB1_VBUS_DETECT_STAT (*(volatile uint32_t *)0x400D81C0u) /* bit3 VBUS_VALID, bit1 BVALID */
#define USB1_CHRG_DETECT_SET  (*(volatile uint32_t *)0x400D81B4u)

static uint32_t vbus_raw(void) {
    /* analog detector bits, then OTGSC ID / AVV / ASV / BSV (not its free-running 1 ms toggle) */
    return (USB1_VBUS_DETECT_STAT & 0xFu) | ((USB1_OTGSC & 0x0F00u) << 8);
}

/* ── EHCI host (USB1, full-speed root port, async schedule with one queue head) ── */

typedef struct {
    volatile uint32_t next, alt, token, buf[5];
} qtd_t;

typedef struct {
    volatile uint32_t link, ep_char, ep_cap, cur;
    qtd_t overlay;
    uint32_t pad[4];
} qh_t;

static qh_t    g_qh            __attribute__((section(".usbdma"), aligned(64)));
static qtd_t   g_qtd[3]        __attribute__((section(".usbdma"), aligned(32))); /* control: setup, data, status */
static qtd_t   g_qtd_in        __attribute__((section(".usbdma"), aligned(32))); /* MIDI IN */
static uint8_t g_setup[8]      __attribute__((section(".usbdma"), aligned(32)));
static uint8_t g_hbuf[512]     __attribute__((section(".usbdma"), aligned(512))); /* control data */
static uint8_t g_inbuf[64]     __attribute__((section(".usbdma"), aligned(64)));  /* MIDI IN data */

#define TOK_ACTIVE  (1u << 7)
#define TOK_HALTED  (1u << 6)
#define TOK_ERRMASK 0x7Cu /* halted, buffer error, babble, transaction error, missed micro-frame */
#define PID_OUT   0u
#define PID_IN    1u
#define PID_SETUP 2u
#define QTD_T     1u

/* Hub class (USB 2.0 ch. 11): port status bits and port features. */
#define HUB_PS_CONNECTION (1u << 0)
#define HUB_PS_ENABLE     (1u << 1)
#define HUB_PS_LOW_SPEED  (1u << 9)
#define HUB_PC_RESET      (1u << 20) /* wPortChange (high half) bit 4 */
#define HUB_F_PORT_RESET  4u
#define HUB_F_PORT_POWER  8u
#define HUB_F_C_CONNECTION 16u /* C_PORT_CONNECTION .. C_PORT_RESET are 16..20 */
#define HUB_F_C_RESET     20u
#define HUB_MAX_PORTS     7u

/* One device on the bus. speed: PORTSC1 PSPD encoding (0 full, 1 low, 2 high). */
typedef struct {
    uint8_t  addr, speed;
    uint16_t mps0;
} udev_t;

static uint32_t portsc_rw(void) {
    /* PORTSC1 with the write-1-to-clear change bits masked, for read-modify-write. */
    return USB1_PORTSC1 & ~(USB_PORTSC1_CSC | USB_PORTSC1_PEC | USB_PORTSC1_OCC);
}

static void async_enable(int on) {
    if (on) {
        USB1_USBCMD |= USB_USBCMD_ASE;
    } else {
        USB1_USBCMD &= ~USB_USBCMD_ASE;
    }
    uint32_t end = ms_now() + 20u;
    while (((USB1_USBSTS & USB_USBSTS_AS) != 0u) != (on != 0) && (int32_t)(ms_now() - end) < 0) {}
}

static void qtd_fill(qtd_t *q, uint32_t pid, int toggle, void *buf, uint32_t len, qtd_t *next) {
    q->next = next ? (uint32_t)next : QTD_T;
    q->alt = QTD_T;
    q->token = ((uint32_t)toggle << 31) | (len << 16) | (3u << 10) | (pid << 8) | TOK_ACTIVE;
    uint32_t a = (uint32_t)buf;
    q->buf[0] = a;
    for (int i = 1; i < 5; i++) q->buf[i] = (a & ~0xFFFu) + 0x1000u * (uint32_t)i;
}

/* Points the queue head at `first` for endpoint `ep` of `d` (async schedule paused meanwhile).
 * `first` may already be complete: the controller then skips it and the caller sees it done.
 * Data toggles come from the qTDs (DTC), so re-arming a pending qTD keeps its toggle. */
static void qh_start(const udev_t *d, uint8_t ep, uint16_t mps, int control, qtd_t *first) {
    async_enable(0);
    g_qh.link = (uint32_t)&g_qh | 2u; /* Typ = QH, loops on itself */
    g_qh.ep_char = d->addr | ((uint32_t)ep << 8) | ((uint32_t)d->speed << 12) | (1u << 14) /* DTC */ |
                   (1u << 15) /* H */ | ((uint32_t)mps << 16) | ((control && d->speed != 2u) ? (1u << 27) : 0u);
    g_qh.ep_cap = 1u << 30;
    g_qh.cur = 0;
    g_qh.overlay.next = (uint32_t)first;
    g_qh.overlay.alt = QTD_T;
    g_qh.overlay.token = 0;
    for (int i = 0; i < 5; i++) g_qh.overlay.buf[i] = 0;
    __asm__ volatile("dsb" ::: "memory");
    USB1_ASYNCLISTADDR = (uint32_t)&g_qh;
    async_enable(1);
}

static void log_fail(uint32_t stage, uint32_t a, uint32_t b, uint32_t c) {
    uint32_t v[5] = { stage, a, b, c, USB1_PORTSC1 };
    log_add(L_FAIL, v, sizeof(v));
}

/* Control transfer to `d`. Returns bytes received (IN) / 0 (OUT), or -1 with the failing tokens logged. */
static int control(const udev_t *d, uint8_t bmReq, uint8_t bReq, uint16_t wValue, uint16_t wIndex,
                   uint16_t wLength, uint8_t stage) {
    if (wLength > sizeof(g_hbuf)) wLength = sizeof(g_hbuf);
    const int in = (bmReq & 0x80u) != 0u;
    g_setup[0] = bmReq; g_setup[1] = bReq;
    g_setup[2] = (uint8_t)wValue; g_setup[3] = (uint8_t)(wValue >> 8);
    g_setup[4] = (uint8_t)wIndex; g_setup[5] = (uint8_t)(wIndex >> 8);
    g_setup[6] = (uint8_t)wLength; g_setup[7] = (uint8_t)(wLength >> 8);
    qtd_t *status = &g_qtd[2];
    qtd_fill(&g_qtd[0], PID_SETUP, 0, g_setup, 8, wLength ? &g_qtd[1] : status);
    if (wLength) qtd_fill(&g_qtd[1], in ? PID_IN : PID_OUT, 1, g_hbuf, wLength, status);
    qtd_fill(status, in ? PID_OUT : PID_IN, 1, g_hbuf, 0, 0);
    status->token |= 1u << 15; /* IOC */
    qh_start(d, 0, d->mps0, 1, &g_qtd[0]);

    uint32_t end = ms_now() + 500u;
    for (;;) {
        board_led_pwm_tick();
        uint32_t t0 = g_qtd[0].token, t1 = wLength ? g_qtd[1].token : 0u, t2 = status->token;
        if (((t0 | t1 | t2) & TOK_ERRMASK) || (int32_t)(ms_now() - end) >= 0) {
            async_enable(0);
            log_fail(stage, t0, t1, t2);
            return -1;
        }
        if (!(t2 & TOK_ACTIVE)) break;
    }
    async_enable(0);
    if (!in || !wLength) return 0;
    uint32_t rem = (g_qtd[1].token >> 16) & 0x7FFFu;
    return (int)(wLength - rem);
}

typedef struct {
    uint8_t  config_value;
    uint8_t  iface;
    uint8_t  ep_in;     /* 0 = none found */
    uint16_t mps_in;
} midi_if_t;

/* Finds a USB-MIDI streaming interface (class 1, subclass 3) and its bulk IN endpoint. */
static int find_midi(const uint8_t *cfg, int n, midi_if_t *m) {
    memset(m, 0, sizeof(*m));
    if (n < 9) return 0;
    m->config_value = cfg[5];
    int in_midi = 0;
    for (int i = 0; i + 2 <= n && cfg[i] >= 2; i += cfg[i]) {
        uint8_t type = cfg[i + 1];
        if (type == 4 && i + 7 <= n) { /* interface */
            in_midi = cfg[i + 5] == 1 && cfg[i + 6] == 3;
            if (in_midi) m->iface = cfg[i + 2];
        } else if (type == 5 && in_midi && i + 6 <= n) { /* endpoint */
            uint8_t addr = cfg[i + 2], attr = cfg[i + 3];
            if ((addr & 0x80u) && (attr & 3u) == 2u && !m->ep_in) {
                m->ep_in = addr & 0x0Fu;
                m->mps_in = (uint16_t)(cfg[i + 4] | (cfg[i + 5] << 8));
            }
        }
    }
    return m->ep_in != 0;
}

static void host_hw_start(void) {
    USB1_USBCMD &= ~USB_USBCMD_RS;
    wait_ms(5);
    USB1_USBCMD = USB_USBCMD_RST;
    while (USB1_USBCMD & USB_USBCMD_RST) {}
    USBPHY1_CTRL_SET = 1u << 31; /* SFTRST */
    wait_ms(1);
    USBPHY1_CTRL_CLR = (1u << 31) | (1u << 30);
    USBPHY1_PWD = 0;
    USB1_CHRG_DETECT_SET = (1u << 20) | (1u << 19); /* charger detection off (EN_B, CHK_CHRG_B) */
    USBPHY1_DEBUG = (USBPHY1_DEBUG & ~0x3Cu) | (3u << 4) | (3u << 2); /* 15 kOhm host pull-downs on D+ / D- */
    USB1_USBMODE = USB_USBMODE_CM(3); /* host */
    USB1_PORTSC1 = portsc_rw() | USB_PORTSC1_PFSC | USB_PORTSC1_PP;
    g_qh.link = (uint32_t)&g_qh | 2u;
    g_qh.ep_char = 1u << 15;
    g_qh.overlay.next = QTD_T;
    g_qh.overlay.alt = QTD_T;
    g_qh.overlay.token = 0;
    USB1_ASYNCLISTADDR = (uint32_t)&g_qh;
    USB1_USBCMD = USB_USBCMD_ITC(0) | USB_USBCMD_RS;
}

static void host_hw_stop(void) {
    async_enable(0);
    USB1_PORTSC1 = portsc_rw() & ~USB_PORTSC1_PP;
    USB1_USBCMD &= ~USB_USBCMD_RS;
    wait_ms(5);
    USBPHY1_DEBUG &= ~0x3Cu; /* pull-downs back under controller control */
}

static int port_connected(void) {
    return (USB1_PORTSC1 & USB_PORTSC1_CCS) != 0u;
}

/* ── Hub requests ── */

static int hub_port_status(const udev_t *hub, uint8_t port, uint32_t *st) {
    if (control(hub, 0xA3, 0 /* GET_STATUS */, 0, port, 4, 13) < 4) return -1;
    *st = (uint32_t)g_hbuf[0] | ((uint32_t)g_hbuf[1] << 8) | ((uint32_t)g_hbuf[2] << 16) | ((uint32_t)g_hbuf[3] << 24);
    return 0;
}

static int hub_port_feature(const udev_t *hub, int set, uint16_t feature, uint8_t port, uint8_t stage) {
    return control(hub, 0x23, set ? 3 /* SET_FEATURE */ : 1 /* CLEAR_FEATURE */, feature, port, 0, stage);
}

/* ── Enumeration ── */

static uint8_t g_cfg[512];
static uint8_t g_next_addr; /* next free USB address (1..127), reset per host session */

/* Enumerates the device that just left reset at address 0: gives it the next free address and
 * reads (and logs) its descriptors, the configuration into g_cfg. Returns the configuration
 * length, or -1. */
static int enumerate(udev_t *d, uint8_t *dev_class) {
    if (g_next_addr > 127u) return -1;
    uint8_t addr = g_next_addr++;
    d->addr = 0;
    d->mps0 = 8;
    int n = control(d, 0x80, 6, 0x0100, 0, 8, 3); /* GET_DESCRIPTOR(device), first 8 bytes */
    if (n < 8) return -1;
    log_add(L_DEV_DESC8, g_hbuf, (uint32_t)n);
    d->mps0 = g_hbuf[7] ? g_hbuf[7] : 8;

    if (control(d, 0x00, 5, addr, 0, 0, 4) < 0) return -1; /* SET_ADDRESS */
    d->addr = addr;
    log_add(L_SET_ADDRESS, &addr, 1);
    wait_ms(10);

    n = control(d, 0x80, 6, 0x0100, 0, 18, 5);
    if (n < 18) return -1;
    log_add(L_DEV_DESC, g_hbuf, (uint32_t)n);
    *dev_class = g_hbuf[4];
    uint8_t i_product = g_hbuf[15];

    n = control(d, 0x80, 6, 0x0200, 0, 9, 6);
    if (n < 9) return -1;
    uint16_t total = (uint16_t)(g_hbuf[2] | (g_hbuf[3] << 8));
    if (total > sizeof(g_cfg)) total = sizeof(g_cfg);
    n = control(d, 0x80, 6, 0x0200, 0, total, 6);
    if (n < 9) return -1;
    memcpy(g_cfg, g_hbuf, (uint32_t)n);
    log_add(L_CONFIG_DESC, g_cfg, (uint32_t)n); /* first 255 bytes */
    if (n >= 15 && g_cfg[9 + 5] == 9u) *dev_class = 9u; /* hub declared at interface level only */

    if (i_product) {
        int s = control(d, 0x80, 6, (uint16_t)(0x0300 | i_product), 0x0409, 64, 7);
        if (s > 2) log_add(L_PRODUCT, g_hbuf + 2, (uint32_t)(s - 2));
    }
    return n;
}

/* ── MIDI ── */

/* Reads MIDI packets until the device is unplugged (from the pedal, or from `hub` port `port`). */
static void read_midi(const udev_t *d, const midi_if_t *m, const udev_t *hub, uint8_t port) {
    int toggle = 0;
    uint32_t count = 0, flash_until = 0, next_hub_check = ms_now() + 100u;
    uint16_t mps = m->mps_in > sizeof(g_inbuf) ? (uint16_t)sizeof(g_inbuf) : m->mps_in;
    qtd_fill(&g_qtd_in, PID_IN, toggle, g_inbuf, mps, 0);
    qh_start(d, m->ep_in, mps, 0, &g_qtd_in);
    for (;;) {
        board_led_pwm_tick();
        uint32_t now = ms_now();
        if (flash_until && (int32_t)(now - flash_until) >= 0) {
            board_led_set_rgb15(LED_ALT, 0, 0, 0);
            flash_until = 0;
        }
        if (!port_connected()) {
            async_enable(0);
            if (hub) log_u32s(L_HUB_CHILD_GONE, port | ((uint32_t)hub->addr << 8), count);
            else log_u32s(L_DISCONNECT, USB1_PORTSC1, count);
            return;
        }
        uint32_t tok = g_qtd_in.token;
        if (tok & TOK_ERRMASK) {
            async_enable(0);
            log_fail(9, tok, 0, 0);
            led_red(LED_ALT);
            return; /* the caller waits for the unplug */
        }
        if (!(tok & TOK_ACTIVE)) {
            async_enable(0);
            uint32_t got = mps - ((tok >> 16) & 0x7FFFu);
            toggle ^= 1;
            for (uint32_t i = 0; i + 4u <= got; i += 4u) {
                if (g_inbuf[i] == 0 && g_inbuf[i + 1] == 0) continue; /* padding */
                count++;
                if (count <= 200u) log_add(L_MIDI_PKT, &g_inbuf[i], 4);
                board_led_set_rgb15(LED_ALT, 40, 63, 40);
                flash_until = ms_now() + 80u;
            }
            qtd_fill(&g_qtd_in, PID_IN, toggle, g_inbuf, mps, 0);
            qh_start(d, m->ep_in, mps, 0, &g_qtd_in);
            continue;
        }
        if (hub && (int32_t)(now - next_hub_check) >= 0) {
            /* Behind a hub the root port can't see the unplug: ask the hub (the IN stays pending). */
            next_hub_check = now + 100u;
            uint32_t st;
            if (hub_port_status(hub, port, &st) < 0 || !(st & HUB_PS_CONNECTION)) {
                log_u32s(L_HUB_CHILD_GONE, port | ((uint32_t)hub->addr << 8), count);
                return;
            }
            qh_start(d, m->ep_in, mps, 0, &g_qtd_in);
        }
    }
}

/* Configures the USB-MIDI interface of `d` (configuration in g_cfg) and reads it until unplugged. */
static void midi_session(const udev_t *d, int n, const udev_t *hub, uint8_t port) {
    midi_if_t m;
    if (!find_midi(g_cfg, n, &m)) {
        log_fail(8, (uint32_t)n, 0, 0);
        led_red(LED_TREB);
        return;
    }
    log_add(L_MIDI_IFACE, &m, sizeof(m));
    if (control(d, 0x00, 9, m.config_value, 0, 0, 17) < 0) { led_red(LED_TREB); return; } /* SET_CONFIGURATION */
    log_add(L_CONFIGURED, 0, 0);
    led_green(LED_TREB);
    read_midi(d, &m, hub, port);
}

/* ── Hub ── */

#define HUB_MAX_DEPTH 5u /* USB 2.0: at most five hubs between the host and a device */

static int hub_session(const udev_t *hub, uint32_t depth);

/* Log tag for a hub port: port number in the low byte, the hub's address above it. */
static uint32_t hp(const udev_t *hub, uint8_t port) {
    return port | ((uint32_t)hub->addr << 8);
}

/* A device appeared on `port` of `hub` (which sits `depth` hubs deep): reset it, enumerate it, read
 * MIDI from it, or serve it as a hub, until it is unplugged. Returns 1 if a nested hub gave up. */
static int hub_child(const udev_t *hub, uint8_t port, uint32_t depth) {
    wait_ms(100); /* connect debounce */
    if (hub_port_feature(hub, 1, HUB_F_PORT_RESET, port, 14) < 0) { led_red(LED_MID); return 0; }
    uint32_t st = 0, end = ms_now() + 500u;
    do {
        wait_ms(10);
        if (hub_port_status(hub, port, &st) < 0) { led_red(LED_MID); return 0; }
    } while (!(st & HUB_PC_RESET) && (int32_t)(ms_now() - end) < 0);
    hub_port_feature(hub, 0, HUB_F_C_RESET, port, 14);
    wait_ms(20); /* reset recovery */
    log_u32s(L_HUB_PORT, hp(hub, port), st);
    if (!(st & HUB_PS_ENABLE)) { log_fail(14, hp(hub, port), st, 0); led_red(LED_MID); return 0; }
    if (st & HUB_PS_LOW_SPEED) { log_fail(15, hp(hub, port), st, 0); led_red(LED_MID); return 0; }

    udev_t d = { 0, 0 /* full speed, like the root port */, 8 };
    uint8_t cls = 0;
    int n = enumerate(&d, &cls);
    if (n < 0) { led_red(LED_MID); return 0; }
    if (cls == 9u) {
        if (depth + 1u > HUB_MAX_DEPTH) { log_fail(16, hp(hub, port), 0, 0); led_red(LED_MID); return 0; }
        return hub_session(&d, depth + 1u);
    }
    led_green(LED_MID);
    midi_session(&d, n, hub, port);
    return 0;
}

/* Sets up the hub (configuration in g_cfg, `depth` = 1 for a hub on the pedal's port) and serves
 * its ports until it is unplugged. Returns 1 if it gave up because nothing usable was plugged into
 * it for 120 s. */
static int hub_session(const udev_t *hub, uint32_t depth) {
    if (control(hub, 0x00, 9, g_cfg[5], 0, 0, 10) < 0) { led_red(LED_MID); return 0; } /* SET_CONFIGURATION */
    int r = control(hub, 0xA0, 6, 0x2900, 0, 9, 11); /* GET_DESCRIPTOR(hub) */
    if (r < 7) { led_red(LED_MID); return 0; }
    log_add(L_HUB, g_hbuf, (uint32_t)r);
    uint8_t nports = g_hbuf[2] > HUB_MAX_PORTS ? (uint8_t)HUB_MAX_PORTS : g_hbuf[2];
    uint32_t power_good_ms = 2u * g_hbuf[5];
    for (uint8_t p = 1; p <= nports; p++) {
        if (hub_port_feature(hub, 1, HUB_F_PORT_POWER, p, 12) < 0) { led_red(LED_MID); return 0; }
    }
    wait_ms(power_good_ms + 100u);
    led_blue(LED_MID);

    uint32_t last[HUB_MAX_PORTS + 1];
    uint8_t  served[HUB_MAX_PORTS + 1];
    for (uint32_t p = 0; p <= HUB_MAX_PORTS; p++) { last[p] = 0xFFFFFFFFu; served[p] = 0; }
    uint32_t give_up = ms_now() + 120000u;
    while (port_connected()) {
        for (uint8_t p = 1; p <= nports && port_connected(); p++) {
            uint32_t st;
            if (hub_port_status(hub, p, &st) < 0) return 0;
            if (st != last[p]) {
                log_u32s(L_HUB_PORT, hp(hub, p), st);
                last[p] = st;
            }
            for (uint32_t b = 0; b < 5u; b++) {
                if (st & (1u << (16u + b))) hub_port_feature(hub, 0, (uint16_t)(HUB_F_C_CONNECTION + b), p, 12);
            }
            if (!(st & HUB_PS_CONNECTION)) {
                if (served[p]) { /* it was unplugged from the hub: ready for the next one */
                    served[p] = 0;
                    led_blue(LED_MID);
                    board_led_set_rgb15(LED_TREB, 0, 0, 0);
                }
                continue;
            }
            if (served[p]) continue;
            served[p] = 1;
            if (hub_child(hub, p, depth)) return 1;
            led_blue(LED_MID);
            last[p] = 0xFFFFFFFFu;
            give_up = ms_now() + 120000u;
        }
        if ((int32_t)(ms_now() - give_up) >= 0) {
            log_u32s(L_NO_DEVICE, USB1_PORTSC1, vbus_raw());
            return 1;
        }
        wait_ms(50);
    }
    return 0;
}

/* ── Host session ── */

/* One host-mode session: wait for a device (or hub), enumerate it, read MIDI until it is unplugged. */
static void host_session(void) {
    leds_off();
    host_hw_start();
    log_u32s(L_HOST_ON, USB1_PORTSC1, vbus_raw());
    led_blue(LED_BASS);

    uint32_t last_vbus = vbus_raw();
    uint32_t give_up = ms_now() + 120000u;
    uint32_t ps = 0;
    for (int attempt = 0;; attempt++) {
        while (!port_connected()) {
            board_led_pwm_tick();
            uint32_t v = vbus_raw();
            if (v != last_vbus) {
                log_u32s(L_VBUS, v, USB1_PORTSC1);
                last_vbus = v;
            }
            if ((int32_t)(ms_now() - give_up) >= 0) {
                log_u32s(L_NO_DEVICE, USB1_PORTSC1, v);
                host_hw_stop();
                return;
            }
        }
        wait_ms(100); /* connect debounce */
        if (!port_connected()) continue; /* contact bounce while plugging in */
        log_u32s(L_CONNECT, USB1_PORTSC1, vbus_raw());
        led_green(LED_BASS);

        USB1_PORTSC1 = portsc_rw() | USB_PORTSC1_PR;
        uint32_t end = ms_now() + 200u;
        while ((USB1_PORTSC1 & USB_PORTSC1_PR) && (int32_t)(ms_now() - end) < 0) board_led_pwm_tick();
        wait_ms(20);
        ps = USB1_PORTSC1;
        log_u32s(L_RESET_DONE, ps, (ps >> 26) & 3u);
        if (ps & USB_PORTSC1_PE) break;
        log_fail(2, 0, 0, 0);
        led_red(LED_BASS);
        if (attempt >= 4) goto wait_unplug;
        USB1_PORTSC1 = portsc_rw() | USB_PORTSC1_CSC; /* retry: the plug may still have been settling */
        wait_ms(300);
        led_blue(LED_BASS);
    }

    udev_t d = { 0, (uint8_t)((ps >> 26) & 3u), 8 };
    uint8_t cls = 0;
    g_next_addr = 1;
    int n = enumerate(&d, &cls);
    if (n < 0) { led_red(LED_MID); goto wait_unplug; }
    if (cls == 9u) {
        if (hub_session(&d, 1)) { host_hw_stop(); return; }
    } else {
        led_green(LED_MID);
        midi_session(&d, n, 0, 0);
        if (!port_connected()) { host_hw_stop(); return; } /* read_midi already logged the unplug */
    }

wait_unplug:
    while (port_connected()) { board_led_pwm_tick(); ms_now(); }
    log_u32s(L_DISCONNECT, USB1_PORTSC1, 0);
    host_hw_stop();
}

/* ── Device mode: SysEx commands from the PC ─────────────────────────────────── */

static uint8_t g_sx[64];
static int     g_sx_len, g_in_sx;
static volatile int g_go_host;
static volatile int g_go_sdp;

static int pack7(const uint8_t *src, int n, uint8_t *dst) {
    int out = 0;
    for (int i = 0; i < n; i += 7) {
        int grp = (n - i) > 7 ? 7 : (n - i);
        uint8_t msbs = 0;
        for (int k = 0; k < grp; k++) if (src[i + k] & 0x80u) msbs |= (uint8_t)(1u << k);
        dst[out++] = msbs;
        for (int k = 0; k < grp; k++) dst[out++] = src[i + k] & 0x7Fu;
    }
    return out;
}

static void handle_sysex(const uint8_t *b, int len) {
    if (len < 6 || b[0] != 0xF0u || b[1] != 0x7Du || b[2] != 0x4Eu || b[3] != 0x32u) return;
    uint8_t cmd = b[4];
    if (cmd == 0x01u) {
        uint8_t r[] = { 0xF0, 0x7D, 0x4E, 0x32, 0x41, 'U', 'H',
                        (uint8_t)(g_log_len & 0x7Fu), (uint8_t)((g_log_len >> 7) & 0x7Fu), 0xF7 };
        usb_midi_send_sysex(r, sizeof(r));
    } else if (cmd == 0x60u && len >= 7) {
        uint32_t chunk = b[5] & 0x7Fu, off = chunk * 112u;
        uint32_t n = (off < g_log_len) ? g_log_len - off : 0u;
        if (n > 112u) n = 112u;
        uint8_t r[8 + 130];
        int o = 0;
        r[o++] = 0xF0; r[o++] = 0x7D; r[o++] = 0x4E; r[o++] = 0x32; r[o++] = 0x61; r[o++] = (uint8_t)chunk;
        o += pack7(&g_log[off], (int)n, &r[o]);
        r[o++] = 0xF7;
        usb_midi_send_sysex(r, o);
    } else if (cmd == 0x62u) {
        g_log_len = 0;
        uint8_t r[] = { 0xF0, 0x7D, 0x4E, 0x32, 0x62, 0xF7 };
        usb_midi_send_sysex(r, sizeof(r));
    } else if (cmd == 0x63u) {
        g_go_host = 1;
    } else if (cmd == 0x7Fu && len >= 9 && b[5] == 'S' && b[6] == 'D' && b[7] == 'P') {
        g_go_sdp = 1;
    }
}

static void on_midi_rx(uint8_t cin, uint8_t b0, uint8_t b1, uint8_t b2) {
    uint8_t bytes[3] = { b0, b1, b2 };
    int n = (cin == 0x04u || cin == 0x07u) ? 3 : (cin == 0x06u) ? 2 : (cin == 0x05u) ? 1 : 0;
    if (!n) return;
    for (int i = 0; i < n; i++) {
        if (bytes[i] == 0xF0u) { g_in_sx = 1; g_sx_len = 0; }
        if (!g_in_sx) continue;
        if (g_sx_len < (int)sizeof(g_sx)) g_sx[g_sx_len++] = bytes[i];
        if (bytes[i] == 0xF7u) {
            g_in_sx = 0;
            handle_sysex(g_sx, g_sx_len);
        }
    }
}

static void audio_rx(const int16_t *in, int frames) { (void)in; (void)frames; }
static void audio_tx(int16_t *out, int frames) { memset(out, 0, (size_t)frames * 4u); }

/* Device mode until the PC asks for host mode (SysEx 0x63) or goes away after having configured us
 * (no start-of-frame for 1.5 s). */
static void device_session(void) {
    leds_off();
    usb_dev_init(audio_rx, audio_tx, on_midi_rx);
    board_led_set_rgb15(LED_ALT, 0, 12, 0);
    int was_configured = 0;
    uint32_t last_frindex = USB1_FRINDEX, last_sof_ms = ms_now();
    g_go_host = 0;
    for (;;) {
        usb_dev_poll();
        board_led_pwm_tick();
        uint32_t now = ms_now();
        if (!was_configured && usb_dev_stats()->configured) {
            was_configured = 1;
            log_u32s(L_DEV_CONFIGURED, vbus_raw(), 0);
            board_led_set_rgb15(LED_ALT, 0, 30, 0);
        }
        uint32_t f = USB1_FRINDEX;
        if (f != last_frindex) {
            last_frindex = f;
            last_sof_ms = now;
        }
        if (g_go_sdp) {
            usb_midi_flush_tx(20);
            board_reboot_to_sdp();
        }
        if (g_go_host) {
            usb_midi_flush_tx(20);
            log_u32s(L_TO_HOST, 1, vbus_raw()); /* 1 = asked by the PC */
            return;
        }
        if (was_configured && now - last_sof_ms > 1500u) {
            log_u32s(L_TO_HOST, 2, vbus_raw()); /* 2 = the PC went away */
            return;
        }
    }
}

void test_main(void) {
    board_init_clocks_600mhz();
    board_init_io();
    g_ms_last_cyc = board_cycles();
    log_u32s(L_BOOT, vbus_raw(), 0);
    for (;;) {
        device_session();
        host_session();
        log_u32s(L_TO_DEVICE, vbus_raw(), 0);
    }
}

/* Same start-up as the product firmware: FPU, FlexRAM 128 KB ITCM + 384 KB DTCM, stack, then C. */
__attribute__((section(".text.startup"), naked))
void _start(void) {
    __asm__ volatile(
        "ldr r0, =0xE000ED88\n"
        "ldr r1, [r0]\n"
        "orr r1, r1, #0x00F00000\n"
        "str r1, [r0]\n"
        "dsb\n"
        "isb\n"
        "ldr r0, =0x400AC044\n"
        "ldr r1, =0xFFAAAAAA\n"
        "str r1, [r0]\n"
        "ldr r0, =0x400AC040\n"
        "ldr r1, [r0]\n"
        "orr r1, r1, #0x07\n"
        "str r1, [r0]\n"
        "dsb\n"
        "isb\n"
        "ldr sp, =0x2005FF00\n"
        "bl test_start\n"
        "b .\n"
    );
}

void test_start(void) {
    uint32_t *dst = &__itcm_start, *src = &__itcm_lma;
    while (dst < &__itcm_end) *dst++ = *src++;
    dst = &__data_start; src = &__data_lma;
    while (dst < &__data_end) *dst++ = *src++;
    dst = &__bss_start;
    while (dst < &__bss_end) *dst++ = 0u;
    __asm__ volatile("dsb\nisb" ::: "memory");
    test_main();
}
