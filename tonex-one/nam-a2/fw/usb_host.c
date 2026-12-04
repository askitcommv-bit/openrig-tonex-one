/* OpenRig for ToneX One — USB host (USB1, full speed): USB-MIDI controllers on the pedal's port.
 *
 * Shape (see usb_host.h): polled, non-blocking, one control transfer at a time.
 *  - EHCI async schedule: a ring of queue heads. QH 0 is the address-0 pipe used while a new
 *    device is being enumerated (head of the reclamation list); every addressed device gets its
 *    own control QH; every MIDI IN/OUT endpoint and every hub's status-change endpoint gets one.
 *  - Data endpoints run on a ring of two qTDs each, re-armed in order. A qTD that is not active
 *    when the controller reaches it is re-read on its next visit, so re-arming needs no schedule
 *    stop. Control transfers use the same idea: each control QH ends on an inactive "dummy" qTD
 *    that becomes the next transfer's SETUP stage and is activated last.
 *  - Inputs are polled from the periodic schedule, like USB intends for interrupt endpoints: MIDI IN
 *    once per 1 ms frame, hub status every 8 ms (on a full-speed bus a bulk IN token is the same
 *    as an interrupt one, so bulk MIDI endpoints are polled this way too). The async schedule only
 *    carries control transfers and LED output, and is idle when there is nothing to send, so the
 *    bus carries a few transactions per millisecond instead of nonstop NAKed polling.
 *  - The schedules are paused only to add or remove queue heads (device attach / detach).
 *  - Hubs: configured, ports powered; their status-change endpoint flags ports to check; ports are
 *    reset and their devices enumerated one at a time. Nested up to five hubs deep. Low-speed
 *    devices behind a hub are not supported (a full-speed root port would need PRE preambles).
 *  - Work that needs control transfers (attach, port changes, enumeration) is one job at a time.
 *
 * DMA structures live in DTCM: uncached, and reachable by the USB controller through the
 * Cortex-M7 AHB slave port. */

#include "usb_host.h"
#include "board.h"
#include "../deps/imxrt.h"
#include <stddef.h>

extern void *memcpy(void *dst, const void *src, size_t n);
extern void *memset(void *dst, int c, size_t n);

/* ── Sizes ── */

#define N_DEV   8u                    /* addressed devices (USB address = table index 1..8) */
#define N_HUB   4u
#define N_MIDI  USB_HOST_MAX_MIDI
#define N_QH    (1u + N_DEV + 2u * N_MIDI + N_HUB)
#define N_QTD   48u
#define HUB_MAX_PORTS  7u
#define HUB_MAX_DEPTH  5u             /* USB 2.0: at most five hubs between host and device */
#define CTL_BUF_LEN    512u
#define TXQ_LEN        32u            /* MIDI events queued per device (power of two) */
#define NONE           0xFFu

/* ── EHCI structures ── */

typedef struct {
    volatile uint32_t next, alt, token, buf[5];
} qtd_t;

typedef struct {
    volatile uint32_t link, ep_char, ep_cap, cur;
    qtd_t overlay;
    uint32_t pad[4];
} qh_t;

#define T_BIT       1u
#define TOK_ACTIVE  (1u << 7)
#define TOK_ERRMASK 0x7Cu /* halted, buffer error, babble, transaction error, missed micro-frame */
#define TOK_IOC     (1u << 15)
#define TOK_CERR3   (3u << 10)
#define PID_OUT     0u
#define PID_IN      1u
#define PID_SETUP   2u

static qh_t    g_qh[N_QH]                 __attribute__((aligned(64)));
static qtd_t   g_qtd[N_QTD]               __attribute__((aligned(32)));
static uint8_t g_setup[8]                 __attribute__((aligned(32)));
static uint8_t g_ctl_buf[CTL_BUF_LEN]     __attribute__((aligned(32)));
static uint8_t g_in_buf[N_MIDI][2][64]    __attribute__((aligned(32)));
static uint8_t g_out_buf[N_MIDI][2][64]   __attribute__((aligned(32)));
static uint8_t g_hub_buf[N_HUB][2][8]     __attribute__((aligned(32)));

static uint8_t g_qh_used[N_QH];
static uint8_t g_qh_sched[N_QH];   /* 0 async, 1 periodic every frame, 2 periodic every 8 frames */

/* Periodic frame list: 8 entries (1 ms each at full speed), 4 KB aligned as EHCI requires. */
#define FRAME_LIST_LEN 8u
static volatile uint32_t g_frame_list[FRAME_LIST_LEN] __attribute__((aligned(4096)));
static uint8_t g_qtd_used[N_QTD];

/* ── State ── */

enum { K_FREE = 0, K_OTHER, K_HUB, K_MIDI };

typedef struct {
    uint8_t kind, speed, parent, port, depth, mps0;
    uint8_t qh, dummy;      /* control QH and its trailing dummy qTD */
    uint8_t sub;            /* hub or MIDI table index */
} udev_t;

typedef struct {
    uint8_t dev, ep, mps, qh, q[2], next, dead;
    uint8_t nports, pending, force, served, status_pending;
    uint16_t power_ms;
} hub_t;

typedef struct {
    uint8_t  dev, ep_in, ep_out, qh_in, qh_out, qin[2], qout[2], in_next, out_next, dead;
    uint16_t mps_in, mps_out;
    uint32_t txq[TXQ_LEN];
    uint8_t  txh, txt;
} midi_t;

static udev_t g_dev[N_DEV + 1u];  /* [0] = address 0 while enumerating */
static hub_t  g_hub[N_HUB];
static midi_t g_midi[N_MIDI];
static uint8_t g_hub_used[N_HUB], g_midi_used[N_MIDI];

static int                g_on;
static usb_host_midi_cb_t g_cb;
static usb_host_info_t    g_info;
static uint32_t           g_generation;

static uint32_t g_ms, g_ms_cyc, g_ms_rem;
static uint32_t now_ms(void) {
    uint32_t c = board_cycles();
    g_ms_rem += c - g_ms_cyc;
    g_ms_cyc = c;
    g_ms += g_ms_rem / 600000u;
    g_ms_rem %= 600000u;
    return g_ms;
}
static int elapsed(uint32_t since, uint32_t ms) { return (int32_t)(now_ms() - since) >= (int32_t)ms; }

/* ── Pools and the async ring ── */

