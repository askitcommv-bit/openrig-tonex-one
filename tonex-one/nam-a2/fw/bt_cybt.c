#ifdef TONEX_ONE_PLUS

#include "bt_cybt.h"
#include "board.h"
#include "cold.h"
#ifdef TONEX_ONE_PLUS_BLE_CENTRAL
#include "sdram.h"
#include "qspi_ro.h"
#endif
#include "../deps/imxrt.h"

#define BT_OCOTP_CFG0 (*(const volatile uint32_t *)0x401F4410u)
#define BT_OCOTP_CFG1 (*(const volatile uint32_t *)0x401F4420u)

#define BT_BAUD_921600 ((28u << 24) | 3u)  /* 80 MHz / (29 * 3)  = 919,540 bps */

#ifdef TONEX_ONE_PLUS_BLE_CENTRAL
/* Marker verified by tonex-sdp/build.rs when bundling --features cybt-ble-central. */
static const char k_cybt_central_marker[] COLD_RODATA __attribute__((used)) = "OR_CYBT_CENTRAL";

#define BT_BAUD_115200     ((28u << 24) | 24u) /* 80 MHz / (29 * 24) = 114,942 bps */
#define BT_FRM_SYNC0       0xAAu
#define BT_FRM_SYNC1       0x55u
#define BT_CH_APP_DATA     0x01u
#define BT_CH_CTRL_MIDI    0x02u
#define BT_CH_CONTROL      0x03u

#define BT_CTL_SET_CONFIG  0x01u
#define BT_CTL_PING        0x05u
#define BT_CTL_RADAR_SCAN  0x06u
#define BT_EVT_READY       0x80u
#define BT_EVT_APP_STATE   0x81u
#define BT_EVT_CTRL_STATE  0x82u
#define BT_EVT_APP_FLOW    0x83u
#define BT_EVT_CTRL_DIAG   0x84u
#define BT_EVT_RADAR_ENTRY 0x85u
#define BT_FRM_MAX         256u
#endif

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

#ifdef TONEX_ONE_PLUS_BLE_CENTRAL
/* Controller BLE-MIDI channel + MMC parser state (isolated from App SysEx). */
static uint8_t  g_ctrl_midi_status;
static uint8_t  g_ctrl_midi_d0;
static uint8_t  g_ctrl_midi_need;
static uint8_t  g_ctrl_in_sysex;

/* Multiplexed frame decoder state (RAM-HCD mode). */
static uint8_t  g_frm_buf[BT_FRM_MAX] __attribute__((section(".dtcm")));
static uint8_t  g_frm_state;
static uint8_t  g_frm_ch;
static uint16_t g_frm_len;
static uint16_t g_frm_pos;

/* Non-blocking ROM HCI .hcd streamer state. */
static const uint8_t *g_hcd_ptr;
static uint32_t g_hcd_len;
static uint32_t g_hcd_off;
static uint16_t g_hcd_expect_op;
static uint8_t  g_hcd_launched;
static uint8_t  g_hcd_cfg_sent;
static uint8_t  g_hcd_rsp[7];
static uint8_t  g_hcd_rsp_len;
#endif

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
#ifdef TONEX_ONE_PLUS_BLE_CENTRAL
    ,
    BT_ST_HCD_OFF,
    BT_ST_HCD_HOLD,
    BT_ST_HCD_REL_XRES,
    BT_ST_HCD_REL_REC,
    BT_ST_HCD_STREAM,
    BT_ST_HCD_SWITCH_BAUD,
    BT_ST_HCD_WAIT_READY,
    BT_ST_HCD_RUN
#endif
};

static uint8_t  g_bt_inited = 0u;
#ifdef TONEX_ONE_PLUS_BLE_CENTRAL
static uint8_t  g_bt_use_hcd = 0u;
#endif
static uint8_t  g_bt_state = BT_ST_IDLE;
static uint16_t g_bt_ticks = 0u;
static uint8_t  g_bt_retries = 0u;
static volatile uint8_t  g_bt_prev3 = 0u;
static volatile uint8_t  g_bt_ready_seen = 0u;
static volatile uint8_t  g_bt_link_desired = 0u;
static volatile uint32_t g_bt_link_seq = 0u;
static uint32_t g_bt_link_seq_applied = 0u;
static volatile uint8_t  g_bt_connected = 0u;
#ifdef TONEX_ONE_PLUS_BLE_CENTRAL
static uint8_t  g_bt_app_flow_paused = 0u;
static uint8_t  g_bt_ctrl_connected = 0u;
static uint32_t g_bt_ctrl_gen = 0u;
static uint8_t  g_bt_ctrl_state = 0u;
static uint8_t  g_bt_ctrl_addr_type = 0u;
static uint8_t  g_bt_ctrl_bda[6];
static uint8_t  g_bt_ctrl_name_len = 0u;
static uint8_t  g_bt_ctrl_name[28];
static uint8_t  g_bt_diag[16];
typedef struct {
    uint8_t valid;
    uint8_t addr_type;
    uint8_t bda[6];
    int8_t  rssi;
    uint8_t flags;
    uint8_t name_len;
    uint8_t name[28];
} bt_radar_entry_t;
static bt_radar_entry_t g_bt_radar[8];
static uint8_t  g_bt_radar_count = 0u;
#endif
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

#ifdef TONEX_ONE_PLUS_BLE_CENTRAL
COLD_TEXT static void bt_ctrl_midi_reset_cold(void) {
    g_ctrl_midi_status = 0u;
    g_ctrl_midi_d0 = 0u;
    g_ctrl_midi_need = 0u;
    g_ctrl_in_sysex = 0u;
}
#endif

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

