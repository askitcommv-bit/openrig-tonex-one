#include <string.h>
#include <stdint.h>
#include "sparcommon.h"
#include "wiced_bt_cfg.h"
#include "wiced_bt_dev.h"
#include "wiced_bt_ble.h"
#include "wiced_bt_gatt.h"
#include "wiced_bt_gatt_defs.h"
#include "wiced_bt_l2c.h"
#include "wiced_bt_stack.h"
#include "wiced_platform.h"
#include "wiced_transport.h"
#include "wiced_timer.h"
#include "wiced_power_save.h"

extern const wiced_bt_cfg_settings_t wiced_bt_cfg_settings;
extern const wiced_bt_cfg_buf_pool_t wiced_bt_cfg_buf_pools[WICED_BT_CFG_NUM_BUF_POOLS];
extern uint32_t wiced_bt_ble_get_available_tx_buffers(void);

/* Unused SPI transport stubs required by wiced_transport_lib.a (UART-only build) */
uint8_t spi_get_mode(void) { return 0; }
uint16_t spi_slave_tx_data(uint8_t *p_data, uint16_t len) { (void)p_data; (void)len; return 0; }
wiced_result_t wiced_trans_spi_init(void *cfg) { (void)cfg; return WICED_ERROR; }
void wiced_trans_spi_register_data_received_cb(void *cb) { (void)cb; }

/* Multiplexed frame protocol on HCI UART (LPUART7 @ 921600 bps, RTS/CTS):
 * [0xAA, 0x55, ch, len_lo, len_hi, payload[len]] (len <= 252)
 */
#define FRM_SYNC0       0xAAu
#define FRM_SYNC1       0x55u
#define CH_APP_DATA     0x01u
#define CH_CTRL_MIDI    0x02u
#define CH_CONTROL      0x03u

#define CTL_SET_CONFIG       0x01u /* RT->CYBT: [bdaddr[6], name_len, name...] */
#define CTL_CTRL_SCAN_MODE   0x02u /* RT->CYBT: [mode: 0=off, 1=auto_connect] */
#define CTL_CTRL_CONNECT     0x03u /* RT->CYBT: [addr_type, bdaddr[6]] */
#define CTL_CTRL_DISCONNECT  0x04u /* RT->CYBT: [] */
#define CTL_PING             0x05u /* RT->CYBT: [] */
#define CTL_RADAR_SCAN       0x06u /* RT->CYBT: [] clear cooldowns & restart scan */

#define EVT_READY            0x80u /* CYBT->RT: [ver_maj, ver_min] */
#define EVT_APP_STATE        0x81u /* CYBT->RT: [conn, notify_en, mtu_lo, mtu_hi] */
#define EVT_CTRL_STATE       0x82u /* CYBT->RT: [state, addr_type, bdaddr[6], name_len, name...] */
#define EVT_APP_FLOW         0x83u /* CYBT->RT: [paused: 0|1] */
#define EVT_CTRL_DIAG        0x84u /* CYBT->RT: [16 bytes telemetry] */
#define EVT_RADAR_ENTRY      0x85u /* CYBT->RT: [idx, count, addr_type, bda[6], rssi, flags, name_len, name...] */

enum {
    HDLS_GAP               = 0x0001,
    HDLC_GAP_DEV_NAME      = 0x0002,
    HDLC_GAP_DEV_NAME_VAL  = 0x0003,
    HDLC_GAP_APPEAR        = 0x0004,
    HDLC_GAP_APPEAR_VAL    = 0x0005,
    HDLS_GATT              = 0x0006,
    HDLS_TR_SVC            = 0x0010,
    HDLC_TR_WRITE          = 0x0011,
    HDLC_TR_WRITE_VAL      = 0x0012,
    HDLC_TR_NOTIFY         = 0x0013,
    HDLC_TR_NOTIFY_VAL     = 0x0014,
    HDLD_TR_NOTIFY_CCCD    = 0x0015,
};

/* 128-bit UUIDs in little-endian wire order */
#define UUID_TR_SVC_LE \
    0xB5, 0x0D, 0x6D, 0x9B, 0x4E, 0x8B, 0xB8, 0x86, \
    0x1A, 0x4E, 0x08, 0x3F, 0xC1, 0x8A, 0x43, 0x19

#define UUID_TR_WRITE_LE \
    0x21, 0xA4, 0x7D, 0xCB, 0xBA, 0xCF, 0x00, 0x8B, \
    0x42, 0x4A, 0x59, 0x90, 0xD3, 0xE9, 0x47, 0x9A

#define UUID_TR_NOTIFY_LE \
    0xB3, 0xB5, 0x08, 0xD3, 0xC7, 0xCE, 0x4B, 0xAE, \
    0x19, 0x45, 0x66, 0x29, 0x89, 0x01, 0x60, 0x7C

static const uint8_t UUID_TR_SVC_BYTES[16] = { UUID_TR_SVC_LE };

/* Standard BLE-MIDI Service 03B80E5A-EDE8-4B33-A751-6CE34EC4C700 (LE) */
static const uint8_t UUID_BLE_MIDI_SVC_LE[16] = {
    0x00, 0xC7, 0xC4, 0x4E, 0xE3, 0x6C, 0x51, 0xA7,
    0x33, 0x4B, 0xE8, 0xED, 0x5A, 0x0E, 0xB8, 0x03
};

/* Standard BLE-MIDI I/O Char 7772E5DB-3868-4112-A1A9-F2669D106BF3 (LE) */
static const uint8_t UUID_BLE_MIDI_IO_LE[16] = {
    0xF3, 0x6B, 0x10, 0x9D, 0x66, 0xF2, 0xA9, 0xA1,
    0x12, 0x41, 0x68, 0x38, 0xDB, 0xE5, 0x72, 0x77
};

/* Sinco / M-VAVE Chocolate Plus vendor service 75F2370B-B752-4C38-92F0-D9D7F4FB984B (LE) */
static const uint8_t UUID_SINCO_SVC_LE[16] = {
    0x4B, 0x98, 0xFB, 0xF4, 0xD7, 0xD9, 0xF0, 0x92,
    0x38, 0x4C, 0x52, 0xB7, 0x0B, 0x37, 0xF2, 0x75
};

static const uint8_t g_gatt_db[] = {
    PRIMARY_SERVICE_UUID16(HDLS_GAP, 0x1800),
    CHARACTERISTIC_UUID16(HDLC_GAP_DEV_NAME, HDLC_GAP_DEV_NAME_VAL,
                          GATT_UUID_GAP_DEVICE_NAME,
                          GATTDB_CHAR_PROP_READ,
                          GATTDB_PERM_READABLE),
    CHARACTERISTIC_UUID16(HDLC_GAP_APPEAR, HDLC_GAP_APPEAR_VAL,
                          GATT_UUID_GAP_ICON,
                          GATTDB_CHAR_PROP_READ,
                          GATTDB_PERM_READABLE),

    PRIMARY_SERVICE_UUID16(HDLS_GATT, 0x1801),

    PRIMARY_SERVICE_UUID128(HDLS_TR_SVC, UUID_TR_SVC_LE),
    CHARACTERISTIC_UUID128_WRITABLE(HDLC_TR_WRITE, HDLC_TR_WRITE_VAL,
                                    UUID_TR_WRITE_LE,
                                    GATTDB_CHAR_PROP_WRITE_NO_RESPONSE | GATTDB_CHAR_PROP_WRITE,
                                    GATTDB_PERM_VARIABLE_LENGTH | GATTDB_PERM_WRITE_CMD | GATTDB_PERM_WRITE_REQ),
    CHARACTERISTIC_UUID128(HDLC_TR_NOTIFY, HDLC_TR_NOTIFY_VAL,
                           UUID_TR_NOTIFY_LE,
                           GATTDB_CHAR_PROP_NOTIFY | GATTDB_CHAR_PROP_READ,
                           GATTDB_PERM_READABLE),
    CHAR_DESCRIPTOR_UUID16_WRITABLE(HDLD_TR_NOTIFY_CCCD,
                                    GATT_UUID_CHAR_CLIENT_CONFIG,
                                    GATTDB_PERM_READABLE | GATTDB_PERM_WRITE_REQ),
};

/* ---------- State ---------- */

static uint8_t  g_bt_enabled = 0;
static uint8_t  g_config_received = 0;
static uint8_t  g_cfg_pending = 0;
static uint8_t  g_cfg_bda[6];
static uint8_t  g_adv_started = 0;
static uint8_t  g_adv_stop_pending = 0;
static uint8_t  g_adv_rearm_ticks = 0;
static uint8_t  g_scan_stop_pending = 0;
static uint16_t g_boot_ticks = 0;
static char     g_dev_name[28] = "ToneX One+ (Data)";
static uint8_t  g_dev_name_len = 17;

/* Peripheral (OpenRig App) state */
static uint16_t g_app_conn_id = 0;
static uint16_t g_app_mtu = 23;
static uint8_t  g_app_notify_en = 0;
static uint8_t  g_app_congested = 0;
static uint8_t  g_app_flow_paused = 0;
static uint8_t  g_app_tx_ring[8192];
static uint16_t g_app_tx_rd = 0;
static uint16_t g_app_tx_wr = 0;

/* Central (BLE-MIDI Foot Controller) state */
enum {
    CTRL_IDLE          = 0,
    CTRL_SCANNING      = 1,
    CTRL_PREP_CONN     = 2,
    CTRL_CONNECTING    = 3,
    CTRL_DISC_SVC      = 4,
    CTRL_DISC_CHAR     = 5,
    CTRL_DISC_DESC     = 6,
    CTRL_SUBSCRIBING   = 7,
    CTRL_READY         = 8,
    CTRL_DISCONNECTING = 9,
};