static uint8_t qtd_alloc(void) {
    for (uint8_t i = 0; i < N_QTD; i++) {
        if (!g_qtd_used[i]) {
            g_qtd_used[i] = 1u;
            qtd_t *q = &g_qtd[i];
            q->next = T_BIT; q->alt = T_BIT; q->token = 0;
            return i;
        }
    }
    return NONE;
}
static void qtd_free(uint8_t i) { if (i != NONE) g_qtd_used[i] = 0u; }

static void qtd_set(qtd_t *q, uint32_t pid, uint32_t toggle, const void *buf, uint32_t len, uint32_t next) {
    uint32_t a = (uint32_t)buf;
    q->next = next;
    q->alt = T_BIT;
    q->buf[0] = a;
    for (int k = 1; k < 5; k++) q->buf[k] = (a & ~0xFFFu) + 0x1000u * (uint32_t)k;
    __asm__ volatile("dsb" ::: "memory");
    q->token = (toggle << 31) | (len << 16) | TOK_CERR3 | (pid << 8) | TOK_ACTIVE; /* activation last */
    __asm__ volatile("dsb" ::: "memory");
}

/* Both schedules on or off (async + periodic), waiting until the controller follows (<= 2 ms). */
static void async_set(int on) {
    const uint32_t en = USB_USBCMD_ASE | USB_USBCMD_PSE, st = USB_USBSTS_AS | USB_USBSTS_PS;
    if (on) USB1_USBCMD |= en; else USB1_USBCMD &= ~en;
    uint32_t start = board_cycles();
    while ((USB1_USBSTS & st) != (on ? st : 0u) && board_cycles() - start < 1200000u) {}
}

/* Nesting pause of the async schedule (adding/removing queue heads, aborting a transfer). */
static uint8_t g_pause;
static void async_pause(void)  { if (g_pause++ == 0u) async_set(0); }
static void async_resume(void) { if (g_pause && --g_pause == 0u) async_set(1); }

/* Relinks every used queue head: async ones into the ring behind QH 0; periodic ones into the
 * frame list (every-8-frames QHs first in frame 0, then the every-frame chain shared by all frames).
 * Call with the schedules paused. */
static void ring_rebuild(void) {
    uint8_t prev = 0;
    for (uint8_t i = 1; i < N_QH; i++) {
        if (g_qh_used[i] && !g_qh_sched[i]) {
            g_qh[prev].link = (uint32_t)&g_qh[i] | 2u;
            prev = i;
        }
    }
    g_qh[prev].link = (uint32_t)&g_qh[0] | 2u;

    uint32_t every = T_BIT; /* head of the every-frame chain */
    for (int i = (int)N_QH - 1; i >= 1; i--) {
        if (g_qh_used[i] && g_qh_sched[i] == 1u) { g_qh[i].link = every; every = (uint32_t)&g_qh[i] | 2u; }
    }
    uint32_t frame0 = every;
    for (int i = (int)N_QH - 1; i >= 1; i--) {
        if (g_qh_used[i] && g_qh_sched[i] == 2u) { g_qh[i].link = frame0; frame0 = (uint32_t)&g_qh[i] | 2u; }
    }
    g_frame_list[0] = frame0;
    for (uint32_t f = 1; f < FRAME_LIST_LEN; f++) g_frame_list[f] = every;
    __asm__ volatile("dsb" ::: "memory");
}

static uint32_t ep_char(uint8_t addr, uint8_t ep, uint8_t speed, uint16_t mps, int control) {
    return addr | ((uint32_t)ep << 8) | ((uint32_t)speed << 12) | (control ? (1u << 14) /* DTC */ : 0u) |
           ((uint32_t)mps << 16) | ((control && speed != 2u) ? (1u << 27) : 0u);
}

/* Prepares a free queue head (not yet linked). `first` = qTD the overlay starts at. `sched`: 0 async,
 * 1 periodic every frame, 2 periodic every 8 frames. A periodic full-speed QH is programmed like a
 * split transaction for the controller's embedded transaction translator: start in micro-frame 0,
 * complete in 2..4. */
static uint8_t qh_alloc(uint32_t chr, uint8_t first, uint8_t sched) {
    for (uint8_t i = 1; i < N_QH; i++) {
        if (!g_qh_used[i]) {
            qh_t *h = &g_qh[i];
            memset((void *)h, 0, sizeof(*h));
            h->ep_char = chr;
            h->ep_cap = (1u << 30) | (sched ? (0x01u /* S-mask */ | (0x1Cu << 8) /* C-mask */) : 0u);
            g_qh_sched[i] = sched;
            h->overlay.next = (uint32_t)&g_qtd[first];
            h->overlay.alt = T_BIT;
            g_qh_used[i] = 1u;
            return i;
        }
    }
    return NONE;
}

/* ── Control transfers (one at a time) ── */

#define CTL_BUSY (-1)
#define CTL_ERR  (-2)

static struct {
    uint8_t  busy, dev, in, s, d, st;
    uint16_t len;
    uint32_t t0;
} g_ctl;

/* Ends the running control transfer. Aborting (failed or abandoned) parks its QH back on the
 * dummy qTD with the schedule paused, since the QH may be halted or still mid-chain. */
static void ctl_end(int abort) {
    if (!g_ctl.busy) return;
    udev_t *u = &g_dev[g_ctl.dev];
    if (abort && u->qh != NONE && u->dummy != NONE) {
        async_pause();
        qh_t *h = &g_qh[u->qh];
        h->overlay.token = 0;
        h->overlay.next = (uint32_t)&g_qtd[u->dummy];
        h->overlay.alt = T_BIT;
        h->cur = 0;
        async_resume();
    }
    qtd_free(g_ctl.s); qtd_free(g_ctl.d); qtd_free(g_ctl.st);
    g_ctl.busy = 0;
}

