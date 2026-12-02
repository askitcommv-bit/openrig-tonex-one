#ifndef TONEX_USB_DESC_H
#define TONEX_USB_DESC_H

#include <stdint.h>

/* USB Full-Speed Composite Device:
 *   IF 0: Audio Control (AC) -> links IF 1, IF 2, IF 3
 *   IF 1: Audio Streaming OUT (EP 1 OUT Iso, 48 kHz 16-bit Stereo, 192 B/ms)
 *   IF 2: Audio Streaming IN  (EP 1 IN  Iso, 48 kHz 16-bit Stereo, 192 B/ms)
 *   IF 3: MIDI Streaming      (EP 2 OUT Bulk 64B, EP 2 IN Bulk 64B)
 */

#define USB_VID             0x1209u
#define USB_PID             0xA201u

#define EP_AUDIO_OUT        0x01u
#define EP_AUDIO_IN         0x81u
#define EP_AUDIO_MAXPKT     200u   /* 48 stereo frames * 4 bytes = 192 B/ms (+margin) */

#define EP_MIDI_OUT         0x02u
#define EP_MIDI_IN          0x82u
#define EP_MIDI_MAXPKT      64u

static const uint8_t USB_DEV_DESC[18] = {
    18,             /* bLength */
    0x01,           /* bDescriptorType = DEVICE */
    0x00, 0x02,     /* bcdUSB = 2.00 */
    0x00,           /* bDeviceClass (defined at interface level) */
    0x00,           /* bDeviceSubClass */
    0x00,           /* bDeviceProtocol */
    64,             /* bMaxPacketSize0 */
    (uint8_t)(USB_VID & 0xFFu), (uint8_t)(USB_VID >> 8),
    (uint8_t)(USB_PID & 0xFFu), (uint8_t)(USB_PID >> 8),
    0x02, 0x00,     /* bcdDevice = 0.02 */
    1,              /* iManufacturer */
    2,              /* iProduct */
    3,              /* iSerialNumber */
    1               /* bNumConfigurations */
};

/* Configuration Descriptor Total Length:
 *   Config header:             9
 *   IF 0 (AC):                 9
 *   AC Header (3 interfaces): 11
 *   IT 1 (USB OUT):           12
 *   OT 2 (Speaker):            9
 *   IT 3 (Line/Guitar In):    12
 *   OT 4 (USB IN):             9
 *     AC CS total = 11+12+9+12+9 = 53
 *   IF 1 Alt 0 (AS OUT idle):  9
 *   IF 1 Alt 1 (AS OUT act):   9
 *   AS General:                7
 *   AS Format Type I (48k):   11
 *   EP 1 OUT Std Audio:        9
 *   EP 1 OUT CS Audio:         7
 *   IF 2 Alt 0 (AS IN idle):   9
 *   IF 2 Alt 1 (AS IN act):    9
 *   AS General:                7
 *   AS Format Type I (48k):   11
 *   EP 1 IN Std Audio:         9
 *   EP 1 IN CS Audio:          7
 *   IF 3 (MIDI Streaming):     9
 *   MS Header:                 7
 *   MIDI IN Jack 1 (EMB):      6
 *   MIDI IN Jack 2 (EXT):      6
 *   MIDI OUT Jack 3 (EMB):     9
 *   MIDI OUT Jack 4 (EXT):     9
 *   EP 2 OUT Bulk:             9
 *   EP 2 OUT CS MS:            5
 *   EP 2 IN Bulk:              9
 *   EP 2 IN CS MS:             5
 *     MS CS+EP total = 7+6+6+9+9+9+5+9+5 = 65
 *   GRAND TOTAL = 9 + 9 + 53 + 52 + 52 + 9 + 65 = 249 bytes!
 */
#define USB_CFG_TOTAL_LEN 249u

