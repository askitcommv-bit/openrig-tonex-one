#include "pedal_ui.h"
#ifdef TONEX_PEDAL_IK129
typedef int pedal_ui_ik129_unused_t;
#else
#include "fs_opts.h"
#include "knob_pickup.h"
#include "param_sysex.h"
#include <string.h>
#include "looper.h"
#include "freeze.h"
#include "tuner.h"
#include "usb_host.h"
#ifdef TONEX_ONE_PLUS_BLE_CENTRAL
#include "bt_cybt.h"
#include "cold.h"
#endif

enum {
    STOMP_CUE_NONE = 0,
    STOMP_CUE_NEXT,
    STOMP_CUE_PREV,
    STOMP_CUE_BYPASS,
    STOMP_CUE_TUNER
};

static pedal_ui_host_t  g_host;
static board_controls_t g_prev_ctrl;
static uint8_t          g_knob_active[4];
static uint8_t          g_flash_ticks[4];
static knob_pickup_slot_t g_pickup[4];
static knob_pickup_ctx_t  g_pickup_ctx;
static knob_map_t         g_last_knobs;
static uint8_t          g_pickup_cue_ticks[4];

static int              g_prev_stomp;
static uint32_t         g_stomp_hold_ticks;
static int              g_stomp_mode_press;
static uint8_t          g_stomp_cue;
static uint8_t          g_hold_fast_fired; /* v1.6 Usability #2: >=250 ms hold action active/fired */
static uint8_t          g_stomp_press_fired; /* Press-trigger mode fired tap/tuner on press edge */

static int              g_prev_alt;
static uint32_t         g_alt_hold_ticks;
static uint8_t          g_alt_taps;
static uint32_t         g_alt_last_tap;
static uint8_t          g_alt_tap0_layer;   /* knob layer before the first of a run of quick taps */
static uint8_t          g_alt_tap0_loop;    /* Looper mode: the selected loop before that tap */
static int              g_alt_long_fired;

static volatile uint8_t g_alt_held;
static volatile uint8_t g_alt_learned;
static uint8_t          g_alt_learn_mode;
static uint8_t          g_alt_show_mode;
static uint8_t          g_alt_mode_changed;

static uint16_t         g_ready_blink;
static uint32_t         g_ready_generation;
static uint32_t         g_cue_ticks;

/* Two-tier physical knob pickup/tracking:
 *   - Idle:   1.2% threshold prevents ADC jitter from overriding presets/MIDI
 *   - Active: 0.25% precision for 600 ms while turning so fine slow sweeps feel silky-smooth
 *   - Ends:   ALWAYS snaps cleanly to exact 0.000 (dead mute!) or 1.000 even on ultra-slow turns! */
/* Knob lock (Pedal Lock, v1.3.70 chadt927; v1.3.74 knobs only): with it on, the 4 knobs do nothing,
 * for a pedal run from MIDI; ALT and the footswitch work as usual, and MIDI, mappings and OpenRig
 * still change everything. Set by OpenRig or parameter 44; on the pedal, holding ALT 3 s with
 * nothing else touched turns it on or off. A locked knob that is turned blinks the four lights red.
 * Every change shows, whoever made it: red when it locks (also at a locked power-up), green when it
 * unlocks. */
#define LOCK_TOGGLE_TICKS 300u
#define LOCK_CUE_TICKS    48u
#define LOCK_TOUCH        0.03f
static uint8_t          g_lock_was;       /* pedal_lock as last seen */
static uint8_t          g_lock_cue;       /* ticks left of the blink */
static uint8_t          g_lock_cue_green; /* 1 = unlocked (green), 0 = locked (red) */
static uint8_t          g_alt_knob_used;  /* a knob was turned while ALT is held: no lock toggle */
static board_controls_t g_lock_ref;       /* knob positions last time a touch was shown */

COLD_TEXT static void lock_cue(uint8_t green) {
    if (g_lock_cue_green != green) g_lock_cue = 0u;
    if (g_lock_cue < LOCK_CUE_TICKS / 2u) g_lock_cue = LOCK_CUE_TICKS;
    g_lock_cue_green = green;
}

COLD_TEXT static int lock_touched(float cur, float *ref) {
    float d = cur - *ref;
    if (d < 0.0f) d = -d;
    if (d <= LOCK_TOUCH) return 0;
    *ref = cur;
    return 1;
}

/* ALT held 3 s with nothing else done: the knob lock flips, OpenRig hears it, the pedal keeps it.
 * The cue comes from pedal_lock_filter on the next tick. */
COLD_TEXT static void pedal_lock_toggle(dsp_state_t *st) {
    st->pedal_lock = st->pedal_lock ? 0u : 1u;
    g_host.send_param_report(PARAM_PEDAL_LOCK, param_pedal_lock_value(st->pedal_lock));
    (void)g_host.persist_save_header_settings();
}

/* What the rest of the tick sees of `cur`: with the lock on, the knobs stay where they were. Also a
 * clean hand-over whenever the lock changes (unlocked, the knobs act from where they are, so
 * nothing jumps) and the cue. SDRAM code: only called while the lock is or was on. */
