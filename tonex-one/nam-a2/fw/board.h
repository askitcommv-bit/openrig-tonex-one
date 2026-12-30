#ifndef TONEX_BOARD_H
#define TONEX_BOARD_H

#include <stdint.h>

typedef enum {
    LED_BASS = 0,
    LED_MID  = 1,
    LED_TREB = 2,
    LED_ALT  = 3
} tonex_led_t;

typedef struct {
    float bass;     /* 0.0 .. 1.0 */
    float mid;      /* 0.0 .. 1.0 */
    float treble;   /* 0.0 .. 1.0 */
    float volume;   /* 0.0 .. 1.0 */
    int   stomp_pressed; /* 1 when stomp footswitch is held down */
    int   alt_pressed;   /* 1 when physical ALT button (SD_B1_04) is held down */
} board_controls_t;

/* Which pedal a build is for (exp/tonex-pedal). Each board file (board.c, board_ik129.c) describes
 * its own; PING reports the id (byte 23) and USB enumerates with the board's names, so the app,
 * the boot tools and the OS never mistake one pedal for the other. */
#define BOARD_ID_TONEX_ONE       1u
#define BOARD_ID_TONEX_PEDAL     2u  /* full-size TONEX Pedal (ik129), RAM-only */
#define BOARD_ID_TONEX_ONE_PLUS  3u  /* ToneX One+ (PCB IK222-204-1-02) + onboard CYBT BLE */

typedef struct {
    uint8_t     id;           /* BOARD_ID_* */
    uint8_t     ram_only;     /* 1: never installs to flash, never saves (the app greys those out) */
    const char *usb_product;  /* USB product string: what Windows, macOS and DAWs show */
    const char *usb_serial;   /* USB serial prefix (usb_dev.c adds the chip ID and UAC2 suffix) */
} board_info_t;

const board_info_t *board_info(void);

void board_init_clocks_600mhz(void);
void board_init_io(void);
void board_led_set(int led, int r, int g, int b);
void board_led_set_dc(int led, int r, int g, int b); /* 0 Hz flat DC on/off (zero PWM rail ripple) */
void board_led_set_rgb15(int led, uint8_t r, uint8_t g, uint8_t b);
void board_led_color_idx(int led, uint8_t color_idx);
void board_led_pwm_tick(void);
/* Colour order per LED (#25): 0 = as wired on most units, 1 = green and blue swapped, up to
 * BOARD_LED_ORDERS - 1 (every order of the three pins). The TONEX Pedal has no such LEDs (no-op). */
#define BOARD_LED_ORDERS 6u
void board_led_set_order(int led, uint8_t order);
uint8_t board_led_get_order(int led);
/* Read-only LED fingerprint for the hardware report: the ADC reading (12-bit) of each LED pin that is
 * also an ADC input (BASS red, ALT red, green, blue), held up by the pad's 100 kOhm, then 22 kOhm
 * pull-up, so the value is the LED's forward voltage at a few uA. Leaves the pins as LED outputs.
 * The TONEX Pedal returns zeros. */
#define BOARD_LED_SENSE_VALUES 8
int board_led_sense(uint16_t out[BOARD_LED_SENSE_VALUES]);
/* The ALT LED's colour order read from its fingerprint (v1.3.76, #25): the blue die reads far above
 * the green one, so the pin it sits on tells whether green and blue are swapped. 0 or 1, or -1 when
 * the reading is unclear (then nothing changes). Needs cold code. The TONEX Pedal returns -1. */
int board_led_detect_alt_order(void);
/* What the last board_led_detect_alt_order read: 0, 1, 0x7F unclear, 0xFF never read. */
uint32_t board_led_alt_detected(void);
/* Knobs and switches. board_controls_begin starts reading the knobs, board_controls_ready returns 0 until
 * they are in, then 1 with everything in `out`: neither waits, so audio runs on in between.
 * board_read_controls does both and waits (~0.2 ms on the ToneX One). */
void board_controls_begin(void);
int board_controls_ready(board_controls_t *out);
void board_read_controls(board_controls_t *out);
void board_delay_ms(uint32_t ms);
void board_reboot_to_sdp(void);
void board_reboot_to_flash(void); /* run the installed firmware (leaves a RAM boot) */
/* Vector-table handlers that halt with a visible LED colour instead of silently looping:
 * board_fault_isr = all LEDs blue (CPU fault), board_unexpected_isr = all LEDs magenta (unhandled IRQ). */
void board_fault_isr(void);
void board_unexpected_isr(void);

/* Vector table in DTCM (installed on first use). board_irq_attach sets an IRQ's handler and NVIC
 * priority (0x00 highest .. 0xF0); enabling it stays with the driver. */
void board_vectors_install(void);
void board_irq_attach(unsigned irq, void (*isr)(void), uint8_t prio);

typedef void (*board_midi_cb_t)(uint8_t cin, uint8_t b0, uint8_t b1, uint8_t b2);
#ifdef TONEX_PEDAL_IK129
void board_din_midi_poll(board_midi_cb_t cb);
#else
static inline void board_din_midi_poll(board_midi_cb_t cb) { (void)cb; }
#endif

static inline uint32_t board_cycles(void) {
    return *(volatile uint32_t *)0xE0001004u; /* ARM_DWT_CYCCNT */
}

#endif /* TONEX_BOARD_H */