/* Starts the transfer on the first call, then polls it: CTL_BUSY, CTL_ERR, or bytes received. */
static int ctl_step(uint8_t dev, uint8_t bm, uint8_t req, uint16_t val, uint16_t idx, uint16_t len) {
    if (!g_ctl.busy) {
        udev_t *u = &g_dev[dev];
        if (len > CTL_BUF_LEN) len = CTL_BUF_LEN;
        uint8_t d = len ? qtd_alloc() : NONE, st = qtd_alloc(), nd = qtd_alloc();
        if ((len && d == NONE) || st == NONE || nd == NONE) { qtd_free(d); qtd_free(st); qtd_free(nd); return CTL_ERR; }
        int in = (bm & 0x80u) != 0u;
        g_setup[0] = bm; g_setup[1] = req;
        g_setup[2] = (uint8_t)val; g_setup[3] = (uint8_t)(val >> 8);
        g_setup[4] = (uint8_t)idx; g_setup[5] = (uint8_t)(idx >> 8);
        g_setup[6] = (uint8_t)len; g_setup[7] = (uint8_t)(len >> 8);
        qtd_set(&g_qtd[st], in ? PID_OUT : PID_IN, 1u, g_ctl_buf, 0, (uint32_t)&g_qtd[nd]);
        g_qtd[st].token |= TOK_IOC;
        if (len) qtd_set(&g_qtd[d], in ? PID_IN : PID_OUT, 1u, g_ctl_buf, len, (uint32_t)&g_qtd[st]);
        uint8_t s = u->dummy; /* the QH is parked on it: activating it starts the transfer */
        qtd_set(&g_qtd[s], PID_SETUP, 0u, g_setup, 8u, (uint32_t)&g_qtd[len ? d : st]);
        u->dummy = nd;
        g_ctl.busy = 1; g_ctl.dev = dev; g_ctl.in = (uint8_t)in; g_ctl.len = len;
        g_ctl.s = s; g_ctl.d = d; g_ctl.st = st; g_ctl.t0 = now_ms();
        return CTL_BUSY;
    }
    uint32_t ts = g_qtd[g_ctl.s].token, td = g_ctl.d != NONE ? g_qtd[g_ctl.d].token : 0u, tst = g_qtd[g_ctl.st].token;
    if (((ts | td | tst) & TOK_ERRMASK) || elapsed(g_ctl.t0, 500u)) {
        ctl_end(1);
        g_info.errors++;
        return CTL_ERR;
    }
    if (tst & TOK_ACTIVE) return CTL_BUSY;
    int got = (g_ctl.in && g_ctl.len) ? (int)(g_ctl.len - ((td >> 16) & 0x7FFFu)) : 0;
    ctl_end(0);
    return got;
}

/* ── Devices ── */

/* Gives device `i` (address i) its control QH. Pauses the schedule briefly. */
static int dev_pipe_create(uint8_t i) {
    udev_t *u = &g_dev[i];
    u->dummy = qtd_alloc();
    if (u->dummy == NONE) return 0;
    u->qh = qh_alloc(ep_char(i, 0, u->speed, u->mps0, 1), u->dummy, 0);
    if (u->qh == NONE) { qtd_free(u->dummy); return 0; }
    async_pause();
    ring_rebuild();
    async_resume();
    return 1;
}

static void midi_release(uint8_t mi) {
    midi_t *m = &g_midi[mi];
    if (m->qh_in != NONE) g_qh_used[m->qh_in] = 0u;
    if (m->qh_out != NONE) g_qh_used[m->qh_out] = 0u;
    for (int k = 0; k < 2; k++) { qtd_free(m->qin[k]); qtd_free(m->qout[k]); }
    g_midi_used[mi] = 0u;
}

static void hub_release(uint8_t hi) {
    hub_t *h = &g_hub[hi];
    if (h->qh != NONE) g_qh_used[h->qh] = 0u;
    qtd_free(h->q[0]); qtd_free(h->q[1]);
    g_hub_used[hi] = 0u;
}

static uint8_t g_job_dev; /* device the running job works on (aborted if it goes away) */
static void job_abort(void);

/* Marks device `i` and everything behind it free (call with the schedule paused). */
static void dev_free_tree(uint8_t i) {
    for (uint8_t c = 1; c <= N_DEV; c++) {
        if (g_dev[c].kind != K_FREE && g_dev[c].parent == i && c != i) dev_free_tree(c);
    }
    udev_t *u = &g_dev[i];
    if (u->kind == K_MIDI) midi_release(u->sub);
    if (u->kind == K_HUB) hub_release(u->sub);
    if (g_job_dev == i) job_abort();
    if (g_ctl.dev == i) ctl_end(1);
    if (u->qh != NONE) g_qh_used[u->qh] = 0u;
    qtd_free(u->dummy);
    memset(u, 0, sizeof(*u));
    u->qh = NONE; u->dummy = NONE; u->parent = NONE;
}

static void dev_remove(uint8_t i) {
    async_pause();
    dev_free_tree(i);
    ring_rebuild();
    async_resume();
}

static void recount(void) {
    uint8_t h = 0, m = 0;
    for (uint8_t i = 0; i < N_HUB; i++) h += g_hub_used[i];
    for (uint8_t i = 0; i < N_MIDI; i++) m += g_midi_used[i];
    g_info.hubs_now = h; g_info.midi_now = m;
}

/* Device on (`parent` hub, `port`), or NONE. parent NONE = the pedal's port. */
static uint8_t dev_at(uint8_t parent, uint8_t port) {
    for (uint8_t i = 1; i <= N_DEV; i++) {
        if (g_dev[i].kind != K_FREE && g_dev[i].parent == parent && g_dev[i].port == port) return i;
    }
    return NONE;
}

/* ── Data endpoints ── */

static void arm(uint8_t q, uint32_t pid, uint8_t *buf, uint32_t len) {
    qtd_set(&g_qtd[q], pid, 0u, buf, len, g_qtd[q].next);
}

/* Creates a QH with a ring of two qTDs for a bulk/interrupt endpoint. Returns QH index or NONE. */
static uint8_t ep_create(uint8_t dev, uint8_t ep, uint16_t mps, uint8_t q[2], uint8_t sched) {
    q[0] = qtd_alloc(); q[1] = qtd_alloc();
    if (q[0] == NONE || q[1] == NONE) { qtd_free(q[0]); qtd_free(q[1]); q[0] = q[1] = NONE; return NONE; }
    g_qtd[q[0]].next = (uint32_t)&g_qtd[q[1]];
    g_qtd[q[1]].next = (uint32_t)&g_qtd[q[0]];
    uint8_t h = qh_alloc(ep_char(dev, ep, g_dev[dev].speed, mps, 0), q[0], sched);
    if (h == NONE) { qtd_free(q[0]); qtd_free(q[1]); q[0] = q[1] = NONE; }
    return h;
}

