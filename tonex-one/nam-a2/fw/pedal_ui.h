/* Physical pedal UI state machine for OpenRig ToneX One:
 *   - 4 physical knobs (two-tier anti-jitter pickup + layer anti-jump)
 *   - Physical ALT button (layer toggle, 5x auto-save, hold + stomp mode cycle, controller learn)
 *   - Physical Stomp footswitch (Modes 0..3: A/B Dual, Stomp Bypass, Extended Cycle, Looper)
 *   - 4 RGB LEDs (tuner display, extended-cycle indicator, looper status, stomp/ALT cues)
 *
 * Kept decoupled from main.c via pedal_ui_host_t so new footswitch modes (e.g. Mode 4 Pedalboard)
 * and hold behaviors can be added cleanly without growing main.c. */
#ifndef TONEX_PEDAL_UI_H
#define TONEX_PEDAL_UI_H

#include <stdint.h>
#include "board.h"
#include "dsp.h"

typedef struct {
    void (*send_param_report)(uint8_t param, uint8_t val); /* param_sysex.h: a change made on the pedal, for OpenRig */
    void (*send_tuner_sysex)(void);
    void (*send_fx_state_reply)(void);
    void (*select_slot_and_notify)(int slot);
    void (*select_next_valid_slot)(void);
    void (*select_prev_valid_slot)(void);
    void (*knob_turned)(dsp_state_t *st, uint8_t knob, float pos, int fresh);
    float (*knob_current_pos)(const dsp_state_t *st, uint8_t knob);
    uint8_t (*persist_save_header_settings)(void);
    int  (*controller_ready)(void);
    void (*autosave_toggle_on_pedal)(void);
    void (*autosave_chase_draw)(void);
    void (*send_looper_state)(void); /* 0x5C while in Looper mode, 5 per second: main.c sends it to the editor only */
    void (*tap_tempo)(void);         /* v1.6 Usability #2: hold action 4 (Tap Tempo) */
    void (*reload_slot_and_notify)(int slot); /* Discard live edits & reload saved slot */
    void (*ext_ctrl_moved)(dsp_state_t *st, float pos); /* Full-size TONEX Pedal EXT CONTROL (#183) */
    int  (*save_current_slot)(void);          /* Save active preset to flash (TONEX Pedal Stomp Mode) */
    int  (*toggle_kill_dry)(dsp_state_t *st); /* Toggle effective Delay Kill Dry + notify */
    int  (*kill_dry_is_on)(const dsp_state_t *st);
    int  (*select_scene_and_notify)(uint8_t idx); /* v1.4.40: switch scene + notify editor */
} pedal_ui_host_t;

#ifdef TONEX_PEDAL_IK129
/* Full-size TONEX Pedal (ik129) uses ik125_panel_ik129.c instead of ToneX One's 4-LED/ALT UI. */
static inline void pedal_ui_flash_led(int led, uint8_t ticks) { (void)led; (void)ticks; }
static inline void pedal_ui_flash_all(uint8_t ticks) { (void)ticks; }
static inline int  pedal_ui_alt_held(void) { return 0; }
static inline void pedal_ui_mark_alt_learned(void) {}
#else
void pedal_ui_init(const pedal_ui_host_t *host, const board_controls_t *initial_ctrl);

/* 100 Hz control & LED tick. Set skip_leds != 0 while a backup rainbow or LED_SET override owns the LEDs. */
void pedal_ui_tick(const board_controls_t *cur, uint32_t tick_count, int skip_leds);

/* Momentary cyan/white flash on one or all LEDs (ticks at 100 Hz). */
void pedal_ui_flash_led(int led, uint8_t ticks);
void pedal_ui_flash_all(uint8_t ticks);

/* ALT-hold controller-learn coordination with main.c's USB-host MIDI callback. */
int  pedal_ui_alt_held(void);
void pedal_ui_mark_alt_learned(void);
#endif

#endif /* TONEX_PEDAL_UI_H */
