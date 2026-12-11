/* Looper parity runner. The firmware's looper.c is compiled into this file (as fw/tests/test_looper.c
 * does) so its static state can be probed. Every name it shares with the outside is renamed first,
 * so nothing clashes if another runner links looper.c or dsp.c, and the SDRAM / USB / LED calls it
 * makes go to the local stubs below. No shared harness file is needed.
 *
 * Extras:
 *   pool=N      pool size in stereo frames (default 480000 = 10 s; under 48000 = not ready)
 *   eN=B cN=C   event N (N = 0, 1, ... with no gaps) before block B; C = op*1000000 + a*10000 + b:
 *                 1..13  looper_cmd(op, a, b, now)
 *                 20     looper_stomp_press(now)       21 looper_stomp_hold(b)
 *                 22     looper_stomp_release(b)       23 looper_stomp_to_tuner()
 *                 24     looper_select_next()          25 looper_select(a)
 *                 26     looper_tone_knob(a, b/1000)   27 looper_sel_knob(b/1000)
 *                 30     stomp down                    31 stomp up     (pedal_ui.c, Looper mode)
 *                 32     tuner active = a              33 hold action = b (0 tuner, 1 bypass, 2 off)
 *                 35     tuner mute = a (dsp.c: the block is silent and looper_sample is not called)
 *               now = the 100 Hz tick = 1000 + block / 10; a held stomp counts one tick per 10 blocks.
 *   probe=1|2   the right channel carries the looper's state per block instead of audio (see below).
 * The stimulus' stereo frame stands in for the chain output that reaches looper_sample. */
#include "harness.h"
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

#define looper_init           pl_looper_init
#define looper_ready          pl_looper_ready
#define looper_sample         pl_looper_sample
#define looper_select_next    pl_looper_select_next
#define looper_selected       pl_looper_selected
#define looper_select         pl_looper_select
#define looper_tone_knob      pl_looper_tone_knob
#define looper_sel_knob       pl_looper_sel_knob
#define looper_stomp_press    pl_looper_stomp_press
#define looper_stomp_hold     pl_looper_stomp_hold
#define looper_stomp_release  pl_looper_stomp_release
#define looper_stomp_to_tuner pl_looper_stomp_to_tuner
#define looper_cmd            pl_looper_cmd
#define looper_loop_on        pl_looper_loop_on
#define looper_send_state     pl_looper_send_state
#define looper_draw_leds      pl_looper_draw_leds
#define looper_clear_armed    pl_looper_clear_armed
#define looper_take_peaks     pl_looper_take_peaks
#define sdram_ok              pl_sdram_ok
#define sdram_bytes_free      pl_sdram_bytes_free
#define sdram_alloc           pl_sdram_alloc
#define usb_midi_send_sysex   pl_usb_midi_send_sysex
#define board_led_color_idx   pl_board_led_color_idx

#include "looper.c" /* from -I$fw: follows PARITY_FW */

/* ---- stubs --------------------------------------------------------------------------------- */
static uint32_t pl_frames;
static void *pl_mem;
int pl_sdram_ok(void) { return 1; }
size_t pl_sdram_bytes_free(void) { return (size_t)pl_frames * 4u + 0x10000u; }
void *pl_sdram_alloc(size_t n) {
    free(pl_mem);
    pl_mem = calloc(1, n);
    return pl_mem;
}
void pl_usb_midi_send_sysex(const uint8_t *d, int n) { (void)d; (void)n; }
void pl_board_led_color_idx(int led, uint8_t c) { (void)led; (void)c; }

/* ---- runner -------------------------------------------------------------------------------- */
typedef struct {
    int down, tuner, hold_action, muted;
    uint32_t hold;
} pl_pedal_t;