/* Polls one ring IN endpoint: returns bytes received (and re-arms), -1 nothing yet, -2 error. */
static int ring_in(uint8_t q[2], uint8_t *next, uint8_t *bufs, uint32_t stride, uint32_t len, uint8_t **data) {
    uint8_t k = *next;
    uint32_t tok = g_qtd[q[k]].token;
    if (tok & TOK_ACTIVE) return -1;
    if (tok & TOK_ERRMASK) return -2;
    int got = (int)(len - ((tok >> 16) & 0x7FFFu));
    *data = bufs + stride * k;
    *next = (uint8_t)(k ^ 1u);
    return got;
}

static void midi_poll(uint8_t mi) {
    midi_t *m = &g_midi[mi];
    if (m->dead) return;
    uint8_t *d;
    uint32_t len = m->mps_in > 64u ? 64u : m->mps_in;
    for (int n = 0; n < 2; n++) {
        uint8_t k = m->in_next;
        int got = ring_in(m->qin, &m->in_next, &g_in_buf[mi][0][0], 64u, len, &d);
        if (got == -1) break;
        if (got == -2) { m->dead = 1u; g_info.errors++; break; }
        for (int i = 0; i + 4 <= got; i += 4) {
            if ((d[i] & 0x0Fu) == 0u && d[i + 1] == 0u) continue; /* padding */
            g_info.midi_events++;
            if (g_cb) g_cb(d[i] & 0x0Fu, d[i + 1], d[i + 2], d[i + 3]);
        }
        arm(m->qin[k], PID_IN, g_in_buf[mi][k], len);
    }
    /* LED feedback out: fill the next qTD of the ring when it is free. */
    if (m->ep_out && m->txh != m->txt) {
        uint8_t k = m->out_next;
        uint32_t tok = g_qtd[m->qout[k]].token;
        if (tok & TOK_ERRMASK) { m->ep_out = 0; m->txt = m->txh; return; } /* stalled: stop feedback to it */
        if (!(tok & TOK_ACTIVE)) {
            uint32_t mps = m->mps_out > 64u ? 64u : m->mps_out, n = 0;
            uint8_t *b = g_out_buf[mi][k];
            while (m->txt != m->txh && n + 4u <= mps) {
                uint32_t e = m->txq[m->txt & (TXQ_LEN - 1u)];
                m->txt++;
                b[n] = (uint8_t)e; b[n + 1] = (uint8_t)(e >> 8); b[n + 2] = (uint8_t)(e >> 16); b[n + 3] = (uint8_t)(e >> 24);
                n += 4u;
            }
            arm(m->qout[k], PID_OUT, b, n);
            m->out_next = (uint8_t)(k ^ 1u);
        }
    }
}

static void hub_poll(uint8_t hi) {
    hub_t *h = &g_hub[hi];
    if (h->dead || h->qh == NONE) return;
    uint8_t *d;
    uint8_t k = h->next;
    int got = ring_in(h->q, &h->next, &g_hub_buf[hi][0][0], 8u, h->mps, &d);
    if (got == -1) return;
    if (got == -2) { h->dead = 1u; g_info.errors++; return; }
    if (got > 0) {
        uint32_t bits = d[0] | (got > 1 ? (uint32_t)d[1] << 8 : 0u);
        if (bits & 1u) h->status_pending = 1u;
        h->pending |= (uint8_t)((bits >> 1) & 0x7Fu) & (uint8_t)((1u << h->nports) - 1u);
    }
    arm(h->q[k], PID_IN, g_hub_buf[hi][k], h->mps);
}

/* ── Jobs (attach, port changes, enumeration): one at a time ── */

enum {
    J_NONE = 0,
    J_ROOT_DEBOUNCE, J_ROOT_RESET, J_ROOT_RECOVER,
    J_PORT_STATUS, J_PORT_CLEAR, J_PORT_DEBOUNCE, J_PORT_RESET, J_PORT_RESET_POLL, J_PORT_RESET_CLEAR, J_PORT_RECOVER,
    J_HUB_STATUS, J_HUB_STATUS_CLEAR,
    J_EN_DESC8, J_EN_ADDR, J_EN_ADDR_WAIT, J_EN_DESC, J_EN_CFG9, J_EN_CFG, J_EN_NAME, J_EN_SETCFG,
    J_HUB_DESC, J_HUB_POWER, J_HUB_POWER_WAIT
};

/* Failure stages reported in usb_host_info().last_fail_stage */
enum {
    F_ROOT_RESET = 1, F_PORT = 2, F_PORT_RESET = 3, F_LOW_SPEED_ON_HUB = 4, F_DESC8 = 5, F_ADDR = 6,
    F_DESC = 7, F_CFG = 8, F_SETCFG = 9, F_HUB = 10, F_NO_ROOM = 11, F_TOO_DEEP = 12, F_MIDI_LOST = 13
};

static struct {
    uint8_t  state, hub, port, bit, addr, root_tries, is_hub, hub_ep, hub_mps;
    uint32_t t0, t1, st;
    uint16_t cfg_len;
    uint8_t  i_product;
    uint8_t  midi_in, midi_out;
    uint16_t midi_in_mps, midi_out_mps;
    uint16_t vid, pid;
} g_job;

static uint8_t  g_root_attached; /* root device enumeration started */

static void job_go(uint8_t s) { g_job.state = s; g_job.t0 = now_ms(); }
static void job_abort(void) { g_job.state = J_NONE; g_job_dev = NONE; ctl_end(1); }
static void job_fail(uint8_t stage) { g_info.last_fail_stage = stage; job_abort(); }

/* Starts enumerating the device that just left reset at address 0. */
static void enum_begin(uint8_t parent, uint8_t port, uint8_t speed, uint8_t depth) {
    uint8_t a = NONE;
    for (uint8_t i = 1; i <= N_DEV; i++) if (g_dev[i].kind == K_FREE && g_dev[i].qh == NONE) { a = i; break; }
    if (a == NONE) { job_fail(F_NO_ROOM); return; }
    udev_t *u = &g_dev[a];
    u->kind = K_OTHER; u->parent = parent; u->port = port; u->speed = speed; u->depth = depth; u->mps0 = 8;
    g_job.addr = a;
    g_job_dev = a;
    g_job.is_hub = 0; g_job.hub_ep = 0; g_job.midi_in = 0; g_job.midi_out = 0; g_job.i_product = 0;
    /* address-0 pipe: reprogram only when the speed changes (paused, rare) */
    uint32_t chr = ep_char(0, 0, speed, 8, 1) | (1u << 15) /* H: head of the reclamation list */;
    if (g_qh[0].ep_char != chr) { async_pause(); g_qh[0].ep_char = chr; async_resume(); }
    g_info.enumerated++;
    job_go(J_EN_DESC8);
}