COLD_TEXT static void pedal_lock_filter(dsp_state_t *st, const board_controls_t *cur, board_controls_t *eff) {
    *eff = *cur;
    uint8_t lock = st->pedal_lock;
    if (lock != g_lock_was) {
        if (lock) {
            g_lock_ref = *cur;
        } else {
            g_prev_ctrl.bass = cur->bass;
            g_prev_ctrl.mid = cur->mid;
            g_prev_ctrl.treble = cur->treble;
            g_prev_ctrl.volume = cur->volume;
            g_knob_active[0] = g_knob_active[1] = g_knob_active[2] = g_knob_active[3] = 0u;
            knob_pickup_unlatch_all(g_pickup, 4u);
        }
        /* Show the change (also the saved lock at power-up: g_lock_was starts at 0) */
        lock_cue(lock ? 0u : 1u);
        g_lock_was = lock;
    }
    if (!lock) return;
    if (lock_touched(cur->bass, &g_lock_ref.bass) | lock_touched(cur->mid, &g_lock_ref.mid) |
        lock_touched(cur->treble, &g_lock_ref.treble) | lock_touched(cur->volume, &g_lock_ref.volume)) {
        lock_cue(0u);
        if (cur->alt_pressed) g_alt_knob_used = 1u;
    }
    eff->bass = g_prev_ctrl.bass;
    eff->mid = g_prev_ctrl.mid;
    eff->treble = g_prev_ctrl.treble;
    eff->volume = g_prev_ctrl.volume;
}

static int knob_moved(float cur, float *prev, uint8_t *active_ticks) {
    if (*active_ticks > 0u) (*active_ticks)--;
    float th = (*active_ticks > 0u) ? 0.0025f : 0.012f;
    float d  = cur - *prev;
    if (d < 0.0f) d = -d;
    int hit_end = ((cur <= 0.001f && *prev > 0.001f) || (cur >= 0.999f && *prev < 0.999f));
    if (d > th || hit_end) {
        *prev = cur;
        *active_ticks = 60u;
        return 1;
    }
    return 0;
}

static uint32_t controller_ready_gen(void) {
    uint32_t gen = usb_host_midi_generation();
#ifdef TONEX_ONE_PLUS_BLE_CENTRAL
    if (cold_code_ready()) gen += bt_cybt_ctrl_generation();
#endif
    return gen;
}

void pedal_ui_init(const pedal_ui_host_t *host, const board_controls_t *initial_ctrl) {
    g_host = *host;
    g_prev_ctrl = *initial_ctrl;
    for (int i = 0; i < 4; i++) {
        g_knob_active[i] = 0u;
        g_flash_ticks[i] = 0u;
        g_pickup_cue_ticks[i] = 0u;
    }
    memset(g_pickup, 0, sizeof(g_pickup));
    memset(&g_pickup_ctx, 0, sizeof(g_pickup_ctx));
    memset(&g_last_knobs, 0, sizeof(g_last_knobs));
    g_prev_stomp = initial_ctrl->stomp_pressed;
    g_stomp_hold_ticks = 0u;
    g_stomp_mode_press = 0;
    g_stomp_cue = STOMP_CUE_NONE;
    g_hold_fast_fired = 0u;
    g_stomp_press_fired = 0u;

    g_prev_alt = initial_ctrl->alt_pressed;
    g_alt_hold_ticks = 0u;
    g_alt_taps = 0u;
    g_alt_last_tap = 0u;
    g_alt_long_fired = 0;

    g_alt_held = 0u;
    g_alt_learned = 0u;
    g_alt_learn_mode = 0u;
    g_alt_show_mode = 0u;
    g_alt_mode_changed = 0u;

    g_ready_blink = 0u;
    g_ready_generation = controller_ready_gen();
    g_cue_ticks = 0u;
}

void pedal_ui_flash_led(int led, uint8_t ticks) {
    if (led >= 0 && led < 4) g_flash_ticks[led] = ticks;
}

void pedal_ui_flash_all(uint8_t ticks) {
    for (int l = 0; l < 4; l++) g_flash_ticks[l] = ticks;
}

int pedal_ui_alt_held(void) {
    return g_alt_held != 0u;
}

void pedal_ui_mark_alt_learned(void) {
    g_alt_learned = 1u;
}

static uint8_t pb_block_color(const dsp_state_t *st, uint8_t blk) {
    if (blk == FX_NAM1 || blk == FX_NAM2) return 3u; /* Yellow = Amp */
    if (blk == FX_CAB1 || blk == FX_CAB2) return 1u; /* Blue = Cab */
    uint8_t cat = fx_effective_cat(blk, st->fx[blk].model);
    switch (cat) {
    case FXCAT_GATE:     return 2u; /* Red */
    case FXCAT_COMP:     return 0u; /* Green */
    case FXCAT_DRIVE:
    case FXCAT_DRIVE2:   return 3u; /* Yellow/Amber */
    case FXCAT_EQ:       return 6u; /* White */
    case FXCAT_FILTER:   return 0u; /* Green */
    case FXCAT_MOD:
    case FXCAT_MOD2:     return 4u; /* Cyan */
    case FXCAT_PITCH:    return 5u; /* Purple */
    case FXCAT_DELAY:    return 4u; /* Cyan */
    case FXCAT_REVERB:   return 5u; /* Purple */
    case FXCAT_ACOUSTIC: return 3u; /* Yellow */
    case FXCAT_FREEZE:   return 1u; /* Blue */
    case FXCAT_FEEDBACK: return 2u; /* Red: it howls */
    case FXCAT_EXT:      return 6u; /* White: Dynamic EQ & extended FX */
    default:             return 6u;
    }
}