static uint8_t  g_ctrl_auto_scan = 1;
static uint8_t  g_ctrl_state = CTRL_IDLE;
static uint8_t  g_ctrl_bg_active = 0;
static uint8_t  g_ctrl_bond_tried = 0;
static uint8_t  g_ctrl_rx_only = 1;
static uint32_t g_ticks = 0;
static uint8_t  g_ctrl_to_fix_sent = 0;
static uint32_t g_ctrl_to_fix_last_tk = 0;
static uint16_t g_ctrl_conn_id = 0;
static uint16_t g_ctrl_reject_conn_id = 0;
static uint8_t  g_ctrl_bda[6];
static uint8_t  g_ctrl_addr_type = BLE_ADDR_PUBLIC;
static char     g_ctrl_name[28];
static uint8_t  g_ctrl_name_len = 0;
static uint8_t  g_ctrl_pend_valid = 0;
static uint8_t  g_ctrl_pend_bda[6];
static uint8_t  g_ctrl_pend_addr_type = BLE_ADDR_PUBLIC;
static uint8_t  g_ctrl_pend_rx_only = 0;
static char     g_ctrl_pend_name[28];
static uint8_t  g_ctrl_pend_name_len = 0;
static uint16_t g_ctrl_svc_s = 0;
static uint16_t g_ctrl_svc_e = 0;
static uint16_t g_ctrl_midi_handle = 0;
static uint16_t g_ctrl_cccd_handle = 0;
static uint16_t g_ctrl_state_ticks = 0;
static uint8_t  g_ctrl_rescan_ticks = 0;

typedef struct {
    uint8_t len;
    uint8_t data[18];
} ctrl_tx_msg_t;

static ctrl_tx_msg_t g_ctrl_tx_q[32];
static uint8_t       g_ctrl_tx_rd = 0;
static uint8_t       g_ctrl_tx_wr = 0;

/* BLE-MIDI 1.0 decode state */
static uint8_t  g_bm_running_status = 0;
static uint8_t  g_bm_in_sysex = 0;

typedef struct {
    uint8_t  bda[6];
    uint8_t  addr_type;
    uint8_t  valid;
    uint8_t  non_conn;
    int8_t   rssi;
    uint8_t  evt_type;
    uint8_t  matched;
    uint8_t  force_rx_only;
    uint8_t  name_complete;
    uint8_t  match_tk_valid;
    uint32_t match_tk;
    char     name[28];
    uint8_t  name_len;
} seen_dev_t;

static seen_dev_t g_seen[8];
static uint8_t    g_seen_next = 0;

/* Live Central telemetry for USB/BLE diagnostics and radar scan */
static uint16_t g_diag_scan_pkts = 0;
static uint16_t g_diag_matches = 0;
static uint16_t g_diag_conn_tries = 0;
static uint16_t g_diag_conn_ok = 0;
static uint8_t  g_diag_last_disc_reason = 0;
static uint8_t  g_diag_last_fail_step = 0;
static uint8_t  g_diag_last_fail_status = 0;
static uint8_t  g_diag_scan_ret = 0;
static uint8_t  g_diag_adv_state = 0;
static uint8_t  g_diag_scan_state = 0;

typedef struct {
    uint8_t  bda[6];
    uint16_t cooldown; /* 10 ms ticks remaining */
} fail_dev_t;

static fail_dev_t g_fail[4];
static uint8_t    g_fail_next = 0;

static wiced_timer_t g_tick_timer;

static uint8_t  g_rx_state = 0;
static uint8_t  g_rx_ch = 0;
static uint16_t g_rx_len = 0;
static uint16_t g_rx_pos = 0;
static uint8_t  g_rx_buf[260];

/* ---------- Frame Helpers ---------- */

static void send_frame(uint8_t ch, const uint8_t *payload, uint16_t len)
{
    uint8_t pkt[260];
    if (len > 252u) len = 252u;
    pkt[0] = FRM_SYNC0;
    pkt[1] = FRM_SYNC1;
    pkt[2] = ch;
    pkt[3] = (uint8_t)(len & 0xFFu);
    pkt[4] = (uint8_t)(len >> 8);
    if (len > 0u) memcpy(&pkt[5], payload, len);
    wiced_transport_send_data(0, pkt, (uint16_t)(5u + len));
}

static void emit_ready(void)
{
    uint8_t p[3] = { EVT_READY, 1u, 0u };
    send_frame(CH_CONTROL, p, sizeof(p));
}

static void emit_app_state(void)
{
    uint8_t p[5];
    p[0] = EVT_APP_STATE;
    p[1] = g_app_conn_id ? 1u : 0u;
    p[2] = g_app_notify_en ? 1u : 0u;
    p[3] = (uint8_t)(g_app_mtu & 0xFFu);
    p[4] = (uint8_t)(g_app_mtu >> 8);
    send_frame(CH_CONTROL, p, sizeof(p));
}

static void emit_app_flow(void)
{
    uint8_t p[2] = { EVT_APP_FLOW, g_app_flow_paused ? 1u : 0u };
    send_frame(CH_CONTROL, p, sizeof(p));
}

static uint16_t app_tx_free(void)
{
    uint16_t used = (uint16_t)((g_app_tx_wr - g_app_tx_rd) & (sizeof(g_app_tx_ring) - 1u));
    return (uint16_t)((sizeof(g_app_tx_ring) - 1u) - used);
}

static void emit_ctrl_state(void)
{
    uint8_t p[40];
    uint8_t nlen = g_ctrl_name_len > 27u ? 27u : g_ctrl_name_len;
    p[0] = EVT_CTRL_STATE;
    p[1] = g_ctrl_state;
    p[2] = g_ctrl_addr_type;
    memcpy(&p[3], g_ctrl_bda, 6u);
    p[9] = nlen;
    if (nlen > 0u) memcpy(&p[10], g_ctrl_name, nlen);
    send_frame(CH_CONTROL, p, (uint16_t)(10u + nlen));
}

static void emit_ctrl_diag(void)
{
    uint8_t p[17];
    p[0]  = EVT_CTRL_DIAG;
    p[1]  = (uint8_t)(g_diag_scan_pkts & 0xFFu);
    p[2]  = (uint8_t)(g_diag_scan_pkts >> 8);
    p[3]  = (uint8_t)(g_diag_matches & 0xFFu);
    p[4]  = (uint8_t)(g_diag_matches >> 8);
    p[5]  = (uint8_t)(g_diag_conn_tries & 0xFFu);
    p[6]  = (uint8_t)(g_diag_conn_tries >> 8);
    p[7]  = (uint8_t)(g_diag_conn_ok & 0xFFu);
    p[8]  = (uint8_t)(g_diag_conn_ok >> 8);
    p[9]  = g_diag_last_disc_reason;
    p[10] = g_diag_last_fail_step;
    p[11] = g_diag_last_fail_status;
    p[12] = g_diag_scan_ret;
    p[13] = g_diag_adv_state;
    p[14] = g_diag_scan_state;
    p[15] = g_ctrl_state;
    p[16] = (uint8_t)((g_ctrl_auto_scan ? 1u : 0u) | (g_ctrl_bg_active ? 2u : 0u) |
                      (g_adv_started ? 4u : 0u) | (g_app_conn_id ? 8u : 0u));
    send_frame(CH_CONTROL, p, sizeof(p));
}

static void emit_radar_entries(void)
{
    uint8_t count = 0u;
    for (uint8_t i = 0u; i < 8u; i++) {
        if (g_seen[i].valid) count++;
    }
    uint8_t idx = 0u;
    for (uint8_t i = 0u; i < 8u; i++) {
        if (!g_seen[i].valid) continue;
        uint8_t p[42];
        uint8_t nlen = g_seen[i].name_len > 27u ? 27u : g_seen[i].name_len;
        p[0]  = EVT_RADAR_ENTRY;
        p[1]  = idx++;
        p[2]  = count;
        p[3]  = g_seen[i].addr_type;
        memcpy(&p[4], g_seen[i].bda, 6u);
        p[10] = (uint8_t)g_seen[i].rssi;
        p[11] = (uint8_t)((g_seen[i].evt_type & 0x0Fu) | (g_seen[i].matched ? 0x10u : 0u) | (g_seen[i].non_conn ? 0x20u : 0u));
        p[12] = nlen;
        if (nlen > 0u) memcpy(&p[13], g_seen[i].name, nlen);
        send_frame(CH_CONTROL, p, (uint16_t)(13u + nlen));
    }
    if (count == 0u) {
        uint8_t p[3] = { EVT_RADAR_ENTRY, 0u, 0u };
        send_frame(CH_CONTROL, p, sizeof(p));
    }
}

/* ---------- Peripheral ADV & TX Drain ---------- */

static wiced_bt_ble_advert_mode_t desired_adv_mode(void)
{
    if (!g_bt_enabled || !g_adv_started || g_cfg_pending || g_app_conn_id != 0u) {
        return BTM_BLE_ADVERT_OFF;
    }
    if (g_ctrl_state == CTRL_IDLE || g_ctrl_state == CTRL_SCANNING) {
        return BTM_BLE_ADVERT_UNDIRECTED_HIGH;
    }
    if (g_ctrl_state == CTRL_READY) {
        return BTM_BLE_ADVERT_UNDIRECTED_LOW;
    }
    return BTM_BLE_ADVERT_OFF;
}

static void sync_adv_state(void)
{
    if (!g_bt_enabled) return;
    wiced_bt_ble_advert_mode_t want = desired_adv_mode();
    wiced_bt_ble_advert_mode_t cur = wiced_bt_ble_get_current_advert_mode();
    if (cur == want) {
        g_adv_stop_pending = 0u;
        return;
    }
    if (want == BTM_BLE_ADVERT_OFF || cur != BTM_BLE_ADVERT_OFF) {
        if (g_adv_stop_pending == 0u) {
            g_adv_stop_pending = 20u; /* 200 ms retry guard if ADVERT_OFF is delayed/busy */
            wiced_bt_start_advertisements(BTM_BLE_ADVERT_OFF, BLE_ADDR_PUBLIC, NULL);
        }
        return;
    }
    if (g_adv_rearm_ticks == 0u) {
        wiced_bt_start_advertisements(want, BLE_ADDR_PUBLIC, NULL);
        g_adv_rearm_ticks = 5u;
    }
}