/* Parses g_ctl_buf (configuration, n bytes): hub status endpoint or USB-MIDI endpoints. */
static void parse_config(int n) {
    g_job.is_hub = 0; g_job.hub_ep = 0; g_job.midi_in = 0; g_job.midi_out = 0;
    int cls = -1, sub = -1;
    for (int i = 0; i + 2 <= n && g_ctl_buf[i] >= 2; i += g_ctl_buf[i]) {
        const uint8_t *p = &g_ctl_buf[i];
        if (p[1] == 4 && i + 7 <= n) { cls = p[5]; sub = p[6]; if (cls == 9) g_job.is_hub = 1; }
        else if (p[1] == 5 && i + 6 <= n) {
            uint8_t ea = p[2], type = p[3] & 3u;
            uint16_t mps = (uint16_t)((p[4] | (p[5] << 8)) & 0x7FFu);
            if (type < 2u) continue;
            if (cls == 9 && (ea & 0x80u) && !g_job.hub_ep) { g_job.hub_ep = ea & 0x0Fu; g_job.hub_mps = (uint8_t)(mps > 8u ? 8u : mps); }
            if (cls == 1 && sub == 3) {
                if ((ea & 0x80u) && !g_job.midi_in) { g_job.midi_in = ea & 0x0Fu; g_job.midi_in_mps = mps; }
                if (!(ea & 0x80u) && !g_job.midi_out) { g_job.midi_out = ea & 0x0Fu; g_job.midi_out_mps = mps; }
            }
        }
    }
}

static void midi_attach(uint8_t a) {
    uint8_t mi = NONE;
    for (uint8_t i = 0; i < N_MIDI; i++) if (!g_midi_used[i]) { mi = i; break; }
    if (mi == NONE) { job_fail(F_NO_ROOM); return; }
    midi_t *m = &g_midi[mi];
    memset(m, 0, sizeof(*m));
    m->dev = a; m->qh_in = NONE; m->qh_out = NONE;
    m->qin[0] = m->qin[1] = m->qout[0] = m->qout[1] = NONE;
    m->ep_in = g_job.midi_in; m->mps_in = g_job.midi_in_mps ? g_job.midi_in_mps : 64u;
    m->qh_in = ep_create(a, m->ep_in, m->mps_in, m->qin, 1u);     /* polled every 1 ms */
    if (m->qh_in == NONE) { job_fail(F_NO_ROOM); return; }
    if (g_job.midi_out) {
        m->mps_out = g_job.midi_out_mps ? g_job.midi_out_mps : 64u;
        m->qh_out = ep_create(a, g_job.midi_out, m->mps_out, m->qout, 0u); /* async: only when sending */
        if (m->qh_out != NONE) m->ep_out = g_job.midi_out;
    }
    uint32_t len = m->mps_in > 64u ? 64u : m->mps_in;
    arm(m->qin[0], PID_IN, g_in_buf[mi][0], len);
    arm(m->qin[1], PID_IN, g_in_buf[mi][1], len);
    g_midi_used[mi] = 1u;
    g_dev[a].kind = K_MIDI; g_dev[a].sub = mi;
    async_pause(); ring_rebuild(); async_resume();
    g_info.midi_devices++;
    g_info.last_vid = g_job.vid;
    g_info.last_pid = g_job.pid;
    g_generation++;
}

static void hub_attach(uint8_t a, uint8_t hi) {
    hub_t *h = &g_hub[hi];
    h->qh = ep_create(a, h->ep, h->mps, h->q, 2u);              /* polled every 8 ms */
    if (h->qh == NONE) { job_fail(F_NO_ROOM); return; }
    arm(h->q[0], PID_IN, g_hub_buf[hi][0], h->mps);
    arm(h->q[1], PID_IN, g_hub_buf[hi][1], h->mps);
    h->pending = (uint8_t)((1u << h->nports) - 1u); /* first look at every port */
    async_pause(); ring_rebuild(); async_resume();
}