static const uint8_t USB_CFG_DESC[USB_CFG_TOTAL_LEN] = {
    /* Configuration Descriptor (9) */
    9, 0x02,
    (uint8_t)(USB_CFG_TOTAL_LEN & 0xFFu), (uint8_t)(USB_CFG_TOTAL_LEN >> 8),
    4,              /* bNumInterfaces = 4 (IF 0..3) */
    1,              /* bConfigurationValue */
    0,              /* iConfiguration */
    0x80,           /* bmAttributes: Bus powered */
    250,            /* bMaxPower: 500 mA */

    /* === Interface 0: Audio Control (9) === */
    9, 0x04, 0, 0, 0, 0x01, 0x01, 0x00, 0,

    /* CS AC Interface Header (11) — wTotalLength = 53 */
    11, 0x24, 0x01, 0x00, 0x01, 53, 0, 3, 1, 2, 3,

    /* Input Terminal 1: USB Streaming OUT (12) */
    12, 0x24, 0x02, 1, 0x01, 0x01, 0, 2, 0x03, 0x00, 0, 0,

    /* Output Terminal 2: Speaker (9), source = IT 1 */
    9, 0x24, 0x03, 2, 0x01, 0x03, 0, 1, 0,

    /* Input Terminal 3: Line Connector / Guitar (12) */
    12, 0x24, 0x02, 3, 0x03, 0x06, 0, 2, 0x03, 0x00, 0, 0,

    /* Output Terminal 4: USB Streaming IN (9), source = IT 3 */
    9, 0x24, 0x03, 4, 0x01, 0x01, 0, 3, 0,

    /* === Interface 1: Audio Streaming OUT (Host -> ToneX One) === */
    /* Alt 0: zero bandwidth (9) */
    9, 0x04, 1, 0, 0, 0x01, 0x02, 0x00, 0,
    /* Alt 1: active 48kHz 16-bit stereo (9) */
    9, 0x04, 1, 1, 1, 0x01, 0x02, 0x00, 0,
    /* CS AS General (7): bTerminalLink=1, bDelay=1, wFormatTag=0x0001 (PCM) */
    7, 0x24, 0x01, 1, 1, 0x01, 0x00,
    /* CS AS Format Type I (11): 2ch, 2B subframe, 16-bit, 1 freq = 48000 Hz (0x00BB80) */
    11, 0x24, 0x02, 1, 2, 2, 16, 1, 0x80, 0xBB, 0x00,
    /* Std AS Iso EP 1 OUT (9): bmAttr=0x09 (Iso Adaptive), wMaxPacketSize=200, bInterval=1 */
    9, 0x05, EP_AUDIO_OUT, 0x09, (uint8_t)(EP_AUDIO_MAXPKT & 0xFFu), (uint8_t)(EP_AUDIO_MAXPKT >> 8), 1, 0, 0,
    /* CS AS Iso EP General (7) */
    7, 0x25, 0x01, 0x00, 0, 0, 0,

    /* === Interface 2: Audio Streaming IN (ToneX One -> Host) === */
    /* Alt 0: zero bandwidth (9) */
    9, 0x04, 2, 0, 0, 0x01, 0x02, 0x00, 0,
    /* Alt 1: active 48kHz 16-bit stereo (9) */
    9, 0x04, 2, 1, 1, 0x01, 0x02, 0x00, 0,
    /* CS AS General (7): bTerminalLink=4, bDelay=1, wFormatTag=0x0001 (PCM) */
    7, 0x24, 0x01, 4, 1, 0x01, 0x00,
    /* CS AS Format Type I (11): 2ch, 2B subframe, 16-bit, 1 freq = 48000 Hz */
    11, 0x24, 0x02, 1, 2, 2, 16, 1, 0x80, 0xBB, 0x00,
    /* Std AS Iso EP 1 IN (9): bmAttr=0x05 (Iso Async), wMaxPacketSize=200, bInterval=1 */
    9, 0x05, EP_AUDIO_IN, 0x05, (uint8_t)(EP_AUDIO_MAXPKT & 0xFFu), (uint8_t)(EP_AUDIO_MAXPKT >> 8), 1, 0, 0,
    /* CS AS Iso EP General (7) */
    7, 0x25, 0x01, 0x00, 0, 0, 0,

    /* === Interface 3: MIDI Streaming (USB MIDI 1.0) === */
    /* Std MS Interface (9): 2 endpoints (EP 2 OUT + EP 2 IN) */
    9, 0x04, 3, 0, 2, 0x01, 0x03, 0x00, 0,
    /* CS MS Header (7): bcdMSC=0x0100, wTotalLength=65 */
    7, 0x24, 0x01, 0x00, 0x01, 65, 0,
    /* MIDI IN Jack 1 (Embedded) (6) */
    6, 0x24, 0x02, 0x01, 1, 0,
    /* MIDI IN Jack 2 (External) (6) */
    6, 0x24, 0x02, 0x02, 2, 0,
    /* MIDI OUT Jack 3 (Embedded, src=Jack 2) (9) */
    9, 0x24, 0x03, 0x01, 3, 1, 2, 1, 0,
    /* MIDI OUT Jack 4 (External, src=Jack 1) (9) */
    9, 0x24, 0x03, 0x02, 4, 1, 1, 1, 0,
    /* Std Bulk EP 2 OUT (9) */
    9, 0x05, EP_MIDI_OUT, 0x02, EP_MIDI_MAXPKT, 0, 0, 0, 0,
    /* CS MS Bulk EP OUT (5): 1 assoc jack = Embedded IN Jack 1 */
    5, 0x25, 0x01, 1, 1,
    /* Std Bulk EP 2 IN (9) */
    9, 0x05, EP_MIDI_IN, 0x02, EP_MIDI_MAXPKT, 0, 0, 0, 0,
    /* CS MS Bulk EP IN (5): 1 assoc jack = Embedded OUT Jack 3 */
    5, 0x25, 0x01, 1, 3,
};

#endif /* TONEX_USB_DESC_H */