static void update_adv_data_and_start(void)
{
    wiced_bt_ble_advert_elem_t adv[2];
    wiced_bt_ble_advert_elem_t sr[1];
    uint8_t flags = BTM_BLE_GENERAL_DISCOVERABLE_FLAG | BTM_BLE_BREDR_NOT_SUPPORTED;
    uint8_t name_len = g_dev_name_len;
    if (name_len > 26u) name_len = 26u;

    adv[0].advert_type = BTM_BLE_ADVERT_TYPE_FLAG;
    adv[0].len = 1u;
    adv[0].p_data = &flags;

    adv[1].advert_type = BTM_BLE_ADVERT_TYPE_NAME_COMPLETE;
    adv[1].len = name_len;
    adv[1].p_data = (uint8_t *)g_dev_name;

    sr[0].advert_type = BTM_BLE_ADVERT_TYPE_128SRV_COMPLETE;
    sr[0].len = 16u;
    sr[0].p_data = (uint8_t *)UUID_TR_SVC_BYTES;

    wiced_bt_ble_set_raw_advertisement_data(2u, adv);
    wiced_bt_ble_set_raw_scan_response_data(1u, sr);
    g_adv_rearm_ticks = 0u;
    sync_adv_state();
}

static void app_tx_enqueue(const uint8_t *data, uint16_t len)
{
    for (uint16_t i = 0; i < len; i++) {
        uint16_t next = (uint16_t)((g_app_tx_wr + 1u) & (sizeof(g_app_tx_ring) - 1u));
        if (next == g_app_tx_rd) break;
        g_app_tx_ring[g_app_tx_wr] = data[i];
        g_app_tx_wr = next;
    }
    if (!g_app_flow_paused && app_tx_free() < 4608u) {
        g_app_flow_paused = 1u;
        emit_app_flow();
    }
}

static void app_tx_drain(void)
{
    if (g_app_conn_id == 0u || !g_app_notify_en || g_app_congested) return;
    uint16_t max_chunk = (g_app_mtu > 3u) ? (uint16_t)(g_app_mtu - 3u) : 20u;
    if (max_chunk > 244u) max_chunk = 244u;

    while (g_app_tx_rd != g_app_tx_wr) {
        if (wiced_bt_ble_get_available_tx_buffers() <= 2u) break;
        uint8_t chunk[244];
        uint16_t n = 0;
        uint16_t rd = g_app_tx_rd;
        while (n < max_chunk && rd != g_app_tx_wr) {
            chunk[n++] = g_app_tx_ring[rd];
            rd = (uint16_t)((rd + 1u) & (sizeof(g_app_tx_ring) - 1u));
        }
        wiced_bt_gatt_status_t st = wiced_bt_gatt_send_notification(
            g_app_conn_id, HDLC_TR_NOTIFY_VAL, n, chunk);
        if (st == WICED_BT_GATT_SUCCESS) {
            g_app_tx_rd = rd;
        } else if (st == WICED_BT_GATT_CONGESTED) {
            g_app_tx_rd = rd;
            g_app_congested = 1u;
            break;
        } else {
            break;
        }
    }
    if (g_app_flow_paused && app_tx_free() >= 6144u) {
        g_app_flow_paused = 0u;
        emit_app_flow();
    }
}

/* ---------- Central (BLE-MIDI Foot Controller) ---------- */

static char to_lower_ch(char c)
{
    return (c >= 'A' && c <= 'Z') ? (char)(c + 32) : c;
}

static int mem_contains_ci(const uint8_t *hay, uint8_t hlen, const char *needle)
{
    uint8_t nlen = (uint8_t)strlen(needle);
    if (nlen == 0u || hlen < nlen) return 0;
    for (uint8_t i = 0; i <= (uint8_t)(hlen - nlen); i++) {
        uint8_t j = 0;
        while (j < nlen && to_lower_ch((char)hay[i + j]) == to_lower_ch(needle[j])) j++;
        if (j == nlen) return 1;
    }
    return 0;
}

static int is_known_ctrl_name(const uint8_t *name, uint8_t len)
{
    if (len == 0u) return 0;
    if (mem_contains_ci(name, len, "tonex")) return 0;
    static const char *const NAMES[] = {
        "footctrl", "chocolate", "m-vave", "mvave", "cuvave", "sinco",
        "midi", "ampero", "airstep", "xsonic", "blueboard", "widi", "fs-1-wl", "openrig"
    };
    for (uint32_t i = 0; i < sizeof(NAMES) / sizeof(NAMES[0]); i++) {
        if (mem_contains_ci(name, len, NAMES[i])) return 1;
    }
    return 0;
}

static int is_tx_feedback_ctrl_name(const uint8_t *name, uint8_t len)
{
    if (len == 0u) return 0;
    static const char *const TX_OK[] = { "widi", "openrig" };
    for (uint32_t i = 0; i < sizeof(TX_OK) / sizeof(TX_OK[0]); i++) {
        if (mem_contains_ci(name, len, TX_OK[i])) return 1;
    }
    return 0;
}

static int is_rx_only_ctrl_name(const uint8_t *name, uint8_t len)
{
    if (len == 0u) return 1;
    return is_tx_feedback_ctrl_name(name, len) ? 0 : 1;
}

static int ctrl_is_cooled_down(const uint8_t bda[6])
{
    for (uint8_t i = 0u; i < 4u; i++) {
        if (g_fail[i].cooldown > 0u && memcmp(g_fail[i].bda, bda, 6u) == 0) return 1;
    }
    return 0;
}

static seen_dev_t *find_or_add_seen(const uint8_t bda[6], uint8_t addr_type)
{
    for (uint8_t i = 0u; i < 8u; i++) {
        if (g_seen[i].valid && memcmp(g_seen[i].bda, bda, 6u) == 0) return &g_seen[i];
    }
    uint8_t pick = 0xFFu;
    for (uint8_t i = 0u; i < 8u; i++) {
        if (!g_seen[i].valid) { pick = i; break; }
    }
    if (pick == 0xFFu) {
        for (uint8_t k = 0u; k < 8u; k++) {
            uint8_t idx = (uint8_t)((g_seen_next + k) & 7u);
            if (!g_seen[idx].matched) { pick = idx; g_seen_next = (uint8_t)((idx + 1u) & 7u); break; }
        }
    }
    if (pick == 0xFFu) {
        for (uint8_t k = 0u; k < 8u; k++) {
            uint8_t idx = (uint8_t)((g_seen_next + k) & 7u);
            if (ctrl_is_cooled_down(g_seen[idx].bda)) { pick = idx; g_seen_next = (uint8_t)((idx + 1u) & 7u); break; }
        }
    }
    if (pick == 0xFFu) {
        pick = (uint8_t)(g_seen_next++ & 7u);
    }
    seen_dev_t *e = &g_seen[pick];
    memcpy(e->bda, bda, 6u);
    e->addr_type = addr_type;
    e->valid = 1u;
    e->non_conn = 0u;
    e->rssi = -127;
    e->evt_type = 0u;
    e->matched = 0u;
    e->force_rx_only = 0u;
    e->name_complete = 0u;
    e->match_tk_valid = 0u;
    e->match_tk = 0u;
    e->name_len = 0u;
    e->name[0] = 0;
    return e;
}

static void ctrl_mark_failed(const uint8_t bda[6], uint16_t ticks)
{
    for (uint8_t i = 0u; i < 4u; i++) {
        if (memcmp(g_fail[i].bda, bda, 6u) == 0) {
            g_fail[i].cooldown = ticks;
            return;
        }
    }
    fail_dev_t *f = &g_fail[g_fail_next++ & 3u];
    memcpy(f->bda, bda, 6u);
    f->cooldown = ticks;
}

static void ctrl_clear_failed(const uint8_t bda[6])
{
    for (uint8_t i = 0u; i < 4u; i++) {
        if (memcmp(g_fail[i].bda, bda, 6u) == 0) g_fail[i].cooldown = 0u;
    }
}

static void ctrl_clear_bg(void)
{
    if (g_ctrl_bg_active) {
        wiced_bt_gatt_cancel_connect(g_ctrl_bda, WICED_FALSE);
        g_ctrl_bg_active = 0u;
    }
}

static void ctrl_lookup_seen(const uint8_t bda[6], const char **name_out,
                             uint8_t *nlen_out, uint8_t *rx_only_out)
{
    for (uint8_t i = 0u; i < 8u; i++) {
        if (g_seen[i].valid && memcmp(g_seen[i].bda, bda, 6u) == 0) {
            if (g_seen[i].name_len > 0u) {
                *name_out = g_seen[i].name;
                *nlen_out = g_seen[i].name_len;
            } else {
                *name_out = "Manual";
                *nlen_out = 6u;
            }
            *rx_only_out = g_seen[i].force_rx_only;
            return;
        }
    }
    *name_out = "Manual";
    *nlen_out = 6u;
    *rx_only_out = 0u;
}

static void ctrl_reset_conn_state(void)
{
    g_ctrl_conn_id = 0u;
    g_ctrl_rx_only = 1u;
    g_ctrl_to_fix_sent = 0u;
    g_ctrl_to_fix_last_tk = 0u;
    g_ctrl_tx_rd = 0u;
    g_ctrl_tx_wr = 0u;
    g_ctrl_state = CTRL_IDLE;
    g_ctrl_svc_s = 0u;
    g_ctrl_svc_e = 0u;
    g_ctrl_midi_handle = 0u;
    g_ctrl_cccd_handle = 0u;
    g_ctrl_bond_tried = 0u;
    g_bm_running_status = 0u;
    g_bm_in_sysex = 0u;
    g_ctrl_rescan_ticks = 30u;
}

