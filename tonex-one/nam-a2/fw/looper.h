#ifndef TONEX_LOOPER_H
#define TONEX_LOOPER_H

#include <stdint.h>
#include "cold.h"

/* Three stereo loops in SDRAM. No GPIO. See docs/looper-design.md.
 * The footswitch and the app send events; looper_sample mixes one frame. */

COLD_TEXT void looper_init(void);
int  looper_ready(void);

/* Record the live stereo frame (before any loop is added) and mix playback in. */
void looper_sample(float *l, float *r);

COLD_TEXT void looper_select_next(void);
COLD_TEXT uint8_t looper_selected(void);          /* 0..2 = loop 1..3, 3 = all loops */
COLD_TEXT void looper_select(uint8_t i);          /* as an ALT tap would select it */
/* Looper mode knobs (all loops selected: they move every loop that holds audio together). */
COLD_TEXT void looper_tone_knob(int band, float pos); /* Bass/Mid/Treble = the selected loop's tone */
COLD_TEXT void looper_sel_knob(float pos);            /* Volume = the selected loop's level */
void looper_stomp_press(uint32_t tick);
void looper_stomp_hold(uint32_t ticks);
void looper_stomp_release(uint32_t ticks);
/* The hold reached the tuner. Do not clear, and do not leave a stopped loop playing. */
void looper_stomp_to_tuner(void);

/* Ops (SysEx 0x0B and the onboard MIDI map), `now` = the 100 Hz tick:
 *  1 select a, 2 press (the stomp, on the selected loop), 3 clear the selected loop,
 *  4 stop all, 5 level (a = loop, b = 0..127), 6 state request, 7 stop loop a,
 *  8 input level (a = loop, b = 0..127), 9 tap loop a (select it + a stomp tap), 10 clear loop a,
 *  11 / 12 / 13 bass / mid / treble of loop a (b = 0..127, 64 = flat, -12..+12 dB; v1.3.41),
 *  14 reverse, 15 half speed of loop a (b = 0 off, 1 on, 2 flip; v1.3.46).
 * Loop a: 0..2, 3 = all loops (ALT's fourth stop: a tap stops / starts them all, a hold clears
 * them all, the knobs turn them all together), > 3 = the selected loop. */
COLD_TEXT void looper_cmd(uint8_t op, uint8_t a, uint8_t b, uint32_t now);
/* 1 while loop i records or plays; i = 3: any loop (controller lights). */
int  looper_loop_on(int i);
/* Playback modes (v1.3.46), ops 14 / 15 (b = 0 off, 1 on, 2 flip): which 0 = reverse, 1 = half
 * speed. 1 if loop i has it; i = 3 (all): 2 every loop holding audio, 1 some, 0 none. */
COLD_TEXT int  looper_mode_on(int i, int which);
/* ALT held in Looper mode: Bass = direction, Mid = speed of the selected loop (turn back: reverse /
 * half speed). begin at the ALT press; turn returns 1 when it changed a mode. */
COLD_TEXT void looper_alt_begin(float bass, float mid);
COLD_TEXT int  looper_alt_turn(int knob, float pos);
COLD_TEXT void looper_send_state(void);
COLD_TEXT void looper_draw_leds(uint32_t tick);

/* 1 while the hold has passed 1 s and a release will clear (red blink). */
int looper_clear_armed(void);

/* Peak audio level (0..1+) per loop since the last call (record level while recording,
 * playback level while playing, 0 while muted/empty), then clears them. */
void looper_take_peaks(float pk[3]);

#endif
