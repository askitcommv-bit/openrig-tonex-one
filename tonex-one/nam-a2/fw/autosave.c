#include "autosave.h"
#include "dsp.h"

#define AS_WORDS 5u

static inline void as_zero(uint32_t m[AS_WORDS]) {
    for (unsigned i = 0u; i < AS_WORDS; i++) m[i] = 0u;
}
static inline int as_any(const uint32_t m[AS_WORDS]) {
    uint32_t v = 0u;
    for (unsigned i = 0u; i < AS_WORDS; i++) v |= m[i];
    return v != 0u;
}
static inline void as_set(uint32_t m[AS_WORDS], uint8_t slot) {
    if (slot < (uint8_t)DSP_NUM_SLOTS) m[slot >> 5] |= (1u << (slot & 31u));
}
static inline void as_or(uint32_t dst[AS_WORDS], const uint32_t src[AS_WORDS]) {
    for (unsigned i = 0u; i < AS_WORDS; i++) dst[i] |= src[i];
}
static inline void as_andnot(uint32_t dst[AS_WORDS], const uint32_t clr[AS_WORDS]) {
    for (unsigned i = 0u; i < AS_WORDS; i++) dst[i] &= ~clr[i];
}
static inline void as_copy(uint32_t dst[AS_WORDS], const uint32_t src[AS_WORDS]) {
    for (unsigned i = 0u; i < AS_WORDS; i++) dst[i] = src[i];
}

/* All timings in 100 Hz ticks. */
#define SETTLE_TICKS     300u   /* 3 s without another edit */
#define QUIET_TICKS      150u   /* 1.5 s of quiet guitar and output */
#define HOST_TICKS       400u   /* the app pings every 1.5 s: gone after 4 s of silence */
#define RETRY_TICKS     1000u   /* 10 s after a failed write */
#define FADE_MAX_TICKS     5u   /* the 8 ms fade is done after 1 tick; never wait longer than 50 ms */
#define QUIET_IN_PEAK  0.0056f  /* ~ -45 dBFS at the input */
#define QUIET_OUT_PEAK 0.0100f  /* ~ -40 dBFS at the output (delay / reverb tails) */

enum { ST_IDLE = 0, ST_FADING };

static uint8_t  g_writable;
static uint8_t  g_enabled;
static uint32_t g_saved_bits[AS_WORDS];    /* auto-saved since OpenRig last took them in */
static uint32_t g_ram_bits[AS_WORDS];      /* slots whose RAM holds pedal edits not yet in flash */
static uint8_t  g_live_dirty;              /* the active preset has pedal edits not yet in its slot */
static uint8_t  g_live_slot;
static uint32_t g_now;
static uint32_t g_edit_tick;
static uint32_t g_quiet_ticks;
static uint32_t g_ping_tick;
static uint8_t  g_ping_seen;
static uint32_t g_fail_tick;
static uint8_t  g_failed;
static uint8_t  g_state;
static uint32_t g_fade_ticks;
static uint32_t g_committing[AS_WORDS];
static uint32_t g_saved_before[AS_WORDS];

void autosave_init(int writable, int enabled, uint16_t saved_mask) {
    g_writable = writable ? 1u : 0u;
    g_enabled  = enabled ? 1u : 0u;
    as_zero(g_saved_bits);
    g_saved_bits[0] = (uint32_t)saved_mask;
}

void autosave_init_bits(int writable, int enabled, const uint32_t saved_bits[5]) {
    g_writable = writable ? 1u : 0u;
    g_enabled  = enabled ? 1u : 0u;
    if (saved_bits) as_copy(g_saved_bits, saved_bits);
    else as_zero(g_saved_bits);
}

int autosave_enabled(void) { return g_enabled; }

void autosave_set_enabled(int enabled) {
    g_enabled = enabled ? 1u : 0u;
    if (!g_enabled) {
        /* Turned off: nothing more is written. Edits already copied into a slot stay in its RAM
         * (heard until power-off, saved by a manual save), like any unsaved edit. */
        g_live_dirty = 0u;
        as_zero(g_ram_bits);
    }
}

uint16_t autosave_saved_mask(void) { return (uint16_t)(g_saved_bits[0] & 0xFFFFu); }

void autosave_clear_saved(uint16_t mask) { g_saved_bits[0] &= ~(uint32_t)mask; }

