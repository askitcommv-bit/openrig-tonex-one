#include "board.h"
#include "bt_cybt.h"
#include "cold.h"
#include "codec.h"
#include "qspi_ro.h"
#include "led_fingerprint.h"
#include "pot_scan.h"
#include "sdram.h"
#include "../deps/imxrt.h"

const board_info_t *board_info(void) {
#ifdef TONEX_ONE_PLUS
    static const board_info_t k_info = { BOARD_ID_TONEX_ONE_PLUS, 0u, "ToneX One+", "TONEX-01P" };
#else
    static const board_info_t k_info = { BOARD_ID_TONEX_ONE, 0u, "ToneX One", "TONEX-0002" };
#endif
    return &k_info;
}

typedef struct {
    volatile uint32_t *mux, *pad, *dr, *gdir;
    uint32_t mask;
} led_pin_t;

static const led_pin_t LED_PINS[12] = {
#ifdef TONEX_ONE_PLUS
    /* 0: BASS R,G,B */
    { &IOMUXC_SW_MUX_CTL_PAD_GPIO_AD_B1_00, &IOMUXC_SW_PAD_CTL_PAD_GPIO_AD_B1_00, &GPIO1_DR, &GPIO1_GDIR, (1u << 16) },
    { &IOMUXC_SW_MUX_CTL_PAD_GPIO_B0_02,    &IOMUXC_SW_PAD_CTL_PAD_GPIO_B0_02,    &GPIO2_DR, &GPIO2_GDIR, (1u << 2)  },
    { &IOMUXC_SW_MUX_CTL_PAD_GPIO_B0_03,    &IOMUXC_SW_PAD_CTL_PAD_GPIO_B0_03,    &GPIO2_DR, &GPIO2_GDIR, (1u << 3)  },
    /* 1: MID R,G,B */
    { &IOMUXC_SW_MUX_CTL_PAD_GPIO_B0_00,    &IOMUXC_SW_PAD_CTL_PAD_GPIO_B0_00,    &GPIO2_DR, &GPIO2_GDIR, (1u << 0)  },
    { &IOMUXC_SW_MUX_CTL_PAD_GPIO_B0_05,    &IOMUXC_SW_PAD_CTL_PAD_GPIO_B0_05,    &GPIO2_DR, &GPIO2_GDIR, (1u << 5)  },
    { &IOMUXC_SW_MUX_CTL_PAD_GPIO_B0_11,    &IOMUXC_SW_PAD_CTL_PAD_GPIO_B0_11,    &GPIO2_DR, &GPIO2_GDIR, (1u << 11) },
    /* 2: TREBLE R,G,B */
    { &IOMUXC_SW_MUX_CTL_PAD_GPIO_B1_09,    &IOMUXC_SW_PAD_CTL_PAD_GPIO_B1_09,    &GPIO2_DR, &GPIO2_GDIR, (1u << 25) },
    { &IOMUXC_SW_MUX_CTL_PAD_GPIO_B1_11,    &IOMUXC_SW_PAD_CTL_PAD_GPIO_B1_11,    &GPIO2_DR, &GPIO2_GDIR, (1u << 27) },
    { &IOMUXC_SW_MUX_CTL_PAD_GPIO_B0_04,    &IOMUXC_SW_PAD_CTL_PAD_GPIO_B0_04,    &GPIO2_DR, &GPIO2_GDIR, (1u << 4)  },
    /* 3: ALT R,G,B */
    { &IOMUXC_SW_MUX_CTL_PAD_GPIO_AD_B1_01, &IOMUXC_SW_PAD_CTL_PAD_GPIO_AD_B1_01, &GPIO1_DR, &GPIO1_GDIR, (1u << 17) },
    { &IOMUXC_SW_MUX_CTL_PAD_GPIO_AD_B1_02, &IOMUXC_SW_PAD_CTL_PAD_GPIO_AD_B1_02, &GPIO1_DR, &GPIO1_GDIR, (1u << 18) },
    { &IOMUXC_SW_MUX_CTL_PAD_GPIO_AD_B1_03, &IOMUXC_SW_PAD_CTL_PAD_GPIO_AD_B1_03, &GPIO1_DR, &GPIO1_GDIR, (1u << 19) },
#else
    /* 0: BASS R,G,B */
    { &IOMUXC_SW_MUX_CTL_PAD_GPIO_AD_B1_00, &IOMUXC_SW_PAD_CTL_PAD_GPIO_AD_B1_00, &GPIO1_DR, &GPIO1_GDIR, (1u << 16) },
    { &IOMUXC_SW_MUX_CTL_PAD_GPIO_B1_11,    &IOMUXC_SW_PAD_CTL_PAD_GPIO_B1_11,    &GPIO2_DR, &GPIO2_GDIR, (1u << 27) },
    { &IOMUXC_SW_MUX_CTL_PAD_GPIO_B1_09,    &IOMUXC_SW_PAD_CTL_PAD_GPIO_B1_09,    &GPIO2_DR, &GPIO2_GDIR, (1u << 25) },
    /* 1: MID R,G,B */
    { &IOMUXC_SW_MUX_CTL_PAD_GPIO_B0_05,    &IOMUXC_SW_PAD_CTL_PAD_GPIO_B0_05,    &GPIO2_DR, &GPIO2_GDIR, (1u << 5)  },
    { &IOMUXC_SW_MUX_CTL_PAD_GPIO_B0_10,    &IOMUXC_SW_PAD_CTL_PAD_GPIO_B0_10,    &GPIO2_DR, &GPIO2_GDIR, (1u << 10) },
    { &IOMUXC_SW_MUX_CTL_PAD_GPIO_B0_11,    &IOMUXC_SW_PAD_CTL_PAD_GPIO_B0_11,    &GPIO2_DR, &GPIO2_GDIR, (1u << 11) },
    /* 2: TREBLE R,G,B */
    { &IOMUXC_SW_MUX_CTL_PAD_GPIO_B0_09,    &IOMUXC_SW_PAD_CTL_PAD_GPIO_B0_09,    &GPIO2_DR, &GPIO2_GDIR, (1u << 9)  },
    { &IOMUXC_SW_MUX_CTL_PAD_GPIO_B0_04,    &IOMUXC_SW_PAD_CTL_PAD_GPIO_B0_04,    &GPIO2_DR, &GPIO2_GDIR, (1u << 4)  },
    { &IOMUXC_SW_MUX_CTL_PAD_GPIO_B0_03,    &IOMUXC_SW_PAD_CTL_PAD_GPIO_B0_03,    &GPIO2_DR, &GPIO2_GDIR, (1u << 3)  },
    /* 3: ALT R,G,B */
    { &IOMUXC_SW_MUX_CTL_PAD_GPIO_AD_B1_01, &IOMUXC_SW_PAD_CTL_PAD_GPIO_AD_B1_01, &GPIO1_DR, &GPIO1_GDIR, (1u << 17) },
    { &IOMUXC_SW_MUX_CTL_PAD_GPIO_AD_B1_02, &IOMUXC_SW_PAD_CTL_PAD_GPIO_AD_B1_02, &GPIO1_DR, &GPIO1_GDIR, (1u << 18) },
    { &IOMUXC_SW_MUX_CTL_PAD_GPIO_AD_B1_03, &IOMUXC_SW_PAD_CTL_PAD_GPIO_AD_B1_03, &GPIO1_DR, &GPIO1_GDIR, (1u << 19) },
#endif
};

