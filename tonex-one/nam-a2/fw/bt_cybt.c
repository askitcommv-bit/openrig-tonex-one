#ifdef TONEX_ONE_PLUS

#include "bt_cybt.h"
#include "board.h"
#include "cold.h"
#include "../deps/imxrt.h"

#define BT_OCOTP_CFG0 (*(const volatile uint32_t *)0x401F4410u)
#define BT_OCOTP_CFG1 (*(const volatile uint32_t *)0x401F4420u)

/* ── DTCM rings & SysEx reassembly (separate from USB so USB + BLE never interleave) ── */
#define BT_RX_RING_SIZE 1024u
#define BT_RX_RING_MASK (BT_RX_RING_SIZE - 1u)
#define BT_TX_RING_SIZE 4096u
#define BT_TX_RING_MASK (BT_TX_RING_SIZE - 1u)
#define BT_SYSEX_MAX    320u

static uint8_t  g_bt_rx_ring[BT_RX_RING_SIZE] __attribute__((section(".dtcm")));
static volatile uint32_t g_bt_rx_wr __attribute__((section(".dtcm")));
static volatile uint32_t g_bt_rx_rd __attribute__((section(".dtcm")));
static volatile uint8_t  g_bt_rx_ovf __attribute__((section(".dtcm")));

static uint8_t  g_bt_tx_ring[BT_TX_RING_SIZE] __attribute__((section(".dtcm")));
static uint32_t g_bt_tx_wr __attribute__((section(".dtcm")));
static uint32_t g_bt_tx_rd __attribute__((section(".dtcm")));

static uint8_t  g_bt_sysex_buf[BT_SYSEX_MAX] __attribute__((section(".dtcm")));
static int      g_bt_sysex_len;
static uint8_t  g_bt_in_sysex;
static uint8_t  g_bt_sysex_ovf;
static uint8_t  g_bt_midi_status;
static uint8_t  g_bt_midi_d0;
static uint8_t  g_bt_midi_need;

enum {
    BT_ST_IDLE = 0,
    BT_ST_POWER_OFF_WAIT,
    BT_ST_HOLD_RESET,
    BT_ST_POWER_ON_WAIT,
    BT_ST_WAIT_READY,
    BT_ST_SETTLE,
    BT_ST_SEND_MAC,
    BT_ST_SEND_NAME,
    BT_ST_SEND_ADV,
    BT_ST_READY
};

static uint8_t  g_bt_inited = 0u;
static uint8_t  g_bt_state = BT_ST_IDLE;
static uint16_t g_bt_ticks = 0u;
static uint8_t  g_bt_retries = 0u;
static volatile uint8_t  g_bt_prev3 = 0u;
static volatile uint8_t  g_bt_ready_seen = 0u;
static volatile uint8_t  g_bt_link_desired = 0u;
static volatile uint32_t g_bt_link_seq = 0u;
static uint32_t g_bt_link_seq_applied = 0u;
static volatile uint8_t  g_bt_connected = 0u;
static uint8_t  g_bt_lpu3_on = 0u;
static uint8_t  g_bt_lpu7_on = 0u;
static uint32_t g_bt_disc_gen = 0u;
static uint32_t g_bt_rx_err_gen = 0u;
static uint32_t g_bt_rts_hi_cyc = 0u;
static uint8_t  g_bt_rts_waiting = 0u;

/* ── Zero-wait ITCM RX ISRs (ride in .cold.bin via EXT_ITCM; 0 bytes OCRAM) ── */

EXT_ITCM static void lpuart3_isr(void) {
    uint32_t st = LPUART3_STAT;
    if (st & (LPUART_STAT_OR | LPUART_STAT_FE | LPUART_STAT_NF | LPUART_STAT_PF | LPUART_STAT_IDLE)) {
        LPUART3_STAT = st & (LPUART_STAT_OR | LPUART_STAT_FE | LPUART_STAT_NF | LPUART_STAT_PF | LPUART_STAT_IDLE);
    }
    for (unsigned n = 0u; n < 16u && (((LPUART3_WATER >> 24) & 0x7u) != 0u || (LPUART3_STAT & LPUART_STAT_RDRF)); n++) {
        uint8_t b = (uint8_t)(LPUART3_DATA & 0xFFu);
        if (g_bt_prev3 == 0x7Fu) {
            if (b == 'U') {
                g_bt_ready_seen = 1u;
            } else if (b == 'C') {
                g_bt_link_desired = 1u;
                g_bt_link_seq++;
            } else if (b == 'c') {
                g_bt_link_desired = 0u;
                g_bt_link_seq++;
            }
        }
        g_bt_prev3 = b;
    }
    __asm__ volatile("dsb" ::: "memory");
}