static void job_run(void) {
    int r;
    hub_t *h = &g_hub[g_job.hub];
    uint8_t hdev = h->dev;
    switch (g_job.state) {
    case J_NONE:
        return;

    /* ── pedal's port ── */
    case J_ROOT_DEBOUNCE:
        if (!(USB1_PORTSC1 & USB_PORTSC1_CCS)) { job_abort(); return; }
        if (!elapsed(g_job.t0, 100u)) return;
        USB1_PORTSC1 = (USB1_PORTSC1 & ~(USB_PORTSC1_CSC | USB_PORTSC1_PEC | USB_PORTSC1_OCC)) | USB_PORTSC1_PR;
        job_go(J_ROOT_RESET);
        return;
    case J_ROOT_RESET:
        if ((USB1_PORTSC1 & USB_PORTSC1_PR) && !elapsed(g_job.t0, 200u)) return; /* hardware ends the reset */
        job_go(J_ROOT_RECOVER);
        return;
    case J_ROOT_RECOVER: {
        if (!elapsed(g_job.t0, 20u)) return; /* reset recovery */
        uint32_t ps = USB1_PORTSC1;
        if (!(ps & USB_PORTSC1_PE)) {
            if (++g_job.root_tries < 5u) { job_go(J_ROOT_DEBOUNCE); return; } /* plug still settling */
            g_root_attached = 1u; /* give up until it is unplugged */
            job_fail(F_ROOT_RESET);
            return;
        }
        g_root_attached = 1u;
        g_info.attaches++;
        enum_begin(NONE, 0, (uint8_t)((ps >> 26) & 3u), 0);
        return;
    }

    /* ── hub port ── */
    case J_PORT_STATUS:
        r = ctl_step(hdev, 0xA3, 0 /* GET_STATUS */, 0, g_job.port, 4);
        if (r == CTL_BUSY) return;
        if (r < 4) { job_fail(F_PORT); return; }
        g_job.st = (uint32_t)g_ctl_buf[0] | ((uint32_t)g_ctl_buf[1] << 8) | ((uint32_t)g_ctl_buf[2] << 16) | ((uint32_t)g_ctl_buf[3] << 24);
        g_job.bit = 0;
        job_go(J_PORT_CLEAR);
        /* fall through */
    case J_PORT_CLEAR: {
        while (g_job.bit < 5u && !(g_job.st & (1u << (16u + g_job.bit)))) g_job.bit++;
        if (g_job.bit < 5u) {
            r = ctl_step(hdev, 0x23, 1 /* CLEAR_FEATURE */, (uint16_t)(16u + g_job.bit), g_job.port, 0);
            if (r == CTL_BUSY) return;
            g_job.bit++;
            return;
        }
        uint8_t pbit = (uint8_t)(1u << (g_job.port - 1u));
        uint8_t force = h->force & pbit;
        h->force &= (uint8_t)~pbit;
        uint8_t child = dev_at(hdev, g_job.port);
        int connected = (g_job.st & 1u) != 0u, changed = (g_job.st & (1u << 16)) != 0u;
        if (!connected) {
            if (child != NONE) dev_remove(child);
            h->served &= (uint8_t)~pbit;
            recount();
            job_abort();
            return;
        }
        if ((h->served & pbit) && !changed && !force) { job_abort(); return; }
        if (force && !changed) g_info.last_fail_stage = F_MIDI_LOST; /* still there after it stopped answering */
        if (child != NONE) dev_remove(child);
        h->served |= pbit;
        recount();
        job_go(J_PORT_DEBOUNCE);
        return;
    }
    case J_PORT_DEBOUNCE:
        if (!elapsed(g_job.t0, 100u)) return;
        job_go(J_PORT_RESET);
        /* fall through */
    case J_PORT_RESET:
        r = ctl_step(hdev, 0x23, 3 /* SET_FEATURE */, 4 /* PORT_RESET */, g_job.port, 0);
        if (r == CTL_BUSY) return;
        if (r < 0) { job_fail(F_PORT_RESET); return; }
        job_go(J_PORT_RESET_POLL);
        g_job.t1 = g_job.t0 + 500u;
        return;
    case J_PORT_RESET_POLL:
        if (!elapsed(g_job.t0, 10u)) return;
        r = ctl_step(hdev, 0xA3, 0, 0, g_job.port, 4);
        if (r == CTL_BUSY) return;
        if (r < 4) { job_fail(F_PORT_RESET); return; }
        g_job.st = (uint32_t)g_ctl_buf[0] | ((uint32_t)g_ctl_buf[1] << 8) | ((uint32_t)g_ctl_buf[2] << 16);
        if (!(g_job.st & (1u << 20))) { /* reset not done yet: ask again in 10 ms, up to 500 ms */
            if ((int32_t)(now_ms() - g_job.t1) >= 0) { job_fail(F_PORT_RESET); return; }
            job_go(J_PORT_RESET_POLL);
            return;
        }
        job_go(J_PORT_RESET_CLEAR);
        /* fall through */
    case J_PORT_RESET_CLEAR:
        r = ctl_step(hdev, 0x23, 1, 20 /* C_PORT_RESET */, g_job.port, 0);
        if (r == CTL_BUSY) return;
        job_go(J_PORT_RECOVER);
        return;
    case J_PORT_RECOVER:
        if (!elapsed(g_job.t0, 20u)) return;
        if (!(g_job.st & 2u)) { job_fail(F_PORT_RESET); return; }
        if (g_job.st & (1u << 9)) { job_fail(F_LOW_SPEED_ON_HUB); return; } /* stays "served": ignored until replugged */
        enum_begin(hdev, g_job.port, 0, (uint8_t)(g_dev[hdev].depth + 1u));
        return;

    /* ── hub's own status (local power / over-current changes) ── */
    case J_HUB_STATUS:
        r = ctl_step(hdev, 0xA0, 0, 0, 0, 4);
        if (r == CTL_BUSY) return;
        g_job.st = r >= 4 ? ((uint32_t)g_ctl_buf[2] | ((uint32_t)g_ctl_buf[3] << 8)) : 0u;
        g_job.bit = 0;
        job_go(J_HUB_STATUS_CLEAR);
        /* fall through */
    case J_HUB_STATUS_CLEAR:
        while (g_job.bit < 2u && !(g_job.st & (1u << g_job.bit))) g_job.bit++;
        if (g_job.bit < 2u) {
            r = ctl_step(hdev, 0x20, 1, g_job.bit, 0, 0); /* C_HUB_LOCAL_POWER / C_HUB_OVER_CURRENT */
            if (r == CTL_BUSY) return;
            g_job.bit++;
            return;
        }
        job_abort();
        return;

    /* ── enumeration (address 0 -> g_job.addr) ── */
    case J_EN_DESC8:
        r = ctl_step(0, 0x80, 6, 0x0100, 0, 8);
        if (r == CTL_BUSY) return;
        if (r < 8) { dev_remove(g_job.addr); job_fail(F_DESC8); return; }
        g_dev[g_job.addr].mps0 = g_ctl_buf[7] ? g_ctl_buf[7] : 8u;
        job_go(J_EN_ADDR);
        /* fall through */
    case J_EN_ADDR:
        r = ctl_step(0, 0x00, 5 /* SET_ADDRESS */, g_job.addr, 0, 0);
        if (r == CTL_BUSY) return;
        if (r < 0) { dev_remove(g_job.addr); job_fail(F_ADDR); return; }
        job_go(J_EN_ADDR_WAIT);
        return;
    case J_EN_ADDR_WAIT:
        if (!elapsed(g_job.t0, 10u)) return;
        if (!dev_pipe_create(g_job.addr)) { dev_remove(g_job.addr); job_fail(F_NO_ROOM); return; }
        job_go(J_EN_DESC);
        /* fall through */
    case J_EN_DESC:
        r = ctl_step(g_job.addr, 0x80, 6, 0x0100, 0, 18);
        if (r == CTL_BUSY) return;
        if (r < 18) { dev_remove(g_job.addr); job_fail(F_DESC); return; }
        if (g_ctl_buf[4] == 9u) g_job.is_hub = 1;
        g_job.vid = (uint16_t)(g_ctl_buf[8] | (g_ctl_buf[9] << 8));
        g_job.pid = (uint16_t)(g_ctl_buf[10] | (g_ctl_buf[11] << 8));
        g_job.i_product = g_ctl_buf[15];
        job_go(J_EN_CFG9);
        /* fall through */
    case J_EN_CFG9:
        r = ctl_step(g_job.addr, 0x80, 6, 0x0200, 0, 9);
        if (r == CTL_BUSY) return;
        if (r < 9) { dev_remove(g_job.addr); job_fail(F_CFG); return; }
        g_job.cfg_len = (uint16_t)(g_ctl_buf[2] | (g_ctl_buf[3] << 8));
        job_go(J_EN_CFG);
        /* fall through */
    case J_EN_CFG: {
        r = ctl_step(g_job.addr, 0x80, 6, 0x0200, 0, g_job.cfg_len);
        if (r == CTL_BUSY) return;
        if (r < 9) { dev_remove(g_job.addr); job_fail(F_CFG); return; }
        uint8_t was_hub = g_job.is_hub;
        uint8_t cfg_value = g_ctl_buf[5];
        parse_config(r);
        g_job.is_hub |= was_hub;
        g_job.bit = cfg_value;
        if (!g_job.is_hub && !g_job.midi_in) { job_abort(); return; } /* not for us: keeps its address, unused */
        job_go(g_job.is_hub ? J_EN_SETCFG : J_EN_NAME);
        return;
    }
    case J_EN_NAME:
        if (g_job.i_product) {
            r = ctl_step(g_job.addr, 0x80, 6, (uint16_t)(0x0300u | g_job.i_product), 0x0409, 64);
            if (r == CTL_BUSY) return;
            if (r > 2) {
                uint32_t n = 0;
                for (int i = 2; i + 1 < r && n + 1u < sizeof(g_info.last_name); i += 2) {
                    uint8_t c = g_ctl_buf[i];
                    g_info.last_name[n++] = (c >= 0x20u && c < 0x7Fu && !g_ctl_buf[i + 1]) ? c : '?';
                }
                g_info.last_name[n] = 0;
            }
        } else {
            g_info.last_name[0] = 0;
        }
        job_go(J_EN_SETCFG);
        /* fall through */
    case J_EN_SETCFG:
        r = ctl_step(g_job.addr, 0x00, 9 /* SET_CONFIGURATION */, g_job.bit, 0, 0);
        if (r == CTL_BUSY) return;
        if (r < 0) { dev_remove(g_job.addr); job_fail(F_SETCFG); return; }
        if (!g_job.is_hub) {
            midi_attach(g_job.addr);
            recount();
            if (g_job.state == J_EN_SETCFG) job_abort();
            return;
        }
        if (g_dev[g_job.addr].depth + 1u > HUB_MAX_DEPTH) { job_fail(F_TOO_DEEP); return; }
        if (!g_job.hub_ep) { job_fail(F_HUB); return; }
        {
            uint8_t hi = NONE;
            for (uint8_t i = 0; i < N_HUB; i++) if (!g_hub_used[i]) { hi = i; break; }
            if (hi == NONE) { job_fail(F_NO_ROOM); return; }
            memset(&g_hub[hi], 0, sizeof(g_hub[hi]));
            g_hub[hi].dev = g_job.addr; g_hub[hi].ep = g_job.hub_ep; g_hub[hi].mps = g_job.hub_mps ? g_job.hub_mps : 1u;
            g_hub[hi].qh = NONE; g_hub[hi].q[0] = g_hub[hi].q[1] = NONE;
            g_hub_used[hi] = 1u;
            g_dev[g_job.addr].kind = K_HUB; g_dev[g_job.addr].sub = hi;
            g_job.hub = hi;
        }
        job_go(J_HUB_DESC);
        return;
    case J_HUB_DESC:
        r = ctl_step(g_job.addr, 0xA0, 6, 0x2900, 0, 9);
        if (r == CTL_BUSY) return;
        if (r < 7) { job_fail(F_HUB); return; }
        h->nports = g_ctl_buf[2] > HUB_MAX_PORTS ? (uint8_t)HUB_MAX_PORTS : g_ctl_buf[2];
        h->power_ms = (uint16_t)(2u * g_ctl_buf[5]);
        g_job.port = 1;
        job_go(J_HUB_POWER);
        /* fall through */
    case J_HUB_POWER:
        if (g_job.port <= h->nports) {
            r = ctl_step(g_job.addr, 0x23, 3, 8 /* PORT_POWER */, g_job.port, 0);
            if (r == CTL_BUSY) return;
            if (r < 0) { job_fail(F_HUB); return; }
            g_job.port++;
            return;
        }
        job_go(J_HUB_POWER_WAIT);
        return;
    case J_HUB_POWER_WAIT:
        if (!elapsed(g_job.t0, h->power_ms + 100u)) return;
        hub_attach(g_job.addr, g_job.hub);
        recount();
        if (g_job.state == J_HUB_POWER_WAIT) job_abort();
        return;
    default:
        job_abort();
        return;
    }
}