/* Pedalboard mode (v1.3.45): where the focused block is in the chain, on Bass / Mid / Treble.
 * Each group of four steps lights Bass, Mid, Treble, then all three; the group's colour says which
 * four: green 1-4, yellow 5-8, magenta 9-12, blue 13-14. Returns the lit LEDs (bit 0 Bass, 1 Mid,
 * 2 Treble) and the colour index in *col. The app draws the same map (pod-midi pb_position_leds). */
static uint8_t pb_position_leds(uint8_t pos, uint8_t *col) {
    static const uint8_t GROUP_COL[4] = { 0u, 3u, 5u, 1u }; /* green, yellow, magenta, blue */
    uint8_t step = pos & 3u;
    *col = GROUP_COL[(pos >> 2) & 3u];
    return (step == 3u) ? 7u : (uint8_t)(1u << step);
}

static uint8_t pb_chain_pos(const dsp_state_t *st, uint8_t blk) {
    for (uint8_t i = 0; i < FX_NUM_BLOCKS; i++) {
        if (st->chain_order[i] == blk) return i;
    }
    return 0u;
}

static void run_3s_hold_action(dsp_state_t *st, int from_looper) {
    uint8_t act = st->stomp_hold_action;
    if (act == 1u) {
        /* 3s Hold -> Bypass (#4) */
        st->bypass ^= 1u;
        g_host.send_param_report(PARAM_BYPASS, st->bypass ? 127u : 0u);
    } else if (act == 2u) {
        /* 3s Hold -> Clear Looper (v1.6 Usability #2) */
        looper_cmd(10u, 3u, 0u, 0u);
        g_flash_ticks[LED_BASS] = 14u;
        g_flash_ticks[LED_MID]  = 14u;
        g_flash_ticks[LED_TREB] = 14u;
    } else if (act == 7u) {
        /* Off: do nothing */
    } else if (act == 0u) {
        /* 3s Hold -> Tuner (default) */
        if (from_looper) looper_stomp_to_tuner();
        tuner_set_active(1);
        g_host.send_param_report(PARAM_TUNER, 127u);
        g_host.send_tuner_sysex();
    }
}

static void draw_cues(int skip_leds) {
    g_cue_ticks++;
    if (g_lock_cue) {
        g_lock_cue--;
        if (!skip_leds) {
            uint8_t c = ((g_lock_cue / 8u) & 1u) ? (g_lock_cue_green ? 0u /* green */ : 2u /* red */) : 7u;
            for (int l = LED_BASS; l <= LED_ALT; l++) board_led_color_idx(l, c);
            return;
        }
    }
    uint32_t gen = controller_ready_gen();
    if (gen != g_ready_generation) {
        g_ready_generation = gen;
        g_ready_blink = 90u; /* 3 x (150 ms blue + 150 ms off) */
    }
    if (skip_leds) return;

    if (g_stomp_cue != STOMP_CUE_NONE) {
        for (int l = LED_BASS; l <= LED_TREB; l++) {
            uint8_t c = 7u;
            if (g_stomp_cue == STOMP_CUE_NEXT)        c = ((int)((g_cue_ticks / 8u) % 3u) == l) ? 6u : 7u;
            else if (g_stomp_cue == STOMP_CUE_PREV)   c = ((int)(2u - (g_cue_ticks / 8u) % 3u) == l) ? 6u : 7u;
            else if (g_stomp_cue == STOMP_CUE_BYPASS) c = ((g_cue_ticks / 12u) & 1u) ? 6u : 7u;
            else                                      c = 4u; /* cyan = tuner */
            board_led_color_idx(l, c);
        }
    } else if (g_alt_learn_mode) {
        uint8_t c = ((g_cue_ticks / 12u) & 1u) ? 0u /* green */ : 7u /* off */;
        board_led_color_idx(LED_BASS, c);
        board_led_color_idx(LED_MID,  c);
        board_led_color_idx(LED_TREB, c);
    } else if (g_alt_show_mode) {
        /* white = footswitch mode:
         *   Mode 0 A/B Dual:       Bass white  (● ○ ○)
         *   Mode 1 Stomp Bypass:   Mid white   (○ ● ○)
         *   Mode 2 Extended Cycle: Treble white(○ ○ ●)
         *   Mode 3 Looper:         All 3 white (● ● ●)
         *   Mode 4 Pedalboard:     All 3 OFF   (○ ○ ○) */
        uint8_t mode_led = dsp_state()->stomp_mode;
        if (mode_led == 4u) {
            for (int l = LED_BASS; l <= LED_TREB; l++) board_led_color_idx(l, 7u);
        } else if (mode_led == 3u) {
            for (int l = LED_BASS; l <= LED_TREB; l++) board_led_color_idx(l, 6u);
        } else {
            if (mode_led > 2u) mode_led = 0u;
            for (int l = LED_BASS; l <= LED_TREB; l++) board_led_color_idx(l, (l == mode_led) ? 6u : 7u);
        }
    }
    if (g_ready_blink) {
        g_ready_blink--;
        board_led_color_idx(LED_ALT, ((g_ready_blink / 15u) & 1u) ? 1u /* blue */ : 7u /* off */);
    }
    g_host.autosave_chase_draw();
}