EXT_ITCM static void lpuart7_isr(void) {
    uint32_t st = LPUART7_STAT;
    if (st & LPUART_STAT_OR) {
        g_bt_rx_ovf = 1u;
    }
    if (st & (LPUART_STAT_OR | LPUART_STAT_FE | LPUART_STAT_NF | LPUART_STAT_PF | LPUART_STAT_IDLE)) {
        LPUART7_STAT = st & (LPUART_STAT_OR | LPUART_STAT_FE | LPUART_STAT_NF | LPUART_STAT_PF | LPUART_STAT_IDLE);
    }
    for (unsigned n = 0u; n < 16u && (((LPUART7_WATER >> 24) & 0x7u) != 0u || (LPUART7_STAT & LPUART_STAT_RDRF)); n++) {
        uint8_t b = (uint8_t)(LPUART7_DATA & 0xFFu);
        uint32_t wr = g_bt_rx_wr;
        if ((uint32_t)(wr - g_bt_rx_rd) < BT_RX_RING_SIZE) {
            g_bt_rx_ring[wr & BT_RX_RING_MASK] = b;
            __asm__ volatile("" ::: "memory");
            g_bt_rx_wr = wr + 1u;
        } else {
            g_bt_rx_ovf = 1u;
        }
    }
    /* Deassert CYBT HCI UART_CTS (SD_B1_07 HIGH) above 768 B so CYBT pauses TX before ring overflow. */
    if ((uint32_t)(g_bt_rx_wr - g_bt_rx_rd) >= 768u) {
        GPIO3_DR |= (1u << 7);
    }
    __asm__ volatile("dsb" ::: "memory");
}

/* ── SDRAM cold code: power, LPUART3 control, LPUART7 bring-up, RX/TX framing ── */

COLD_TEXT static char bt_hex_nibble(uint32_t v) {
    v &= 0xFu;
    return (v < 10u) ? (char)('0' + v) : (char)('A' + (v - 10u));
}

COLD_TEXT static void bt_uid_hex_cold(char out[16]) {
    uint32_t hi = BT_OCOTP_CFG1;
    uint32_t lo = BT_OCOTP_CFG0;
    for (unsigned i = 0u; i < 8u; i++) {
        out[i]      = bt_hex_nibble(hi >> (28u - 4u * i));
        out[8u + i] = bt_hex_nibble(lo >> (28u - 4u * i));
    }
}

COLD_TEXT static void bt_midi_reset_cold(void) {
    g_bt_midi_status = 0u;
    g_bt_midi_d0 = 0u;
    g_bt_midi_need = 0u;
}

COLD_TEXT static void bt_midi_feed_cold(uint8_t b, bt_midi_cb_t cb) {
    if (b >= 0xF8u) return;
    if (b & 0x80u) {
        if (b >= 0xF0u) {
            g_bt_midi_status = 0u;
            g_bt_midi_need = 0u;
            return;
        }
        g_bt_midi_status = b;
        uint8_t hi = b & 0xF0u;
        g_bt_midi_need = (hi == 0xC0u || hi == 0xD0u) ? 1u : 2u;
        return;
    }
    if (!g_bt_midi_status || !g_bt_midi_need) return;
    uint8_t cin = (uint8_t)(g_bt_midi_status >> 4);
    if (g_bt_midi_need == 1u) {
        if (cb) cb(cin, g_bt_midi_status, b, 0u);
    } else if (g_bt_midi_need == 2u) {
        g_bt_midi_d0 = b;
        g_bt_midi_need = 3u;
    } else {
        g_bt_midi_need = 2u;
        if (cb) cb(cin, g_bt_midi_status, g_bt_midi_d0, b);
    }
}

COLD_TEXT static void lpu7_disable_irq_cold(void) {
    ((volatile uint32_t *)0xE000E180u)[IRQ_LPUART7 >> 5] = (1u << (IRQ_LPUART7 & 31u));
    __asm__ volatile("dsb\nisb" ::: "memory");
    LPUART7_CTRL = 0u;
    g_bt_lpu7_on = 0u;
}

