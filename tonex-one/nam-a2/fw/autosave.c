#include "autosave.h"
#include "dsp.h"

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
static uint16_t g_saved_mask;    /* auto-saved since OpenRig last took them in */
static uint16_t g_ram_mask;      /* slots whose RAM holds pedal edits not yet in flash */
static uint8_t  g_live_dirty;    /* the active preset has pedal edits not yet in its slot */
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
static uint16_t g_committing;
static uint16_t g_saved_before;

void autosave_init(int writable, int enabled, uint16_t saved_mask) {
    g_writable   = writable ? 1u : 0u;
    g_enabled    = enabled ? 1u : 0u;
    g_saved_mask = saved_mask;
}

int autosave_enabled(void) { return g_enabled; }

void autosave_set_enabled(int enabled) {
    g_enabled = enabled ? 1u : 0u;
    if (!g_enabled) {
        /* Turned off: nothing more is written. Edits already copied into a slot stay in its RAM
         * (heard until power-off, saved by a manual save), like any unsaved edit. */
        g_live_dirty = 0u;
        g_ram_mask   = 0u;
    }
}

uint16_t autosave_saved_mask(void) { return g_saved_mask; }

void autosave_clear_saved(uint16_t mask) { g_saved_mask &= (uint16_t)~mask; }

void autosave_host_ping(void) {
    g_ping_tick = g_now;
    g_ping_seen = 1u;
}

int autosave_host_present(void) {
    return g_ping_seen && (uint32_t)(g_now - g_ping_tick) < HOST_TICKS;
}

void autosave_note_edit(uint8_t slot) {
    if (!g_enabled || !g_writable || autosave_host_present()) return;
    slot &= 0x0Fu;
    if (g_live_dirty && g_live_slot != slot) autosave_before_switch(g_live_slot);
    g_live_dirty = 1u;
    g_live_slot  = slot;
    g_edit_tick  = g_now;
}

void autosave_before_switch(uint8_t from_slot) {
    if (!g_live_dirty || g_live_slot != (from_slot & 0x0Fu)) return;
    dsp_save_edits_to_slot((int)g_live_slot);
    g_ram_mask |= (uint16_t)(1u << g_live_slot);
    g_live_dirty = 0u;
}

void autosave_note_saved_on_pedal(uint8_t slot) {
    slot &= 0x0Fu;
    if (g_live_dirty && g_live_slot == slot) g_live_dirty = 0u;
    if (!autosave_host_present()) g_saved_mask |= (uint16_t)(1u << slot);
}

int autosave_tick(float in_peak, float out_peak) {
    g_now++;
    if (in_peak < QUIET_IN_PEAK && out_peak < QUIET_OUT_PEAK) {
        if (g_quiet_ticks < 0xFFFFFFFFu) g_quiet_ticks++;
    } else {
        g_quiet_ticks = 0u;
    }

    int pending = g_live_dirty || g_ram_mask != 0u;
    if (!pending || !g_enabled || !g_writable) {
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

uint16_t autosave_commit_begin(void) {
    if (g_live_dirty) {
        dsp_save_edits_to_slot((int)g_live_slot);
        g_ram_mask |= (uint16_t)(1u << g_live_slot);
        g_live_dirty = 0u;
    }
    g_committing   = g_ram_mask;
    g_saved_before = g_saved_mask;
    g_saved_mask  |= g_committing;
    return g_committing;
}

void autosave_commit_end(int ok) {
    dsp_set_output_hold(0);
    g_state = ST_IDLE;
    if (ok) {
        g_ram_mask &= (uint16_t)~g_committing;
        g_failed = 0u;
    } else {
        g_saved_mask = g_saved_before;
        g_failed     = 1u;
        g_fail_tick  = g_now;
    }
    g_committing = 0u;
}
