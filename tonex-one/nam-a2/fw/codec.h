#ifndef TONEX_CODEC_H
#define TONEX_CODEC_H

#include <stdint.h>
#include "dsp_block.h"
#include "cold.h"

typedef struct {
    uint32_t pll_locked;
    uint32_t i2c_ok;
    uint32_t isr_count;
    uint32_t rx_frames;
    uint32_t tx_frames;
    uint32_t rx_overruns;
    uint32_t tx_underruns;
    uint32_t last_rcsr;
    uint32_t last_tcsr;
    int32_t  last_adc_l_pk;
    int32_t  last_adc_r_pk;
} codec_stats_t;

/* Initialize Audio PLL4 (12.288 MHz MCLK on B0_13), AK4619VN over LPI2C2 (SD_B1_11/10, PDN=B1_04),
 * and full-duplex 48 kHz 24-bit Stereo I2S on SAI1 (B0_14/15 clocks, B1_00 RX, B1_01 TX) with NVIC IRQ. */
int  codec_init(void);
/* 1 once codec_init found this build's own codec (the board it was built for); 0 on another pedal.
 * main.c allows flash writes only when it is 1 (qspi_ro_allow_writes). */
int  codec_board_confirmed(void);
/* Which version of the board it found, for testers (PING byte 25): 0 = one version only / not
 * checked. TONEX Pedal: 1 = no MCP4451 volume chip at 0x2C, 2 = MCP4451 answers at 0x2C. */
uint8_t codec_board_variant(void);
/* Which 7-bit addresses on the codec's I2C bus acknowledge (0x08..0x77, address-only probes that
 * write nothing): bit n of map[n / 32] = address n. For the hardware report (hw_report.h). */
void codec_i2c_scan(uint32_t map[4]);
void codec_unmute(void);

/* Number of full stereo frames currently buffered from AK4619VN ADC */
uint32_t codec_rx_available(void);

/* Pop DSP_BLOCK_SIZE stereo frames (normalized float -1.0 .. +1.0, DC-blocked) from ADC */
void codec_read_48(float out_l[DSP_MAX_BLOCK_SIZE], float out_r[DSP_MAX_BLOCK_SIZE]);

/* Push DSP_BLOCK_SIZE stereo frames (normalized float -1.0 .. +1.0) to DAC */
void codec_write_48(const float in_l[DSP_MAX_BLOCK_SIZE], const float in_r[DSP_MAX_BLOCK_SIZE]);

/* Cleanly stop SAI1 IRQ and restore SD_B1_10/11 to ALT1 before rebooting to SDP */
void codec_shutdown(void);

/* Pause SAI1 IRQ and block bit-banged I2C for the duration of a long QSPI backup/verify.
 * Shared SD_B1_10/11 must not toggle /WP|/HOLD while FlexSPI is reading (issue #3). */
void codec_pause_for_flash(void);
void codec_resume_after_flash(void);

/* Restore SD_B1_10/11 back to AK4619VN bit-banged I2C after FlexSPI QSPI flash operations */
void codec_restore_i2c_pins(void);

const codec_stats_t *codec_stats(void);

/* Live diagnostic helpers */
uint32_t codec_tx_buffered(void);
void     codec_set_test_tone(uint8_t mode); /* 0=off, 1=440Hz@0.125, 2=440Hz@0.75, 3=440Hz_in_ISR@0.25, 4=440Hz_ISR_left_only */
void     codec_set_tx_volume(float v);      /* 0.0–1.0 software amplitude scalar on test-tone TX samples */
void     codec_set_hp_boost_steps(uint8_t steps); /* 0..24 half-dB steps (0=0.0 dB, 12=+6.0 dB, 24=+12.0 dB) */
void     codec_set_adc_gain_step(uint8_t step);   /* 0..5 -> AK4619VN analog preamp -6, -3, 0, +3, +6, +9 dB */
int      codec_set_input_pad(uint8_t pad);        /* 0 = 0 dB default, 1 = pad ON; returns 1 on success/match, 0 if deferred/failed */
int      codec_i2c_write(uint8_t reg, uint8_t val);
int      codec_i2c_read(uint8_t reg, uint8_t *val_out);
void     codec_reset_adc_peaks(void);

uint32_t codec_get_osr(void);
uint32_t codec_get_tx_target_frames(void);
int      codec_is_unmuted(void);
COLD_TEXT int codec_set_audio_mode(uint8_t mode);

#endif /* TONEX_CODEC_H */