#ifdef TONEX_ONE_PLUS_BLE_CENTRAL
COLD_TEXT static void bt_app_rx_byte_cold(uint8_t b, bt_sysex_cb_t on_sysex, bt_midi_cb_t on_midi) {
#else
static inline __attribute__((always_inline)) void bt_app_rx_byte_cold(uint8_t b, bt_sysex_cb_t on_sysex, bt_midi_cb_t on_midi) {
#endif
    if (b >= 0xF8u) {
        if ((b == 0xF8u || b == 0xFAu || b == 0xFBu || b == 0xFCu) && on_midi) {
            on_midi(0x0Fu, b, 0u, 0u);
        }
        return; /* Real-time bytes never disturb active SysEx or running status */
    }
    if (b == 0xF0u) {
        if (g_bt_in_sysex) g_bt_rx_err_gen++;
        g_bt_in_sysex = 1u;
        g_bt_sysex_ovf = 0u;
        g_bt_sysex_len = 0;
        g_bt_sysex_buf[g_bt_sysex_len++] = b;
        bt_midi_reset_cold();
        return;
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
            return;
        }
        if (b & 0x80u) {
            /* Unterminated SysEx interrupted by another status byte: abort SysEx cleanly. */
            g_bt_rx_err_gen++;
            g_bt_in_sysex = 0u;
            g_bt_sysex_ovf = 0u;
            g_bt_sysex_len = 0;
            bt_midi_feed_cold(b, on_midi);
            return;
        }
        if (g_bt_sysex_len < (int)BT_SYSEX_MAX - 1) {
            g_bt_sysex_buf[g_bt_sysex_len++] = b;
        } else {
            g_bt_sysex_ovf = 1u;
            g_bt_rx_err_gen++;
        }
        return;
    }
    bt_midi_feed_cold(b, on_midi);
}

#ifdef TONEX_ONE_PLUS_BLE_CENTRAL
COLD_TEXT static void bt_ctrl_rx_byte_cold(uint8_t b, bt_midi_cb_t cb) {
    if (b >= 0xF8u) {
        if ((b == 0xF8u || b == 0xFAu || b == 0xFBu || b == 0xFCu) && cb) {
            cb(0x0Fu, b, 0u, 0u);
        }
        return;
    }
    if (b == 0xF0u) {
        g_ctrl_in_sysex = 1u;
        g_ctrl_midi_status = 0u;
        g_ctrl_midi_need = 0u;
        if (cb) cb(0x05u, 0xF0u, 0u, 0u);
        return;
    }
    if (g_ctrl_in_sysex) {
        if (b == 0xF7u) {
            g_ctrl_in_sysex = 0u;
            if (cb) cb(0x05u, 0xF7u, 0u, 0u);
            return;
        }
        if ((b & 0x80u) == 0u) {
            if (cb) cb(0x05u, b, 0u, 0u);
            return;
        }
        g_ctrl_in_sysex = 0u;
        if (cb) cb(0x05u, b, 0u, 0u);
    }
    if (b & 0x80u) {
        if (b >= 0xF0u) {
            g_ctrl_midi_status = 0u;
            g_ctrl_midi_need = 0u;
            return;
        }
        g_ctrl_midi_status = b;
        uint8_t hi = b & 0xF0u;
        g_ctrl_midi_need = (hi == 0xC0u || hi == 0xD0u) ? 1u : 2u;
        return;
    }
    if (!g_ctrl_midi_status || !g_ctrl_midi_need) return;
    uint8_t cin = (uint8_t)(g_ctrl_midi_status >> 4);
    if (g_ctrl_midi_need == 1u) {
        if (cb) cb(cin, g_ctrl_midi_status, b, 0u);
    } else if (g_ctrl_midi_need == 2u) {
        g_ctrl_midi_d0 = b;
        g_ctrl_midi_need = 3u;
    } else {
        g_ctrl_midi_need = 2u;
        if (cb) cb(cin, g_ctrl_midi_status, g_ctrl_midi_d0, b);
    }
}

COLD_TEXT static int bt_hcd_validate_cold(const uint8_t *ptr, uint32_t len, uint32_t expected_crc) {
    if (!ptr || len < 7u) return 0;
    if (qspi_crc32(ptr, len) != expected_crc) return 0;
    uint32_t off = 0u;
    uint32_t launches = 0u;
    while (off < len) {
        if (off + 3u > len) return 0;
        uint16_t op = (uint16_t)ptr[off] | (uint16_t)((uint16_t)ptr[off + 1u] << 8);
        uint8_t plen = ptr[off + 2u];
        if (off + 3u + (uint32_t)plen > len) return 0;
        if (op == 0xFC4Cu) {
            if (plen < 4u) return 0;
            uint32_t addr = (uint32_t)ptr[off + 3u]
                          | ((uint32_t)ptr[off + 4u] << 8)
                          | ((uint32_t)ptr[off + 5u] << 16)
                          | ((uint32_t)ptr[off + 6u] << 24);
            uint32_t dlen = (uint32_t)plen - 4u;
            if (addr >= 0x01000000u || dlen > (0x01000000u - addr)) return 0;
        } else if (op == 0xFC4Eu) {
            if (plen != 4u || (off + 3u + (uint32_t)plen) != len) return 0;
            uint32_t launch_addr = (uint32_t)ptr[off + 3u]
                                 | ((uint32_t)ptr[off + 4u] << 8)
                                 | ((uint32_t)ptr[off + 5u] << 16)
                                 | ((uint32_t)ptr[off + 6u] << 24);
            if (launch_addr >= 0x01000000u && launch_addr != 0xFFFFFFFFu) return 0;
            launches++;
        } else {
            return 0;
        }
        off += 3u + (uint32_t)plen;
    }
    return (launches == 1u) ? 1 : 0;
}
#endif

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
#ifdef TONEX_ONE_PLUS_BLE_CENTRAL
    GPIO2_GDIR &= ~(1u << 28);
    IOMUXC_SW_MUX_CTL_PAD_GPIO_B1_12 = 0x15u; IOMUXC_SW_PAD_CTL_PAD_GPIO_B1_12 = 0u;