/* Picks the next job when idle: pedal's port first, then hubs. */
static void job_pick(void) {
    if (g_job.state != J_NONE || g_ctl.busy) return;
    uint32_t ps = USB1_PORTSC1;
    if (!g_root_attached && (ps & USB_PORTSC1_CCS)) {
        g_job.root_tries = 0;
        job_go(J_ROOT_DEBOUNCE);
        return;
    }
    for (uint8_t hi = 0; hi < N_HUB; hi++) {
        hub_t *h = &g_hub[hi];
        if (!g_hub_used[hi] || h->qh == NONE) continue;
        if (h->status_pending) {
            h->status_pending = 0;
            g_job.hub = hi; g_job_dev = h->dev;
            job_go(J_HUB_STATUS);
            return;
        }
        if (h->pending) {
            uint8_t p = 1;
            while (!(h->pending & (1u << (p - 1u)))) p++;
            h->pending &= (uint8_t)~(1u << (p - 1u));
            g_job.hub = hi; g_job.port = p; g_job_dev = h->dev;
            job_go(J_PORT_STATUS);
            return;
        }
    }
}

/* A MIDI device stopped answering: drop it and look at its port again (re-enumerates if still there). */
static void midi_lost(uint8_t mi) {
    uint8_t a = g_midi[mi].dev, parent = g_dev[a].parent, port = g_dev[a].port;
    dev_remove(a);
    recount();
    if (parent == NONE) {
        /* usually the unplug, seen a moment before the port reports it; if it is still connected,
         * the attach runs again (port reset, enumeration) */
        if (USB1_PORTSC1 & USB_PORTSC1_CCS) g_info.last_fail_stage = F_MIDI_LOST;
        g_root_attached = 0;
        return;
    }
    if (g_dev[parent].kind == K_HUB) {
        hub_t *h = &g_hub[g_dev[parent].sub];
        uint8_t bit = (uint8_t)(1u << (port - 1u));
        h->served &= (uint8_t)~bit;
        h->pending |= bit;
        h->force |= bit;
    }
}