static void draw_normal_leds(dsp_state_t *st, uint32_t tick_count) {
    /* The Cycle step that plays, when the lights show it; -1: they show the level, as in the other modes */
    int cycle_step = (st->stomp_mode == 2u && st->ext_led_mode != 0u)
                   ? fs_tonex_one_ext_led_step(st->ext_cycle_bank, st->ext_step, st->active_slot) : -1;

    if (tuner_state()->active) {
        const tuner_state_t *ts = tuner_state();
        uint8_t alt_pulse = (uint8_t)(((tick_count & 63u) < 32u) ? (tick_count & 31u) : (63u - (tick_count & 63u)));
        board_led_set_rgb15(LED_ALT, 0u, (uint8_t)(12u + alt_pulse), (uint8_t)(8u + (alt_pulse >> 1)));

        if (!ts->locked) {
            board_led_set(LED_BASS, 0, 0, 0);
            board_led_set(LED_MID,  0, 0, 0);
            board_led_set(LED_TREB, 0, 0, 0);
        } else {
            int c = (int)ts->cents;
            if (c >= -4 && c <= 4) {
                board_led_set(LED_BASS, 0, 0, 0);
                board_led_color_idx(LED_MID, 0u);
                board_led_set(LED_TREB, 0, 0, 0);
            } else if (c < -4 && c >= -15) {
                board_led_color_idx(LED_BASS, 3u);
                board_led_color_idx(LED_MID,  0u);
                board_led_set(LED_TREB, 0, 0, 0);
            } else if (c < -15) {
                board_led_color_idx(LED_BASS, 2u);
                board_led_set(LED_MID,  0, 0, 0);
                board_led_set(LED_TREB, 0, 0, 0);
            } else if (c > 4 && c <= 15) {
                board_led_set(LED_BASS, 0, 0, 0);
                board_led_color_idx(LED_MID,  0u);
                board_led_color_idx(LED_TREB, 3u);
            } else {
                board_led_set(LED_BASS, 0, 0, 0);
                board_led_set(LED_MID,  0, 0, 0);
                board_led_color_idx(LED_TREB, 2u);
            }
        }
    } else if (cycle_step >= 0) {
        uint8_t step = (uint8_t)cycle_step;
        uint8_t mask = 0u;
        uint8_t col  = st->ext_bank_colors[0];
        if (st->ext_led_mode == 1u) {
            uint8_t bank = (uint8_t)((step >> 2) & 3u);
            col  = st->ext_bank_colors[bank];
            mask = (uint8_t)(1u << (step & 3u));
        } else if (st->ext_led_mode == 2u) {
            uint8_t bank = (uint8_t)((step / 5u) & 3u);
            uint8_t pos  = (uint8_t)(step % 5u);
            col  = st->ext_bank_colors[bank];
            mask = (pos < 4u) ? (uint8_t)(1u << pos) : 0x0Fu;
        } else if (st->ext_led_mode == 4u) {
            /* v1.3.46: 3-light + preset colour on ALT (4/bank). Bass / Mid / Treble = A / B / C, all
             * three = D, in the bank colour; ALT keeps the preset's own colour (below). */
            uint8_t bank = (uint8_t)((step >> 2) & 3u);
            uint8_t pos  = (uint8_t)(step & 3u);
            col  = st->ext_bank_colors[bank];
            mask = (uint8_t)(((pos < 3u) ? (1u << pos) : 0x07u) | (1u << LED_ALT));
        } else {
            uint8_t n = (uint8_t)(step + 1u);
            if (n <= 15u) {
                mask = n & 0x0Fu;
                col  = st->ext_bank_colors[0];
            } else {
                mask = 0x0Fu;
                col  = st->ext_bank_colors[1];
            }
        }

        for (int l = 0; l < 4; l++) {
            uint8_t lcol = (st->ext_led_mode == 4u && l == LED_ALT) ? st->color_idx : col;
            if (g_flash_ticks[l]) {
                board_led_set(l, (l == LED_ALT) ? 1 : 0, 1, 1);
            } else if (g_pickup_cue_ticks[l]) {
                board_led_set(l, 1, 1, 0);
            } else if (st->bypass) {
                board_led_set(l, 0, 0, 0);
            } else if (st->alt_layer && l == LED_ALT) {
                if ((tick_count / 20u) & 1u) board_led_set(l, 0, 0, 0);
                else if (mask & (1u << l)) board_led_color_idx(l, lcol);
                else board_led_set(l, 1, 1, 1);
            } else if (mask & (1u << l)) {
                board_led_color_idx(l, lcol);
            } else {
                board_led_set(l, 0, 0, 0);
            }
        }
    } else if (st->stomp_mode == 3u) {
        looper_draw_leds(tick_count);
        if (st->bypass) board_led_set(LED_ALT, 0, 0, 0);
        else board_led_color_idx(LED_ALT, st->color_idx);
        if ((tick_count % 20u) == 0u) g_host.send_looper_state(); /* main.c: to the editor; controllers subscribe */
    } else if (st->stomp_mode == 4u) {
        /* Mode 4 Pedalboard Mode:
         *   ALT LED: focused block's category color (solid when ON, blinking when bypassed)
         *   Bass / Mid / Treble: where the focused block is in the chain (pb_position_leds), blinking
         *   while it is OFF (v1.3.45; before: previous / current / next block ON or OFF) */
        uint8_t pos = pb_chain_pos(st, st->pb_focus);
        uint8_t cur_blk  = st->chain_order[pos] % FX_NUM_BLOCKS;
        uint8_t cat_col  = pb_block_color(st, cur_blk);
        uint8_t pos_col  = 0u;
        uint8_t pos_lit  = pb_position_leds(pos, &pos_col);
        int off_blink    = !st->fx[cur_blk].enabled && ((tick_count / 24u) & 1u);
        static const int POS_LEDS[3] = { LED_BASS, LED_MID, LED_TREB };

        if (g_flash_ticks[LED_ALT]) {
            board_led_set(LED_ALT, 1, 1, 1);
        } else if (g_pickup_cue_ticks[LED_ALT]) {
            board_led_set(LED_ALT, 1, 1, 0);
        } else if (st->bypass) {
            board_led_set(LED_ALT, 0, 0, 0);
        } else if (!st->fx[cur_blk].enabled && ((tick_count / 24u) & 1u)) {
            board_led_set(LED_ALT, 0, 0, 0);
        } else {
            board_led_color_idx(LED_ALT, cat_col);
        }

        for (int i = 0; i < 3; i++) {
            int led = POS_LEDS[i];
            if (g_flash_ticks[led]) board_led_set(led, 0, 1, 1);
            else if (g_pickup_cue_ticks[led]) board_led_set(led, 1, 1, 0);
            else if (((pos_lit >> i) & 1u) && !off_blink) board_led_color_idx(led, pos_col);
            else board_led_set(led, 0, 0, 0);
        }
    } else {
        if (g_flash_ticks[LED_ALT]) {
            board_led_set(LED_ALT, 1, 1, 1);
        } else if (g_pickup_cue_ticks[LED_ALT]) {
            board_led_set(LED_ALT, 1, 1, 0);
        } else if (st->bypass) {
            board_led_set(LED_ALT, 0, 0, 0);
        } else if (st->alt_layer && ((tick_count / 20u) & 1u)) {
            board_led_set(LED_ALT, 0, 0, 0);
        } else if (st->test_riff) {
            board_led_set(LED_ALT, 1, 1, ((tick_count / 15u) & 1u) ? 1 : 0);
        } else {
            board_led_color_idx(LED_ALT, st->color_idx);
        }

        if (g_flash_ticks[LED_BASS]) board_led_set(LED_BASS, 0, 1, 1);
        else if (g_pickup_cue_ticks[LED_BASS]) board_led_set(LED_BASS, 1, 1, 0);
        else board_led_set(LED_BASS, 0, (st->out_peak > 0.03f) ? 1 : 0, 0);

        if (g_flash_ticks[LED_MID]) board_led_set(LED_MID, 0, 1, 1);
        else if (g_pickup_cue_ticks[LED_MID]) board_led_set(LED_MID, 1, 1, 0);
        else board_led_set(LED_MID, (st->out_peak > 0.25f) ? 1 : 0, (st->out_peak > 0.25f) ? 1 : 0, 0);

        if (g_flash_ticks[LED_TREB]) board_led_set(LED_TREB, 0, 1, 1);
        else if (g_pickup_cue_ticks[LED_TREB]) board_led_set(LED_TREB, 1, 1, 0);
        else board_led_set(LED_TREB, (st->out_peak > 0.85f) ? 1 : 0, 0, 0);
    }
}