static void ctrl_begin_disconnect(void)
{
    ctrl_clear_bg();
    if (g_ctrl_conn_id != 0u) {
        if (g_ctrl_state == CTRL_DISCONNECTING) return;
        g_ctrl_state = CTRL_DISCONNECTING;
        g_ctrl_state_ticks = 0u;
        sync_adv_state();
        wiced_bt_gatt_disconnect(g_ctrl_conn_id);
        emit_ctrl_state();
    } else {
        ctrl_reset_conn_state();
        emit_ctrl_state();
        sync_adv_state();
    }
}

static void ctrl_connect_to(const uint8_t bda[6], uint8_t addr_type,
                            const char *name, uint8_t name_len, uint8_t rx_only)
{
    ctrl_clear_bg();
    memcpy(g_ctrl_bda, bda, 6u);
    g_ctrl_addr_type = addr_type;
    g_ctrl_name_len = name_len > 27u ? 27u : name_len;
    if (g_ctrl_name_len > 0u) memcpy(g_ctrl_name, name, g_ctrl_name_len);
    g_ctrl_name[g_ctrl_name_len] = 0;
    g_ctrl_rx_only = (rx_only || is_rx_only_ctrl_name((const uint8_t *)g_ctrl_name, g_ctrl_name_len)) ? 1u : 0u;
    g_ctrl_to_fix_sent = 0u;
    g_ctrl_to_fix_last_tk = 0u;
    g_ctrl_svc_s = 0;
    g_ctrl_svc_e = 0;
    g_ctrl_midi_handle = 0;
    g_ctrl_cccd_handle = 0;
    g_ctrl_bond_tried = 0u;
    g_ctrl_state = CTRL_PREP_CONN;
    g_ctrl_state_ticks = 0;
    wiced_bt_ble_scan(BTM_BLE_SCAN_TYPE_NONE, WICED_FALSE, NULL);
    sync_adv_state();
    emit_ctrl_state();
}

static void ctrl_begin_le_connect(void)
{
    g_ctrl_state = CTRL_CONNECTING;
    g_ctrl_state_ticks = 0;
    if (g_diag_conn_tries < 0xFFFFu) g_diag_conn_tries++;
    emit_ctrl_state();
    emit_ctrl_diag();
    wiced_bt_ble_set_background_connection_type(BTM_BLE_CONN_AUTO, NULL);
    wiced_bt_ble_conn_mode_t conn_mode = g_app_conn_id ? BLE_CONN_MODE_LOW_DUTY : BLE_CONN_MODE_HIGH_DUTY;
    wiced_bool_t ok = wiced_bt_gatt_le_connect(
        (uint8_t *)g_ctrl_bda, g_ctrl_addr_type, conn_mode, WICED_FALSE);
    if (ok) {
        g_ctrl_bg_active = 1u;
    } else {
        g_diag_last_fail_step = CTRL_CONNECTING;
        g_diag_last_fail_status = 0xFEu;
        g_ctrl_state = CTRL_IDLE;
        g_ctrl_rescan_ticks = 50u;
        emit_ctrl_state();
        emit_ctrl_diag();
        sync_adv_state();
    }
}

static void scan_result_cb(wiced_bt_ble_scan_results_t *p_scan_result, uint8_t *p_adv_data)
{
    if (!p_scan_result) {
        /* NULL scan_result signals WICED scan completion; re-arm if still scanning. */
        if (g_ctrl_state == CTRL_SCANNING && g_ctrl_auto_scan && g_bt_enabled) {
            g_ctrl_state = CTRL_IDLE;
            g_ctrl_rescan_ticks = 20u;
            emit_ctrl_state();
        }
        return;
    }
    if (!p_adv_data) return;
    if (g_ctrl_state != CTRL_SCANNING) return;

    if (g_diag_scan_pkts < 0xFFFFu) g_diag_scan_pkts++;
    seen_dev_t *seen = find_or_add_seen(p_scan_result->remote_bd_addr, p_scan_result->ble_addr_type);
    seen->rssi = p_scan_result->rssi;
    seen->evt_type = p_scan_result->ble_evt_type;
    if (p_scan_result->ble_evt_type == BTM_BLE_EVT_NON_CONNECTABLE_ADVERTISEMENT ||
        p_scan_result->ble_evt_type == BTM_BLE_EVT_SCANNABLE_ADVERTISEMENT) {
        seen->non_conn = 1u;
        return;
    }
    if (p_scan_result->ble_evt_type == BTM_BLE_EVT_CONNECTABLE_ADVERTISEMENT ||
        p_scan_result->ble_evt_type == BTM_BLE_EVT_CONNECTABLE_DIRECTED_ADVERTISEMENT) {
        seen->non_conn = 0u;
    } else if (seen->non_conn) {
        return;
    }
    int matched = 0;

    {
        uint8_t dlen = 0u;
        uint8_t is_complete_name = 1u;
        uint8_t *ed = wiced_bt_ble_check_advertising_data(p_adv_data, BTM_BLE_ADVERT_TYPE_NAME_COMPLETE, &dlen);
        if (!ed || dlen == 0u) {
            is_complete_name = 0u;
            ed = wiced_bt_ble_check_advertising_data(p_adv_data, BTM_BLE_ADVERT_TYPE_NAME_SHORT, &dlen);
        }
        if (ed && dlen > 0u) {
            if (is_complete_name || !seen->name_complete) {
                uint8_t n = dlen > 27u ? 27u : dlen;
                memcpy(seen->name, ed, n);
                seen->name[n] = 0;
                seen->name_len = n;
                if (is_complete_name) seen->name_complete = 1u;
            }
            if (is_known_ctrl_name(ed, dlen)) matched = 1;
        }
        static const wiced_bt_ble_advert_type_t SRV_TYPES[2] = {
            BTM_BLE_ADVERT_TYPE_128SRV_COMPLETE,
            BTM_BLE_ADVERT_TYPE_128SRV_PARTIAL,
        };
        for (uint8_t t = 0u; t < 2u; t++) {
            dlen = 0u;
            ed = wiced_bt_ble_check_advertising_data(p_adv_data, SRV_TYPES[t], &dlen);
            if (ed && dlen >= 16u) {
                for (uint8_t off = 0u; off + 16u <= dlen; off += 16u) {
                    if (memcmp(&ed[off], UUID_BLE_MIDI_SVC_LE, 16u) == 0) {
                        matched = 1;
                    } else if (memcmp(&ed[off], UUID_SINCO_SVC_LE, 16u) == 0) {
                        matched = 1;
                        seen->force_rx_only = 1u;
                    }
                }
            }
        }
        dlen = 0u;
        ed = wiced_bt_ble_check_advertising_data(p_adv_data, BTM_BLE_ADVERT_TYPE_MANUFACTURER, &dlen);
        if (ed && dlen > 0u && mem_contains_ci(ed, dlen, "sinco")) {
            matched = 1;
            seen->force_rx_only = 1u;
        }
    }

    if (matched || seen->matched) {
        if (seen->name_len > 0u && mem_contains_ci((const uint8_t *)seen->name, seen->name_len, "tonex")) {
            seen->matched = 0u;
            return;
        }
        uint8_t prev_matched = seen->matched;
        seen->matched = 1u;
        if (!prev_matched && g_diag_matches < 0xFFFFu) g_diag_matches++;
        if (ctrl_is_cooled_down(p_scan_result->remote_bd_addr)) {
            return;
        }
        /* Wait up to 400 ms per device until SCAN_RSP supplies NAME_COMPLETE. */
        if (!seen->name_complete) {
            if (!seen->match_tk_valid) {
                seen->match_tk = g_ticks;
                seen->match_tk_valid = 1u;
                return;
            }
            if ((uint32_t)(g_ticks - seen->match_tk) < 40u) {
                return;
            }
        }
        ctrl_connect_to(p_scan_result->remote_bd_addr, p_scan_result->ble_addr_type,
                        seen->name, seen->name_len, seen->force_rx_only);
    }
}

static void ctrl_start_scan(void)
{
    if (!g_bt_enabled || !g_adv_started || g_cfg_pending || !g_ctrl_auto_scan) return;
    if (g_ctrl_state != CTRL_IDLE) return;
    g_ctrl_state = CTRL_SCANNING;
    g_ctrl_state_ticks = 0;
    memset(g_seen, 0, sizeof(g_seen));
    wiced_bt_ble_scan_type_t mode = g_app_conn_id ? BTM_BLE_SCAN_TYPE_LOW_DUTY : BTM_BLE_SCAN_TYPE_HIGH_DUTY;
    wiced_result_t st = wiced_bt_ble_scan(mode, WICED_FALSE, scan_result_cb);
    g_diag_scan_ret = (uint8_t)st;
    if (st != WICED_BT_PENDING && st != WICED_BT_SUCCESS && st != WICED_BT_BUSY) {
        g_ctrl_state = CTRL_IDLE;
        g_ctrl_rescan_ticks = 50u;
    }
    emit_ctrl_state();
    emit_ctrl_diag();
}

static void ctrl_start_discover_services(void)
{
    wiced_bt_gatt_discovery_param_t p;
    memset(&p, 0, sizeof(p));
    p.s_handle = 0x0001u;
    p.e_handle = 0xFFFFu;
    g_ctrl_state = CTRL_DISC_SVC;
    g_ctrl_state_ticks = 0;
    emit_ctrl_state();
    wiced_bt_gatt_send_discover(g_ctrl_conn_id, GATT_DISCOVER_SERVICES_ALL, &p);
}

static void ctrl_start_discover_chars(void)
{
    wiced_bt_gatt_discovery_param_t p;
    memset(&p, 0, sizeof(p));
    p.s_handle = g_ctrl_svc_s;
    p.e_handle = g_ctrl_svc_e;
    g_ctrl_state = CTRL_DISC_CHAR;
    g_ctrl_state_ticks = 0;
    wiced_bt_gatt_send_discover(g_ctrl_conn_id, GATT_DISCOVER_CHARACTERISTICS, &p);
}