COLD_TEXT static void lpu7_stop_idle_high_cold(void) {
    if (!g_bt_lpu7_on) return;
    lpu7_disable_irq_cold();
    GPIO3_DR |= (1u << 7); /* Deassert CYBT HCI UART_CTS while disconnected */
    IOMUXC_SW_MUX_CTL_PAD_GPIO_SD_B1_08 = 0x15u;
    IOMUXC_SW_PAD_CTL_PAD_GPIO_SD_B1_08 = 0xF030u;
    GPIO3_DR   |= (1u << 8);
    GPIO3_GDIR |= (1u << 8);
    IOMUXC_SW_MUX_CTL_PAD_GPIO_SD_B1_09 = 0x15u;
    IOMUXC_SW_PAD_CTL_PAD_GPIO_SD_B1_09 = 0x3000u;
    GPIO3_GDIR &= ~(1u << 9);
}

COLD_TEXT static void lpu3_stop_cold(void) {
    if (!g_bt_lpu3_on) return;
    g_bt_lpu3_on = 0u;
    ((volatile uint32_t *)0xE000E180u)[IRQ_LPUART3 >> 5] = (1u << (IRQ_LPUART3 & 31u));
    __asm__ volatile("dsb\nisb" ::: "memory");
    LPUART3_CTRL = 0u;
}

/* Releases every CYBT data and control pin to Hi-Z input (PAD=0) BEFORE cutting VDDIN so no pin
 * can back-power CYBT through I/O ESD diodes during power-down or power-cycle retries. */
COLD_TEXT static void bt_release_uart_pins_cold(void) {
    lpu7_disable_irq_cold();
    lpu3_stop_cold();
    GPIO3_GDIR &= ~(0xFu << 6);
    IOMUXC_SW_MUX_CTL_PAD_GPIO_SD_B1_06 = 0x15u; IOMUXC_SW_PAD_CTL_PAD_GPIO_SD_B1_06 = 0u;
    IOMUXC_SW_MUX_CTL_PAD_GPIO_SD_B1_07 = 0x15u; IOMUXC_SW_PAD_CTL_PAD_GPIO_SD_B1_07 = 0u;
    IOMUXC_SW_MUX_CTL_PAD_GPIO_SD_B1_08 = 0x15u; IOMUXC_SW_PAD_CTL_PAD_GPIO_SD_B1_08 = 0u;
    IOMUXC_SW_MUX_CTL_PAD_GPIO_SD_B1_09 = 0x15u; IOMUXC_SW_PAD_CTL_PAD_GPIO_SD_B1_09 = 0u;
    GPIO2_GDIR &= ~((1u << 8) | (1u << 9));
    IOMUXC_SW_MUX_CTL_PAD_GPIO_B0_08 = 0x15u; IOMUXC_SW_PAD_CTL_PAD_GPIO_B0_08 = 0u;
    IOMUXC_SW_MUX_CTL_PAD_GPIO_B0_09 = 0x15u; IOMUXC_SW_PAD_CTL_PAD_GPIO_B0_09 = 0u;
}

COLD_TEXT static void lpu7_start(void) {
    lpu7_disable_irq_cold();
    CCM_CSCDR1 &= ~0x7Fu;
    IOMUXC_SW_MUX_CTL_PAD_GPIO_SD_B1_08 = 0x02u;
    IOMUXC_SW_PAD_CTL_PAD_GPIO_SD_B1_08 = 0x10B0u;
    IOMUXC_SW_MUX_CTL_PAD_GPIO_SD_B1_09 = 0x02u;
    IOMUXC_SW_PAD_CTL_PAD_GPIO_SD_B1_09 = 0x70B0u;
    IOMUXC_LPUART7_TX_SELECT_INPUT = 0u;
    IOMUXC_LPUART7_RX_SELECT_INPUT = 0u;

    LPUART7_GLOBAL = LPUART_GLOBAL_RST;
    __asm__ volatile("dsb\nisb" ::: "memory");
    LPUART7_GLOBAL = 0u;
    __asm__ volatile("dsb\nisb" ::: "memory");

    LPUART7_CTRL  = 0u;
    LPUART7_MODIR = 0u;
    LPUART7_BAUD  = (28u << 24) | 3u; /* 919,540 bps 8N1 */
    LPUART7_FIFO  = LPUART_FIFO_RXFE | LPUART_FIFO_TXFE | LPUART_FIFO_RXFLUSH | LPUART_FIFO_TXFLUSH;
    LPUART7_WATER = LPUART_WATER_RXWATER(0);
    LPUART7_STAT  = 0xC01FC000u;

    g_bt_rx_wr = 0u;
    g_bt_rx_rd = 0u;
    g_bt_rx_ovf = 0u;
    g_bt_tx_wr = 0u;
    g_bt_tx_rd = 0u;
    g_bt_in_sysex = 0u;
    g_bt_sysex_ovf = 0u;
    g_bt_sysex_len = 0;
    g_bt_rts_waiting = 0u;
    bt_midi_reset_cold();

    __asm__ volatile("cpsid i" ::: "memory");
    board_irq_attach(IRQ_LPUART7, lpuart7_isr, 0x60u);
    ((volatile uint32_t *)0xE000E280u)[IRQ_LPUART7 >> 5] = (1u << (IRQ_LPUART7 & 31u));
    ((volatile uint32_t *)0xE000E100u)[IRQ_LPUART7 >> 5] = (1u << (IRQ_LPUART7 & 31u));
    LPUART7_CTRL = LPUART_CTRL_TE | LPUART_CTRL_RE | LPUART_CTRL_RIE | LPUART_CTRL_ORIE;
    GPIO3_DR &= ~(1u << 7); /* Assert CYBT HCI UART_CTS LOW (ready to receive) */
    __asm__ volatile("cpsie i" ::: "memory");
    g_bt_lpu7_on = 1u;
}