COLD_TEXT static void ui_knob_dispatch(dsp_state_t *st, uint8_t ui_knob, int led,
                                      float old_pos, float pos, int fresh, int alt_pressed) {
    if (st->stomp_mode == 3u) {
        if (ui_knob < 3u) looper_tone_knob((int)ui_knob, pos);
        else looper_sel_knob(pos);
        g_flash_ticks[led] = 10u;
    } else {
        float target = g_host.knob_current_pos ? g_host.knob_current_pos(st, ui_knob) : -1.0f;
        int pk = knob_pickup_step(&g_pickup[ui_knob], st->knob_pickup, old_pos, pos, target);
        if (pk == KNOB_PICKUP_TURN_UP || pk == KNOB_PICKUP_TURN_DOWN) {
            g_pickup_cue_ticks[led] = 10u;
            g_flash_ticks[led] = 0u;
        } else {
            g_host.knob_turned(st, ui_knob, pos, fresh);
            float after = g_host.knob_current_pos ? g_host.knob_current_pos(st, ui_knob) : pos;
            knob_pickup_commit(&g_pickup[ui_knob], after);
            g_pickup_cue_ticks[led] = 0u;
            g_flash_ticks[led] = 10u;
        }
    }
    if (alt_pressed) g_alt_knob_used = 1u;
}

COLD_TEXT static void ui_sync_pickup(const dsp_state_t *st) {
    knob_pickup_sync_ctx(&g_pickup_ctx, g_pickup, 4u,
                         st->active_slot, st->alt_layer, st->stomp_mode, st->pb_focus, st->knob_pickup);
    if (memcmp(&g_last_knobs, &st->knobs, sizeof(g_last_knobs)) != 0) {
        g_last_knobs = st->knobs;
        knob_pickup_unlatch_all(g_pickup, 4u);
    }
}