void autosave_saved_bits(uint32_t out[5]) { as_copy(out, g_saved_bits); }

void autosave_set_saved_bits(const uint32_t bits[5]) { as_copy(g_saved_bits, bits); }

void autosave_clear_saved_bits(const uint32_t bits[5]) { as_andnot(g_saved_bits, bits); }

void autosave_host_ping(void) {
    g_ping_tick = g_now;
    g_ping_seen = 1u;
}

int autosave_host_present(void) {
    return g_ping_seen && (uint32_t)(g_now - g_ping_tick) < HOST_TICKS;
}

void autosave_note_edit(uint8_t slot) {
    if (!g_enabled || !g_writable || autosave_host_present()) return;
    if (slot >= (uint8_t)DSP_NUM_SLOTS) return;
    if (g_live_dirty && g_live_slot != slot) autosave_before_switch(g_live_slot);
    g_live_dirty = 1u;
    g_live_slot  = slot;
    g_edit_tick  = g_now;
}

void autosave_before_switch(uint8_t from_slot) {
    if (!g_live_dirty || g_live_slot != from_slot) return;
    dsp_save_edits_to_slot((int)g_live_slot);
    as_set(g_ram_bits, g_live_slot);
    g_live_dirty = 0u;
}

void autosave_discard_live(uint8_t slot) {
    if (g_live_dirty && g_live_slot == slot) {
        g_live_dirty = 0u;
        if (!as_any(g_ram_bits) && g_state == ST_FADING) {
            dsp_set_output_hold(0);
            g_state = ST_IDLE;
        }
    }
}

void autosave_note_saved_on_pedal(uint8_t slot) {
    if (slot >= (uint8_t)DSP_NUM_SLOTS) return;
    if (g_live_dirty && g_live_slot == slot) g_live_dirty = 0u;
    if (!autosave_host_present()) as_set(g_saved_bits, slot);
}

int autosave_tick(float in_peak, float out_peak, int flash_busy) {
    g_now++;
    if (in_peak < QUIET_IN_PEAK && out_peak < QUIET_OUT_PEAK) {
        if (g_quiet_ticks < 0xFFFFFFFFu) g_quiet_ticks++;
    } else {
        g_quiet_ticks = 0u;
    }

    int pending = g_live_dirty || as_any(g_ram_bits);
    if (!pending || !g_enabled || !g_writable || flash_busy) {
        if (g_state == ST_FADING) dsp_set_output_hold(0);
        g_state = ST_IDLE;
        return 0;
    }

    if (g_state == ST_IDLE) {
        if (g_failed && (uint32_t)(g_now - g_fail_tick) < RETRY_TICKS) return 0;
        int host = autosave_host_present();
        int settled = (uint32_t)(g_now - g_edit_tick) >= SETTLE_TICKS && g_quiet_ticks >= QUIET_TICKS;
        if (!host && !settled) return 0;
        dsp_set_output_hold(1);
        g_state = ST_FADING;
        g_fade_ticks = 0u;
        return 0;
    }

    /* ST_FADING: write once the output has reached silence. */
    g_fade_ticks++;
    return (dsp_output_silent() || g_fade_ticks >= FADE_MAX_TICKS) ? 1 : 0;
}

void autosave_abort_hold(void) {
    if (g_state == ST_FADING) dsp_set_output_hold(0);
    g_state = ST_IDLE;
}

void autosave_commit_begin_bits(uint32_t out[5]) {
    if (g_live_dirty) {
        dsp_save_edits_to_slot((int)g_live_slot);
        as_set(g_ram_bits, g_live_slot);
        g_live_dirty = 0u;
    }
    as_copy(g_committing, g_ram_bits);
    as_copy(g_saved_before, g_saved_bits);
    as_or(g_saved_bits, g_committing);
    if (out) as_copy(out, g_committing);
}

uint16_t autosave_commit_begin(void) {
    uint32_t bits[AS_WORDS];
    autosave_commit_begin_bits(bits);
    return (uint16_t)(bits[0] & 0xFFFFu);
}

void autosave_commit_end(int ok) {
    dsp_set_output_hold(0);
    g_state = ST_IDLE;
    if (ok) {
        as_andnot(g_ram_bits, g_committing);
        g_failed = 0u;
    } else {
        as_copy(g_saved_bits, g_saved_before);
        g_failed    = 1u;
        g_fail_tick = g_now;
    }
    as_zero(g_committing);
}