/* Reconciles the main-loop link state with ordered \x7fC / \x7fc events captured by lpuart3_isr. */
COLD_TEXT static void bt_sync_link_cold(void) {
    if (g_bt_state != BT_ST_READY) return;
    __asm__ volatile("cpsid i" ::: "memory");
    uint8_t  desired = g_bt_link_desired;
    uint32_t seq     = g_bt_link_seq;
    __asm__ volatile("cpsie i" ::: "memory");
    if (seq == g_bt_link_seq_applied) return;
    g_bt_link_seq_applied = seq;

    if (!desired) {
        if (g_bt_connected) {
            g_bt_connected = 0u;
            g_bt_disc_gen++;
            g_bt_rx_err_gen++;
        }
        lpu7_stop_idle_high_cold();
        g_bt_rx_rd = g_bt_rx_wr;
        g_bt_tx_rd = g_bt_tx_wr;
        g_bt_in_sysex = 0u;
        g_bt_sysex_ovf = 0u;
        g_bt_sysex_len = 0;
        bt_midi_reset_cold();
        g_bt_rts_waiting = 0u;
    } else {
        if (g_bt_connected) {
            /* Rapid disconnect+reconnect cycle before main loop ran: bump disconnect_gen & reset UART. */
            g_bt_disc_gen++;
            g_bt_rx_err_gen++;
        }
        lpu7_start();
        g_bt_connected = 1u;
    }
}

COLD_TEXT void bt_cybt_shutdown(void) {
    if (!g_bt_inited) return;
    g_bt_inited = 0u;
    g_bt_connected = 0u;
    g_bt_state = BT_ST_IDLE;
    bt_release_uart_pins_cold();

    /* Hold XRES LOW, then release TR2 P-FET (B0_07 Hi-Z -> VDDIN OFF). */
    IOMUXC_SW_MUX_CTL_PAD_GPIO_B1_02 = 0x15u;
    IOMUXC_SW_PAD_CTL_PAD_GPIO_B1_02 = (4u << 3);
    GPIO2_DR   &= ~(1u << 18);
    GPIO2_GDIR |=  (1u << 18);
    GPIO2_GDIR &= ~(1u << 7);
    IOMUXC_SW_MUX_CTL_PAD_GPIO_B0_07 = 0x15u;
    IOMUXC_SW_PAD_CTL_PAD_GPIO_B0_07 = 0u;
    board_delay_ms(15);
    GPIO2_GDIR &= ~(1u << 18);
    IOMUXC_SW_PAD_CTL_PAD_GPIO_B1_02 = 0u;
}

COLD_TEXT int bt_cybt_connected(void) {
    return g_bt_connected ? 1 : 0;
}

COLD_TEXT uint32_t bt_cybt_disconnect_gen(void) {
    return g_bt_disc_gen;
}

COLD_TEXT uint32_t bt_cybt_rx_err_gen(void) {
    return g_bt_rx_err_gen;
}

COLD_TEXT int bt_cybt_tx_idle(void) {
    if (!g_bt_connected || !g_bt_lpu7_on) return 1;
    return (g_bt_tx_rd == g_bt_tx_wr && (LPUART7_STAT & LPUART_STAT_TC)) ? 1 : 0;
}