COLD_TEXT static void pedal_ui_run_stomp_tap(dsp_state_t *st) {
    if (st->stomp_mode == 1u) {
        st->bypass ^= 1u;
        g_host.send_param_report(PARAM_BYPASS, st->bypass ? 127u : 0u);
    } else if (st->stomp_mode == 4u) {
        /* Mode 4 Pedalboard: tap cycles focused slot along chain_order (reverse if ALT layer) */
        if (st->bypass) {
            st->bypass = 0u;
            g_host.send_param_report(PARAM_BYPASS, 0u);
        } else {
            uint8_t pos = pb_chain_pos(st, st->pb_focus);
            uint8_t next_pos = st->alt_layer
                ? (uint8_t)((pos + FX_NUM_BLOCKS - 1u) % FX_NUM_BLOCKS)
                : (uint8_t)((pos + 1u) % FX_NUM_BLOCKS);
            st->pb_focus = st->chain_order[next_pos] % FX_NUM_BLOCKS;
            g_host.send_param_report(PARAM_PB_FOCUS, st->pb_focus);
            g_flash_ticks[LED_ALT] = 8u;
        }
    } else if (st->stomp_mode == 2u) {
        if (st->bypass) {
            st->bypass = 0u;
            g_host.send_param_report(PARAM_BYPASS, 0u);
        } else if (st->ext_cycle_bank != FS_CYCLE_CUSTOM) {
            int cand = fs_tonex_one_bank_next(st->active_slot, (uint8_t)DSP_NUM_SLOTS,
                                              st->ext_cycle_bank, dsp_slot_is_valid);
            if (cand >= 0) g_host.select_slot_and_notify(cand);
        } else {
            uint8_t cnt = (st->ext_count >= 2u && st->ext_count <= 16u) ? st->ext_count : 4u;
            int switched = 0;
            for (uint8_t step = 1u; step <= cnt; step++) {
                uint8_t idx = (uint8_t)((st->ext_step + step) % cnt);
                uint8_t cand = st->ext_slots[idx];
                if (cand < DSP_NUM_SLOTS && dsp_slot_is_valid((int)cand)) {
                    st->ext_step = idx;
                    g_host.select_slot_and_notify((int)cand);
                    switched = 1;
                    break;
                }
            }
            if (!switched) g_host.select_next_valid_slot();
        }
    } else {
        if (st->bypass) {
            st->bypass = 0u;
            g_host.send_param_report(PARAM_BYPASS, 0u);
        } else {
            uint8_t target = (st->active_slot == st->ab_slot_a) ? st->ab_slot_b : st->ab_slot_a;
            if (target < DSP_NUM_SLOTS && dsp_slot_is_valid((int)target)) g_host.select_slot_and_notify((int)target);
            else g_host.select_next_valid_slot();
        }
    }
}