static void disable_watchdogs(void) {
    if (WDOG1_WCR & WDOG_WCR_WDE) WDOG1_WCR &= ~WDOG_WCR_WDE;
    if (WDOG2_WCR & WDOG_WCR_WDE) WDOG2_WCR &= ~WDOG_WCR_WDE;
    if (WDOG3_CS & (1u << 7)) {
        WDOG3_CNT = 0xD928C520u;
        WDOG3_TOVAL = 0xFFFFu;
        WDOG3_CS = (WDOG3_CS & ~(1u << 7)) | (1u << 5);
    }
}

void board_init_clocks_600mhz(void) {
    disable_watchdogs();

    /* Enable all peripheral clocks */
    CCM_CCGR0 = 0xFFFFFFFFu; CCM_CCGR1 = 0xFFFFFFFFu; CCM_CCGR2 = 0xFFFFFFFFu;
    CCM_CCGR3 = 0xFFFFFFFFu; CCM_CCGR4 = 0xFFFFFFFFu; CCM_CCGR5 = 0xFFFFFFFFu;
    CCM_CCGR6 = 0xFFFFFFFFu;

    /* Enable I-Cache now; D-Cache stays off until sdram_init() arms the MPU regions
     * that keep .usbdma and FlexSPI AHB non-cacheable. */
    SCB_CACHE_ICIALLU = 0;
    __asm__ volatile("dsb\nisb" ::: "memory");
    SCB_CCR |= SCB_CCR_IC;
    __asm__ volatile("dsb\nisb" ::: "memory");

    /* Bump DCDC VDD_SOC to 1.25V (TRG=0x12) for 600 MHz */
    DCDC_REG3 = (DCDC_REG3 & ~0x1Fu) | 0x12u;
    while (!(DCDC_REG0 & (1u << 31))) {}

    /* Lock ARM PLL1 to 1200 MHz / 2 = 600 MHz */
    CCM_ANALOG_PLL_ARM_SET = CCM_ANALOG_PLL_ARM_BYPASS;
    while (CCM_CDHIPR & 0x10000u) {}
    CCM_CACRR = 1u;
    while (CCM_CDHIPR & 0x10000u) {}
    CCM_ANALOG_PLL_ARM = CCM_ANALOG_PLL_ARM_BYPASS | CCM_ANALOG_PLL_ARM_ENABLE | CCM_ANALOG_PLL_ARM_DIV_SELECT(100);
    while (!(CCM_ANALOG_PLL_ARM & CCM_ANALOG_PLL_ARM_LOCK)) {}
    CCM_ANALOG_PLL_ARM_CLR = CCM_ANALOG_PLL_ARM_BYPASS;

    /* PIT on 24 MHz crystal */
    CCM_CSCMR1 = (CCM_CSCMR1 & ~0x7Fu) | (1u << 6);
    PIT_MCR = 0;

    /* Enable DWT cycle counter */
    ARM_DEMCR |= ARM_DEMCR_TRCENA;
    ARM_DWT_CTRL |= ARM_DWT_CTRL_CYCCNTENA;
}