COLD_TEXT int bt_cybt_tx_has_room(int len) {
    if (!g_bt_connected || !g_bt_lpu7_on || len <= 0) return 0;
    uint32_t used = (uint32_t)(g_bt_tx_wr - g_bt_tx_rd);
    return (used + (uint32_t)len <= BT_TX_RING_SIZE) ? 1 : 0;
}

COLD_TEXT void bt_cybt_tx_pump(void) {
    bt_sync_link_cold();
    if (!g_bt_connected || !g_bt_lpu7_on) {
        g_bt_tx_rd = g_bt_tx_wr;
        g_bt_rts_waiting = 0u;
        return;
    }
    if (g_bt_tx_rd == g_bt_tx_wr) {
        g_bt_rts_waiting = 0u;
        return;
    }

    /* Strictly honor CYBT HCI UART_RTS on SD_B1_06 (LOW = ready to receive). Never transmit while
     * RTS is HIGH; if RTS stays continuously HIGH > 250 ms, drop the stalled TX ring instead of
     * overflowing CYBT's RX FIFO. */
    if ((GPIO3_PSR & (1u << 6)) != 0u) {
        uint32_t now = board_cycles();
        if (!g_bt_rts_waiting) {
            g_bt_rts_waiting = 1u;
            g_bt_rts_hi_cyc = now;
        } else if ((uint32_t)(now - g_bt_rts_hi_cyc) >= (250u * 600000u)) {
            g_bt_tx_rd = g_bt_tx_wr;
            g_bt_rts_waiting = 0u;
        }
        return;
    }
    g_bt_rts_waiting = 0u;

    /* Cap bytes pushed per main-loop call so audio DSP never waits on UART FIFOs. */
    for (unsigned n = 0u; n < 32u && g_bt_tx_rd != g_bt_tx_wr; n++) {
        if ((GPIO3_PSR & (1u << 6)) != 0u) break;
        if (!(LPUART7_STAT & LPUART_STAT_TDRE)) break;
        LPUART7_DATA = g_bt_tx_ring[g_bt_tx_rd & BT_TX_RING_MASK];
        g_bt_tx_rd++;
    }
}

COLD_TEXT int bt_cybt_send_sysex(const uint8_t *data, int len) {
    if (!g_bt_connected || !g_bt_lpu7_on || !data || len <= 0) return 0;
    uint32_t used = (uint32_t)(g_bt_tx_wr - g_bt_tx_rd);
    if (used + (uint32_t)len > BT_TX_RING_SIZE) return 0;
    for (int i = 0; i < len; i++) {
        g_bt_tx_ring[g_bt_tx_wr & BT_TX_RING_MASK] = data[i];
        g_bt_tx_wr++;
    }
    bt_cybt_tx_pump();
    return 1;
}

COLD_TEXT static void lpu3_init(void) {
    CCM_CSCDR1 &= ~0x7Fu; /* UART_CLK_ROOT = PLL3/6 = 80 MHz, PODF=/1 */
    IOMUXC_SW_MUX_CTL_PAD_GPIO_B0_08 = 0x03u;
    IOMUXC_SW_PAD_CTL_PAD_GPIO_B0_08 = 0x10B0u;
    IOMUXC_LPUART3_TX_SELECT_INPUT   = 2u;
    IOMUXC_SW_MUX_CTL_PAD_GPIO_B0_09 = 0x03u;
    IOMUXC_SW_PAD_CTL_PAD_GPIO_B0_09 = 0x70B0u;
    IOMUXC_LPUART3_RX_SELECT_INPUT   = 2u;

    LPUART3_GLOBAL = LPUART_GLOBAL_RST;
    __asm__ volatile("dsb\nisb" ::: "memory");
    LPUART3_GLOBAL = 0u;
    __asm__ volatile("dsb\nisb" ::: "memory");

    LPUART3_CTRL  = 0u;
    LPUART3_MODIR = 0u;
    LPUART3_BAUD  = (28u << 24) | 3u; /* 80 MHz / (29 * 3) = 919,540 bps (0.22% from 921,600) */
    LPUART3_FIFO  = LPUART_FIFO_RXFE | LPUART_FIFO_TXFE | LPUART_FIFO_RXFLUSH | LPUART_FIFO_TXFLUSH;
    LPUART3_WATER = LPUART_WATER_RXWATER(0);
    LPUART3_STAT  = 0xC01FC000u;
    g_bt_prev3        = 0u;
    g_bt_ready_seen   = 0u;
    g_bt_link_desired = 0u;
    g_bt_link_seq     = 0u;
    g_bt_link_seq_applied = 0u;

    __asm__ volatile("cpsid i" ::: "memory");
    board_irq_attach(IRQ_LPUART3, lpuart3_isr, 0x70u);
    ((volatile uint32_t *)0xE000E280u)[IRQ_LPUART3 >> 5] = (1u << (IRQ_LPUART3 & 31u));
    ((volatile uint32_t *)0xE000E100u)[IRQ_LPUART3 >> 5] = (1u << (IRQ_LPUART3 & 31u));
    LPUART3_CTRL  = LPUART_CTRL_TE | LPUART_CTRL_RE | LPUART_CTRL_RIE | LPUART_CTRL_ORIE;
    __asm__ volatile("cpsie i" ::: "memory");
    g_bt_lpu3_on  = 1u;
}

