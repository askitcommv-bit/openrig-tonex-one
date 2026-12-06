#ifndef TONEX_CODEC_H
#define TONEX_CODEC_H

#include <stdint.h>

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

/* Release the 1/4" anti-pop mute. Call after codec_init() and after applying persisted
 * HP Boost / Input Trim so those gain steps are not heard live (#18). */
void codec_unmute(void);

/* Number of full stereo frames currently buffered from AK4619VN ADC */
uint32_t codec_rx_available(void);

/* Pop 48 stereo frames (normalized float -1.0 .. +1.0, DC-blocked) from AK4619VN ADC */
void codec_read_48(float out_l[48], float out_r[48]);

/* Push 48 stereo frames (normalized float -1.0 .. +1.0) to AK4619VN DAC1 + DAC2 */
void codec_write_48(const float in_l[48], const float in_r[48]);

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
int      codec_i2c_write(uint8_t reg, uint8_t val);
int      codec_i2c_read(uint8_t reg, uint8_t *val_out);
void     codec_reset_adc_peaks(void);

#endif /* TONEX_CODEC_H */