void board_delay_ms(uint32_t ms) {
    while (ms--) {
        PIT_TCTRL0 = 0;
        PIT_LDVAL0 = 24000u - 1u;
        PIT_TFLG0 = 1;
        PIT_TCTRL0 = 1;
        while (!(PIT_TFLG0 & 1u)) {}
    }
    PIT_TCTRL0 = 0;
}

static pot_scan_t g_pots;

static uint16_t read_adc1(uint32_t ch) {
    IMXRT_ADC1.HC0 = ch;
    for (int t = 0; t < 100000 && !(IMXRT_ADC1.HS & 1u); t++) {}
    return (uint16_t)(IMXRT_ADC1.R0 & 0xFFFu);
}

void board_init_io(void) {
    IOMUXC_GPR_GPR26 = 0; IOMUXC_GPR_GPR27 = 0; IOMUXC_GPR_GPR28 = 0; IOMUXC_GPR_GPR29 = 0;

    /* Power on 3.3V UI/Pot rail (AD_B0_05 HIGH) */
    IOMUXC_SW_MUX_CTL_PAD_GPIO_AD_B0_05 = 0x15u;
    GPIO1_DR |= (1u << 5);
    GPIO1_GDIR |= (1u << 5);

    /* Hold 1/4" output anti-pop mute ON (AD_B0_03 HIGH -> TP19 muted) and AK4619VN PDN LOW (B1_04 LOW),
     * while enabling the analog split-rail power supply (AD_B0_00 HIGH -> TP23 = 3.30 V) early so the
     * 220 uF +/-V rail capacitors finish ramping during the LED boot sweep before USB & codec init! */
    IOMUXC_SW_MUX_CTL_PAD_GPIO_AD_B0_03 = 0x15u;
    IOMUXC_SW_PAD_CTL_PAD_GPIO_AD_B0_03 = (4u << 3);
    GPIO1_DR   |= (1u << 3);
    GPIO1_GDIR |= (1u << 3);

    IOMUXC_SW_MUX_CTL_PAD_GPIO_B1_04 = 0x15u;
    IOMUXC_SW_PAD_CTL_PAD_GPIO_B1_04 = (4u << 3);
    GPIO2_DR   &= ~(1u << 20);
    GPIO2_GDIR |= (1u << 20);

    IOMUXC_SW_MUX_CTL_PAD_GPIO_AD_B0_00 = 0x15u;
    IOMUXC_SW_PAD_CTL_PAD_GPIO_AD_B0_00 = (4u << 3);
    GPIO1_DR   |= (1u << 0);
    GPIO1_GDIR |= (1u << 0);

    board_delay_ms(30);

    /* Configure all 12 RGB LEDs as outputs (initially off) */
    for (int i = 0; i < 12; i++) {
        *LED_PINS[i].mux = 0x15u;
        *LED_PINS[i].pad = (4u << 3);
        *LED_PINS[i].dr &= ~LED_PINS[i].mask;
        *LED_PINS[i].gdir |= LED_PINS[i].mask;
    }

    /* Configure Stomp footswitch (empirically verified complementary SPDT momentary poles:
     *   GPIO_B1_08    = GPIO2_IO24: active-LOW  (1 = released, 0 = pressed)
     *   GPIO_AD_B0_04 = GPIO1_IO04: active-HIGH (0 = released, 1 = pressed)
     * Note: GPIO_AD_B0_04 is also the MIMXRT1061 hardware BOOT_MODE0 pin (GPIO_AD_B0_05 is
     * BOOT_MODE1, low at POR). Holding the stomp switch while plugging USB-C drives BOOT_MODE[1:0]
     * = 0b01 at reset, forcing NXP mask ROM Serial Download Mode (VID 1FC9:PID 0135) directly in
     * hardware regardless of QSPI flash contents.
     * Leave hardware external pull bias intact; only enable ALT5 GPIO input + SION. */
    IOMUXC_SW_MUX_CTL_PAD_GPIO_B1_08    = 0x15u;
    GPIO2_GDIR &= ~(1u << 24);
    IOMUXC_SW_MUX_CTL_PAD_GPIO_AD_B0_04 = 0x15u;
    GPIO1_GDIR &= ~(1u << 4);

    /* Configure physical ALT button (empirically verified: GPIO_SD_B1_04 = GPIO3_IO04, active-LOW) */
    IOMUXC_SW_MUX_CTL_PAD_GPIO_SD_B1_04 = 0x15u;
    GPIO3_GDIR &= ~(1u << 4);

    /* Disable digital keeper/pull on the 4 confirmed potentiometer ADC pins */
    IOMUXC_SW_PAD_CTL_PAD_GPIO_AD_B1_05 = 0u; /* BASS   = ADC1 ch10 */
    IOMUXC_SW_PAD_CTL_PAD_GPIO_AD_B1_04 = 0u; /* MID    = ADC1 ch09 */
    IOMUXC_SW_PAD_CTL_PAD_GPIO_AD_B0_14 = 0u; /* TREBLE = ADC1 ch03 */
    IOMUXC_SW_PAD_CTL_PAD_GPIO_AD_B0_15 = 0u; /* VOLUME = ADC1 ch04 */

    /* Init & calibrate ADC1 (12-bit, 8-sample hardware average) */
    IMXRT_ADC1.CFG = (2u << 2) | (3u << 0) | (1u << 4) | (3u << 8) | (1u << 14);
    IMXRT_ADC1.GC  = (1u << 0) | (1u << 5);
    IMXRT_ADC1.GC |= (1u << 7);
    for (int t = 0; t < 100000 && (IMXRT_ADC1.GC & (1u << 7)); t++) {}
}