COLD_TEXT static void lpu3_send_str(const char *s, unsigned len) {
    for (unsigned i = 0u; i < len; i++) {
        uint32_t t0 = board_cycles();
        while (!(LPUART3_STAT & LPUART_STAT_TDRE)) {
            if ((uint32_t)(board_cycles() - t0) > (5u * 600000u)) return;
        }
        LPUART3_DATA = (uint8_t)s[i];
    }
}

COLD_TEXT static void bt_begin_power_cycle(void) {
    g_bt_connected = 0u;
    bt_release_uart_pins_cold();

    /* Release TR2 power FET (B0_07) and XRES (B1_02) to Hi-Z so CYBT discharges cleanly. */
    IOMUXC_SW_MUX_CTL_PAD_GPIO_B0_07 = 0x15u;
    IOMUXC_SW_MUX_CTL_PAD_GPIO_B1_02 = 0x15u;
    GPIO2_GDIR &= ~((1u << 7) | (1u << 18));
    IOMUXC_SW_PAD_CTL_PAD_GPIO_B0_07 = 0u;
    IOMUXC_SW_PAD_CTL_PAD_GPIO_B1_02 = 0u;

    g_bt_state = BT_ST_POWER_OFF_WAIT;
    g_bt_ticks = 6u; /* 60 ms off-time */
}

COLD_TEXT void bt_cybt_init(void) {
    g_bt_inited = 1u;
    g_bt_retries = 0u;
    g_bt_disc_gen = 0u;
    g_bt_rx_err_gen = 0u;
    bt_begin_power_cycle();
}

