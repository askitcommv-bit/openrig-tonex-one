/* Output modes (v1.3.51, tracker #157): what goes to the computer over USB and what plays on the
 * headphones / line out, each either following one shared Global value or the preset's own mode.
 *
 * Stored per preset in the existing `route_mode` byte (no slot layout change):
 *   bit 7      1 = this format (0 = an older preset: 0 stereo wet, 1 L wet / R dry, 2 test riff)
 *   bits 0-1   USB own mode         OUT_AMP / OUT_LAMP_RDRY / OUT_DRY / OUT_OFF (v1.3.51)
 *   bits 2-3   Headphones own mode  OUT_AMP / OUT_LAMP_RDRY / OUT_DRY / OUT_OFF
 *   bit 4      USB uses its own mode (0 = Global)
 *   bit 5      Headphones uses its own mode (0 = Global)
 * The two Global values (and "mix in computer playback") are pedal settings, stored once.
 *
 * An older preset loads so it sounds exactly as before: stereo wet -> both Global (the Global
 * values start at Stereo amp); L wet / R dry -> both Per preset, L amp · R dry. Pure functions,
 * checked by fw/tests/test_out_route.c. */
#ifndef OUT_ROUTE_H
#define OUT_ROUTE_H

#include <stdint.h>

/* Always inlined: an out-of-line copy would land in the full on-chip code space; inlined, each
 * use sits in its (mostly SDRAM / COLD_TEXT) caller. */
#define OR_FN static inline __attribute__((always_inline))

enum { OUT_AMP = 0, OUT_LAMP_RDRY = 1, OUT_DRY = 2, OUT_OFF = 3 };
enum { OUT_USB = 0, OUT_HP = 1 };

#define OR_NEW      0x80u
#define OR_USB_OWN  0x10u
#define OR_HP_OWN   0x20u

/* Any stored byte (old or new) in this format. */
OR_FN uint8_t out_route_norm(uint8_t b) {
    if (b & OR_NEW) return (uint8_t)(b & 0xBFu);
    if (b == 1u) return (uint8_t)(OR_NEW | OR_USB_OWN | OR_HP_OWN | OUT_LAMP_RDRY | (OUT_LAMP_RDRY << 2));
    return OR_NEW; /* stereo wet, and the old test riff (now a live-only switch) */
}

OR_FN int out_route_is_own(uint8_t b, int out) {
    b = out_route_norm(b);
    return (b & (out == OUT_USB ? OR_USB_OWN : OR_HP_OWN)) != 0u;
}

OR_FN uint8_t out_route_own(uint8_t b, int out) {
    b = out_route_norm(b);
    uint8_t m = (out == OUT_USB) ? (uint8_t)(b & 3u) : (uint8_t)((b >> 2) & 3u);
    return m;
}

OR_FN uint8_t out_clamp(int out, uint8_t mode) {
    (void)out; /* both outputs offer all four modes */
    return (mode > OUT_OFF) ? OUT_AMP : mode;
}

/* The mode this output plays for a preset, given the Global value. */
OR_FN uint8_t out_route_effective(uint8_t b, int out, uint8_t global_mode) {
    return out_route_is_own(b, out) ? out_route_own(b, out) : out_clamp(out, global_mode);
}

OR_FN uint8_t out_route_put_own(uint8_t b, int out, uint8_t mode) {
    b = out_route_norm(b);
    mode = out_clamp(out, mode);
    if (out == OUT_USB) return (uint8_t)((b & ~3u) | mode);
    return (uint8_t)((b & ~0x0Cu) | (uint8_t)(mode << 2));
}

/* Sets the mode the user picked while this preset plays: its own mode when it is Per preset,
 * otherwise the shared Global value (*global_mode), which every Global preset then plays. */
OR_FN uint8_t out_route_set_mode(uint8_t b, int out, uint8_t mode, uint8_t *global_mode) {
    b = out_route_norm(b);
    if (out_route_is_own(b, out)) return out_route_put_own(b, out, mode);
    *global_mode = out_clamp(out, mode);
    return b;
}

/* Per preset on: starts from what it plays now (the Global value), so nothing jumps.
 * Per preset off (Global): plays the Global value from now on. */
