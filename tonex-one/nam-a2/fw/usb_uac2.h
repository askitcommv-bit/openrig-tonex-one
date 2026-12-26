#ifndef TONEX_USB_UAC2_H
#define TONEX_USB_UAC2_H

/* USB Audio Class 2.0 function (fw v1.3.53): High-Speed, 48 kHz, 24-bit stereo both ways, with
 * an explicit feedback endpoint. usb_dev.c offers it in place of the UAC1 function when the saved
 * USB audio mode is UAC2, the cold blob (SDRAM + ITCM part) is loaded, the DSP registered its
 * stream hooks, and the link came up High-Speed. Otherwise the pedal is the UAC1 device it always
 * was (Full-Speed, 16-bit), so a host without a UAC2 driver never loses its audio.
 *
 * Layout and timing are in usb_uac2.c. */

#include <stdint.h>
#include "dsp_block.h"
#include "usb_dev.h"
#include "cold.h"

/* UAC2 ring targets in 48 kHz frames; DSP primes OUT half a block above target. */
#ifdef DSP_RUNTIME_AUDIO_MODE
#define USB_UAC2_IN_TARGET_FRAMES  (DSP_IS_LOW_LATENCY ? 36u : 72u)
#define USB_UAC2_OUT_TARGET_FRAMES (DSP_IS_LOW_LATENCY ? 36u : 60u)
#elif DSP_BLOCK_SIZE <= 12
#define USB_UAC2_IN_TARGET_FRAMES  36u
#define USB_UAC2_OUT_TARGET_FRAMES 36u
#else
#define USB_UAC2_IN_TARGET_FRAMES  72u
#define USB_UAC2_OUT_TARGET_FRAMES 60u
#endif

/* ---- Descriptors (usb_dev.c serves them; SDRAM) ---- */
COLD_TEXT const uint8_t *usb_uac2_device_desc(uint32_t *len);
COLD_TEXT const uint8_t *usb_uac2_config_desc(uint32_t *len);

/* ---- Control (usb_dev.c, main loop; SDRAM) ---- */
/* SET_CONFIGURATION: endpoint types and sizes for EP 1 (iso audio), EP 2 (bulk MIDI, 512 B at
 * High-Speed) and EP 3 IN (iso feedback). */
COLD_TEXT void usb_uac2_configure(const usb_uac2_dsp_t *dsp);
/* SET_INTERFACE on IF 1 (OUT) / IF 2 (IN): alt 1 starts that stream, alt 0 stops it. */
COLD_TEXT void usb_uac2_set_interface(uint16_t iface, uint8_t alt);
COLD_TEXT uint8_t usb_uac2_get_interface(uint16_t iface);
/* Class request (bmRequestType & 0x60 == 0x20). Returns 1 if answered, 0 to stall. */
COLD_TEXT int usb_uac2_class_request(uint8_t bm, uint8_t req, uint16_t value, uint16_t index,
                                     uint16_t length);
/* Bus reset, unplug or stop: both streams off, the interrupt off. Like everything here, only
 * call it when usb_dev_uac2_available() (it runs from SDRAM). */
COLD_TEXT void usb_uac2_reset(void);
/* Flash-write audio hold (v1.3.56, #35): while held, IN streams exact constant-rate 48 kHz
 * silence and OUT discards host audio while keeping feedback steady, freezing both clock servos
 * so macOS CoreAudio / Windows UAC2 never sees rate jumps or dropped microframes across Save. */
COLD_TEXT void usb_uac2_set_hold(int hold);
COLD_TEXT void usb_uac2_on_audio_mode_change(void);

/* ---- Statistics (USB_AUDIO reply, bench tests) ---- */
typedef struct {
    uint32_t sofs;          /* microframes serviced by the interrupt */
    uint32_t in_pkts;       /* IN packets queued */
    uint32_t in_short;      /* IN packets that had to pad with silence (DSP ring ran dry) */
    uint32_t in_trims;      /* IN ring realigned because it was far too full */
    uint32_t out_pkts;      /* OUT packets received */
    uint32_t out_errs;      /* OUT / IN transaction errors */
    uint32_t fb_value;      /* last feedback sent, Q16.16 frames per microframe (6.0 = 0x60000) */
    uint32_t in_target;     /* IN ring target fill, frames (rises after an underrun) */
    uint32_t in_fill_min;   /* lowest IN ring fill seen when a packet was taken, frames */
    uint32_t in_fill_q8;    /* smoothed IN ring fill, frames x 256 */
    uint32_t out_fill_q8;   /* smoothed OUT ring fill, frames x 256 */
    uint32_t in_adj;        /* packets sent with 7 frames (bit 0..15) / 5 frames (bit 16..31) */
    uint32_t sof_missed;    /* microframes the interrupt did not see (FRINDEX jumped) */
    uint32_t in_q_empty;    /* times the IN queue had run dry (the host got an empty packet) */
    uint32_t fb_min;        /* lowest / highest feedback sent once the stream settled (200 ms) */
    uint32_t fb_max;
    uint32_t out_dry;       /* playback ring ran dry while playing (filled in by main.c from dsp.c) */
    uint32_t out_drop;      /* frames the playback ring dropped: slips (bit 0..15), re-centres (16..31) */
} usb_uac2_stats_t;
#define USB_UAC2_STATS_WORDS 18u

COLD_TEXT const usb_uac2_stats_t *usb_uac2_stats(void);
COLD_TEXT void usb_uac2_stats_clear(void);

#endif /* TONEX_USB_UAC2_H */