static void ctrl_start_discover_descs(void)
{
    wiced_bt_gatt_discovery_param_t p;
    memset(&p, 0, sizeof(p));
    p.s_handle = (uint16_t)(g_ctrl_midi_handle + 1u);
    p.e_handle = g_ctrl_svc_e;
    g_ctrl_state = CTRL_DISC_DESC;
    g_ctrl_state_ticks = 0;
    wiced_bt_gatt_send_discover(g_ctrl_conn_id, GATT_DISCOVER_CHARACTERISTIC_DESCRIPTORS, &p);
}

static void ctrl_subscribe_cccd(void)
{
    _Alignas(4) uint8_t buf[sizeof(wiced_bt_gatt_value_t) + 2];
    wiced_bt_gatt_value_t *v = (wiced_bt_gatt_value_t *)buf;
    v->handle = g_ctrl_cccd_handle;
    v->offset = 0;
    v->len = 2;
    v->auth_req = GATT_AUTH_REQ_NONE;
    v->value[0] = 0x01u;
    v->value[1] = 0x00u;
    if (g_ctrl_state != CTRL_SUBSCRIBING) {
        g_ctrl_state = CTRL_SUBSCRIBING;
        g_ctrl_state_ticks = 0;
    }
    wiced_bt_gatt_send_write(g_ctrl_conn_id, GATT_WRITE, v);
}

static uint8_t midi_expected_data_bytes(uint8_t status)
{
    if (status < 0xF0u) {
        uint8_t hi = status & 0xF0u;
        return (hi == 0xC0u || hi == 0xD0u) ? 1u : 2u;
    }
    if (status == 0xF1u || status == 0xF3u) return 1u;
    if (status == 0xF2u) return 2u;
    return 0u;
}

/* BLE-MIDI 1.0 packet -> explicit raw MIDI stream */
static void decode_ble_midi_packet(const uint8_t *pkt, uint16_t len)
{
    if (len < 2u || (pkt[0] & 0x80u) == 0u) return;

    uint8_t out[252];
    uint16_t out_n = 0;
    uint16_t i = 1u;

    while (i < len) {
        if (out_n >= 240u) {
            send_frame(CH_CTRL_MIDI, out, out_n);
            out_n = 0u;
        }
        uint8_t b = pkt[i];
        if (g_bm_in_sysex) {
            if ((b & 0x80u) == 0u) {
                out[out_n++] = b;
                i++;
            } else {
                i++;
                if (i < len) {
                    uint8_t s = pkt[i];
                    if (s >= 0xF8u) {
                        out[out_n++] = s;
                        i++;
                    } else if (s == 0xF7u) {
                        out[out_n++] = 0xF7u;
                        g_bm_in_sysex = 0u;
                        i++;
                    } else if (s & 0x80u) {
                        g_bm_in_sysex = 0u;
                        i--;
                    }
                }
            }
            continue;
        }

        uint8_t status = 0u;
        if ((b & 0x80u) != 0u) {
            /* Timestamp byte */
            i++;
            if (i >= len) break;
            uint8_t nb = pkt[i];
            if ((nb & 0x80u) != 0u) {
                i++;
                if (nb >= 0xF8u) {
                    out[out_n++] = nb;
                    continue;
                }
                if (nb == 0xF0u) {
                    out[out_n++] = 0xF0u;
                    g_bm_in_sysex = 1u;
                    g_bm_running_status = 0u;
                    continue;
                }
                status = nb;
                if (nb < 0xF0u) g_bm_running_status = nb;
                else g_bm_running_status = 0u;
            } else {
                status = g_bm_running_status;
                if (status == 0u) {
                    while (i < len && (pkt[i] & 0x80u) == 0u) i++;
                    continue;
                }
            }
        } else {
            /* Un-timestamped running status continuation */
            status = g_bm_running_status;
            if (status == 0u) {
                i++;
                continue;
            }
        }

        uint8_t need = midi_expected_data_bytes(status);
        if (need == 0u) {
            out[out_n++] = status;
        } else {
            uint8_t d[2];
            uint8_t got = 0u;
            while (got < need && i < len && (pkt[i] & 0x80u) == 0u) {
                d[got++] = pkt[i++];
            }
            if (got == need) {
                out[out_n++] = status;
                for (uint8_t k = 0; k < need; k++) out[out_n++] = d[k];
            }
        }
    }

    if (out_n > 0u) {
        send_frame(CH_CTRL_MIDI, out, out_n);
    }
}

static void ctrl_tx_drain(void)
{
    if (g_ctrl_state != CTRL_READY || g_ctrl_conn_id == 0u || g_ctrl_midi_handle == 0u) return;
    while (g_ctrl_tx_rd != g_ctrl_tx_wr) {
        if (wiced_bt_ble_get_available_tx_buffers() <= 2u) break;
        const ctrl_tx_msg_t *m = &g_ctrl_tx_q[g_ctrl_tx_rd & 31u];
        _Alignas(4) uint8_t buf[sizeof(wiced_bt_gatt_value_t) + 22];
        wiced_bt_gatt_value_t *v = (wiced_bt_gatt_value_t *)buf;
        v->handle = g_ctrl_midi_handle;
        v->offset = 0;
        v->len = (uint16_t)(m->len + 2u);
        v->auth_req = GATT_AUTH_REQ_NONE;
        v->value[0] = 0x80u;
        v->value[1] = 0x80u;
        memcpy(&v->value[2], m->data, m->len);
        wiced_bt_gatt_status_t st = wiced_bt_gatt_send_write(g_ctrl_conn_id, GATT_WRITE_NO_RSP, v);
        if (st == WICED_BT_GATT_SUCCESS || st == WICED_BT_GATT_CONGESTED) {
            g_ctrl_tx_rd++;
            if (st == WICED_BT_GATT_CONGESTED) break;
        } else {
            break;
        }
    }
}

static void ctrl_send_raw_midi(const uint8_t *midi, uint16_t len)
{
    if (g_ctrl_state != CTRL_READY || g_ctrl_conn_id == 0u || g_ctrl_midi_handle == 0u) return;
    if (g_ctrl_rx_only) return;
    if (len == 0u || len > 18u) return;
    if ((uint8_t)(g_ctrl_tx_wr - g_ctrl_tx_rd) < 32u) {
        ctrl_tx_msg_t *m = &g_ctrl_tx_q[g_ctrl_tx_wr & 31u];
        m->len = (uint8_t)len;
        memcpy(m->data, midi, len);
        g_ctrl_tx_wr++;
    }
    ctrl_tx_drain();
}

/* ---------- GATT Callback (Server + Client) ---------- */

static wiced_bt_gatt_status_t handle_gatts_read(wiced_bt_gatt_read_t *p_read)
{
    const uint8_t *src = NULL;
    uint16_t src_len = 0;
    uint8_t tmp[2];

    switch (p_read->handle) {
    case HDLC_GAP_DEV_NAME_VAL:
        src = (const uint8_t *)g_dev_name;
        src_len = g_dev_name_len;
        break;
    case HDLC_GAP_APPEAR_VAL:
        tmp[0] = 0x00u; tmp[1] = 0x00u;
        src = tmp; src_len = 2u;
        break;
    case HDLD_TR_NOTIFY_CCCD:
        tmp[0] = g_app_notify_en ? 0x01u : 0x00u;
        tmp[1] = 0x00u;
        src = tmp; src_len = 2u;
        break;
    case HDLC_TR_NOTIFY_VAL:
        tmp[0] = 0x00u;
        src = tmp; src_len = 0u;
        break;
    default:
        return WICED_BT_GATT_INVALID_HANDLE;
    }

    if (p_read->offset > src_len) return WICED_BT_GATT_INVALID_OFFSET;
    uint16_t rem = (uint16_t)(src_len - p_read->offset);
    uint16_t to_copy = (*p_read->p_val_len < rem) ? *p_read->p_val_len : rem;
    if (to_copy > 0u) memcpy(p_read->p_val, src + p_read->offset, to_copy);
    *p_read->p_val_len = to_copy;
    return WICED_BT_GATT_SUCCESS;
}

static wiced_bt_gatt_status_t handle_gatts_write(uint16_t conn_id, wiced_bt_gatt_write_t *p_write)
{
    if (g_app_conn_id == 0u || conn_id != g_app_conn_id) {
        return WICED_BT_GATT_WRITE_NOT_PERMIT;
    }
    if (p_write->handle == HDLC_TR_WRITE_VAL) {
        uint16_t off = 0;
        while (off < p_write->val_len) {
            uint16_t chunk = (uint16_t)(p_write->val_len - off);
            if (chunk > 252u) chunk = 252u;
            send_frame(CH_APP_DATA, p_write->p_val + off, chunk);
            off = (uint16_t)(off + chunk);
        }
        return WICED_BT_GATT_SUCCESS;
    }
    if (p_write->handle == HDLD_TR_NOTIFY_CCCD && p_write->val_len >= 2u) {
        g_app_notify_en = (p_write->p_val[0] & 0x01u) ? 1u : 0u;
        if (!g_app_notify_en) {
            g_app_tx_rd = 0u;
            g_app_tx_wr = 0u;
            g_app_congested = 0u;
            if (g_app_flow_paused) {
                g_app_flow_paused = 0u;
                emit_app_flow();
            }
        }
        emit_app_state();
        app_tx_drain();
        return WICED_BT_GATT_SUCCESS;
    }
    return WICED_BT_GATT_INVALID_HANDLE;
}

