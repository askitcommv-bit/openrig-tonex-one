#include "wiced_bt_cfg.h"
#include "wiced_bt_dev.h"
#include "wiced_bt_ble.h"
#include "wiced_bt_gatt.h"
#include "wiced_bt_gatt_defs.h"

const uint8_t app_gap_device_name[] = "ToneX One+ (Data)";

const wiced_bt_cfg_settings_t wiced_bt_cfg_settings =
{
    .device_name                         = (uint8_t *)app_gap_device_name,
    .device_class                        = {0x00, 0x00, 0x00},
    .security_requirement_mask           = BTM_SEC_NONE,
    .max_simultaneous_links              = 3,

    .br_edr_scan_cfg =
    {
        .inquiry_scan_type               = BTM_SCAN_TYPE_STANDARD,
        .inquiry_scan_interval           = WICED_BT_CFG_DEFAULT_INQUIRY_SCAN_INTERVAL,
        .inquiry_scan_window             = WICED_BT_CFG_DEFAULT_INQUIRY_SCAN_WINDOW,
        .page_scan_type                  = BTM_SCAN_TYPE_STANDARD,
        .page_scan_interval              = WICED_BT_CFG_DEFAULT_PAGE_SCAN_INTERVAL,
        .page_scan_window                = WICED_BT_CFG_DEFAULT_PAGE_SCAN_WINDOW,
    },

    .ble_scan_cfg =
    {
        .scan_mode                       = BTM_BLE_SCAN_MODE_ACTIVE,
        .high_duty_scan_interval         = 96,   /* 60 ms */
        .high_duty_scan_window           = 60,   /* 37.5 ms (62.5% duty; leaves clean room for ADV) */
        .high_duty_scan_duration         = 0,
        .low_duty_scan_interval          = 160,  /* 100 ms */
        .low_duty_scan_window            = 48,   /* 30 ms (30% duty while app connected) */
        .low_duty_scan_duration          = 0,
        .high_duty_conn_scan_interval    = 96,   /* 60 ms */
        .high_duty_conn_scan_window      = 96,   /* 60 ms (100% RX while standalone ADV is paused) */
        .high_duty_conn_duration         = 10,
        .low_duty_conn_scan_interval     = 160,  /* 100 ms */
        .low_duty_conn_scan_window       = 80,   /* 50 ms (50% RX when app BLE link is active) */
        .low_duty_conn_duration          = 10,
        .conn_min_interval               = 6,    /* 7.5 ms */
        .conn_max_interval               = 12,   /* 15 ms */
        .conn_latency                    = 0,
        .conn_supervision_timeout        = 600,  /* 6.0 s */
    },

    .ble_advert_cfg =
    {
        .channel_map                     = BTM_BLE_ADVERT_CHNL_37 | BTM_BLE_ADVERT_CHNL_38 | BTM_BLE_ADVERT_CHNL_39,
        .high_duty_min_interval          = 48,
        .high_duty_max_interval          = 96,
        .high_duty_duration              = 0,
        .low_duty_min_interval           = 160,
        .low_duty_max_interval           = 240,
        .low_duty_duration               = 0,
        .high_duty_directed_min_interval = WICED_BT_CFG_DEFAULT_HIGH_DUTY_DIRECTED_ADV_MIN_INTERVAL,
        .high_duty_directed_max_interval = WICED_BT_CFG_DEFAULT_HIGH_DUTY_DIRECTED_ADV_MAX_INTERVAL,
        .low_duty_directed_min_interval  = WICED_BT_CFG_DEFAULT_LOW_DUTY_DIRECTED_ADV_MIN_INTERVAL,
        .low_duty_directed_max_interval  = WICED_BT_CFG_DEFAULT_LOW_DUTY_DIRECTED_ADV_MAX_INTERVAL,
        .low_duty_directed_duration      = 30,
        .high_duty_nonconn_min_interval  = WICED_BT_CFG_DEFAULT_HIGH_DUTY_NONCONN_ADV_MIN_INTERVAL,
        .high_duty_nonconn_max_interval  = WICED_BT_CFG_DEFAULT_HIGH_DUTY_NONCONN_ADV_MAX_INTERVAL,
        .high_duty_nonconn_duration      = 30,
        .low_duty_nonconn_min_interval   = WICED_BT_CFG_DEFAULT_LOW_DUTY_NONCONN_ADV_MIN_INTERVAL,
        .low_duty_nonconn_max_interval   = WICED_BT_CFG_DEFAULT_LOW_DUTY_NONCONN_ADV_MAX_INTERVAL,
        .low_duty_nonconn_duration       = 0,
    },

    .gatt_cfg =
    {
        .appearance                      = APPEARANCE_GENERIC_TAG,
        .client_max_links                = 1,
        .server_max_links                = 1,
        .max_attr_len                    = 512,
    },

    .rfcomm_cfg =
    {
        .max_links                       = 0,
        .max_ports                       = 0,
    },

    .l2cap_application =
    {
        .max_links                       = 0,
        .max_psm                         = 0,
        .max_channels                    = 0,
        .max_le_psm                      = 0,
        .max_le_channels                 = 0,
    },

    .avdt_cfg =
    {
        .max_links                       = 0,
    },

    .avrc_cfg =
    {
        .roles                           = 0,
        .max_links                       = 0,
    },

    .addr_resolution_db_size             = 0,
    .max_mtu_size                        = 247,
    .max_pwr_db_val                      = 10,
};

const wiced_bt_cfg_buf_pool_t wiced_bt_cfg_buf_pools[WICED_BT_CFG_NUM_BUF_POOLS] =
{
    { 64,   16 },
    { 360,  8  },
    { 1056, 8  },
    { 1056, 0  },
};