/* ── Public API ── */

void usb_host_poll(void) {
    if (!g_on) return;
    now_ms();
    uint32_t ps = USB1_PORTSC1;
    if (g_root_attached && !(ps & USB_PORTSC1_CCS)) { /* unplugged from the pedal: drop everything */
        async_pause();
        job_abort();
        for (uint8_t i = 1; i <= N_DEV; i++) if (g_dev[i].kind != K_FREE && g_dev[i].parent == NONE) dev_free_tree(i);
        ring_rebuild();
        async_resume();
        g_root_attached = 0;
        recount();
    }
    if (ps & USB_PORTSC1_CSC) USB1_PORTSC1 = (ps & ~(USB_PORTSC1_PEC | USB_PORTSC1_OCC)) | USB_PORTSC1_CSC;

    for (uint8_t i = 0; i < N_MIDI; i++) {
        if (!g_midi_used[i]) continue;
        midi_poll(i);
        if (g_midi[i].dead) midi_lost(i);
    }
    for (uint8_t i = 0; i < N_HUB; i++) if (g_hub_used[i]) hub_poll(i);
    job_pick();
    job_run();
}

void usb_host_start(usb_host_midi_cb_t on_midi) {
    g_cb = on_midi;
    memset(g_dev, 0, sizeof(g_dev));
    for (uint32_t i = 0; i <= N_DEV; i++) { g_dev[i].qh = NONE; g_dev[i].dummy = NONE; g_dev[i].parent = NONE; }
    memset(g_qh_used, 0, sizeof(g_qh_used));
    memset(g_qh_sched, 0, sizeof(g_qh_sched));
    for (uint32_t f = 0; f < FRAME_LIST_LEN; f++) g_frame_list[f] = T_BIT;
    memset(g_qtd_used, 0, sizeof(g_qtd_used));
    memset(g_hub_used, 0, sizeof(g_hub_used));
    memset(g_midi_used, 0, sizeof(g_midi_used));
    memset(&g_ctl, 0, sizeof(g_ctl));
    memset(&g_job, 0, sizeof(g_job));
    g_job_dev = NONE;
    g_root_attached = 0;
    g_pause = 0;
    g_ms_cyc = board_cycles();

    /* QH 0: address-0 pipe, parked on a dummy qTD, alone in the ring */
    uint8_t d0 = qtd_alloc();
    memset((void *)&g_qh[0], 0, sizeof(g_qh[0]));
    g_qh[0].link = (uint32_t)&g_qh[0] | 2u;
    g_qh[0].ep_char = ep_char(0, 0, 0, 8, 1) | (1u << 15);
    g_qh[0].ep_cap = 1u << 30;
    g_qh[0].overlay.next = (uint32_t)&g_qtd[d0];
    g_qh[0].overlay.alt = T_BIT;
    g_qh_used[0] = 1u;
    g_dev[0].qh = 0; g_dev[0].dummy = d0; g_dev[0].mps0 = 8;

    USB1_USBCMD &= ~USB_USBCMD_RS;
    USB1_USBCMD = USB_USBCMD_RST;
    uint32_t t = board_cycles();
    while ((USB1_USBCMD & USB_USBCMD_RST) && board_cycles() - t < 6000000u) {}
    USBPHY1_CTRL_SET = 1u << 31; /* SFTRST */
    board_delay_ms(1);
    USBPHY1_CTRL_CLR = (1u << 31) | (1u << 30);
    USBPHY1_PWD = 0;
    *(volatile uint32_t *)0x400D81B4u = (1u << 20) | (1u << 19); /* USB1_CHRG_DETECT_SET: charger detection off */
    USBPHY1_DEBUG = (USBPHY1_DEBUG & ~0x3Cu) | (3u << 4) | (3u << 2); /* 15 kOhm host pull-downs on D+ / D- */
    USB1_USBMODE = USB_USBMODE_CM(3); /* host */
    USB1_PORTSC1 = (USB1_PORTSC1 & ~(USB_PORTSC1_CSC | USB_PORTSC1_PEC | USB_PORTSC1_OCC)) | USB_PORTSC1_PFSC | USB_PORTSC1_PP;
    USB1_ASYNCLISTADDR = (uint32_t)&g_qh[0];
    USB1_PERIODICLISTBASE = (uint32_t)g_frame_list;
    /* frame list of 8 entries (FS_2 + FS_1 = 0b111), both schedules on */
    USB1_USBCMD = USB_USBCMD_ITC(0) | USB_USBCMD_FS_2 | USB_USBCMD_FS_1(3) | USB_USBCMD_RS |
                  USB_USBCMD_ASE | USB_USBCMD_PSE;
    g_on = 1;
}

void usb_host_stop(void) {
    if (!g_on) return;
    async_set(0);
    g_pause = 0;
    USB1_PORTSC1 = (USB1_PORTSC1 & ~(USB_PORTSC1_CSC | USB_PORTSC1_PEC | USB_PORTSC1_OCC)) & ~USB_PORTSC1_PP;
    USB1_USBCMD &= ~USB_USBCMD_RS;
    USBPHY1_DEBUG &= ~0x3Cu; /* pull-downs back under controller control */
    memset(g_midi_used, 0, sizeof(g_midi_used));
    memset(g_hub_used, 0, sizeof(g_hub_used));
    g_root_attached = 0;
    recount();
    g_on = 0;
}

int usb_host_attached(void) { return g_on && g_root_attached && (USB1_PORTSC1 & USB_PORTSC1_CCS) != 0u; }

uint32_t usb_host_midi_generation(void) { return g_generation; }

int usb_host_midi_send(uint8_t cin, uint8_t b0, uint8_t b1, uint8_t b2) {
    int queued = 0;
    uint32_t e = (uint32_t)(cin & 0x0Fu) | ((uint32_t)b0 << 8) | ((uint32_t)b1 << 16) | ((uint32_t)b2 << 24);
    for (uint8_t i = 0; i < N_MIDI; i++) {
        midi_t *m = &g_midi[i];
        if (!g_on || !g_midi_used[i] || m->dead || !m->ep_out) continue;
        if ((uint8_t)(m->txh - m->txt) >= TXQ_LEN) continue;
        m->txq[m->txh & (TXQ_LEN - 1u)] = e;
        m->txh++;
        queued = 1;
    }
    return queued;
}

const usb_host_info_t *usb_host_info(void) { return &g_info; }