/* Colour order per LED (v1.3.74-pedal.8, #25): which of the LED's three pins carries red, green
 * and blue. Order 0 is the wiring in LED_PINS; some units light the ALT LED's green and blue the
 * other way round (order 1), so the order is set per pedal. LED_ORDER[o][c] = pin of colour c. */
static const uint8_t LED_ORDER[BOARD_LED_ORDERS][3] = {
    {0, 1, 2}, {0, 2, 1}, {1, 0, 2}, {1, 2, 0}, {2, 0, 1}, {2, 1, 0},
};
static uint8_t g_led_order[4];

COLD_TEXT void board_led_set_order(int led, uint8_t order) {
    if (led < 0 || led > 3 || order >= BOARD_LED_ORDERS) return;
    g_led_order[led] = order;
}

COLD_TEXT uint8_t board_led_get_order(int led) {
    return (led < 0 || led > 3) ? 0u : g_led_order[led];
}

/* Drives one LED's three pins from logical red, green, blue (its colour order applied). */
__attribute__((noinline)) static void led_pins_write(int led, int r, int g, int b) {
    const led_pin_t *p = &LED_PINS[led * 3];
    const uint8_t *o = LED_ORDER[g_led_order[led]];
    if (r) *p[o[0]].dr |= p[o[0]].mask; else *p[o[0]].dr &= ~p[o[0]].mask;
    if (g) *p[o[1]].dr |= p[o[1]].mask; else *p[o[1]].dr &= ~p[o[1]].mask;
    if (b) *p[o[2]].dr |= p[o[2]].mask; else *p[o[2]].dr &= ~p[o[2]].mask;
}