OR_FN uint8_t out_route_set_own(uint8_t b, int out, int own, uint8_t global_mode) {
    b = out_route_norm(b);
    uint8_t flag = (out == OUT_USB) ? OR_USB_OWN : OR_HP_OWN;
    if (own) {
        if (!(b & flag)) b = out_route_put_own(b, out, global_mode);
        return (uint8_t)(b | flag);
    }
    return (uint8_t)(b & ~flag);
}

/* Old SET_PARAM 20 (PARAM_ROUTE) value 0 / 64: sets both outputs to that mode, by the same rule. */
OR_FN uint8_t out_route_set_legacy(uint8_t b, uint8_t legacy, uint8_t *usb_g, uint8_t *hp_g) {
    uint8_t m = (legacy == 1u) ? OUT_LAMP_RDRY : OUT_AMP;
    b = out_route_set_mode(b, OUT_USB, m, usb_g);
    return out_route_set_mode(b, OUT_HP, m, hp_g);
}

/* PARAM_ROUTE as older apps read it: 1 when the headphones play L amp · R dry. */
OR_FN uint8_t out_route_legacy_view(uint8_t b, uint8_t hp_g) {
    return (out_route_effective(b, OUT_HP, hp_g) == OUT_LAMP_RDRY) ? 1u : 0u;
}

/* Wire value of one output's state for SET_PARAM / reports: bits 0-1 mode, bit 2 own. */
OR_FN uint8_t out_route_wire(uint8_t b, int out, uint8_t global_mode) {
    return (uint8_t)(out_route_effective(b, out, global_mode) | (out_route_is_own(b, out) ? 4u : 0u));
}

/* SysEx data bytes are 7-bit: on the wire the format bit is bit 6 (old values 0..2 have it clear). */
OR_FN uint8_t out_route_to_wire7(uint8_t b) { return (uint8_t)((out_route_norm(b) & 0x3Fu) | 0x40u); }
OR_FN uint8_t out_route_from_wire7(uint8_t w) {
    return (w & 0x40u) ? (uint8_t)(OR_NEW | (w & 0x3Fu)) : out_route_norm(w & 0x7Fu);
}

/* Amp share of the left / right channel for a mode (1 = amp, 0 = dry); Off is handled as a gain. */
OR_FN void out_mode_wet(uint8_t mode, float *wl, float *wr) {
    *wl = (mode == OUT_AMP || mode == OUT_LAMP_RDRY) ? 1.0f : 0.0f;
    *wr = (mode == OUT_AMP) ? 1.0f : 0.0f;
}

/* Balanced mono output for direct TRS-to-XLR feeds (v1.4.43, GitHub #202):
 * Smoothly crossfades between normal stereo (b = 0: L = l, R = r) and differential balanced mono
 * (b = 1: m = 0.5*(l + r), L = +m, R = -m) over 5.0 ms (240 samples @ 48 kHz). Applied ONLY to the
 * physical analog DAC output (after hp_mix_usb, before hold_env) so USB recording stays stereo and
 * any USB backing tracks mixed into the 1/4" out do not phase-cancel at a balanced XLR input. */
OR_FN void out_bal_mono_apply(float *l, float *r, int n, uint8_t enable, float *bal_g) {
    const float tgt = enable ? 1.0f : 0.0f;
    float b = *bal_g;
    if (b == 0.0f && tgt == 0.0f) return;
    if (b == 1.0f && tgt == 1.0f) {
        for (int i = 0; i < n; i++) {
            float m = 0.5f * (l[i] + r[i]);
            l[i] = m;
            r[i] = -m;
        }
        return;
    }
    const float step = 1.0f / 240.0f; /* 5.0 ms @ 48 kHz */
    for (int i = 0; i < n; i++) {
        if (b < tgt) {
            b += step;
            if (b >= tgt - 1e-5f) b = tgt;
        } else if (b > tgt) {
            b -= step;
            if (b <= tgt + 1e-5f) b = tgt;
        }
        float li = l[i], ri = r[i];
        float m = 0.5f * (li + ri);
        l[i] = li + b * (m - li);
        r[i] = ri + b * (-m - ri);
    }
    *bal_g = b;
}

#endif