COLD_TEXT void bt_cybt_tick_100hz(void) {
    if (g_bt_state == BT_ST_IDLE) return;

    if (g_bt_state == BT_ST_READY) {
        bt_sync_link_cold();
        return;
    }

    if (g_bt_state == BT_ST_WAIT_READY) {
        if (g_bt_ready_seen) {
            g_bt_ready_seen = 0u;
            g_bt_state = BT_ST_SETTLE;
            g_bt_ticks = 3u; /* 30 ms settle */
            return;
        }
        if (g_bt_ticks > 0u) {
            g_bt_ticks--;
            return;
        }
        if (g_bt_retries < 2u) {
            g_bt_retries++;
            bt_begin_power_cycle();
        } else {
            bt_cybt_shutdown();
        }
        return;
    }

    if (g_bt_ticks > 0u) {
        g_bt_ticks--;
        if (g_bt_ticks > 0u) return;
    }

    if (g_bt_state == BT_ST_POWER_OFF_WAIT) {
        /* Assert XRES (B1_02 LOW) before enabling VDDIN. */
        IOMUXC_SW_PAD_CTL_PAD_GPIO_B1_02 = (4u << 3);
        GPIO2_DR   &= ~(1u << 18);
        GPIO2_GDIR |=  (1u << 18);
        g_bt_state = BT_ST_HOLD_RESET;
        g_bt_ticks = 1u; /* 10 ms */
    } else if (g_bt_state == BT_ST_HOLD_RESET) {
        /* Power CYBT ON (B0_07 LOW -> TR2 P-FET ON) with SD_B1_06..09 as 100k PD inputs
         * during XRES release (exact verified boot strapping). */
        IOMUXC_SW_PAD_CTL_PAD_GPIO_B0_07 = (4u << 3);
        GPIO2_DR   &= ~(1u << 7);
        GPIO2_GDIR |=  (1u << 7);

        IOMUXC_SW_MUX_CTL_PAD_GPIO_SD_B1_06 = 0x15u; IOMUXC_SW_PAD_CTL_PAD_GPIO_SD_B1_06 = 0x3000u;
        IOMUXC_SW_MUX_CTL_PAD_GPIO_SD_B1_07 = 0x15u; IOMUXC_SW_PAD_CTL_PAD_GPIO_SD_B1_07 = 0x3000u;
        IOMUXC_SW_MUX_CTL_PAD_GPIO_SD_B1_08 = 0x15u; IOMUXC_SW_PAD_CTL_PAD_GPIO_SD_B1_08 = 0x3000u;
        IOMUXC_SW_MUX_CTL_PAD_GPIO_SD_B1_09 = 0x15u; IOMUXC_SW_PAD_CTL_PAD_GPIO_SD_B1_09 = 0x3000u;
        GPIO3_GDIR &= ~(0xFu << 6);

        g_bt_state = BT_ST_POWER_ON_WAIT;
        g_bt_ticks = 7u; /* 70 ms power rail ramp */
    } else if (g_bt_state == BT_ST_POWER_ON_WAIT) {
        /* Init LPUART3 and release XRES (B1_02 Hi-Z -> CYBT boots and emits \x7fU). */
        lpu3_init();
        GPIO2_GDIR &= ~(1u << 18);
        IOMUXC_SW_PAD_CTL_PAD_GPIO_B1_02 = 0u;
        g_bt_state = BT_ST_WAIT_READY;
        g_bt_ticks = 150u; /* 1.5 s boot timeout */
    } else if (g_bt_state == BT_ST_SETTLE) {
        /* Assert CYBT HCI CTS LOW (SD_B1_07) and idle HCI RXD HIGH (SD_B1_08) after \x7fU. */
        IOMUXC_SW_PAD_CTL_PAD_GPIO_SD_B1_07 = 0x3030u;
        GPIO3_DR   &= ~(1u << 7);
        GPIO3_GDIR |=  (1u << 7);
        IOMUXC_SW_PAD_CTL_PAD_GPIO_SD_B1_08 = 0xF030u;
        GPIO3_DR   |=  (1u << 8);
        GPIO3_GDIR |=  (1u << 8);

        /* Derive deterministic per-unit OpenRig BLE MAC (prefix 204F52 ["OR"] + 6 UID hex digits)
         * intentionally distinct from stock IK's 202BDA prefix so OS Bluetooth caches and remembered
         * OpenRig links never collide with stock firmware across RAM-only power cycles. */
        char uid[16];
        bt_uid_hex_cold(uid);
        char mac_cmd[15];
        mac_cmd[0] = 'M';
        mac_cmd[1] = '2'; mac_cmd[2] = '0';
        mac_cmd[3] = '4'; mac_cmd[4] = 'F';
        mac_cmd[5] = '5'; mac_cmd[6] = '2';
        for (unsigned i = 0u; i < 6u; i++) mac_cmd[7u + i] = uid[10u + i];
        mac_cmd[13] = '\n';
        lpu3_send_str(mac_cmd, 14u);

        g_bt_state = BT_ST_SEND_MAC;
        g_bt_ticks = 3u; /* 30 ms */
    } else if (g_bt_state == BT_ST_SEND_MAC) {
        /* Advertised name matches Board::ToneXOnePlus::usb_name() ("ToneX One+") + 4-hex UID suffix.
         * CYBT firmware automatically appends " (Data)", yielding e.g. "ToneX One+ A1B2 (Data)". */
        char uid[16];
        bt_uid_hex_cold(uid);
        char name_cmd[18];
        name_cmd[0]  = 'N';
        name_cmd[1]  = 'T'; name_cmd[2]  = 'o'; name_cmd[3]  = 'n'; name_cmd[4]  = 'e';
        name_cmd[5]  = 'X'; name_cmd[6]  = ' '; name_cmd[7]  = 'O'; name_cmd[8]  = 'n';
        name_cmd[9]  = 'e'; name_cmd[10] = '+'; name_cmd[11] = ' ';
        name_cmd[12] = uid[12];
        name_cmd[13] = uid[13];
        name_cmd[14] = uid[14];
        name_cmd[15] = uid[15];
        name_cmd[16] = '\n';
        lpu3_send_str(name_cmd, 17u);

        g_bt_state = BT_ST_SEND_NAME;
        g_bt_ticks = 3u; /* 30 ms */
    } else if (g_bt_state == BT_ST_SEND_NAME) {
        static const char k_ble[2] COLD_RODATA = { 'B', '\n' };
        lpu3_send_str(k_ble, 2u);
        g_bt_state = BT_ST_SEND_ADV;
        g_bt_ticks = 2u; /* 20 ms */
    } else if (g_bt_state == BT_ST_SEND_ADV) {
        g_bt_state = BT_ST_READY;
        bt_sync_link_cold();
    }
}