/* Software 6-bit RGB PWM targets (0..63) for accurate white balance & zero flicker (~2.3 kHz @ 600 MHz).
 * Red LEDs have ~1.9V Vf vs ~3.1V for Green/Blue, so Red needs ~22% duty to match 100% Green! */
static uint8_t g_led_rgb[4][3];

void board_led_set_rgb15(int led, uint8_t r, uint8_t g, uint8_t b) {
    if (led < 0 || led > 3) return;
    /* 0 = always off, 1..63 = 6-bit PWM duty, 64 = 100% flat DC on (zero PWM switching). */
    g_led_rgb[led][0] = (r > 64u) ? 64u : r;
    g_led_rgb[led][1] = (g > 64u) ? 64u : g;
    g_led_rgb[led][2] = (b > 64u) ? 64u : b;
}

void board_led_set_dc(int led, int r, int g, int b) {
    if (led < 0 || led > 3) return;
    g_led_rgb[led][0] = r ? 64u : 0u;
    g_led_rgb[led][1] = g ? 64u : 0u;
    g_led_rgb[led][2] = b ? 64u : 0u;
    led_pins_write(led, r, g, b);
}

void board_led_pwm_tick(void) {
    uint32_t phase = (board_cycles() >> 12) & 63u; /* 64-step cycle @ ~2.29 kHz */
    for (int led = 0; led < 4; led++) {
        led_pins_write(led, phase < g_led_rgb[led][0], phase < g_led_rgb[led][1], phase < g_led_rgb[led][2]);
    }
}

void board_led_set(int led, int r, int g, int b) {
    if (led < 0 || led > 3) return;
    if (r && g && b) {
        board_led_set_rgb15(led, 14u, 63u, 24u);
    } else if (r && g) {
        board_led_set_rgb15(led, 22u, 63u, 0u);
    } else if (g && b) {
        board_led_set_rgb15(led, 0u, 63u, 30u);
    } else if (r && b) {
        board_led_set_rgb15(led, 24u, 0u, 34u);
    } else {
        board_led_set_rgb15(led, r ? 32u : 0u, g ? 63u : 0u, b ? 44u : 0u);
    }
    /* Also set immediate GPIO state for pre-loop boot animation */
    led_pins_write(led, r, g, b);
}

/* The LED pins that are also ADC1 inputs: BASS red (AD_B1_00, IN5) and ALT's three (AD_B1_01..03,
 * IN6..8), as LED_PINS indexes. */
static const uint8_t SENSE_PIN[4] = { 0u, 9u, 10u, 11u };
static const uint8_t SENSE_CH[4]  = { 5u, 6u, 7u, 8u };

COLD_TEXT int board_led_sense(uint16_t out[BOARD_LED_SENSE_VALUES]) {
    /* Pad pull-ups: 100 kOhm (PUS 2) and 22 kOhm (PUS 3), with PKE + PUE: a few uA into the LED, so
     * the pin settles at the LED's forward voltage at that current, which tells LED dies apart. */
    static const uint32_t PULL[2] = { (1u << 12) | (1u << 13) | (2u << 14), (1u << 12) | (1u << 13) | (3u << 14) };
    for (int i = 0; i < 4; i++) {
        const led_pin_t *p = &LED_PINS[SENSE_PIN[i]];
        *p->gdir &= ~p->mask;
        for (int k = 0; k < 2; k++) {
            *p->pad = PULL[k];
            board_delay_ms(2);
            uint32_t sum = 0;
            for (int n = 0; n < 8; n++) sum += read_adc1(SENSE_CH[i]);
            out[i * 2 + k] = (uint16_t)(sum / 8u);
        }
        *p->pad = (4u << 3);
        *p->dr &= ~p->mask;
        *p->gdir |= p->mask;
    }
    if (g_pots.left) board_controls_begin(); /* the converter was taken from the knobs */
    return BOARD_LED_SENSE_VALUES;
}