void pedal_ui_tick(const board_controls_t *raw, uint32_t tick_count, int skip_leds) {
    dsp_state_t *st = dsp_state();
    board_controls_t eff = *raw;
    if (st->pedal_lock || g_lock_was) pedal_lock_filter(st, raw, &eff);
    const board_controls_t *cur = &eff;
    ui_sync_pickup(st);

    /* Physical ALT button */
    g_alt_held = (uint8_t)(cur->alt_pressed ? 1u : 0u);
    if (cur->alt_pressed) {
        if (!g_prev_alt) {
            g_alt_hold_ticks = 0u;
            g_alt_long_fired = 0;
            g_alt_learned = 0u;
            g_alt_mode_changed = 0u;
            g_alt_knob_used = 0u;
            if (st->stomp_mode == 3u) looper_alt_begin(cur->bass, cur->mid);
        } else {
            if (g_alt_learned || g_alt_mode_changed || g_alt_show_mode || g_alt_learn_mode) {
                g_alt_long_fired = 1;
            }
            g_alt_hold_ticks++;
            /* 3 s on ALT alone (no footswitch mode change, no learned button, no knob): knob lock */
            if (g_alt_hold_ticks == LOCK_TOGGLE_TICKS && !g_alt_mode_changed && !g_alt_learned && !g_alt_knob_used) {
                pedal_lock_toggle(st);
            }
        }
    } else if (g_prev_alt) {
        if (!g_alt_long_fired && g_alt_hold_ticks >= 2u && g_alt_hold_ticks < 25u) {
            int run = g_alt_taps > 0u && (uint32_t)(tick_count - g_alt_last_tap) <= 60u;
            if (!run) {
                g_alt_tap0_layer = st->alt_layer;
                g_alt_tap0_loop = (st->stomp_mode == 3u) ? looper_selected() : 0u; /* looper code lives in SDRAM */
            }
            if (st->stomp_mode == 3u) looper_select_next();
            else st->alt_layer ^= 1u;
            g_prev_ctrl = *cur;
            g_knob_active[0] = g_knob_active[1] = g_knob_active[2] = g_knob_active[3] = 0u;
            knob_pickup_unlatch_all(g_pickup, 4u);
            g_flash_ticks[LED_ALT] = 10u;
            g_alt_taps = run ? (uint8_t)(g_alt_taps + 1u) : 1u;
            g_alt_last_tap = tick_count;
            if (g_alt_taps >= 5u) {
                /* Five quick taps only switch auto-save: the knob layer, and in Looper mode the
                 * selected loop, end where the first tap found them (a tap there steps the loop,
                 * not the layer, so flipping the layer back used to leave it flipped). */
                g_alt_taps = 0u;
                st->alt_layer = g_alt_tap0_layer;
                if (st->stomp_mode == 3u) looper_select(g_alt_tap0_loop);
                g_host.autosave_toggle_on_pedal();
            }
        } else {
            g_alt_taps = 0u;
        }
        if (g_alt_mode_changed) {
            g_alt_mode_changed = 0u;
            (void)g_host.persist_save_header_settings();
        }
    }
    {
        int held = cur->alt_pressed && g_alt_hold_ticks >= 25u;
        int ready = g_host.controller_ready();
        g_alt_learn_mode = (uint8_t)(held && ready && !g_alt_learned && !g_alt_mode_changed);
        g_alt_show_mode  = (uint8_t)(cur->alt_pressed && (g_alt_mode_changed || (held && !ready && !g_alt_learned)));
        if (g_alt_show_mode || g_alt_learn_mode) g_alt_long_fired = 1;
    }
    g_prev_alt = cur->alt_pressed;

    /* 4 Physical Knobs. Looper mode: Bass/Mid/Treble set the selected loop's tone and Volume
     * its level (all loops selected: every loop together). The lights still show loops 1/2/3. */
    /* Looper mode, ALT held: Bass = the selected loop's direction, Mid = its speed (turn back:
     * reverse / half speed). The press then isn't an ALT tap, and the loop lights show the mode. */
    if (st->stomp_mode == 3u && cur->alt_pressed) {
        if (looper_alt_turn(0, cur->bass) | looper_alt_turn(1, cur->mid)) {
            g_alt_learned = 1u;
            g_alt_long_fired = 1; /* now, so a quick release isn't also an ALT tap (next loop) */
        }
        g_prev_ctrl.bass = cur->bass;
        g_prev_ctrl.mid = cur->mid;
    }
    float old0 = g_prev_ctrl.bass;
    int fresh0 = (g_knob_active[0] == 0u);
    if (knob_moved(cur->bass, &g_prev_ctrl.bass, &g_knob_active[0])) {
        ui_knob_dispatch(st, 0u, LED_BASS, old0, cur->bass, fresh0, cur->alt_pressed);
    }
    float old1 = g_prev_ctrl.mid;
    int fresh1 = (g_knob_active[1] == 0u);
    if (knob_moved(cur->mid, &g_prev_ctrl.mid, &g_knob_active[1])) {
        ui_knob_dispatch(st, 1u, LED_MID, old1, cur->mid, fresh1, cur->alt_pressed);
    }
    float old2 = g_prev_ctrl.treble;
    int fresh2 = (g_knob_active[2] == 0u);
    if (knob_moved(cur->treble, &g_prev_ctrl.treble, &g_knob_active[2])) {
        ui_knob_dispatch(st, 2u, LED_TREB, old2, cur->treble, fresh2, cur->alt_pressed);
    }
    float old3 = g_prev_ctrl.volume;
    int fresh3 = (g_knob_active[3] == 0u);
    if (knob_moved(cur->volume, &g_prev_ctrl.volume, &g_knob_active[3])) {
        ui_knob_dispatch(st, 3u, LED_ALT, old3, cur->volume, fresh3, cur->alt_pressed);
    }

    /* Configurable Stomp Footswitch */
    if (cur->stomp_pressed) {
        if (!g_prev_stomp) {
            g_stomp_hold_ticks = 0u;
            g_stomp_mode_press = 0;
            g_hold_fast_fired = 0u;
            g_stomp_press_fired = 0u;
            if (!cur->alt_pressed && st->stomp_mode == 3u && !tuner_state()->active) {
                looper_stomp_press(tick_count);
            }
            if (cur->alt_pressed) {
                g_stomp_mode_press = 1;
                st->stomp_mode = fs_mode_next(st->stomp_mode, st->fs_mode_mask, st->fs_mode_order);
                g_host.send_param_report(PARAM_STOMP_MODE, param_stomp_mode_value(st->stomp_mode));
                g_alt_mode_changed = 1u;
            } else if (st->fs_trigger_mode != FS_TRIG_RELEASE && st->stomp_mode != 3u) {
                g_stomp_press_fired = 1u;
                if (tuner_state()->active) {
                    tuner_set_active(0);
                    g_host.send_param_report(PARAM_TUNER, 0u);
                    g_host.send_tuner_sysex();
                } else {
                    pedal_ui_run_stomp_tap(st);
                }
            }
        } else if (!g_stomp_mode_press && !g_stomp_press_fired && g_stomp_hold_ticks < 0xFFFFu) {
            g_stomp_hold_ticks++;
            if (st->stomp_mode == 3u && !tuner_state()->active) looper_stomp_hold(g_stomp_hold_ticks);
            /* v1.6 Usability #2: fast hold actions (>=250 ms) for Freeze(3), Tap(4), ToggleBlk(5), Stutter(6).
             * Gated off in Looper mode (stomp_mode == 3) so hold actions never conflict with looper clear/undo. */
            if (st->stomp_mode != 3u && st->tuner_hold_en && !tuner_state()->active && !g_hold_fast_fired && g_stomp_hold_ticks == 25u) {
                uint8_t act = st->stomp_hold_action;
                if (act == 3u) {
                    freeze_set_trigger(1);
                    g_hold_fast_fired = (uint8_t)act;
                    g_flash_ticks[LED_ALT] = 8u;
                } else if (act == 4u) {
                    if (g_host.tap_tempo) g_host.tap_tempo();
                    g_hold_fast_fired = (uint8_t)act;
                    g_flash_ticks[LED_ALT] = 8u;
                } else if (act == 5u) {
                    uint8_t blk = (st->stomp_hold_arg < FX_NUM_BLOCKS) ? st->stomp_hold_arg : FX_DRIVE;
                    dsp_set_fx_enable(blk, st->fx[blk].enabled ? 0u : 1u);
                    if (g_host.send_fx_state_reply) g_host.send_fx_state_reply();
                    g_hold_fast_fired = (uint8_t)act;
                    g_flash_ticks[LED_MID] = 10u;
                } else if (act == 6u) {
                    looper_stutter_set(1, st->bpm_x10);
                    g_hold_fast_fired = (uint8_t)act;
                    g_flash_ticks[LED_ALT] = 8u;
                } else if (act == 8u) {
                    if (st->scene_count > 1u && g_host.select_scene_and_notify) {
                        uint8_t next = (uint8_t)((st->active_scene + 1u) % st->scene_count);
                        (void)g_host.select_scene_and_notify(next);
                    }
                    g_hold_fast_fired = (uint8_t)act;
                    g_flash_ticks[LED_ALT] = 10u;
                }
            }
        }
        g_stomp_cue = STOMP_CUE_NONE;
        if (!g_stomp_mode_press && !g_stomp_press_fired && !tuner_state()->active && st->stomp_mode != 3u) {
            if (st->tuner_hold_en && g_stomp_hold_ticks >= 300u && st->stomp_hold_action <= 2u) {
                g_stomp_cue = (st->stomp_hold_action == 1u) ? STOMP_CUE_BYPASS : STOMP_CUE_TUNER;
            } else if (!g_hold_fast_fired && g_stomp_hold_ticks >= 60u) {
                g_stomp_cue = (st->stomp_mode == 1u)
                    ? (st->alt_layer ? STOMP_CUE_PREV : STOMP_CUE_NEXT)
                    : STOMP_CUE_BYPASS;
            }
        }
    } else if (g_prev_stomp) {
        g_stomp_cue = STOMP_CUE_NONE;
        if (g_stomp_press_fired) {
            g_stomp_press_fired = 0u;
        } else if (g_hold_fast_fired) {
            uint8_t act = g_hold_fast_fired;
            if (act == 3u) freeze_set_trigger(0);
            else if (act == 6u) looper_stutter_set(0, st->bpm_x10);
            g_hold_fast_fired = 0u;
        } else if (g_stomp_mode_press) {
            /* mode switched during ALT+stomp */
        } else if (tuner_state()->active) {
            tuner_set_active(0);
            g_host.send_param_report(PARAM_TUNER, 0u);
            g_host.send_tuner_sysex();
        } else if (st->stomp_mode == 3u) {
            if (st->tuner_hold_en && g_stomp_hold_ticks >= 300u && st->stomp_hold_action <= 2u) {
                run_3s_hold_action(st, 1);
            } else {
                looper_stomp_release(g_stomp_hold_ticks);
            }
        } else if (st->tuner_hold_en && g_stomp_hold_ticks >= 300u && st->stomp_hold_action <= 2u) {
            run_3s_hold_action(st, 0);
        } else if (g_stomp_hold_ticks >= 60u) {
            if (st->stomp_mode == 1u) {
                if (st->alt_layer) g_host.select_prev_valid_slot();
                else g_host.select_next_valid_slot();
            } else if (st->stomp_mode == 4u) {
                /* Mode 4 Pedalboard: 0.6s hold toggles focused FX/Amp/Cab block ON/OFF */
                uint8_t blk = (st->pb_focus < FX_NUM_BLOCKS) ? st->pb_focus : FX_DRIVE;
                dsp_set_fx_enable(blk, st->fx[blk].enabled ? 0u : 1u);
                if (g_host.send_fx_state_reply) g_host.send_fx_state_reply();
                g_flash_ticks[LED_MID] = 12u;
            } else {
                st->bypass ^= 1u;
                g_host.send_param_report(PARAM_BYPASS, st->bypass ? 127u : 0u);
            }
        } else {
            pedal_ui_run_stomp_tap(st);
        }
    }
    g_prev_stomp = cur->stomp_pressed;

    /* Countdown flash timers & render LEDs */
    for (int l = 0; l < 4; l++) {
        if (g_flash_ticks[l] > 0u) g_flash_ticks[l]--;
        if (g_pickup_cue_ticks[l] > 0u) g_pickup_cue_ticks[l]--;
    }
    if (!skip_leds) {
        draw_normal_leds(st, tick_count);
    }
    draw_cues(skip_leds);
}
#endif /* !TONEX_PEDAL_IK129 */