static void apply_pending_config_if_idle(void)
{
    if (!g_cfg_pending || !g_bt_enabled) return;
    if (g_app_conn_id != 0u || g_ctrl_conn_id != 0u) return;
    if (g_ctrl_state == CTRL_PREP_CONN || g_ctrl_state == CTRL_CONNECTING ||
        g_ctrl_state == CTRL_DISCONNECTING) {
        return;
    }
    uint8_t was_scanning = (g_ctrl_state == CTRL_SCANNING) ? 1u : 0u;
    if (was_scanning) {
        g_ctrl_state = CTRL_IDLE;
    }
    wiced_bt_ble_scan_type_t scan_cur = wiced_bt_ble_get_current_scan_state();
    if (scan_cur == BTM_BLE_SCAN_TYPE_NONE) {
        g_scan_stop_pending = 0u;
    }
    if ((was_scanning || scan_cur != BTM_BLE_SCAN_TYPE_NONE) && g_scan_stop_pending == 0u) {
        g_scan_stop_pending = 20u;
        wiced_bt_ble_scan(BTM_BLE_SCAN_TYPE_NONE, WICED_FALSE, NULL);
    }
    if (wiced_bt_ble_get_current_advert_mode() != BTM_BLE_ADVERT_OFF) {
        sync_adv_state();
    }
    if (wiced_bt_ble_get_current_scan_state() != BTM_BLE_SCAN_TYPE_NONE ||
        wiced_bt_ble_get_current_advert_mode() != BTM_BLE_ADVERT_OFF) {
        return;
    }
    wiced_bt_set_local_bdaddr(g_cfg_bda, BLE_ADDR_PUBLIC);
    g_cfg_pending = 0u;
    g_adv_started = 1u;
    update_adv_data_and_start();
    emit_ready();
    if (g_ctrl_state == CTRL_IDLE && g_ctrl_auto_scan) {
        g_ctrl_rescan_ticks = 10u;
    }
}

static wiced_bt_gatt_status_t app_gatt_cb(wiced_bt_gatt_evt_t event,
                                          wiced_bt_gatt_event_data_t *p_data)
{
    switch (event) {
    case GATT_CONNECTION_STATUS_EVT: {
        wiced_bt_gatt_connection_status_t *cs = &p_data->connection_status;
        int is_ctrl = 0;
        if (cs->connected) {
            if (g_ctrl_state == CTRL_CONNECTING && cs->bd_addr &&
                memcmp(cs->bd_addr, g_ctrl_bda, 6u) == 0) {
                is_ctrl = 1;
            } else if (cs->link_role == HCI_ROLE_CENTRAL) {
                is_ctrl = 1;
            }
        } else {
            if (g_ctrl_reject_conn_id != 0u && cs->conn_id == g_ctrl_reject_conn_id) {
                g_ctrl_reject_conn_id = 0u;
                return WICED_BT_GATT_SUCCESS;
            }
            if (g_ctrl_conn_id != 0u && cs->conn_id == g_ctrl_conn_id) {
                is_ctrl = 1;
            } else if (g_ctrl_state == CTRL_CONNECTING && cs->bd_addr &&
                       memcmp(cs->bd_addr, g_ctrl_bda, 6u) == 0) {
                is_ctrl = 1;
            }
        }

        if (is_ctrl) {
            if (cs->connected) {
                if (g_ctrl_state != CTRL_CONNECTING || g_ctrl_conn_id != 0u ||
                    (cs->bd_addr && memcmp(cs->bd_addr, g_ctrl_bda, 6u) != 0)) {
                    /* Reject late/stale Central connect that raced past cancel, timeout, or target switch. */
                    g_ctrl_reject_conn_id = cs->conn_id;
                    wiced_bt_gatt_disconnect(cs->conn_id);
                    return WICED_BT_GATT_SUCCESS;
                }
                ctrl_clear_bg();
                g_ctrl_conn_id = cs->conn_id;
                g_ctrl_to_fix_sent = 0u;
                g_ctrl_to_fix_last_tk = 0u;
                if (g_diag_conn_ok < 0xFFFFu) g_diag_conn_ok++;
                g_ctrl_tx_rd = 0u;
                g_ctrl_tx_wr = 0u;
                g_bm_running_status = 0u;
                g_bm_in_sysex = 0u;
                wiced_bt_set_tx_power(g_ctrl_bda, 8);
                emit_ctrl_diag();
                ctrl_start_discover_services();
            } else {
                ctrl_clear_bg();
                g_diag_last_disc_reason = (uint8_t)cs->reason;
                ctrl_reset_conn_state();
                emit_ctrl_state();
                emit_ctrl_diag();
                if (g_ctrl_pend_valid) {
                    g_ctrl_pend_valid = 0u;
                    ctrl_connect_to(g_ctrl_pend_bda, g_ctrl_pend_addr_type,
                                    g_ctrl_pend_name, g_ctrl_pend_name_len, g_ctrl_pend_rx_only);
                } else if (g_cfg_pending) {
                    apply_pending_config_if_idle();
                } else {
                    sync_adv_state();
                }
            }
        } else if (cs->connected) {
            if (g_app_conn_id != 0u) {
                wiced_bt_gatt_disconnect(cs->conn_id);
                return WICED_BT_GATT_SUCCESS;
            }
            g_app_conn_id = cs->conn_id;
            g_app_mtu = 23u;
            g_app_notify_en = 0u;
            g_app_congested = 0u;
            g_app_flow_paused = 0u;
            g_app_tx_rd = 0u;
            g_app_tx_wr = 0u;
            sync_adv_state();
            if (cs->bd_addr) {
                wiced_bt_set_tx_power(cs->bd_addr, 8);
                wiced_bt_l2cap_update_ble_conn_params(cs->bd_addr, 6u, 12u, 0u, 400u);
            }
            if (g_ctrl_state == CTRL_SCANNING) {
                g_ctrl_state = CTRL_IDLE;
                g_ctrl_rescan_ticks = 50u;
                wiced_bt_ble_scan(BTM_BLE_SCAN_TYPE_NONE, WICED_FALSE, NULL);
            } else if (g_ctrl_state == CTRL_CONNECTING && g_ctrl_bg_active) {
                /* Downgrade 100%-duty HIGH_DUTY BG connect to LOW_DUTY so it cannot starve the app link. */
                ctrl_clear_bg();
                g_ctrl_state = CTRL_PREP_CONN;
                g_ctrl_state_ticks = 0u;
            }
            emit_app_state();
            emit_app_flow();
        } else if (g_app_conn_id != 0u && cs->conn_id == g_app_conn_id) {
            g_app_conn_id = 0u;
            g_app_mtu = 23u;
            g_app_notify_en = 0u;
            g_app_congested = 0u;
            g_app_flow_paused = 0u;
            g_app_tx_rd = 0u;
            g_app_tx_wr = 0u;
            emit_app_state();
            emit_app_flow();
            if (g_ctrl_state == CTRL_SCANNING && g_ctrl_auto_scan) {
                /* Upgrade back from LOW_DUTY (app-connected) scan to HIGH_DUTY scan. */
                g_ctrl_state = CTRL_IDLE;
                g_ctrl_rescan_ticks = 20u;
                wiced_bt_ble_scan(BTM_BLE_SCAN_TYPE_NONE, WICED_FALSE, NULL);
            }
            if (g_cfg_pending) {
                apply_pending_config_if_idle();
            } else {
                g_adv_rearm_ticks = 0u;
                sync_adv_state();
            }
        }
        return WICED_BT_GATT_SUCCESS;
    }

    case GATT_ATTRIBUTE_REQUEST_EVT: {
        wiced_bt_gatt_attribute_request_t *req = &p_data->attribute_request;
        switch (req->request_type) {
        case GATTS_REQ_TYPE_READ:
            return handle_gatts_read(&req->data.read_req);
        case GATTS_REQ_TYPE_WRITE:
            return handle_gatts_write(req->conn_id, &req->data.write_req);
        case GATTS_REQ_TYPE_MTU:
            if (g_app_conn_id != 0u && req->conn_id == g_app_conn_id) {
                g_app_mtu = req->data.mtu;
                if (g_app_mtu < 23u) g_app_mtu = 23u;
                if (g_app_mtu > 247u) g_app_mtu = 247u;
                emit_app_state();
            }
            return WICED_BT_GATT_SUCCESS;
        default:
            return WICED_BT_GATT_SUCCESS;
        }
    }

    case GATT_CONGESTION_EVT:
        if (p_data->congestion.conn_id == g_app_conn_id) {
            g_app_congested = p_data->congestion.congested ? 1u : 0u;
            if (!g_app_congested) app_tx_drain();
        }
        return WICED_BT_GATT_SUCCESS;

    case GATT_DISCOVERY_RESULT_EVT: {
        if (p_data->discovery_result.conn_id != g_ctrl_conn_id) return WICED_BT_GATT_SUCCESS;
        wiced_bt_gatt_discovery_type_t dt = p_data->discovery_result.discovery_type;
        if (dt == GATT_DISCOVER_SERVICES_ALL || dt == GATT_DISCOVER_SERVICES_BY_UUID) {
            wiced_bt_gatt_group_value_t *gv = &p_data->discovery_result.discovery_data.group_value;
            if (gv->service_type.len == LEN_UUID_128 &&
                memcmp(gv->service_type.uu.uuid128, UUID_BLE_MIDI_SVC_LE, 16u) == 0) {
                g_ctrl_svc_s = gv->s_handle;
                g_ctrl_svc_e = gv->e_handle;
            } else if (gv->service_type.len == LEN_UUID_128 &&
                       memcmp(gv->service_type.uu.uuid128, UUID_SINCO_SVC_LE, 16u) == 0) {
                g_ctrl_rx_only = 1u;
            }
        } else if (dt == GATT_DISCOVER_CHARACTERISTICS) {
            wiced_bt_gatt_char_declaration_t *cd = &p_data->discovery_result.discovery_data.characteristic_declaration;
            if (cd->char_uuid.len == LEN_UUID_128 &&
                memcmp(cd->char_uuid.uu.uuid128, UUID_BLE_MIDI_IO_LE, 16u) == 0) {
                g_ctrl_midi_handle = cd->val_handle;
            }
        } else if (dt == GATT_DISCOVER_CHARACTERISTIC_DESCRIPTORS) {
            wiced_bt_gatt_char_descr_info_t *di = &p_data->discovery_result.discovery_data.char_descr_info;
            if (di->type.len == LEN_UUID_16 && di->type.uu.uuid16 == GATT_UUID_CHAR_CLIENT_CONFIG &&
                g_ctrl_cccd_handle == 0u) {
                g_ctrl_cccd_handle = di->handle;
            }
        }
        return WICED_BT_GATT_SUCCESS;
    }

    case GATT_DISCOVERY_CPLT_EVT: {
        if (p_data->discovery_complete.conn_id != g_ctrl_conn_id) return WICED_BT_GATT_SUCCESS;
        wiced_bt_gatt_status_t dstat = p_data->discovery_complete.status;
        if (dstat != WICED_BT_GATT_SUCCESS && dstat != WICED_BT_GATT_NOT_FOUND) {
            g_diag_last_fail_step = g_ctrl_state;
            g_diag_last_fail_status = (uint8_t)dstat;
            emit_ctrl_diag();
            ctrl_mark_failed(g_ctrl_bda, 150u);
            ctrl_begin_disconnect();
            return WICED_BT_GATT_SUCCESS;
        }
        if (g_ctrl_state == CTRL_DISC_SVC) {
            if (g_ctrl_svc_s != 0u && g_ctrl_svc_e >= g_ctrl_svc_s) {
                ctrl_start_discover_chars();
            } else {
                g_diag_last_fail_step = CTRL_DISC_SVC;
                g_diag_last_fail_status = 0x01u;
                emit_ctrl_diag();
                ctrl_mark_failed(g_ctrl_bda, 150u);
                ctrl_begin_disconnect();
            }
        } else if (g_ctrl_state == CTRL_DISC_CHAR) {
            if (g_ctrl_midi_handle != 0u && g_ctrl_midi_handle < g_ctrl_svc_e) {
                ctrl_start_discover_descs();
            } else {
                g_diag_last_fail_step = CTRL_DISC_CHAR;
                g_diag_last_fail_status = 0x02u;
                emit_ctrl_diag();
                ctrl_mark_failed(g_ctrl_bda, 150u);
                ctrl_begin_disconnect();
            }
        } else if (g_ctrl_state == CTRL_DISC_DESC) {
            if (g_ctrl_cccd_handle != 0u) {
                ctrl_subscribe_cccd();
            } else {
                g_diag_last_fail_step = CTRL_DISC_DESC;
                g_diag_last_fail_status = 0x03u;
                emit_ctrl_diag();
                ctrl_mark_failed(g_ctrl_bda, 150u);
                ctrl_begin_disconnect();
            }
        }
        return WICED_BT_GATT_SUCCESS;
    }

    case GATT_OPERATION_CPLT_EVT: {
        wiced_bt_gatt_operation_complete_t *oc = &p_data->operation_complete;
        if (oc->conn_id != g_ctrl_conn_id) return WICED_BT_GATT_SUCCESS;
        if (oc->op == GATTC_OPTYPE_WRITE && g_ctrl_state == CTRL_SUBSCRIBING) {
            if (oc->status == WICED_BT_GATT_SUCCESS) {
                ctrl_clear_failed(g_ctrl_bda);
                g_ctrl_state = CTRL_READY;
                g_ctrl_state_ticks = 0;
                g_adv_rearm_ticks = 0u;
                sync_adv_state();
                emit_ctrl_state();
                emit_ctrl_diag();
            } else if ((oc->status == WICED_BT_GATT_INSUF_AUTHENTICATION ||
                        oc->status == WICED_BT_GATT_INSUF_ENCRYPTION) &&
                       !g_ctrl_bond_tried) {
                g_ctrl_bond_tried = 1u;
                wiced_bt_dev_sec_bond(g_ctrl_bda, g_ctrl_addr_type, BT_TRANSPORT_LE, 0, NULL);
            } else {
                g_diag_last_fail_step = CTRL_SUBSCRIBING;
                g_diag_last_fail_status = (uint8_t)oc->status;
                emit_ctrl_diag();
                ctrl_mark_failed(g_ctrl_bda, 150u);
                ctrl_begin_disconnect();
            }
        } else if (oc->op == GATTC_OPTYPE_NOTIFICATION) {
            decode_ble_midi_packet(oc->response_data.att_value.p_data,
                                   oc->response_data.att_value.len);
        }
        return WICED_BT_GATT_SUCCESS;
    }

    default:
        return WICED_BT_GATT_SUCCESS;
    }
}