static uint8_t g_led_alt_detected = 0xFFu;

COLD_TEXT uint32_t board_led_alt_detected(void) { return g_led_alt_detected; }

COLD_TEXT int board_led_detect_alt_order(void) {
    uint16_t v[BOARD_LED_SENSE_VALUES];
    board_led_sense(v);
    const int order = led_alt_order_from(v); /* led_fingerprint.h */
    g_led_alt_detected = (order < 0) ? 0x7Fu : (uint8_t)order;
    return order;
}

void board_led_color_idx(int led, uint8_t color_idx) {
    /* Calibrated 0..63 RGB balance (Red Vf ~1.9V vs Green/Blue ~3.1V) */
    static const uint8_t PAL[8][3] = {
        { 0, 63,  0}, /* 0: Green */
        { 0,  0, 44}, /* 1: Blue */
        {32,  0,  0}, /* 2: Red */
        {22, 63,  0}, /* 3: Yellow */
        { 0, 63, 30}, /* 4: Cyan */
        {24,  0, 34}, /* 5: Magenta */
        {14, 63, 24}, /* 6: White (neutral balanced!) */
        { 0,  0,  0}, /* 7: Off */
    };
    uint8_t c = color_idx & 7u;
    board_led_set_rgb15(led, PAL[c][0], PAL[c][1], PAL[c][2]);
}

static inline float adc_pot_norm(uint16_t raw) {
    /* Compensate for tiny physical potentiometer end-stop pads (~16 counts at 0 and 4095)
     * so full CCW always reaches exact 0.000 (dead mute) and full CW reaches exact 1.000! */
    if (raw <= 16u) return 0.0f;
    if (raw >= 4079u) return 1.0f;
    return (float)(raw - 16u) * (1.0f / 4063.0f);
}

static const uint8_t POT_CH[POT_COUNT] = { 10u, 9u, 3u, 4u }; /* BASS, MID, TREBLE, VOLUME */

void board_controls_begin(void) {
    pot_scan_begin(&g_pots, board_cycles());
    IMXRT_ADC1.HC0 = POT_CH[0];
}

int board_controls_ready(board_controls_t *out) {
    if (g_pots.left) {
        const uint32_t now = board_cycles();
        const int done = (int)(IMXRT_ADC1.HS & 1u);
        if (!done && !pot_scan_late(&g_pots, now)) return 0;
        if (pot_scan_next(&g_pots, done, (uint16_t)(IMXRT_ADC1.R0 & 0xFFFu), now)) {
            IMXRT_ADC1.HC0 = POT_CH[pot_scan_at(&g_pots)];
            return 0;
        }
    }
    out->bass   = adc_pot_norm(g_pots.raw[0]);
    out->mid    = adc_pot_norm(g_pots.raw[1]);
    out->treble = adc_pot_norm(g_pots.raw[2]);
    out->volume = adc_pot_norm(g_pots.raw[3]);
    /* Require both complementary SPDT stomp poles to agree for zero-false-trigger debouncing */
    out->stomp_pressed = (((GPIO2_PSR & (1u << 24)) == 0u) && ((GPIO1_PSR & (1u << 4)) != 0u)) ? 1 : 0;
    /* Physical ALT button on GPIO_SD_B1_04 (GPIO3_IO04, active-LOW with external pull-up) */
    out->alt_pressed   = ((GPIO3_PSR & (1u << 4)) == 0u) ? 1 : 0;
    return 1;
}

void board_read_controls(board_controls_t *out) {
    board_controls_begin();
    while (!board_controls_ready(out)) {}
}

/* Visible halt for exceptions that must never return: an empty handler would return straight into the
 * faulting instruction (or re-pending IRQ) and look exactly like a silent hang. All 4 LEDs show the colour. */
static void board_halt_with_color(uint8_t r, uint8_t g, uint8_t b) {
    __asm__ volatile("cpsid i" ::: "memory");
    for (int l = 0; l < 4; l++) board_led_set_rgb15(l, r, g, b);
    for (;;) board_led_pwm_tick();
}

void board_fault_isr(void)      { board_halt_with_color(0u, 0u, 63u); }  /* HardFault/MemManage/Bus/Usage: blue */
void board_unexpected_isr(void) { board_halt_with_color(63u, 0u, 63u); } /* IRQ with no handler: magenta */