#endif
}

#ifdef TONEX_ONE_PLUS_BLE_CENTRAL
COLD_TEXT static void lpu7_start_baud(uint32_t baud_reg) {
#else
COLD_TEXT static void lpu7_start(void) {
#endif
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
#ifdef TONEX_ONE_PLUS_BLE_CENTRAL
    LPUART7_BAUD  = baud_reg;
#else
    LPUART7_BAUD  = BT_BAUD_921600;
#endif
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
#ifdef TONEX_ONE_PLUS_BLE_CENTRAL
    bt_ctrl_midi_reset_cold();
#endif

    __asm__ volatile("cpsid i" ::: "memory");
    board_irq_attach(IRQ_LPUART7, lpuart7_isr, 0x60u);
    ((volatile uint32_t *)0xE000E280u)[IRQ_LPUART7 >> 5] = (1u << (IRQ_LPUART7 & 31u));
    ((volatile uint32_t *)0xE000E100u)[IRQ_LPUART7 >> 5] = (1u << (IRQ_LPUART7 & 31u));
    LPUART7_CTRL = LPUART_CTRL_TE | LPUART_CTRL_RE | LPUART_CTRL_RIE | LPUART_CTRL_ORIE;
    GPIO3_DR &= ~(1u << 7); /* Assert CYBT HCI UART_CTS LOW (ready to receive) */
    __asm__ volatile("cpsie i" ::: "memory");
    g_bt_lpu7_on = 1u;
}

#ifdef TONEX_ONE_PLUS_BLE_CENTRAL
COLD_TEXT static void bt_tx_push_bytes_cold(const uint8_t *data, uint32_t len) {
    for (uint32_t i = 0u; i < len; i++) {
        g_bt_tx_ring[g_bt_tx_wr & BT_TX_RING_MASK] = data[i];
        g_bt_tx_wr++;
    }
}

COLD_TEXT static int bt_hcd_send_frame_cold(uint8_t ch, const uint8_t *payload, uint16_t len) {
    if (!g_bt_lpu7_on || len > 252u) return 0;
    uint32_t used = (uint32_t)(g_bt_tx_wr - g_bt_tx_rd);
    uint32_t need = 5u + (uint32_t)len;
    if (used + need > BT_TX_RING_SIZE) return 0;
    uint8_t hdr[5] = {
        BT_FRM_SYNC0, BT_FRM_SYNC1, ch,
        (uint8_t)(len & 0xFFu), (uint8_t)(len >> 8)
    };
    bt_tx_push_bytes_cold(hdr, 5u);
    if (len > 0u) bt_tx_push_bytes_cold(payload, len);
    bt_cybt_tx_pump();
    return 1;
}

COLD_TEXT static uint32_t bt_hcd_framed_size_cold(int len) {
    uint32_t n = (uint32_t)len;
    uint32_t chunks = (n + 251u) / 252u;
    return n + chunks * 5u;
}

COLD_TEXT static void bt_hcd_send_config_cold(void) {
    char uid[16];
    bt_uid_hex_cold(uid);
    uint32_t lo = BT_OCOTP_CFG0;
    uint8_t payload[30];
    payload[0]  = BT_CTL_SET_CONFIG;
    payload[1]  = 0xD0u;
    payload[2]  = 0x4Fu;
    payload[3]  = 0x52u;
    payload[4]  = (uint8_t)((lo >> 16) & 0xFFu);
    payload[5]  = (uint8_t)((lo >> 8) & 0xFFu);
    payload[6]  = (uint8_t)(lo & 0xFFu);
    payload[7]  = 22u; /* "ToneX One+ XXXX (Data)" */
    payload[8]  = 'T'; payload[9]  = 'o'; payload[10] = 'n'; payload[11] = 'e';
    payload[12] = 'X'; payload[13] = ' '; payload[14] = 'O'; payload[15] = 'n';
    payload[16] = 'e'; payload[17] = '+'; payload[18] = ' ';
    payload[19] = (uint8_t)uid[12];
    payload[20] = (uint8_t)uid[13];
    payload[21] = (uint8_t)uid[14];
    payload[22] = (uint8_t)uid[15];
    payload[23] = ' '; payload[24] = '('; payload[25] = 'D'; payload[26] = 'a';
    payload[27] = 't'; payload[28] = 'a'; payload[29] = ')';
    (void)bt_hcd_send_frame_cold(BT_CH_CONTROL, payload, 30u);
}
#endif

/* Reconciles the main-loop link state with ordered \x7fC / \x7fc events captured by lpuart3_isr. */
COLD_TEXT static void bt_sync_link_cold(void) {
#ifdef TONEX_ONE_PLUS_BLE_CENTRAL
    if (g_bt_use_hcd) return;
#endif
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
#ifdef TONEX_ONE_PLUS_BLE_CENTRAL
        lpu7_start_baud(BT_BAUD_921600);
#else
        lpu7_start();
#endif
        g_bt_connected = 1u;
    }
}