/* ---------- Host->CYBT Command Handling ---------- */

static void handle_host_frame(uint8_t ch, const uint8_t *data, uint16_t len)
{
    if (ch == CH_APP_DATA) {
        app_tx_enqueue(data, len);
        app_tx_drain();
        return;
    }
    if (ch == CH_CTRL_MIDI) {
        ctrl_send_raw_midi(data, len);
        return;
    }
    if (ch != CH_CONTROL || len == 0u) return;

    uint8_t cmd = data[0];
    if (cmd == CTL_SET_CONFIG && len >= 8u) {
        memcpy(g_cfg_bda, &data[1], 6u);
        uint8_t nlen = data[7];
        if ((uint16_t)8u + nlen <= len && nlen > 0u) {
            if (nlen > 27u) nlen = 27u;
            memcpy(g_dev_name, &data[8], nlen);
            g_dev_name[nlen] = 0;
            g_dev_name_len = nlen;
        }
        g_config_received = 1u;
        g_cfg_pending = 1u;
        apply_pending_config_if_idle();
    } else if (cmd == CTL_CTRL_SCAN_MODE && len >= 2u) {
        g_ctrl_auto_scan = data[1] ? 1u : 0u;
        if (!g_ctrl_auto_scan && g_ctrl_state == CTRL_SCANNING) {
            g_ctrl_state = CTRL_IDLE;
            wiced_bt_ble_scan(BTM_BLE_SCAN_TYPE_NONE, WICED_FALSE, NULL);
            emit_ctrl_state();
        } else if (g_ctrl_auto_scan && g_ctrl_state == CTRL_IDLE) {
            ctrl_start_scan();
        }
    } else if (cmd == CTL_CTRL_CONNECT && len >= 8u) {
        const char *nm = "Manual";
        uint8_t nlen = 6u;
        uint8_t rx_only = 0u;
        ctrl_lookup_seen(&data[2], &nm, &nlen, &rx_only);
        ctrl_clear_failed(&data[2]);
        if (g_ctrl_conn_id != 0u) {
            g_ctrl_pend_valid = 1u;
            g_ctrl_pend_addr_type = data[1];
            memcpy(g_ctrl_pend_bda, &data[2], 6u);
            g_ctrl_pend_rx_only = rx_only;
            g_ctrl_pend_name_len = nlen > 27u ? 27u : nlen;
            if (g_ctrl_pend_name_len > 0u) memcpy(g_ctrl_pend_name, nm, g_ctrl_pend_name_len);
            g_ctrl_pend_name[g_ctrl_pend_name_len] = 0;
            ctrl_begin_disconnect();
        } else {
            g_ctrl_pend_valid = 0u;
            ctrl_connect_to(&data[2], data[1], nm, nlen, rx_only);
        }
    } else if (cmd == CTL_CTRL_DISCONNECT) {
        g_ctrl_auto_scan = 0u;
        g_ctrl_pend_valid = 0u;
        if (g_ctrl_state == CTRL_SCANNING) {
            g_ctrl_state = CTRL_IDLE;
            wiced_bt_ble_scan(BTM_BLE_SCAN_TYPE_NONE, WICED_FALSE, NULL);
        }
        ctrl_begin_disconnect();
    } else if (cmd == CTL_PING) {
        emit_ready();
        emit_app_state();
        emit_app_flow();
        emit_ctrl_state();
        emit_ctrl_diag();
        emit_radar_entries();
    } else if (cmd == CTL_RADAR_SCAN) {
        for (uint8_t i = 0u; i < 4u; i++) g_fail[i].cooldown = 0u;
        g_ctrl_auto_scan = 1u;
        if (g_ctrl_state != CTRL_READY && g_ctrl_state != CTRL_DISCONNECTING) {
            uint8_t was_scanning = (g_ctrl_state == CTRL_SCANNING) ? 1u : 0u;
            ctrl_clear_bg();
            if (g_ctrl_conn_id != 0u) {
                ctrl_begin_disconnect();
                if (was_scanning) wiced_bt_ble_scan(BTM_BLE_SCAN_TYPE_NONE, WICED_FALSE, NULL);
            } else {
                g_ctrl_state = CTRL_IDLE;
                g_ctrl_rescan_ticks = 5u;
                memset(g_seen, 0, sizeof(g_seen));
                if (was_scanning) wiced_bt_ble_scan(BTM_BLE_SCAN_TYPE_NONE, WICED_FALSE, NULL);
                sync_adv_state();
            }
        }
        emit_ctrl_state();
        emit_ctrl_diag();
        emit_radar_entries();
    }
}

static uint32_t raw_uart_rx_handler(uint8_t *p_data, uint32_t data_len)
{
    for (uint32_t i = 0; i < data_len; i++) {
        uint8_t b = p_data[i];
        switch (g_rx_state) {
        case 0:
            if (b == FRM_SYNC0) g_rx_state = 1u;
            break;
        case 1:
            if (b == FRM_SYNC1) g_rx_state = 2u;
            else if (b != FRM_SYNC0) g_rx_state = 0u;
            break;
        case 2:
            g_rx_ch = b;
            g_rx_state = 3u;
            break;
        case 3:
            g_rx_len = b;
            g_rx_state = 4u;
            break;
        case 4:
            g_rx_len |= (uint16_t)((uint16_t)b << 8);
            g_rx_pos = 0u;
            if (g_rx_len > 256u) {
                g_rx_state = 0u;
            } else if (g_rx_len == 0u) {
                handle_host_frame(g_rx_ch, g_rx_buf, 0u);
                g_rx_state = 0u;
            } else {
                g_rx_state = 5u;
            }
            break;
        case 5:
            g_rx_buf[g_rx_pos++] = b;
            if (g_rx_pos >= g_rx_len) {
                handle_host_frame(g_rx_ch, g_rx_buf, g_rx_len);
                g_rx_state = 0u;
            }
            break;
        default:
            g_rx_state = 0u;
            break;
        }
    }
    return data_len;
}