static void pl_event(pl_pedal_t *pd, int op, int a, int b, uint32_t now) {
    if (op >= 1 && op <= 13) { looper_cmd((uint8_t)op, (uint8_t)a, (uint8_t)b, now); return; }
    switch (op) {
    case 20: looper_stomp_press(now); break;
    case 21: looper_stomp_hold((uint32_t)b); break;
    case 22: looper_stomp_release((uint32_t)b); break;
    case 23: looper_stomp_to_tuner(); break;
    case 24: looper_select_next(); break;
    case 25: looper_select((uint8_t)a); break;
    case 26: looper_tone_knob(a, (float)b / 1000.0f); break;
    case 27: looper_sel_knob((float)b / 1000.0f); break;
    case 30: /* pedal_ui.c: stomp pressed in Looper mode */
        if (!pd->down) {
            pd->down = 1;
            pd->hold = 0;
            if (!pd->tuner) looper_stomp_press(now);
        }
        break;
    case 31: /* pedal_ui.c: stomp released in Looper mode */
        if (pd->down) {
            pd->down = 0;
            if (pd->tuner) pd->tuner = 0;
            else if (pd->hold_action != 2 && pd->hold >= 300u) {
                if (pd->hold_action == 0) { looper_stomp_to_tuner(); pd->tuner = 1; }
                /* bypass: run_3s_hold_action toggles bypass; the looper hears nothing */
            } else looper_stomp_release(pd->hold);
        }
        break;
    case 32: pd->tuner = a != 0; break;
    case 33: pd->hold_action = b; break;
    case 35: pd->muted = a != 0; break;
    default: break;
    }
}

static void pl_probe(int mode, float *r) {
    float pk[3];
    looper_take_peaks(pk);
    for (int j = 0; j < 48; j++) r[j] = 0.0f;
    for (int i = 0; i < LOOP_N; i++) {
        const loop_t *L = &g_loop[i];
        if (mode == 1) {
            r[0 + i] = (float)L->state;
            r[3 + i] = (float)L->length;
            r[6 + i] = (float)L->pos;
            r[9 + i] = pk[i];
            r[17 + i] = L->level;
            r[20 + i] = (float)L->level_cc;
            r[23 + i] = (float)L->in_cc;
            for (int b = 0; b < LEQ_BANDS; b++) {
                r[26 + i * 3 + b] = (float)L->tone_cc[b];
                r[35 + i * 3 + b] = L->tone[b];
            }
            r[44 + i] = L->gain;
        } else {
            r[0 + i] = (float)L->close_at;
            r[3 + i] = (float)L->start;
            r[6 + i] = (float)L->tail_xfd;
            r[9 + i] = (float)L->tail_xfd_len;
            r[12 + i] = (float)L->was_on;
            r[15 + i] = (float)L->in_level;
        }
    }
    if (mode == 1) {
        r[12] = (float)g_sel;
        r[13] = (float)g_restart;
        r[14] = (float)g_cycle;
        r[15] = (float)g_used;
        r[16] = (float)g_clear_arm;
        r[47] = (float)(g_defer + 4u * g_from + 16u * g_took_back);
    } else {
        r[18] = (float)g_last_press;
        r[19] = (float)g_pool_frames;
        r[20] = (float)g_ready;
    }
}

int run_looper(const case_t *c, const float *il, const float *ir, float *ol, float *orr, int nb) {
    pl_frames = (uint32_t)extra_int(c, "pool", 480000);
    g_pool = NULL;
    g_pool_frames = 0;
    looper_init();
    int probe = extra_int(c, "probe", 0);
    pl_pedal_t pd = { 0, 0, 0, 0, 0u };
    char key[16];
    for (int k = 0; k < nb; k++) {
        uint32_t now = 1000u + (uint32_t)k / 10u;
        if (pd.down && k % 10 == 0 && pd.hold < 0xFFFFu) {
            pd.hold++;
            if (!pd.tuner) looper_stomp_hold(pd.hold);
        }
        for (int n = 0;; n++) {
            snprintf(key, sizeof key, "e%d", n);
            int blk = extra_int(c, key, -1);
            if (blk < 0) break;
            if (blk != k) continue;
            snprintf(key, sizeof key, "c%d", n);
            int code = extra_int(c, key, 0);
            pl_event(&pd, code / 1000000, (code / 10000) % 100, code % 10000, now);
        }
        float l[48], r[48];
        memcpy(l, il + k * 48, sizeof l);
        memcpy(r, ir + k * 48, sizeof r);
        if (pd.muted) {
            memset(l, 0, sizeof l);
            memset(r, 0, sizeof r);
        } else {
            for (int i = 0; i < 48; i++) looper_sample(&l[i], &r[i]);
        }
        if (probe) pl_probe(probe, r);
        memcpy(ol + k * 48, l, sizeof l);
        memcpy(orr + k * 48, r, sizeof r);
    }
    return 0;
}