COLD_TEXT void bt_cybt_shutdown(void) {
    if (!g_bt_inited) return;
    g_bt_inited = 0u;
#ifdef TONEX_ONE_PLUS_BLE_CENTRAL
    g_bt_use_hcd = 0u;
    g_bt_app_flow_paused = 0u;
    g_bt_ctrl_connected = 0u;
#endif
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

#ifdef TONEX_ONE_PLUS_BLE_CENTRAL
COLD_TEXT int bt_cybt_ctrl_connected(void) {
    return (g_bt_use_hcd && g_bt_state == BT_ST_HCD_RUN && g_bt_ctrl_connected) ? 1 : 0;
}

COLD_TEXT uint32_t bt_cybt_ctrl_generation(void) {
    return g_bt_ctrl_gen;
}

COLD_TEXT int bt_cybt_ctrl_send_midi(const uint8_t *msg, int len) {
    if (!bt_cybt_ctrl_connected() || !g_bt_lpu7_on || !msg || len <= 0 || len > 18) return 0;
    return bt_hcd_send_frame_cold(BT_CH_CTRL_MIDI, msg, (uint16_t)len);
}

COLD_TEXT int bt_cybt_ctrl_ping(void) {
    if (!g_bt_use_hcd || g_bt_state != BT_ST_HCD_RUN || !g_bt_lpu7_on) return 0;
    uint8_t cmd = BT_CTL_PING;
    return bt_hcd_send_frame_cold(BT_CH_CONTROL, &cmd, 1u);
}

COLD_TEXT int bt_cybt_ctrl_radar_scan(void) {
    if (!g_bt_use_hcd || g_bt_state != BT_ST_HCD_RUN || !g_bt_lpu7_on) return 0;
    uint8_t cmd = BT_CTL_RADAR_SCAN;
    if (!bt_hcd_send_frame_cold(BT_CH_CONTROL, &cmd, 1u)) return 0;
    g_bt_radar_count = 0u;
    for (uint8_t i = 0u; i < 8u; i++) g_bt_radar[i].valid = 0u;
    return 1;
}

COLD_TEXT int bt_cybt_get_diag(uint8_t *out, int max_len) {
    if (!out || max_len < 29) return 0;
    uint8_t nlen = g_bt_ctrl_name_len > 27u ? 27u : g_bt_ctrl_name_len;
    int total = 29 + (int)nlen;
    if (total > max_len) return 0;
    out[0] = g_bt_use_hcd;
    out[1] = g_bt_state;
    out[2] = g_bt_connected;
    out[3] = g_bt_ctrl_state;
    out[4] = g_bt_ctrl_addr_type;
    for (int i = 0; i < 6; i++) out[5 + i] = g_bt_ctrl_bda[i];
    for (int i = 0; i < 16; i++) out[11 + i] = g_bt_diag[i];
    out[27] = g_bt_radar_count;
    out[28] = nlen;
    for (uint8_t i = 0u; i < nlen; i++) out[29u + i] = g_bt_ctrl_name[i];
    return total;
}

COLD_TEXT int bt_cybt_get_radar(uint8_t idx, uint8_t *out, int max_len, uint8_t *count_out) {
    if (count_out) *count_out = g_bt_radar_count;
    if (!out || idx >= 8u || idx >= g_bt_radar_count || !g_bt_radar[idx].valid) return 0;
    const bt_radar_entry_t *e = &g_bt_radar[idx];
    uint8_t nlen = e->name_len > 27u ? 27u : e->name_len;
    int total = 10 + (int)nlen;
    if (total > max_len) return 0;
    out[0] = e->addr_type;
    for (int i = 0; i < 6; i++) out[1 + i] = e->bda[i];
    out[7] = (uint8_t)e->rssi;
    out[8] = e->flags;
    out[9] = nlen;
    for (uint8_t i = 0u; i < nlen; i++) out[10u + i] = e->name[i];
    return total;
}
#endif

COLD_TEXT int bt_cybt_tx_idle(void) {
    if (!g_bt_connected || !g_bt_lpu7_on) return 1;
#ifdef TONEX_ONE_PLUS_BLE_CENTRAL
    if (g_bt_use_hcd && g_bt_state != BT_ST_HCD_RUN) return 1;
#endif
    return (g_bt_tx_rd == g_bt_tx_wr && (LPUART7_STAT & LPUART_STAT_TC)) ? 1 : 0;
}

COLD_TEXT int bt_cybt_tx_has_room(int len) {
    if (!g_bt_connected || !g_bt_lpu7_on || len <= 0) return 0;
#ifdef TONEX_ONE_PLUS_BLE_CENTRAL
    if (g_bt_use_hcd && (g_bt_state != BT_ST_HCD_RUN || g_bt_app_flow_paused)) return 0;
    uint32_t used = (uint32_t)(g_bt_tx_wr - g_bt_tx_rd);
    uint32_t need = g_bt_use_hcd ? bt_hcd_framed_size_cold(len) : (uint32_t)len;
    return (used + need <= BT_TX_RING_SIZE) ? 1 : 0;
#else
    uint32_t used = (uint32_t)(g_bt_tx_wr - g_bt_tx_rd);
    return (used + (uint32_t)len <= BT_TX_RING_SIZE) ? 1 : 0;
#endif
}

COLD_TEXT void bt_cybt_tx_pump(void) {
    bt_sync_link_cold();
#ifdef TONEX_ONE_PLUS_BLE_CENTRAL
    int tx_active = g_bt_lpu7_on && (g_bt_use_hcd
        ? (g_bt_state == BT_ST_HCD_STREAM || g_bt_state == BT_ST_HCD_SWITCH_BAUD ||
           g_bt_state == BT_ST_HCD_WAIT_READY || g_bt_state == BT_ST_HCD_RUN)
        : (g_bt_connected != 0u));
    if (!tx_active) {
#else
    if (!g_bt_connected || !g_bt_lpu7_on) {
#endif
        g_bt_tx_rd = g_bt_tx_wr;
        g_bt_rts_waiting = 0u;
        return;
    }
    if (g_bt_tx_rd == g_bt_tx_wr) {
        g_bt_rts_waiting = 0u;
        return;
    }

    /* Strictly honor CYBT HCI UART_RTS on SD_B1_06 (LOW = ready to receive). Never drop mid-frame
     * in HCD mode; in stock raw mode drop the ring after 250 ms continuous stall so TX never wedges. */
    if ((GPIO3_PSR & (1u << 6)) != 0u) {
#ifdef TONEX_ONE_PLUS_BLE_CENTRAL
        if (!g_bt_use_hcd)
#endif
        {
            uint32_t now = board_cycles();
            if (!g_bt_rts_waiting) {
                g_bt_rts_waiting = 1u;
                g_bt_rts_hi_cyc = now;
            } else if ((uint32_t)(now - g_bt_rts_hi_cyc) >= (250u * 600000u)) {
                g_bt_tx_rd = g_bt_tx_wr;
                g_bt_rts_waiting = 0u;
            }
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
#ifdef TONEX_ONE_PLUS_BLE_CENTRAL
    if (g_bt_use_hcd) {
        if (g_bt_state != BT_ST_HCD_RUN) return 0;
        uint32_t used = (uint32_t)(g_bt_tx_wr - g_bt_tx_rd);
        if (used + bt_hcd_framed_size_cold(len) > BT_TX_RING_SIZE) return 0;
        int off = 0;
        while (off < len) {
            int chunk = len - off;
            if (chunk > 252) chunk = 252;
            uint8_t hdr[5] = {
                BT_FRM_SYNC0, BT_FRM_SYNC1, BT_CH_APP_DATA,
                (uint8_t)(chunk & 0xFF), (uint8_t)(chunk >> 8)
            };
            bt_tx_push_bytes_cold(hdr, 5u);
            bt_tx_push_bytes_cold(data + off, (uint32_t)chunk);
            off += chunk;
        }
        bt_cybt_tx_pump();
        return 1;
    }
#endif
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
    LPUART3_BAUD  = BT_BAUD_921600;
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

#ifdef TONEX_ONE_PLUS_BLE_CENTRAL
COLD_TEXT static void bt_power_off_cold(void) {
    if (g_bt_connected) {
        g_bt_connected = 0u;
        g_bt_disc_gen++;
    }
    g_bt_app_flow_paused = 0u;
    g_bt_ctrl_connected = 0u;
    bt_release_uart_pins_cold();

    /* Release TR2 power FET (B0_07) and XRES (B1_02) to Hi-Z so CYBT discharges cleanly. */
    IOMUXC_SW_MUX_CTL_PAD_GPIO_B0_07 = 0x15u;
    IOMUXC_SW_MUX_CTL_PAD_GPIO_B1_02 = 0x15u;
    GPIO2_GDIR &= ~((1u << 7) | (1u << 18));
    IOMUXC_SW_PAD_CTL_PAD_GPIO_B0_07 = 0u;
    IOMUXC_SW_PAD_CTL_PAD_GPIO_B1_02 = 0u;
}

COLD_TEXT static void bt_begin_power_cycle(void) {
    bt_power_off_cold();
    g_bt_state = BT_ST_POWER_OFF_WAIT;
    g_bt_ticks = 6u; /* 60 ms off-time */
}

COLD_TEXT static void bt_begin_hcd_cycle(void) {
    bt_power_off_cold();
    g_bt_state = BT_ST_HCD_OFF;
    g_bt_ticks = 6u; /* 60 ms off-time */
}

COLD_TEXT static void bt_hcd_fail_or_fallback_cold(void) {
    if (g_bt_retries < 2u) {
        g_bt_retries++;
        bt_begin_hcd_cycle();
    } else {
        g_bt_use_hcd = 0u;
        g_bt_retries = 0u;
        bt_begin_power_cycle();
    }
}
#else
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
#endif

COLD_TEXT void bt_cybt_init(void) {
    g_bt_inited = 1u;
    g_bt_retries = 0u;
    g_bt_disc_gen = 0u;
    g_bt_rx_err_gen = 0u;
#ifdef TONEX_ONE_PLUS_BLE_CENTRAL
    g_bt_ctrl_connected = 0u;
    g_bt_ctrl_gen = 0u;

    uint32_t hcd_len = 0u, hcd_crc = 0u;
    const uint8_t *hcd = sdram_cybt_hcd(&hcd_len, &hcd_crc);
    if (bt_hcd_validate_cold(hcd, hcd_len, hcd_crc)) {
        g_hcd_ptr = hcd;
        g_hcd_len = hcd_len;
        g_bt_use_hcd = 1u;
        bt_begin_hcd_cycle();
    } else {
        g_hcd_ptr = 0;
        g_hcd_len = 0u;
        g_bt_use_hcd = 0u;
        bt_begin_power_cycle();
    }
#else
    bt_begin_power_cycle();
#endif
}

#ifdef TONEX_ONE_PLUS_BLE_CENTRAL
COLD_TEXT static void bt_hcd_send_next_rec_cold(void) {
    if (g_hcd_off + 3u > g_hcd_len) {
        bt_hcd_fail_or_fallback_cold();
        return;
    }
    uint16_t op = (uint16_t)g_hcd_ptr[g_hcd_off]
                | (uint16_t)((uint16_t)g_hcd_ptr[g_hcd_off + 1u] << 8);
    uint8_t plen = g_hcd_ptr[g_hcd_off + 2u];
    if (g_hcd_off + 3u + (uint32_t)plen > g_hcd_len) {
        bt_hcd_fail_or_fallback_cold();
        return;
    }
    uint8_t hdr[4] = { 0x01u, (uint8_t)(op & 0xFFu), (uint8_t)(op >> 8), plen };
    bt_tx_push_bytes_cold(hdr, 4u);
    if (plen > 0u) bt_tx_push_bytes_cold(g_hcd_ptr + g_hcd_off + 3u, plen);
    g_hcd_expect_op = op;
    g_hcd_off += 3u + (uint32_t)plen;
    if (op == 0xFC4Eu) g_hcd_launched = 1u;
    g_bt_ticks = 50u; /* 500 ms per-record CC timeout */
    bt_cybt_tx_pump();
}

COLD_TEXT static void bt_hcd_dispatch_frame_cold(uint8_t ch, const uint8_t *data, uint16_t len,
                                                 bt_sysex_cb_t on_sysex, bt_midi_cb_t on_midi,
                                                 bt_midi_cb_t on_ctrl_midi) {
    if (ch == BT_CH_APP_DATA) {
        for (uint16_t i = 0u; i < len; i++) {
            bt_app_rx_byte_cold(data[i], on_sysex, on_midi);
        }
        return;
    }
    if (ch == BT_CH_CTRL_MIDI) {
        for (uint16_t i = 0u; i < len; i++) {
            bt_ctrl_rx_byte_cold(data[i], on_ctrl_midi);
        }
        return;
    }
    if (ch != BT_CH_CONTROL || len == 0u) return;

    uint8_t evt = data[0];
    if (evt == BT_EVT_READY) {
        if (!g_hcd_cfg_sent) {
            g_hcd_cfg_sent = 1u;
            bt_hcd_send_config_cold();
            g_bt_state = BT_ST_HCD_RUN;
            g_bt_ticks = 0u;
        }
    } else if (evt == BT_EVT_APP_STATE && len >= 5u) {
        uint8_t conn = data[1] ? 1u : 0u;
        uint8_t notify = data[2] ? 1u : 0u;
        uint8_t active = (conn && notify) ? 1u : 0u;
        if (g_bt_connected && !active) {
            g_bt_disc_gen++;
            g_bt_rx_err_gen++;
        }
        if (!conn) {
            g_bt_app_flow_paused = 0u;
            g_bt_in_sysex = 0u;
            g_bt_sysex_ovf = 0u;
            g_bt_sysex_len = 0;
            bt_midi_reset_cold();
        }
        g_bt_connected = active;
    } else if (evt == BT_EVT_APP_FLOW && len >= 2u) {
        g_bt_app_flow_paused = data[1] ? 1u : 0u;
    } else if (evt == BT_EVT_CTRL_STATE && len >= 2u) {
        g_bt_ctrl_state = data[1];
        if (len >= 10u) {
            g_bt_ctrl_addr_type = data[2];
            for (int i = 0; i < 6; i++) g_bt_ctrl_bda[i] = data[3 + i];
            uint8_t nlen = data[9];
            if ((uint16_t)10u + nlen > len) nlen = (uint8_t)(len - 10u);
            if (nlen > 27u) nlen = 27u;
            g_bt_ctrl_name_len = nlen;
            for (uint8_t i = 0u; i < nlen; i++) g_bt_ctrl_name[i] = data[10u + i];
            g_bt_ctrl_name[nlen] = 0u;
        }
        uint8_t ready = (data[1] == 8u) ? 1u : 0u; /* CTRL_READY == 8 */
        if (ready && !g_bt_ctrl_connected) {
            g_bt_ctrl_gen++;
        }
        if (ready != g_bt_ctrl_connected) {
            g_bt_ctrl_connected = ready;
            bt_ctrl_midi_reset_cold();
        }
    } else if (evt == BT_EVT_CTRL_DIAG && len >= 17u) {
        for (int i = 0; i < 16; i++) g_bt_diag[i] = data[1 + i];
    } else if (evt == BT_EVT_RADAR_ENTRY && len >= 3u) {
        uint8_t idx = data[1];
        uint8_t cnt = data[2];
        if (cnt > 8u) cnt = 8u;
        g_bt_radar_count = cnt;
        for (uint8_t i = cnt; i < 8u; i++) g_bt_radar[i].valid = 0u;
        if (cnt > 0u && idx < cnt && len >= 13u) {
            bt_radar_entry_t *e = &g_bt_radar[idx];
            e->valid = 1u;
            e->addr_type = data[3];
            for (int i = 0; i < 6; i++) e->bda[i] = data[4 + i];
            e->rssi = (int8_t)data[10];
            e->flags = data[11];
            uint8_t nlen = data[12];
            if ((uint16_t)13u + nlen > len) nlen = (uint8_t)(len - 13u);
            if (nlen > 27u) nlen = 27u;
            e->name_len = nlen;
            for (uint8_t i = 0u; i < nlen; i++) e->name[i] = data[13u + i];
            e->name[nlen] = 0u;
        }
    }
}
#endif

COLD_TEXT void bt_cybt_tick_100hz(void) {
#ifdef TONEX_ONE_PLUS_BLE_CENTRAL
    if (g_bt_state == BT_ST_IDLE || g_bt_state == BT_ST_HCD_RUN) return;
#else
    if (g_bt_state == BT_ST_IDLE) return;
#endif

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
#ifdef TONEX_ONE_PLUS_BLE_CENTRAL
            bt_power_off_cold();
            g_bt_state = BT_ST_IDLE;
            g_bt_inited = 0u;
#else
            bt_cybt_shutdown();
#endif
        }
        return;
    }

#ifdef TONEX_ONE_PLUS_BLE_CENTRAL
    if (g_bt_state == BT_ST_HCD_STREAM || g_bt_state == BT_ST_HCD_SWITCH_BAUD ||
        g_bt_state == BT_ST_HCD_WAIT_READY) {
        if (g_bt_ticks > 0u) {
            g_bt_ticks--;
            if (g_bt_state == BT_ST_HCD_WAIT_READY && g_bt_ticks > 0u && (g_bt_ticks % 25u) == 0u) {
                uint8_t ping = BT_CTL_PING;
                (void)bt_hcd_send_frame_cold(BT_CH_CONTROL, &ping, 1u);
            }
            if (g_bt_ticks > 0u) return;
        }
        bt_hcd_fail_or_fallback_cold();
        return;
    }
#endif

    if (g_bt_ticks > 0u) {
        g_bt_ticks--;
        if (g_bt_ticks > 0u) return;
    }

#ifdef TONEX_ONE_PLUS_BLE_CENTRAL
    /* RAM-only CYW20706A2 ROM HCI bring-up steps */
    if (g_bt_state == BT_ST_HCD_OFF) {
        /* Assert XRES (B1_02=LOW), recovery strap (B1_12=LOW), HCI CTS (SD_B1_07=LOW),
         * HCI RXD idle HIGH (SD_B1_08=HIGH), then power CYBT VDDIN ON (B0_07=LOW). */
        IOMUXC_SW_MUX_CTL_PAD_GPIO_B1_02 = 0x15u;
        IOMUXC_SW_PAD_CTL_PAD_GPIO_B1_02 = (4u << 3);
        GPIO2_DR   &= ~(1u << 18);
        GPIO2_GDIR |=  (1u << 18);

        IOMUXC_SW_MUX_CTL_PAD_GPIO_B1_12 = 0x15u;
        IOMUXC_SW_PAD_CTL_PAD_GPIO_B1_12 = (4u << 3);
        GPIO2_DR   &= ~(1u << 28);
        GPIO2_GDIR |=  (1u << 28);

        IOMUXC_SW_MUX_CTL_PAD_GPIO_SD_B1_06 = 0x15u; IOMUXC_SW_PAD_CTL_PAD_GPIO_SD_B1_06 = 0x3000u;
        IOMUXC_SW_MUX_CTL_PAD_GPIO_SD_B1_07 = 0x15u; IOMUXC_SW_PAD_CTL_PAD_GPIO_SD_B1_07 = 0x3030u;
        IOMUXC_SW_MUX_CTL_PAD_GPIO_SD_B1_08 = 0x15u; IOMUXC_SW_PAD_CTL_PAD_GPIO_SD_B1_08 = 0xF030u;
        IOMUXC_SW_MUX_CTL_PAD_GPIO_SD_B1_09 = 0x15u; IOMUXC_SW_PAD_CTL_PAD_GPIO_SD_B1_09 = 0x7000u;
        GPIO3_DR   = (GPIO3_DR & ~(1u << 7)) | (1u << 8);
        GPIO3_GDIR = (GPIO3_GDIR & ~((1u << 6) | (1u << 9))) | (1u << 7) | (1u << 8);

        IOMUXC_SW_MUX_CTL_PAD_GPIO_B0_07 = 0x15u;
        IOMUXC_SW_PAD_CTL_PAD_GPIO_B0_07 = (4u << 3);
        GPIO2_DR   &= ~(1u << 7);
        GPIO2_GDIR |=  (1u << 7);

        g_bt_state = BT_ST_HCD_HOLD;
        g_bt_ticks = 7u; /* 70 ms power ramp + strap hold */
        return;
    }
    if (g_bt_state == BT_ST_HCD_HOLD) {
        /* Release XRES (B1_02 Hi-Z) while B1_12=LOW and CTS=LOW -> CYW20706 ROM HCI download mode. */
        GPIO2_GDIR &= ~(1u << 18);
        IOMUXC_SW_PAD_CTL_PAD_GPIO_B1_02 = 0u;
        g_bt_state = BT_ST_HCD_REL_XRES;
        g_bt_ticks = 2u; /* 20 ms strap latch */
        return;
    }
    if (g_bt_state == BT_ST_HCD_REL_XRES) {
        /* Release recovery strap (B1_12 Hi-Z). */
        GPIO2_GDIR &= ~(1u << 28);
        IOMUXC_SW_PAD_CTL_PAD_GPIO_B1_12 = 0u;
        g_bt_state = BT_ST_HCD_REL_REC;
        g_bt_ticks = 4u; /* 40 ms ROM UART ready */
        return;
    }
    if (g_bt_state == BT_ST_HCD_REL_REC) {
        lpu7_start_baud(BT_BAUD_115200);
        g_hcd_off = 0u;
        g_hcd_rsp_len = 0u;
        g_hcd_launched = 0u;
        g_hcd_cfg_sent = 0u;
        g_hcd_expect_op = 0x0C03u; /* HCI_Reset */
        static const uint8_t k_hci_reset[4] COLD_RODATA = { 0x01u, 0x03u, 0x0Cu, 0x00u };
        bt_tx_push_bytes_cold(k_hci_reset, 4u);
        g_bt_state = BT_ST_HCD_STREAM;
        g_bt_ticks = 100u; /* 1.0 s timeout for HCI_Reset CC */
        bt_cybt_tx_pump();
        return;
    }
#endif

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

#ifdef TONEX_ONE_PLUS_BLE_CENTRAL
COLD_TEXT void bt_cybt_poll(bt_sysex_cb_t on_sysex, bt_midi_cb_t on_midi, bt_midi_cb_t on_ctrl_midi) {
    bt_cybt_tx_pump();
    if (!g_bt_lpu7_on) return;

    if (g_bt_use_hcd) {
        if (g_bt_state == BT_ST_HCD_SWITCH_BAUD) {
            if (g_bt_tx_rd == g_bt_tx_wr && (LPUART7_STAT & LPUART_STAT_TC)) {
                lpu7_start_baud(BT_BAUD_921600);
                g_frm_state = 0u;
                g_hcd_cfg_sent = 0u;
                g_bt_state = BT_ST_HCD_WAIT_READY;
                g_bt_ticks = 200u; /* 2.0 s for CYBT RAM firmware EVT_READY */
            }
            return;
        }

        if (g_bt_state == BT_ST_HCD_STREAM) {
            if (g_bt_rx_ovf) {
                bt_hcd_fail_or_fallback_cold();
                return;
            }
            for (unsigned n = 0u; n < 32u && g_bt_state == BT_ST_HCD_STREAM && g_bt_rx_rd != g_bt_rx_wr; n++) {
                uint32_t rd = g_bt_rx_rd;
                uint8_t b = g_bt_rx_ring[rd & BT_RX_RING_MASK];
                __asm__ volatile("" ::: "memory");
                g_bt_rx_rd = rd + 1u;

                if (g_hcd_rsp_len == 0u) {
                    if (b != 0x04u) continue;
                } else if (g_hcd_rsp_len == 1u) {
                    if (b != 0x0Eu) {
                        g_hcd_rsp_len = (b == 0x04u) ? 1u : 0u;
                        continue;
                    }
                }
                g_hcd_rsp[g_hcd_rsp_len++] = b;
                if (g_hcd_rsp_len < 7u) continue;

                g_hcd_rsp_len = 0u;
                uint16_t rx_op = (uint16_t)g_hcd_rsp[4] | (uint16_t)((uint16_t)g_hcd_rsp[5] << 8);
                if (g_hcd_rsp[2] != 0x04u || rx_op != g_hcd_expect_op || g_hcd_rsp[6] != 0x00u) {
                    bt_hcd_fail_or_fallback_cold();
                    return;
                }
                if (g_hcd_launched) {
                    g_bt_state = BT_ST_HCD_SWITCH_BAUD;
                    g_bt_ticks = 20u;
                    return;
                }
                bt_hcd_send_next_rec_cold();
            }
            return;
        }

        if (g_bt_state != BT_ST_HCD_WAIT_READY && g_bt_state != BT_ST_HCD_RUN) return;

        if (g_bt_rx_ovf) {
            __asm__ volatile("cpsid i" ::: "memory");
            g_bt_rx_rd = g_bt_rx_wr;
            g_bt_rx_ovf = 0u;
            GPIO3_DR &= ~(1u << 7);
            __asm__ volatile("cpsie i" ::: "memory");
            g_bt_rx_err_gen++;
            g_frm_state = 0u;
            g_bt_in_sysex = 0u;
            g_bt_sysex_ovf = 0u;
            g_bt_sysex_len = 0;
            bt_midi_reset_cold();
            bt_ctrl_midi_reset_cold();
            return;
        }

        for (unsigned n = 0u; n < 256u && g_bt_lpu7_on && g_bt_rx_rd != g_bt_rx_wr; n++) {
            if (g_bt_rx_ovf) break;
            uint32_t rd = g_bt_rx_rd;
            uint8_t b = g_bt_rx_ring[rd & BT_RX_RING_MASK];
            __asm__ volatile("" ::: "memory");
            g_bt_rx_rd = rd + 1u;

            if (g_frm_state == 0u) {
                if (b == BT_FRM_SYNC0) g_frm_state = 1u;
            } else if (g_frm_state == 1u) {
                if (b == BT_FRM_SYNC1) g_frm_state = 2u;
                else if (b != BT_FRM_SYNC0) g_frm_state = 0u;
            } else if (g_frm_state == 2u) {
                g_frm_ch = b;
                g_frm_state = 3u;
            } else if (g_frm_state == 3u) {
                g_frm_len = b;
                g_frm_state = 4u;
            } else if (g_frm_state == 4u) {
                g_frm_len |= (uint16_t)((uint16_t)b << 8);
                g_frm_pos = 0u;
                if (g_frm_len > BT_FRM_MAX) {
                    g_frm_state = 0u;
                } else if (g_frm_len == 0u) {
                    bt_hcd_dispatch_frame_cold(g_frm_ch, g_frm_buf, 0u, on_sysex, on_midi, on_ctrl_midi);
                    g_frm_state = 0u;
                } else {
                    g_frm_state = 5u;
                }
            } else if (g_frm_state == 5u) {
                g_frm_buf[g_frm_pos++] = b;
                if (g_frm_pos >= g_frm_len) {
                    bt_hcd_dispatch_frame_cold(g_frm_ch, g_frm_buf, g_frm_len, on_sysex, on_midi, on_ctrl_midi);
                    g_frm_state = 0u;
                }
            } else {
                g_frm_state = 0u;
            }
        }
        if (g_bt_lpu7_on) {
            __asm__ volatile("cpsid i" ::: "memory");
            if (!g_bt_rx_ovf && (uint32_t)(g_bt_rx_wr - g_bt_rx_rd) < 256u) {
                GPIO3_DR &= ~(1u << 7);
            }
            __asm__ volatile("cpsie i" ::: "memory");
        }
        bt_cybt_tx_pump();
        return;
    }
    if (!g_bt_connected) return;
#else
COLD_TEXT void bt_cybt_poll(bt_sysex_cb_t on_sysex, bt_midi_cb_t on_midi) {
    bt_cybt_tx_pump();
    if (!g_bt_connected || !g_bt_lpu7_on) return;
#endif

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

    /* Stock IK v2.0.2 raw byte path: up to 128 RX bytes per poll. */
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
        bt_app_rx_byte_cold(b, on_sysex, on_midi);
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