/* ---------- 10 ms Periodic Housekeeping ---------- */

static void tick_10ms_cb(uint32_t arg)
{
    (void)arg;
    g_ticks++;
    app_tx_drain();
    ctrl_tx_drain();

    for (uint8_t i = 0u; i < 4u; i++) {
        if (g_fail[i].cooldown > 0u) g_fail[i].cooldown--;
    }

    if (g_adv_rearm_ticks > 0u) {
        g_adv_rearm_ticks--;
    }
    if (g_adv_stop_pending > 0u) {
        g_adv_stop_pending--;
    }
    if (g_scan_stop_pending > 0u) {
        g_scan_stop_pending--;
    }

    if (g_cfg_pending) {
        apply_pending_config_if_idle();
    }

    if (g_bt_enabled && !g_adv_started) {
        g_boot_ticks++;
        if (g_boot_ticks >= 50u) {
            g_adv_started = 1u;
            update_adv_data_and_start();
            if (g_ctrl_state == CTRL_IDLE) {
                g_ctrl_rescan_ticks = 20u;
            }
        }
    } else if (g_bt_enabled && g_adv_started) {
        sync_adv_state();
    }

    if (g_ctrl_state == CTRL_IDLE && g_ctrl_auto_scan && g_bt_enabled && g_adv_started && !g_cfg_pending) {
        if (g_ctrl_rescan_ticks > 0u) {
            g_ctrl_rescan_ticks--;
        } else {
            ctrl_start_scan();
        }
    } else if (g_ctrl_state == CTRL_PREP_CONN) {
        g_ctrl_state_ticks++;
        if (g_ctrl_state_ticks >= 8u) {
            ctrl_begin_le_connect();
        }
    } else if (g_ctrl_state == CTRL_CONNECTING ||
               g_ctrl_state == CTRL_DISC_SVC ||
               g_ctrl_state == CTRL_DISC_CHAR ||
               g_ctrl_state == CTRL_DISC_DESC ||
               g_ctrl_state == CTRL_SUBSCRIBING) {
        g_ctrl_state_ticks++;
        uint16_t lim = (g_ctrl_state == CTRL_CONNECTING) ? 800u : 500u;
        if (g_ctrl_state_ticks > lim) {
            g_diag_last_fail_step = g_ctrl_state;
            g_diag_last_fail_status = 0xFDu; /* timeout */
            emit_ctrl_diag();
            ctrl_mark_failed(g_ctrl_bda, 150u);
            ctrl_begin_disconnect();
        }
    } else if (g_ctrl_state == CTRL_DISCONNECTING) {
        g_ctrl_state_ticks++;
        if (g_ctrl_state_ticks > 600u) {
            ctrl_reset_conn_state();
            emit_ctrl_state();
            if (g_ctrl_pend_valid) {
                g_ctrl_pend_valid = 0u;
                ctrl_connect_to(g_ctrl_pend_bda, g_ctrl_pend_addr_type,
                                g_ctrl_pend_name, g_ctrl_pend_name_len, g_ctrl_pend_rx_only);
            } else if (g_cfg_pending) {
                apply_pending_config_if_idle();
            } else {
                sync_adv_state();
            }
        }
    }
}

/* ---------- BTM Management Callback ---------- */

static wiced_result_t app_mgmt_cb(wiced_bt_management_evt_t event,
                                  wiced_bt_management_evt_data_t *p_data)
{
    switch (event) {
    case BTM_ENABLED_EVT:
        if (p_data->enabled.status == WICED_BT_SUCCESS) {
            g_bt_enabled = 1u;
            g_boot_ticks = 0u;
            wiced_bt_ble_enable_privacy(WICED_FALSE);
            wiced_bt_coex_disable();
            wiced_set_afh_channel_assessment(WICED_TRUE);
            {
                /* Exclude BLE data ch 26 (2458 MHz: SEMC 15th / SAI1 100th harmonic). */
                static const uint8_t chmap_no26[5] = { 0xFFu, 0xFFu, 0xFFu, 0xFBu, 0x1Fu };
                wiced_bt_ble_set_channel_classification(chmap_no26);
            }
            wiced_bt_ble_set_adv_tx_power(8);
            wiced_bt_gatt_register(app_gatt_cb);
            wiced_bt_gatt_db_init(g_gatt_db, sizeof(g_gatt_db));
            emit_ready();
            g_ctrl_rescan_ticks = 80u;
            wiced_init_timer(&g_tick_timer, tick_10ms_cb, 0, WICED_MILLI_SECONDS_PERIODIC_TIMER);
            wiced_start_timer(&g_tick_timer, 10u);
        }
        break;

    case BTM_BLE_ADVERT_STATE_CHANGED_EVT:
        g_diag_adv_state = (uint8_t)p_data->ble_advert_state_changed;
        if (p_data->ble_advert_state_changed == BTM_BLE_ADVERT_OFF) {
            g_adv_stop_pending = 0u;
            /* Defer restart 30 ms so any paired GATT_CONNECTION_STATUS_EVT runs first. */
            g_adv_rearm_ticks = 3u;
        }
        break;

    case BTM_BLE_SCAN_STATE_CHANGED_EVT:
        g_diag_scan_state = (uint8_t)p_data->ble_scan_state_changed;
        if (p_data->ble_scan_state_changed == BTM_BLE_SCAN_TYPE_NONE) {
            g_scan_stop_pending = 0u;
        }
        if (p_data->ble_scan_state_changed == BTM_BLE_SCAN_TYPE_NONE &&
            g_bt_enabled && g_ctrl_state == CTRL_SCANNING && g_ctrl_auto_scan) {
            g_ctrl_state = CTRL_IDLE;
            g_ctrl_rescan_ticks = 20u;
            emit_ctrl_state();
            emit_ctrl_diag();
        }
        break;

    case BTM_PAIRING_IO_CAPABILITIES_BLE_REQUEST_EVT:
        p_data->pairing_io_capabilities_ble_request.local_io_cap = BTM_IO_CAPABILITIES_NONE;
        p_data->pairing_io_capabilities_ble_request.oob_data = BTM_OOB_NONE;
        p_data->pairing_io_capabilities_ble_request.auth_req = BTM_LE_AUTH_REQ_NO_BOND;
        p_data->pairing_io_capabilities_ble_request.max_key_size = 16u;
        p_data->pairing_io_capabilities_ble_request.init_keys = 0u;
        p_data->pairing_io_capabilities_ble_request.resp_keys = 0u;
        break;

    case BTM_SECURITY_REQUEST_EVT:
        wiced_bt_ble_security_grant(p_data->security_request.bd_addr, WICED_BT_SUCCESS);
        break;

    case BTM_BLE_CONNECTION_PARAM_UPDATE:
        /* Restore 6.0 s supervision timeout if a foot controller (e.g. M-VAVE Chocolate) clamps it below 4 s.
         * Rate-limited to once per second, checking boolean acceptance, with no retry cap so mid-session
         * renegotiations are always restored. */
        if (g_ctrl_conn_id != 0u && g_ctrl_state != CTRL_DISCONNECTING &&
            p_data->ble_connection_param_update.status == 0u &&
            memcmp(p_data->ble_connection_param_update.bd_addr, g_ctrl_bda, 6u) == 0 &&
            p_data->ble_connection_param_update.supervision_timeout < 400u &&
            (!g_ctrl_to_fix_sent || (uint32_t)(g_ticks - g_ctrl_to_fix_last_tk) >= 100u)) {
            uint16_t ci = p_data->ble_connection_param_update.conn_interval;
            if (ci < 6u) ci = 6u;
            if (ci > 24u) ci = 24u;
            if (wiced_bt_l2cap_update_ble_conn_params(g_ctrl_bda, ci, (uint16_t)(ci + 3u), 0u, 600u)) {
                g_ctrl_to_fix_sent = 1u;
                g_ctrl_to_fix_last_tk = g_ticks;
            }
        }
        break;

    case BTM_ENCRYPTION_STATUS_EVT:
        if (g_ctrl_state == CTRL_SUBSCRIBING && g_ctrl_cccd_handle != 0u &&
            memcmp(p_data->encryption_status.bd_addr, g_ctrl_bda, 6u) == 0) {
            if (p_data->encryption_status.result == WICED_BT_SUCCESS) {
                ctrl_subscribe_cccd();
            } else {
                g_diag_last_fail_step = CTRL_SUBSCRIBING;
                g_diag_last_fail_status = (uint8_t)p_data->encryption_status.result;
                emit_ctrl_diag();
                ctrl_mark_failed(g_ctrl_bda, 150u);
                ctrl_begin_disconnect();
            }
        }
        break;

    default:
        break;
    }
    return WICED_BT_SUCCESS;
}

static const wiced_transport_cfg_t g_transport_cfg =
{
    .type = WICED_TRANSPORT_UART,
    .cfg =
    {
        .uart_cfg =
        {
            .mode = WICED_TRANSPORT_UART_RAW_MODE,
            .baud_rate = 921600,
        },
    },
    .rx_buff_pool_cfg =
    {
        .buffer_size = 1024,
        .buffer_count = 1,
    },
    .p_status_handler = NULL,
    .p_data_handler = raw_uart_rx_handler,
    .p_tx_complete_cback = NULL,
};

APPLICATION_START()
{
    wiced_transport_init(&g_transport_cfg);
    wiced_bt_stack_init(app_mgmt_cb, &wiced_bt_cfg_settings, wiced_bt_cfg_buf_pools);
}