COLD_TEXT void bt_cybt_poll(bt_sysex_cb_t on_sysex, bt_midi_cb_t on_midi) {
    bt_cybt_tx_pump();
    if (!g_bt_connected || !g_bt_lpu7_on) return;

    if (g_bt_rx_ovf) {
        /* Overflow or UART overrun: atomically flush the ring and drop any in-flight SysEx/MIDI
         * frame so truncated bytes can never be stitched into a valid message. */
        __asm__ volatile("cpsid i" ::: "memory");
        g_bt_rx_rd = g_bt_rx_wr;
        g_bt_rx_ovf = 0u;
        GPIO3_DR &= ~(1u << 7);
        __asm__ volatile("cpsie i" ::: "memory");
        g_bt_rx_err_gen++;
        g_bt_in_sysex = 0u;
        g_bt_sysex_ovf = 0u;
        g_bt_sysex_len = 0;
        bt_midi_reset_cold();
        return;
    }

    /* Process up to 128 RX bytes per poll so long incoming bursts interleave cleanly with audio. */
    for (unsigned n = 0u; n < 128u && g_bt_connected && g_bt_lpu7_on && g_bt_rx_rd != g_bt_rx_wr; n++) {
        if (g_bt_rx_ovf) break;
        if (g_bt_link_seq != g_bt_link_seq_applied) {
            bt_sync_link_cold();
            break;
        }
        uint32_t rd = g_bt_rx_rd;
        uint8_t b = g_bt_rx_ring[rd & BT_RX_RING_MASK];
        __asm__ volatile("" ::: "memory");
        g_bt_rx_rd = rd + 1u;

        if (b >= 0xF8u) {
            continue; /* Real-time bytes ignored without disturbing active SysEx */
        }
        if (b == 0xF0u) {
            if (g_bt_in_sysex) g_bt_rx_err_gen++;
            g_bt_in_sysex = 1u;
            g_bt_sysex_ovf = 0u;
            g_bt_sysex_len = 0;
            g_bt_sysex_buf[g_bt_sysex_len++] = b;
            bt_midi_reset_cold();
            continue;
        }
        if (g_bt_in_sysex) {
            if (b == 0xF7u) {
                bt_midi_reset_cold();
                if (!g_bt_sysex_ovf && g_bt_sysex_len < (int)BT_SYSEX_MAX) {
                    g_bt_sysex_buf[g_bt_sysex_len++] = b;
                    if (on_sysex) on_sysex(g_bt_sysex_buf, g_bt_sysex_len);
                }
                g_bt_in_sysex = 0u;
                g_bt_sysex_ovf = 0u;
                g_bt_sysex_len = 0;
                continue;
            }
            if (b & 0x80u) {
                /* Unterminated SysEx interrupted by another status byte: abort SysEx cleanly. */
                g_bt_rx_err_gen++;
                g_bt_in_sysex = 0u;
                g_bt_sysex_ovf = 0u;
                g_bt_sysex_len = 0;
                bt_midi_feed_cold(b, on_midi);
                continue;
            }
            if (g_bt_sysex_len < (int)BT_SYSEX_MAX - 1) {
                g_bt_sysex_buf[g_bt_sysex_len++] = b;
            } else {
                g_bt_sysex_ovf = 1u;
                g_bt_rx_err_gen++;
            }
            continue;
        }
        bt_midi_feed_cold(b, on_midi);
    }

    /* Reassert CYBT HCI UART_CTS LOW once RX ring drains below 256 B. */
    if (g_bt_connected && g_bt_lpu7_on) {
        __asm__ volatile("cpsid i" ::: "memory");
        if (!g_bt_rx_ovf && (uint32_t)(g_bt_rx_wr - g_bt_rx_rd) < 256u) {
            GPIO3_DR &= ~(1u << 7);
        }
        __asm__ volatile("cpsie i" ::: "memory");
    }

    bt_cybt_tx_pump();
}

#endif /* TONEX_ONE_PLUS */