/* The vector table, relocated to DTCM (1024-byte aligned, 16 system + 160 IRQs). Installed once,
 * by the first driver that attaches a handler (codec_init for SAI1, the UAC2 USB interrupt). */
#define SCB_VTOR_REG  (*(volatile uint32_t *)0xE000ED08u)
#define NVIC_IPR_BASE ((volatile uint8_t *)0xE000E400u)
static uint32_t g_vtor[176] __attribute__((section(".dtcm"), aligned(1024)));

static void board_default_isr(void) {
    /* SVC / PendSV / SysTick: nothing uses them, return */
}

void board_vectors_install(void) {
    if (SCB_VTOR_REG == (uint32_t)g_vtor) return;
    g_vtor[0] = 0x2003FF00u;
    for (int i = 1; i < 16; i++) g_vtor[i] = (uint32_t)board_default_isr;
    for (int i = 2; i <= 6; i++) g_vtor[i] = (uint32_t)board_fault_isr;   /* NMI + HardFault/MemManage/Bus/Usage */
    for (int i = 16; i < 176; i++) g_vtor[i] = (uint32_t)board_unexpected_isr;
    SCB_VTOR_REG = (uint32_t)g_vtor;
    __asm__ volatile("dsb\nisb" ::: "memory");
}

void board_irq_attach(unsigned irq, void (*isr)(void), uint8_t prio) {
    board_vectors_install();
    g_vtor[16u + irq] = (uint32_t)isr;
    NVIC_IPR_BASE[irq] = prio;
    __asm__ volatile("dsb\nisb" ::: "memory");
}

/* Hands the chip to the boot ROM with `arg` (ROM API runBootloader: tag 0xEB, boot mode in
 * bits 23..20, serial interface in bits 19..16). In this file, not in the SDRAM cold image: a
 * failed cold start must still be able to hand the chip back to the ROM. */
static void board_rom_boot(uint32_t arg) {
    /* Power down CYBT Bluetooth module cleanly (no-op on ToneX One) before detaching USB. */
    if (cold_code_ready()) bt_cybt_shutdown();
    /* Cleanly stop SAI1 IRQ and restore QSPI pins before detaching USB */
    codec_shutdown();
    /* Detach USB cleanly so Windows drops the audio/MIDI device before the ROM re-enumerates */
    USB1_USBCMD &= ~USB_USBCMD_RS;
    board_delay_ms(60);
    /* Every interrupt masked: the ROM runs polled. */
    for (uint32_t i = 0; i < 8u; i++) {
        ((volatile uint32_t *)0xE000E180u)[i] = 0xFFFFFFFFu; /* NVIC_ICER */
        ((volatile uint32_t *)0xE000E280u)[i] = 0xFFFFFFFFu; /* NVIC_ICPR */
    }
    *(volatile uint32_t *)0xE000E010u = 0u;           /* SysTick off */
    *(volatile uint32_t *)0xE000ED08u = 0x00200000u;  /* VTOR -> ROM vectors */
    sdram_dcache_disable();
    __asm__ volatile("dsb\nisb" ::: "memory");
    {
        typedef struct { uint32_t version; const char *copyright; void (*runBootloader)(void *arg); } tree_t;
        const tree_t *tree = *(const tree_t *const *)0x0020001Cu;
        static uint32_t rom_arg;
        if (tree && tree->runBootloader) {
            rom_arg = arg;
            tree->runBootloader(&rom_arg);
        }
    }
    /* ROM API missing: plain reset */
    __asm__ volatile("dsb" ::: "memory");
    SCB_AIRCR = 0x05FA0004u;
    __asm__ volatile("dsb\nisb" ::: "memory");
    for (;;) {}
}

/* A reset alone only lands in SDP when the pedal was powered up in SDP mode (stomp held): the
 * boot pins are latched at power-up, so a pedal started from flash would boot OpenRig again.
 * Ask the ROM for its USB serial downloader instead. */
void board_reboot_to_sdp(void) { board_rom_boot(0xEB110000u); }

/* Leaves a firmware running from RAM for the one installed in flash (OpenRig or stock), the
 * way a replug would: ROM boot mode 0 = the normal boot device. Verified on a pedal powered up
 * normally (2026-12-07); after a power-up in SDP mode (stomp held) it should do the same, since
 * the ROM call overrides the latched boot mode, but that case is untested. */
void board_reboot_to_flash(void) { board_rom_boot(0xEB000000u); }
