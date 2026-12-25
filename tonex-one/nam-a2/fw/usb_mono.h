#ifndef USB_MONO_H
#define USB_MONO_H
/* What the computer plays into the rig (USB re-amp), left and right mixed to the one signal a rig takes.
 *
 * Half of each, but a recording on the left side alone comes through whole. Which of the two it is, is decided for
 * the sound and not for each sample: a stereo sound's right side passes 0 all the time, and taking left alone for
 * those 1 to 3 samples crackled (up to v1.4.14). Right counts from 1 % of left (-40 dB) up, whatever the computer's
 * volume, so hiss on an open input does not; it stops counting after some seconds under 0.2 %. After a pause the next
 * sound is judged by itself, so a mono recording after a stereo song is whole from its first note. The mix goes over
 * in 5 ms. Host test: tests/test_usb_mono.c; on the pedal: reamp_stereo_probe.py. */
#include <stdint.h>

#define USB_MONO_RIGHT_ON  0.01f
#define USB_MONO_RIGHT_OFF 0.002f
#define USB_MONO_HOLD      (1.0f / (1.5f * 48000.0f)) /* the peaks fall by this much of themselves per sample */
#define USB_MONO_STEP      (0.5f / 240.0f)
#define USB_MONO_SILENCE   1e-6f
#define USB_MONO_PAUSE     960u /* 20 ms */

typedef struct {
    float    peak_l, peak_r;
    float    right;  /* right's share of the mix, 0 to 0.5 */
    uint32_t silent; /* samples of silence, up to USB_MONO_PAUSE */
    uint8_t  stereo; /* right counts */
} usb_mono_t; /* all zero to start */

/* The computer plays nothing: what comes next is another sound */
static inline void usb_mono_pause(usb_mono_t *m) {
    m->peak_l = m->peak_r = 0.0f;
}

static inline void usb_mono_block(usb_mono_t *m, const float *l, const float *r, float *out, int n) {
    const float fall = 1.0f - (float)n * USB_MONO_HOLD;
    float now_l = 0.0f, now_r = 0.0f;
    for (int i = 0; i < n; i++) {
        const float al = (l[i] < 0.0f) ? -l[i] : l[i], ar = (r[i] < 0.0f) ? -r[i] : r[i];
        if (al > now_l) now_l = al;
        if (ar > now_r) now_r = ar;
    }
    if (now_l >= USB_MONO_SILENCE || now_r >= USB_MONO_SILENCE) m->silent = 0u;
    else if (m->silent < USB_MONO_PAUSE) m->silent += (uint32_t)n;
    else usb_mono_pause(m);

    const float was_l = m->peak_l * fall, was_r = m->peak_r * fall;
    const float pl = m->peak_l = (now_l > was_l) ? now_l : was_l;
    const float pr = m->peak_r = (now_r > was_r) ? now_r : was_r;
    if (pr > USB_MONO_RIGHT_ON * pl) m->stereo = 1u;
    else if (pr < USB_MONO_RIGHT_OFF * pl) m->stereo = 0u;

    const float to = m->stereo ? 0.5f : 0.0f;
    float w = m->right;
    for (int i = 0; i < n; i++) {
        if (w < to) { w += USB_MONO_STEP; if (w > to) w = to; }
        else if (w > to) { w -= USB_MONO_STEP; if (w < to) w = to; }
        out[i] = l[i] * (1.0f - w) + r[i] * w;
    }
    m->right = w;
}

#endif
