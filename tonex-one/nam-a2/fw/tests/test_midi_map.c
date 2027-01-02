/* Host unit tests for the pedal's MIDI map and the app's SysEx parameter messages (v1.3.46):
 *   sh fw/tests/run_host_tests.sh
 * Since v1.3.46 nothing is built in: a controller does only what is mapped, every matching mapping
 * runs (any channel and the exact channel both fire), and OpenRig sets the knobs, settings and
 * preset through SysEx 0x26 / 0x27, with the pedal reporting back through 0x5D / 0x5E. The app
 * builds and reads the same bytes (crates/pod-midi/src/tonex.rs, tests sysex_params_*). */
#include <stdio.h>
#include <string.h>

#include "../midi_map.h"
#include "../param_sysex.h"

static int g_fail;
#define CHECK(cond, what) do { if (!(cond)) { printf("FAIL %s:%d %s\n", __FILE__, __LINE__, what); g_fail = 1; } } while (0)

static midi_map_msg_t decode(uint8_t cin, uint8_t b0, uint8_t b1, uint8_t b2, int *taken) {
    midi_map_msg_t m;
    memset(&m, 0, sizeof(m));
    *taken = midi_map_decode(cin, b0, b1, b2, &m);
    return m;
}

static void releases_and_presses_decode_the_way_mappings_expect(void) {
    int taken;
    midi_map_msg_t m = decode(0x09u, 0x92u, 60u, 100u, &taken);
    CHECK(taken && m.type == MM_TYPE_NOTE && m.channel == 2u && m.number == 60u && m.value == 100u && m.pressed,
          "Note On is a press on its channel");
    m = decode(0x09u, 0x90u, 60u, 0u, &taken);
    CHECK(taken && m.type == MM_TYPE_NOTE && !m.pressed && m.value == 0u, "Note On velocity 0 is a release");
    m = decode(0x08u, 0x80u, 60u, 64u, &taken);
    CHECK(taken && m.type == MM_TYPE_NOTE && !m.pressed && m.value == 0u,
          "a real Note Off is a release too (latching and hold mappings need it)");
    m = decode(0x0Bu, 0xB0u, 20u, 64u, &taken);
    CHECK(taken && m.type == MM_TYPE_CC && m.pressed, "CC 64 and up is a press");
    m = decode(0x0Bu, 0xB0u, 20u, 63u, &taken);
    CHECK(taken && m.type == MM_TYPE_CC && !m.pressed && m.value == 63u, "CC below 64 is a release");
    m = decode(0x0Cu, 0xC5u, 3u, 0u, &taken);
    CHECK(taken && m.type == MM_TYPE_PC && m.channel == 5u && m.number == 3u && m.pressed && m.value == 127u,
          "a Program Change is a press");
    (void)decode(0x0Eu, 0xE0u, 0u, 64u, &taken);
    CHECK(!taken, "pitch bend isn't for the map");
    (void)decode(0x04u, 0xF0u, 0x7Du, 0x4Eu, &taken);
    CHECK(!taken, "SysEx isn't for the map");
}

static int matches(const midi_map_entry_t *map, uint8_t n, const midi_map_msg_t *m, int *out, int cap) {
    int k = 0;
    for (int i = midi_map_next_match(map, n, m, 0); i >= 0; i = midi_map_next_match(map, n, m, i + 1)) {
        if (k < cap) out[k] = i;
        k++;
    }
    return k;
}

static void every_matching_mapping_runs(void) {
    const midi_map_entry_t map[] = {
        { MM_TYPE_CC, MM_CHANNEL_ANY, 20u, MM_ACT_TOGGLE_TUNER, 0u, 0u },  /* 0: CC 20, any channel */
        { MM_TYPE_CC, 0u, 20u, MM_ACT_TOGGLE_BYPASS, 0u, 0u },             /* 1: CC 20, channel 1 */
        { MM_TYPE_CC, 1u, 20u, MM_ACT_NEXT_SLOT, 0u, 0u },                 /* 2: CC 20, channel 2 */
        { MM_TYPE_NOTE, 0u, 20u, MM_ACT_PREV_SLOT, 0u, 0u },               /* 3: note 20, channel 1 */
        { MM_TYPE_CC, 0u, 20u, MM_ACT_TOGGLE_TRAILS, 0u, 0u },             /* 4: CC 20, channel 1 again */
        { MM_TYPE_PC, MM_CHANNEL_ANY, 0u, MM_ACT_SELECT_SLOT, 0u, 0u },    /* 5: PC 0, any channel */
    };
    const uint8_t n = (uint8_t)(sizeof(map) / sizeof(map[0]));
    int hit[8], taken;

    midi_map_msg_t m = decode(0x0Bu, 0xB0u, 20u, 127u, &taken);
    int k = matches(map, n, &m, hit, 8);
    CHECK(k == 3 && hit[0] == 0 && hit[1] == 1 && hit[2] == 4,
          "CC 20 on channel 1 runs the any-channel mapping and both channel-1 mappings, in map order");

    m = decode(0x0Bu, 0xB1u, 20u, 127u, &taken);
    k = matches(map, n, &m, hit, 8);
    CHECK(k == 2 && hit[0] == 0 && hit[1] == 2, "on channel 2: the any-channel mapping and the channel-2 one");

    m = decode(0x0Bu, 0xB9u, 20u, 127u, &taken);
    k = matches(map, n, &m, hit, 8);
    CHECK(k == 1 && hit[0] == 0, "on channel 10: only the any-channel mapping");

    m = decode(0x09u, 0x90u, 20u, 100u, &taken);
    k = matches(map, n, &m, hit, 8);
    CHECK(k == 1 && hit[0] == 3, "note 20 is not CC 20");

    m = decode(0x0Cu, 0xCFu, 0u, 0u, &taken);
    k = matches(map, n, &m, hit, 8);
    CHECK(k == 1 && hit[0] == 5, "a mapped Program Change answers on any channel");
}

static void nothing_is_built_in(void) {
    int hit[4], taken;
    /* The old chart: CC 14 = gain, CC 19 = bypass, PC 0..15 = presets, live on any controller. */
    midi_map_msg_t m = decode(0x0Bu, 0xB0u, 14u, 100u, &taken);
    CHECK(matches(NULL, 0u, &m, hit, 4) == 0, "an empty map does nothing with CC 14");
    m = decode(0x0Cu, 0xC0u, 3u, 0u, &taken);
    CHECK(matches(NULL, 0u, &m, hit, 4) == 0, "an empty map does nothing with Program Change 3");

    const midi_map_entry_t one[] = { { MM_TYPE_CC, 0u, 64u, MM_ACT_TOGGLE_BYPASS, 0u, 0u } };
    m = decode(0x0Bu, 0xB0u, 19u, 127u, &taken);
    CHECK(matches(one, 1u, &m, hit, 4) == 0, "CC 19 no longer bypasses unless it's mapped");
}

static void the_app_messages_carry_the_old_numbers(void) {
    CHECK(SYSEX_SET_PARAM == 0x26u && SYSEX_SELECT_SLOT == 0x27u, "app -> pedal commands");
    CHECK(SYSEX_REPORT_PARAM == 0x5Du && SYSEX_REPORT_SLOT == 0x5Eu, "pedal -> app reports");
    /* The ids are the old CC numbers, so mappings made with action 7 (MM_ACT_SET_KNOB_CC) keep working. */
    CHECK(PARAM_GAIN == 14 && PARAM_VOLUME == 18 && PARAM_BYPASS == 19 && PARAM_STOMP_MODE == 26, "knob and switch ids");
    CHECK(PARAM_TUNER == 30 && PARAM_FREEZE == 33 && PARAM_PB_FOCUS == 35 && PARAM_KILL_DRY == 36, "setting ids");
    CHECK(PARAM_OUT_USB == 37 && PARAM_OUT_HP == 38 && PARAM_HP_MIX == 41, "output mode ids (v1.3.51)");
    CHECK(PARAM_OUT_PHASE == 47, "output phase invert id (v1.4.37)");
    CHECK(PARAM_OUT_BAL_MONO == 48, "output balanced mono id (v1.4.43)");
    CHECK(PARAM_OUT_LR_SPLIT == 49 && PARAM_OUT_LEVEL_L == 50 && PARAM_OUT_LEVEL_R == 51, "separate global L/R output levels (v1.4.45)");
    CHECK(PARAM_LAST - PARAM_FIRST + 1 == 38, "38 parameters, 14..51");

    uint8_t p[PARAM_REPORT_LEN];
    param_report_sysex(p, PARAM_BYPASS, 127u);
    const uint8_t want_p[PARAM_REPORT_LEN] = { 0xF0, 0x7D, 0x4E, 0x32, 0x5D, 19, 127, 0xF7 };
    CHECK(memcmp(p, want_p, sizeof(p)) == 0, "bypass on, reported as SysEx 0x5D");
    param_report_sysex(p, 0xFFu, 0xFFu);
    CHECK(p[5] == 0x7Fu && p[6] == 0x7Fu && p[7] == 0xF7u, "report bytes stay 7-bit");

    uint8_t s[SLOT_REPORT_LEN];
    slot_report_sysex(s, 9u);
    const uint8_t want_s[SLOT_REPORT_LEN] = { 0xF0, 0x7D, 0x4E, 0x32, 0x5E, 9, 0xF7 };
    CHECK(memcmp(s, want_s, sizeof(s)) == 0, "preset 10 selected on the pedal, reported as SysEx 0x5E");
    slot_report_sysex(s, 0x7Fu);
    CHECK(s[5] == 0x7Fu, "legacy slot report stays 7-bit clean");

    uint8_t se[SLOT_REPORT_MAX_LEN];
    int l0 = slot_report_sysex_ext(se, 0u);
    CHECK(l0 == 7 && se[5] == 0u && se[6] == 0xF7u, "slot 0 uses 7-byte 0x5E");
    int l127 = slot_report_sysex_ext(se, 127u);
    CHECK(l127 == 7 && se[5] == 127u && se[6] == 0xF7u, "slot 127 uses 7-byte 0x5E");
    int l128 = slot_report_sysex_ext(se, 128u);
    CHECK(l128 == 8 && se[5] == 0u && se[6] == 1u && se[7] == 0xF7u, "slot 128 uses 8-byte 0x5E");
    int l149 = slot_report_sysex_ext(se, 149u);
    CHECK(l149 == 8 && se[5] == 21u && se[6] == 1u && se[7] == 0xF7u, "slot 149 uses 8-byte 0x5E");
}

static void one_control_holds_several_functions(void) {
    midi_map_entry_t map[3];
    uint8_t n = 0;
    const midi_map_entry_t tuner = { MM_TYPE_CC, 0u, 20u, MM_ACT_TOGGLE_TUNER, 0u, 0u };
    const midi_map_entry_t bypass = { MM_TYPE_CC, 0u, 20u, MM_ACT_TOGGLE_BYPASS, 0u, 0u };
    midi_map_entry_t bypass_by_value = bypass;
    bypass_by_value.arg1 = 1u;
    CHECK(midi_map_put(map, &n, 3u, &tuner) == 0 && midi_map_put(map, &n, 3u, &bypass) == 1 && n == 2u,
          "a second function on CC 20 is added, not put over the first");
    CHECK(midi_map_put(map, &n, 3u, &bypass_by_value) == 1 && n == 2u && map[1].arg1 == 1u,
          "the same control and function again updates it");
    const midi_map_entry_t preset3 = { MM_TYPE_CC, 0u, 20u, MM_ACT_SELECT_SLOT, 2u, 0u };
    const midi_map_entry_t preset4 = { MM_TYPE_CC, 0u, 20u, MM_ACT_SELECT_SLOT, 3u, 0u };
    CHECK(midi_map_put(map, &n, 3u, &preset3) == 2 && n == 3u, "third");
    CHECK(midi_map_put(map, &n, 3u, &preset4) == -1 && n == 3u, "a full map takes no more");
}

static void alt_learn_moves_only_that_buttons_preset(void) {
    midi_map_entry_t map[3] = {
        { MM_TYPE_NOTE, 0u, 36u, MM_ACT_TOGGLE_TUNER, 0u, 0u },             /* pad 36: tuner */
        { MM_TYPE_NOTE, MM_CHANNEL_ANY, 36u, MM_ACT_SELECT_SLOT, 1u, 0u },  /* pad 36, any channel: preset 2 */
    };
    uint8_t n = 2;
    int added;
    int i = midi_map_learn_slot(map, &n, 3u, MM_TYPE_NOTE, 0u, 36u, 5u, &added);
    CHECK(i == 1 && !added && n == 2u && map[1].arg0 == 5u, "the button's preset mapping now picks preset 6");
    CHECK(map[0].action == MM_ACT_TOGGLE_TUNER, "the tuner on the same pad stays (it used to be overwritten)");
    i = midi_map_learn_slot(map, &n, 3u, MM_TYPE_NOTE, 0u, 37u, 7u, &added);
    CHECK(i == 2 && added && n == 3u && map[2].action == MM_ACT_SELECT_SLOT && map[2].arg0 == 7u && map[2].channel == 0u,
          "a new button gets a new preset mapping on its channel");
    i = midi_map_learn_slot(map, &n, 3u, MM_TYPE_NOTE, 0u, 38u, 7u, &added);
    CHECK(i == -1 && n == 3u, "a full map says so");
}

/* ---- tap or hold ---- */
typedef struct { int n; uint8_t action[16]; uint8_t arg0[16]; uint8_t pressed[16]; uint8_t origin[16]; } runlog_t;
static void log_run(const midi_map_entry_t *e, uint8_t val, int pressed, uint8_t origin, void *ctx) {
    runlog_t *l = (runlog_t *)ctx;
    (void)val;
    if (l->n < 16) {
        l->action[l->n] = e->action;
        l->arg0[l->n] = e->arg0;
        l->pressed[l->n] = (uint8_t)pressed;
        l->origin[l->n] = origin;
    }
    l->n++;
}
#define TAP_ARG1  (MM_PRESS_TAP << MM_ARG1_PRESS_SHIFT)
#define HOLD_ARG1 (MM_PRESS_HOLD << MM_ARG1_PRESS_SHIFT)
static midi_map_msg_t cc(uint8_t ch, uint8_t num, uint8_t val) {
    midi_map_msg_t m = { MM_TYPE_CC, ch, num, val, (uint8_t)(val >= 64u) };
    return m;
}

static void tap_and_hold_on_one_button(void) {
    /* The user's example: a stomp's tap = tap tempo (here Next preset), hold = tuner */
    const midi_map_entry_t map[] = {
        { MM_TYPE_CC, 0u, 80u, MM_ACT_NEXT_SLOT, 0u, TAP_ARG1 },
        { MM_TYPE_CC, 0u, 80u, MM_ACT_TOGGLE_TUNER, 0u, HOLD_ARG1 },
    };
    midi_press_t pr[MIDI_PRESS_MAX];
    memset(pr, 0, sizeof(pr));
    runlog_t l = { 0 };
    midi_map_msg_t down = cc(0u, 80u, 127u), up = cc(0u, 80u, 0u);

    midi_map_dispatch(map, 2u, pr, &down, 1000u, 0u, log_run, &l);
    CHECK(l.n == 0, "a tap / hold button does nothing on the press");
    midi_map_tick(map, 2u, pr, 1000u + MIDI_HOLD_TICKS - 1u, log_run, &l);
    CHECK(l.n == 0, "nothing before 0.6 s");
    midi_map_dispatch(map, 2u, pr, &up, 1000u + 20u, 0u, log_run, &l);
    CHECK(l.n == 1 && l.action[0] == MM_ACT_NEXT_SLOT && l.pressed[0] == 1, "released within 0.6 s: the tap runs, as a press");
    midi_map_tick(map, 2u, pr, 5000u, log_run, &l);
    CHECK(l.n == 1, "the tap ended the timing: no hold afterwards");

    l.n = 0;
    midi_map_dispatch(map, 2u, pr, &down, 2000u, 0u, log_run, &l);
    midi_map_tick(map, 2u, pr, 2000u + MIDI_HOLD_TICKS, log_run, &l);
    CHECK(l.n == 1 && l.action[0] == MM_ACT_TOGGLE_TUNER, "held 0.6 s: the hold runs while still held");
    midi_map_tick(map, 2u, pr, 2000u + 3u * MIDI_HOLD_TICKS, log_run, &l);
    CHECK(l.n == 1, "the hold runs once");
    midi_map_dispatch(map, 2u, pr, &down, 2000u + 100u, 0u, log_run, &l);
    CHECK(l.n == 1, "a repeated press while held doesn't restart it");
    midi_map_dispatch(map, 2u, pr, &up, 2000u + 200u, 0u, log_run, &l);
    CHECK(l.n == 1, "releasing after a hold doesn't tap");
    CHECK(!pr[0].used && !pr[1].used, "nothing left being timed");

    l.n = 0;
    midi_map_msg_t other_ch = cc(1u, 80u, 127u);
    midi_map_dispatch(map, 2u, pr, &other_ch, 3000u, 0u, log_run, &l);
    midi_map_tick(map, 2u, pr, 3000u + MIDI_HOLD_TICKS, log_run, &l);
    CHECK(l.n == 0, "the same CC on another channel isn't this button");
}

/* v1.3.52: tap tempo runs on the pedal. A MIDI Captain-style switch sends 127 then 0 on each step:
 * every step is one tap, on the press (the release counts nothing), and it's a button, not a fader. */
static void tap_tempo_is_a_button_on_the_press(void) {
    const midi_map_entry_t map[] = { { MM_TYPE_CC, 0u, 64u, MM_ACT_TAP_TEMPO, 0u, 0u } };
    CHECK(!midi_map_is_continuous(MM_ACT_TAP_TEMPO), "tap tempo takes presses, not values");
    midi_press_t pr[MIDI_PRESS_MAX];
    memset(pr, 0, sizeof(pr));
    runlog_t l = { 0 };
    midi_map_msg_t down = cc(0u, 64u, 127u), up = cc(0u, 64u, 0u);
    int taps = 0;
    for (uint32_t i = 0; i < 4u; i++) {
        int before = l.n;
        midi_map_dispatch(map, 1u, pr, &down, 1000u + i * 50u, 1u, log_run, &l);
        CHECK(l.n == before + 1 && l.action[l.n - 1] == MM_ACT_TAP_TEMPO && l.pressed[l.n - 1] == 1, "the press taps at once");
        taps++;
        midi_map_dispatch(map, 1u, pr, &up, 1000u + i * 50u + 10u, 1u, log_run, &l);
        for (int k = before + 1; k < l.n; k++) CHECK(l.pressed[k] == 0, "the release is no tap");
    }
    CHECK(taps == 4, "four steps, four taps");
}

static void press_mappings_still_run_at_once(void) {
    const midi_map_entry_t map[] = {
        { MM_TYPE_NOTE, MM_CHANNEL_ANY, 36u, MM_ACT_TOGGLE_BYPASS, 0u, 0u },        /* on press */
        { MM_TYPE_NOTE, 0u, 36u, MM_ACT_TOGGLE_TUNER, 0u, HOLD_ARG1 },              /* hold */
        { MM_TYPE_NOTE, 0u, 36u, MM_ACT_FREEZE_TRIGGER, 0u, HOLD_ARG1 },            /* momentary: ignores tap/hold */
        { MM_TYPE_NOTE, 0u, 36u, MM_ACT_TOGGLE_TRAILS, 0u, MM_ARG1_BY_VALUE | TAP_ARG1 }, /* by value wins */
        { MM_TYPE_CC, 0u, 7u, MM_ACT_SET_FX_PARAM, 2u, 3u },                        /* pidx 3, not a press mode */
        { MM_TYPE_PC, 0u, 4u, MM_ACT_SELECT_SLOT, 4u, TAP_ARG1 },                   /* PC has no release */
    };
    midi_press_t pr[MIDI_PRESS_MAX];
    memset(pr, 0, sizeof(pr));
    runlog_t l = { 0 };
    midi_map_msg_t down = { MM_TYPE_NOTE, 0u, 36u, 100u, 1u }, up = { MM_TYPE_NOTE, 0u, 36u, 0u, 0u };
    midi_map_dispatch(map, 6u, pr, &down, 10u, 1u, log_run, &l);
    CHECK(l.n == 3 && l.action[0] == MM_ACT_TOGGLE_BYPASS && l.action[1] == MM_ACT_FREEZE_TRIGGER
          && l.action[2] == MM_ACT_TOGGLE_TRAILS, "on-press, momentary and by-value mappings run on the press");
    midi_map_tick(map, 6u, pr, 10u + MIDI_HOLD_TICKS, log_run, &l);
    CHECK(l.n == 4 && l.action[3] == MM_ACT_TOGGLE_TUNER && l.origin[3] == 1u,
          "the hold runs later, tagged with where the press came from");
    midi_map_dispatch(map, 6u, pr, &up, 10u + 2u * MIDI_HOLD_TICKS, 1u, log_run, &l);
    CHECK(l.n == 7 && l.pressed[4] == 0 && l.pressed[5] == 0 && l.pressed[6] == 0 && l.action[5] == MM_ACT_FREEZE_TRIGGER,
          "the release still reaches every on-press mapping (momentary and by-value ones use it)");

    l.n = 0;
    midi_map_msg_t knob = cc(0u, 7u, 90u);
    midi_map_dispatch(map, 6u, pr, &knob, 20u, 0u, log_run, &l);
    CHECK(l.n == 1 && l.action[0] == MM_ACT_SET_FX_PARAM, "a knob mapping runs on every value (arg1 is its parameter)");
    midi_map_msg_t pc = { MM_TYPE_PC, 0u, 4u, 127u, 1u };
    midi_map_dispatch(map, 6u, pr, &pc, 30u, 0u, log_run, &l);
    CHECK(l.n == 2 && l.action[1] == MM_ACT_SELECT_SLOT, "a Program Change runs at once even if marked tap");
    CHECK(!pr[0].used && !pr[1].used && !pr[2].used && !pr[3].used, "a PC is never left waiting for a release");
}

static void several_buttons_are_timed_apart(void) {
    const midi_map_entry_t map[] = {
        { MM_TYPE_CC, 0u, 1u, MM_ACT_NEXT_SLOT, 0u, TAP_ARG1 },
        { MM_TYPE_CC, 0u, 2u, MM_ACT_PREV_SLOT, 0u, HOLD_ARG1 },
    };
    midi_press_t pr[MIDI_PRESS_MAX];
    memset(pr, 0, sizeof(pr));
    runlog_t l = { 0 };
    midi_map_msg_t a = cc(0u, 1u, 127u), b = cc(0u, 2u, 127u), a_up = cc(0u, 1u, 0u);
    midi_map_dispatch(map, 2u, pr, &b, 0u, 0u, log_run, &l);
    midi_map_dispatch(map, 2u, pr, &a, 30u, 0u, log_run, &l);
    midi_map_tick(map, 2u, pr, MIDI_HOLD_TICKS, log_run, &l);
    CHECK(l.n == 1 && l.action[0] == MM_ACT_PREV_SLOT, "button 2's hold fires on its own clock");
    midi_map_dispatch(map, 2u, pr, &a_up, 40u, 0u, log_run, &l);
    CHECK(l.n == 2 && l.action[1] == MM_ACT_NEXT_SLOT, "button 1 still taps");
    /* the wrap of the tick counter */
    memset(pr, 0, sizeof(pr)); l.n = 0;
    midi_map_dispatch(map, 2u, pr, &b, 0xFFFFFFF0u, 0u, log_run, &l);
    midi_map_tick(map, 2u, pr, 0xFFFFFFF0u + MIDI_HOLD_TICKS, log_run, &l);
    CHECK(l.n == 1, "holds keep working when the tick counter wraps");
}

static void alt_learn_keeps_tap_or_hold(void) {
    midi_map_entry_t map[4] = {
        { MM_TYPE_CC, 0u, 80u, MM_ACT_SELECT_SLOT, 2u, TAP_ARG1 },
        { MM_TYPE_CC, 0u, 80u, MM_ACT_TOGGLE_TUNER, 0u, HOLD_ARG1 },
    };
    uint8_t n = 2u;
    int added;
    int i = midi_map_learn_slot(map, &n, 4u, MM_TYPE_CC, 0u, 80u, 9u, &added);
    CHECK(i == 0 && !added && map[0].arg0 == 9u && midi_map_press_mode(&map[0]) == MM_PRESS_TAP,
          "ALT learn moves the tapped preset, still on the tap");
    CHECK(midi_map_press_mode(&map[1]) == MM_PRESS_HOLD, "the hold stays");
}

/* USB-MIDI packets of one SysEx message, as a controller sends them: 0x4 for each full 3 bytes,
 * then 0x5 / 0x6 / 0x7 for the last 1..3. Returns the MMC command the parser saw end, or 0. */
static uint8_t feed_sysex(midi_mmc_rx_t *r, const uint8_t *s, int len) {
    uint8_t cmd = 0u;
    int i = 0;
    while (len - i > 3) { cmd |= midi_mmc_feed(r, 0x04u, s[i], s[i + 1], s[i + 2]); i += 3; }
    int left = len - i;
    uint8_t cin = (uint8_t)(0x04u + left);
    cmd |= midi_mmc_feed(r, cin, s[i], left > 1 ? s[i + 1] : 0u, left > 2 ? s[i + 2] : 0u);
    return cmd;
}

static void mmc_transport_buttons_reach_the_map(void) {
    /* A factory-fresh FBV Shortboard MkII: B = Play, C = Stop, D = Rewind, Tap = Fast Forward. */
    const uint8_t cmds[] = { 0x01u, 0x02u, 0x03u, 0x04u, 0x05u, 0x06u, 0x07u, 0x09u };
    const uint8_t ids[] = { 0x7Fu, 0x00u, 0x15u };
    midi_mmc_rx_t r;
    memset(&r, 0, sizeof(r));
    for (unsigned c = 0; c < sizeof(cmds); c++) {
        for (unsigned d = 0; d < sizeof(ids); d++) {
            const uint8_t msg[6] = { 0xF0u, 0x7Fu, ids[d], 0x06u, cmds[c], 0xF7u };
            CHECK(midi_mmc_cmd(msg, 6) == cmds[c], "a whole MMC message gives its command, for any device id");
            CHECK(feed_sysex(&r, msg, 6) == cmds[c], "split into USB-MIDI packets (0x4 then 0x7) too");
        }
    }
    /* Not MMC: OpenRig's own SysEx, MMC with data, a response, too short, a broken message. */
    const uint8_t sdp[9] = { 0xF0u, 0x7Du, 0x4Eu, 0x32u, 0x7Fu, 0x53u, 0x44u, 0x50u, 0xF7u };
    CHECK(midi_mmc_cmd(sdp, 9) == 0u && feed_sysex(&r, sdp, 9) == 0u, "OpenRig's SysEx isn't MMC");
    const uint8_t locate[8] = { 0xF0u, 0x7Fu, 0x7Fu, 0x06u, 0x44u, 0x06u, 0x01u, 0xF7u };
    CHECK(feed_sysex(&r, locate, 8) == 0u, "a command with data (Locate) isn't a button");
    const uint8_t reply[6] = { 0xF0u, 0x7Fu, 0x7Fu, 0x07u, 0x02u, 0xF7u };
    CHECK(feed_sysex(&r, reply, 6) == 0u, "an MMC response (07) isn't a command");
    const uint8_t shrt[5] = { 0xF0u, 0x7Fu, 0x7Fu, 0x06u, 0xF7u };
    CHECK(feed_sysex(&r, shrt, 5) == 0u, "too short");
    const uint8_t longer[12] = { 0xF0u, 0x7Fu, 0x7Fu, 0x06u, 0x02u, 1u, 2u, 3u, 4u, 5u, 6u, 0xF7u };
    CHECK(feed_sysex(&r, longer, 12) == 0u, "longer than 6 bytes");
    (void)midi_mmc_feed(&r, 0x04u, 0xF0u, 0x7Fu, 0x7Fu);
    (void)midi_mmc_byte(&r, 0x90u);                 /* a status byte breaks the SysEx off */
    CHECK(midi_mmc_feed(&r, 0x07u, 0x06u, 0x02u, 0xF7u) == 0u, "a broken message never completes");
    const uint8_t play[6] = { 0xF0u, 0x7Fu, 0x7Fu, 0x06u, 0x02u, 0xF7u };
    CHECK(feed_sysex(&r, play, 6) == 0x02u, "and the next whole one works again");

    /* The map: an MMC entry (any channel, as the app stores it) runs on its command only, at once. */
    const midi_map_entry_t map[] = {
        { MM_TYPE_MMC, MM_CHANNEL_ANY, 0x02u, MM_ACT_SELECT_SLOT, 3u, (uint8_t)(MM_PRESS_HOLD << MM_ARG1_PRESS_SHIFT) },
        { MM_TYPE_PC, MM_CHANNEL_ANY, 0x02u, MM_ACT_TOGGLE_TUNER, 0u, 0u },
        { MM_TYPE_MMC, 5u, 0x01u, MM_ACT_TOGGLE_BYPASS, 0u, 0u },
    };
    midi_map_msg_t m;
    int hit[4];
    midi_map_mmc_msg(0x02u, &m);
    CHECK(m.pressed && m.value == 127u, "an MMC command is a press");
    CHECK(matches(map, 3u, &m, hit, 4) == 1 && hit[0] == 0, "MMC Play is not Program Change 2");
    CHECK(midi_map_press_mode(&map[0]) == MM_PRESS_ANY, "no release, so no hold: it runs at once");
    midi_map_mmc_msg(0x01u, &m);
    CHECK(matches(map, 3u, &m, hit, 4) == 1 && hit[0] == 2, "an MMC entry ignores its channel byte");

    runlog_t log;
    memset(&log, 0, sizeof(log));
    midi_press_t presses[MIDI_PRESS_MAX];
    memset(presses, 0, sizeof(presses));
    midi_map_mmc_msg(0x02u, &m);
    midi_map_dispatch(map, 3u, presses, &m, 100u, 1u, log_run, &log);
    CHECK(log.n == 1 && log.action[0] == MM_ACT_SELECT_SLOT && log.origin[0] == 1u, "dispatch runs it on the press");

    /* ALT + an FBV transport button binds it to the current preset, stored as any channel. */
    midi_map_entry_t learned[4];
    uint8_t count = 0;
    int added;
    int idx = midi_map_learn_slot(learned, &count, 4u, MM_TYPE_MMC, MM_CHANNEL_ANY, 0x05u, 7u, &added);
    CHECK(idx == 0 && added && learned[0].msg_type == MM_TYPE_MMC && learned[0].channel == MM_CHANNEL_ANY
          && learned[0].number == 0x05u && learned[0].arg0 == 7u, "ALT + Rewind selects preset 8");
    idx = midi_map_learn_slot(learned, &count, 4u, MM_TYPE_MMC, MM_CHANNEL_ANY, 0x05u, 2u, &added);
    CHECK(idx == 0 && !added && count == 1u && learned[0].arg0 == 2u, "learning it again moves it");
}

static void only_openrigs_sdp_reboot_reboots(void) {
    const uint8_t sdp[9] = { 0xF0u, 0x7Du, 0x4Eu, 0x32u, 0x7Fu, 0x53u, 0x44u, 0x50u, 0xF7u };
    CHECK(sysex_is_sdp_reboot(sdp, 9), "the message the app and flash tools send");
    uint8_t foreign[9];
    memcpy(foreign, sdp, 9);
    foreign[1] = 0x00u; foreign[2] = 0x20u; foreign[3] = 0x33u;
    CHECK(!sysex_is_sdp_reboot(foreign, 9), "another maker's SysEx with 7F 'SDP' at the same place doesn't");
    const uint8_t play[6] = { 0xF0u, 0x7Fu, 0x7Fu, 0x06u, 0x02u, 0xF7u };
    CHECK(!sysex_is_sdp_reboot(play, 6), "MMC doesn't");
    const uint8_t longer[10] = { 0xF0u, 0x7Du, 0x4Eu, 0x32u, 0x7Fu, 0x53u, 0x44u, 0x50u, 0x00u, 0xF7u };
    CHECK(!sysex_is_sdp_reboot(longer, 10), "only the exact message");
    const uint8_t run[9] = { 0xF0u, 0x7Du, 0x4Eu, 0x32u, 0x7Fu, 0x52u, 0x55u, 0x4Eu, 0xF7u };
    CHECK(!sysex_is_sdp_reboot(run, 9), "RUN isn't SDP");
}

/* v1.3.55: a button that sets a block's type. The same model on two blocks is two mappings. */
static void a_type_button_names_its_block(void) {
    midi_map_entry_t map[4];
    uint8_t n = 0;
    const midi_map_entry_t rev_hall = { MM_TYPE_CC, 0u, 30u, MM_ACT_SET_BLOCK_TYPE, 0u, (uint8_t)(8u << MM_ARG1_BLOCK_SHIFT) };
    const midi_map_entry_t dly_tape = { MM_TYPE_CC, 0u, 30u, MM_ACT_SET_BLOCK_TYPE, 0u, (uint8_t)(7u << MM_ARG1_BLOCK_SHIFT) };
    midi_map_entry_t rev_hall_hold = rev_hall;
    rev_hall_hold.arg1 |= (uint8_t)(MM_PRESS_HOLD << MM_ARG1_PRESS_SHIFT);
    CHECK(midi_map_put(map, &n, 4u, &rev_hall) == 0 && midi_map_put(map, &n, 4u, &dly_tape) == 1 && n == 2u,
          "model 0 on the reverb and model 0 on the delay are two mappings");
    CHECK(MM_ARG1_BLOCK(map[0].arg1) == 8u && MM_ARG1_BLOCK(map[1].arg1) == 7u, "each keeps its block");
    CHECK(midi_map_put(map, &n, 4u, &rev_hall_hold) == 0 && n == 2u && midi_map_press_mode(&map[0]) == MM_PRESS_HOLD,
          "the same block again updates it (here: on hold)");
    CHECK(!midi_map_is_continuous(MM_ACT_SET_BLOCK_TYPE) && midi_map_press_mode(&dly_tape) == MM_PRESS_ANY,
          "a type button takes presses");
}

/* v1.4.15 (#158): Output Level and the other settings besides the knobs. One expression pedal can move
 * several settings of a block: arg1 is part of what such a mapping does, not how. */
static void one_pedal_moves_several_settings_of_a_block(void) {
    midi_map_entry_t map[5];
    uint8_t n = 0;
    const midi_map_entry_t level = { MM_TYPE_CC, 0u, 11u, MM_ACT_SET_FX_EXTRA, 8u, MM_EX_OUTPUT_LEVEL };
    const midi_map_entry_t low = { MM_TYPE_CC, 0u, 11u, MM_ACT_SET_FX_EXTRA, 8u, MM_EX_LOW_CUT };
    const midi_map_entry_t mix = { MM_TYPE_CC, 0u, 11u, MM_ACT_SET_FX_PARAM, 8u, 2u };
    const midi_map_entry_t decay = { MM_TYPE_CC, 0u, 11u, MM_ACT_SET_FX_PARAM, 8u, 0u };
    CHECK(midi_map_put(map, &n, 5u, &level) == 0 && midi_map_put(map, &n, 5u, &low) == 1
              && midi_map_put(map, &n, 5u, &mix) == 2 && midi_map_put(map, &n, 5u, &decay) == 3 && n == 4u,
          "four settings of one reverb on one CC");
    CHECK(midi_map_put(map, &n, 5u, &low) == 1 && midi_map_put(map, &n, 5u, &mix) == 2 && n == 4u,
          "the same setting again updates it");
    for (uint8_t i = 0; i < 4u; i++) {
        CHECK(midi_map_is_continuous(map[i].action) && midi_map_press_mode(&map[i]) == MM_PRESS_ANY,
              "every value counts: the setting's number is no tap or hold");
    }
    const midi_map_entry_t trails = { MM_TYPE_CC, 0u, 11u, MM_ACT_TOGGLE_TRAILS, 0u, 0u };
    midi_map_entry_t trails_hold = trails;
    trails_hold.arg1 = (uint8_t)(MM_PRESS_HOLD << MM_ARG1_PRESS_SHIFT);
    CHECK(midi_map_put(map, &n, 5u, &trails) == 4 && midi_map_put(map, &n, 5u, &trails_hold) == 4 && n == 5u,
          "a button on hold is still that button");
}

/* #42: MM_ACT_FREEZE_TRIGGER with PC / MMC (press-only) vs CC / Note (press + release). */
static uint8_t g_frz_pressed, g_frz_edge, g_frz_frozen;
static int g_frz_flashes;
static void test_freeze_set_trigger(int pressed) {
    uint8_t p = pressed ? 1u : 0u;
    if (p && !g_frz_pressed) g_frz_edge = 1u;
    g_frz_pressed = p;
}
static void test_freeze_latch_step(void) {
    if (g_frz_edge) { g_frz_edge = 0u; g_frz_frozen ^= 1u; }
}
static void test_freeze_run(const midi_map_entry_t *e, uint8_t val, int pressed, uint8_t origin, void *ctx) {
    (void)val; (void)origin; (void)ctx;
    if (e->action == MM_ACT_FREEZE_TRIGGER) {
        if (midi_map_apply_freeze_trigger(e->msg_type, pressed, test_freeze_set_trigger)) g_frz_flashes++;
    }
}

static void freeze_trigger_handles_pc_mmc_and_cc_note(void) {
    const midi_map_entry_t map[] = {
        { MM_TYPE_PC,   MM_CHANNEL_ANY, 10u, MM_ACT_FREEZE_TRIGGER, 0u, 0u },
        { MM_TYPE_MMC,  MM_CHANNEL_ANY, 0x02u, MM_ACT_FREEZE_TRIGGER, 0u, 0u },
        { MM_TYPE_CC,   0u,             33u, MM_ACT_FREEZE_TRIGGER, 0u, 0u },
        { MM_TYPE_NOTE, 0u,             60u, MM_ACT_FREEZE_TRIGGER, 0u, 0u },
    };
    midi_press_t pr[MIDI_PRESS_MAX];
    memset(pr, 0, sizeof(pr));
    g_frz_pressed = g_frz_edge = g_frz_frozen = 0u;
    g_frz_flashes = 0;

    int taken;
    midi_map_msg_t pc = decode(0x0Cu, 0xC0u, 10u, 0u, &taken);
    CHECK(taken && !midi_map_has_release(pc.type), "PC has no release");
    midi_map_dispatch(map, 4u, pr, &pc, 10u, 0u, test_freeze_run, NULL);
    CHECK(!g_frz_pressed && g_frz_edge && g_frz_flashes == 1, "PC 1st press pulses edge without sticking held");
    test_freeze_latch_step();
    CHECK(g_frz_frozen == 1u, "PC 1st press latches freeze ON");

    midi_map_dispatch(map, 4u, pr, &pc, 20u, 0u, test_freeze_run, NULL);
    CHECK(!g_frz_pressed && g_frz_edge && g_frz_flashes == 2, "PC 2nd press fires a new edge");
    test_freeze_latch_step();
    CHECK(g_frz_frozen == 0u, "PC 2nd press latches freeze OFF");

    midi_map_msg_t mmc;
    midi_map_mmc_msg(0x02u, &mmc);
    CHECK(!midi_map_has_release(mmc.type), "MMC has no release");
    midi_map_dispatch(map, 4u, pr, &mmc, 30u, 1u, test_freeze_run, NULL);
    CHECK(!g_frz_pressed && g_frz_edge, "MMC 1st press pulses edge without sticking held");
    test_freeze_latch_step();
    CHECK(g_frz_frozen == 1u, "MMC 1st press latches freeze ON");
    midi_map_dispatch(map, 4u, pr, &mmc, 40u, 1u, test_freeze_run, NULL);
    CHECK(!g_frz_pressed && g_frz_edge, "MMC 2nd press fires a new edge");
    test_freeze_latch_step();
    CHECK(g_frz_frozen == 0u, "MMC 2nd press latches freeze OFF");

    midi_map_msg_t cc_down = cc(0u, 33u, 127u), cc_up = cc(0u, 33u, 0u);
    CHECK(midi_map_has_release(cc_down.type), "CC has press + release");
    midi_map_dispatch(map, 4u, pr, &cc_down, 50u, 0u, test_freeze_run, NULL);
    CHECK(g_frz_pressed == 1u && g_frz_edge == 1u, "CC press holds trigger for Momentary / Feedbacker Hold");
    test_freeze_latch_step();
    midi_map_dispatch(map, 4u, pr, &cc_up, 60u, 0u, test_freeze_run, NULL);
    CHECK(g_frz_pressed == 0u && g_frz_edge == 0u, "CC release clears held trigger without a new edge");

    midi_map_msg_t note_down = decode(0x09u, 0x90u, 60u, 100u, &taken);
    midi_map_msg_t note_up   = decode(0x08u, 0x80u, 60u, 0u, &taken);
    midi_map_dispatch(map, 4u, pr, &note_down, 70u, 0u, test_freeze_run, NULL);
    CHECK(g_frz_pressed == 1u && g_frz_edge == 1u, "Note On holds trigger");
    test_freeze_latch_step();
    midi_map_dispatch(map, 4u, pr, &note_up, 80u, 0u, test_freeze_run, NULL);
    CHECK(g_frz_pressed == 0u && g_frz_edge == 0u, "Note Off releases trigger");
}

static void slot_150_midi_select_and_bank_select(void) {
    midi_map_entry_t e = { MM_TYPE_PC, 0u, 0u, MM_ACT_SELECT_SLOT, 0u, 0u };
    CHECK(midi_map_slot_arg(&e) == 0u, "slot 0");
    e.arg0 = 127u; e.arg1 = 0u;
    CHECK(midi_map_slot_arg(&e) == 127u, "slot 127");
    e.arg0 = 0u; e.arg1 = 1u;
    CHECK(midi_map_slot_arg(&e) == 128u, "slot 128");
    e.arg0 = 21u; e.arg1 = 1u;
    CHECK(midi_map_slot_arg(&e) == 149u, "slot 149");

    midi_map_entry_t map[2];
    uint8_t n = 0u;
    int added = 0;
    CHECK(midi_map_learn_slot(map, &n, 2u, MM_TYPE_CC, 0u, 10u, 149u, &added) == 0 && added == 1,
          "learn stores slot 149");
    CHECK(midi_map_slot_arg(&map[0]) == 149u, "learned slot 149 round-trips");

    midi_bank_state_t bs;
    midi_bank_reset(&bs);
    CHECK(midi_bank_pc_slot(&bs, 0u, 0u) == 0u, "bank 0 pc 0 -> slot 0");
    CHECK(midi_bank_pc_slot(&bs, 0u, 127u) == 127u, "bank 0 pc 127 -> slot 127");
    midi_bank_on_cc(&bs, 0u, 0u, 0u);
    midi_bank_on_cc(&bs, 0u, 32u, 1u);
    CHECK(midi_bank_pc_slot(&bs, 0u, 0u) == 128u, "bank 1 pc 0 -> slot 128");
    CHECK(midi_bank_pc_slot(&bs, 0u, 21u) == 149u, "bank 1 pc 21 -> slot 149");
    CHECK(midi_bank_pc_slot(&bs, 1u, 5u) == 5u, "bank state is per-channel");

    /* Slot 128..149 uses arg1 bit 0 for bit 7 of the slot, NOT MM_ARG1_BY_VALUE. */
    midi_map_entry_t tap_hi = { MM_TYPE_CC, 0u, 12u, MM_ACT_SELECT_SLOT, 0u, (uint8_t)((MM_PRESS_TAP << MM_ARG1_PRESS_SHIFT) | 1u) };
    CHECK(midi_map_slot_arg(&tap_hi) == 128u, "slot arg decodes 128");
    CHECK(midi_map_press_mode(&tap_hi) == MM_PRESS_TAP, "MM_ACT_SELECT_SLOT bit 0 is NOT MM_ARG1_BY_VALUE");
    midi_map_entry_t hold_hi = { MM_TYPE_CC, 0u, 12u, MM_ACT_SELECT_SLOT, 21u, (uint8_t)((MM_PRESS_HOLD << MM_ARG1_PRESS_SHIFT) | 1u) };
    CHECK(midi_map_slot_arg(&hold_hi) == 149u, "slot arg decodes 149");
    CHECK(midi_map_press_mode(&hold_hi) == MM_PRESS_HOLD, "hold mode preserved for slot 149");

    /* Direct Preset + Scene (v1.4.41): slot 0..149 + scene 0..3 + tap/hold preserved */
    midi_map_entry_t ss_a = { MM_TYPE_NOTE, 0u, 36u, MM_ACT_SELECT_SLOT_SCENE, 21u,
                              (uint8_t)(1u | (MM_PRESS_TAP << MM_ARG1_PRESS_SHIFT) | (2u << MM_ARG1_SCENE_SHIFT)) };
    midi_map_entry_t ss_b = { MM_TYPE_NOTE, 0u, 36u, MM_ACT_SELECT_SLOT_SCENE, 21u,
                              (uint8_t)(1u | (MM_PRESS_HOLD << MM_ARG1_PRESS_SHIFT) | (3u << MM_ARG1_SCENE_SHIFT)) };
    midi_map_entry_t ss_c = { MM_TYPE_NOTE, 0u, 36u, MM_ACT_SELECT_SLOT_SCENE, 21u,
                              (uint8_t)(0u | (2u << MM_ARG1_SCENE_SHIFT)) };
    CHECK(midi_map_slot_arg(&ss_a) == 149u && MM_ARG1_SCENE(ss_a.arg1) == 2u, "slot+scene decodes 149 scene 2");
    CHECK(midi_map_press_mode(&ss_a) == MM_PRESS_TAP, "slot+scene preserves tap with slot>=128");
    CHECK(midi_map_press_mode(&ss_b) == MM_PRESS_HOLD, "slot+scene preserves hold with slot>=128");
    CHECK(!midi_map_same_function(&ss_a, &ss_b), "same slot different scene are distinct functions");
    CHECK(!midi_map_same_function(&ss_a, &ss_c), "slot 149 vs slot 21 same scene are distinct functions");
    midi_map_entry_t ss_a2 = ss_a;
    ss_a2.arg1 = (uint8_t)(1u | (2u << MM_ARG1_SCENE_SHIFT));
    CHECK(midi_map_same_function(&ss_a, &ss_a2), "same slot+scene with different press mode is same function");
}

static void log_skip_select(const midi_map_entry_t *e, uint8_t val, int pressed, uint8_t origin, void *ctx) {
    if (e->action == MM_ACT_SELECT_SLOT) return;
    log_run(e, val, pressed, origin, ctx);
}

static void bank_select_still_fires_other_pc_mappings(void) {
    /* Mimic main.c dispatch_midi_map: banked MM_ACT_SELECT_SLOT runs first, then midi_map_dispatch
     * skips only MM_ACT_SELECT_SLOT so any other mapping bound to the same PC still executes. */
    const midi_map_entry_t map[] = {
        { MM_TYPE_PC, 0u, 5u, MM_ACT_SELECT_SLOT, 5u, 0u },
        { MM_TYPE_PC, 0u, 5u, MM_ACT_TOGGLE_TUNER, 0u, 0u },
        { MM_TYPE_PC, MM_CHANNEL_ANY, 5u, MM_ACT_TOGGLE_BYPASS, 0u, 0u },
    };
    midi_bank_state_t bs;
    midi_bank_reset(&bs);
    midi_bank_on_cc(&bs, 0u, 32u, 1u);
    midi_map_msg_t m = { MM_TYPE_PC, 0u, 5u, 127u, 1 };
    CHECK(midi_bank_pc_slot(&bs, 0u, m.number) == 133u, "bank 1 pc 5 -> slot 133");

    runlog_t log;
    memset(&log, 0, sizeof(log));
    midi_press_t presses[MIDI_PRESS_MAX];
    memset(presses, 0, sizeof(presses));
    midi_map_dispatch(map, 3u, presses, &m, 100u, 1u, log_skip_select, &log);
    CHECK(log.n == 2 && log.action[0] == MM_ACT_TOGGLE_TUNER && log.action[1] == MM_ACT_TOGGLE_BYPASS,
          "non-select mappings on the same PC still fire after bank select");

    /* Even when already on slot 133 (same-slot no-op in select_slot_and_notify, #206), bank_fired=1
     * must still suppress the unbanked MM_ACT_SELECT_SLOT(5) so we do not jump back to slot 5. */
    const uint8_t scope[3] = { MM_SCOPE_GLOBAL, MM_SCOPE_GLOBAL, MM_SCOPE_GLOBAL };
    memset(&log, 0, sizeof(log));
    midi_map_dispatch_scoped(map, scope, 3u, 133u, presses, &m, 110u, 1u, log_skip_select, &log);
    CHECK(log.n == 2 && log.action[0] == MM_ACT_TOGGLE_TUNER && log.action[1] == MM_ACT_TOGGLE_BYPASS,
          "same-slot banked PC suppresses unbanked SELECT_SLOT fallback while firing other PC actions");
}

static void scoped_256_entry_shadowing_tap_hold_and_leds(void) {
    /* 1. Scope wire encoding/decoding round-trip (Global 0xFF <-> 0x7F/0x7F; slots 0..149). */
    uint8_t lo = 0u, hi = 0u;
    midi_map_scope_encode(MM_SCOPE_GLOBAL, &lo, &hi);
    CHECK(lo == 0x7Fu && hi == 0x7Fu && midi_map_scope_decode(lo, hi) == MM_SCOPE_GLOBAL, "global scope wire round-trip");
    for (uint8_t s = 0u; s < 150u; s++) {
        midi_map_scope_encode(s, &lo, &hi);
        CHECK(lo < 0x80u && hi < 2u && midi_map_scope_decode(lo, hi) == s, "slot scope wire round-trip");
    }
    CHECK(midi_map_scope_decode(22u, 1u) == MM_SCOPE_GLOBAL, "out-of-range slot 150 clamps to global");

    /* 2. 256-entry capacity + per-preset entries coexisting with Global on same control & function. */
    midi_map_entry_t map[MIDI_MAP_V2_MAX];
    uint8_t scope[MIDI_MAP_V2_MAX];
    uint16_t count = 0u;

    midi_map_entry_t g_drv = { MM_TYPE_CC, 0u, 20u, MM_ACT_TOGGLE_FX, 2u, 0u }; /* Global CC 20 -> Drive */
    midi_map_entry_t p2_rev = { MM_TYPE_CC, 0u, 20u, MM_ACT_TOGGLE_FX, 8u, 0u }; /* Preset 2 CC 20 -> Reverb */
    midi_map_entry_t g_tap = { MM_TYPE_CC, 0u, 21u, MM_ACT_TAP_TEMPO, 0u, (uint8_t)(MM_PRESS_TAP << MM_ARG1_PRESS_SHIFT) };
    midi_map_entry_t g_hold = { MM_TYPE_CC, 0u, 21u, MM_ACT_TOGGLE_TUNER, 0u, (uint8_t)(MM_PRESS_HOLD << MM_ARG1_PRESS_SHIFT) };
    midi_map_entry_t p2_tap = { MM_TYPE_CC, 0u, 21u, MM_ACT_TOGGLE_BYPASS, 0u, (uint8_t)(MM_PRESS_TAP << MM_ARG1_PRESS_SHIFT) };
    midi_map_entry_t p2_hold = { MM_TYPE_CC, 0u, 21u, MM_ACT_NEXT_BANK, 0u, (uint8_t)(MM_PRESS_HOLD << MM_ARG1_PRESS_SHIFT) };

    CHECK(midi_map_put_scoped(map, scope, &count, MIDI_MAP_V2_MAX, &g_drv, MM_SCOPE_GLOBAL) == 0, "put global drive");
    CHECK(midi_map_put_scoped(map, scope, &count, MIDI_MAP_V2_MAX, &p2_rev, 2u) == 1, "put preset 2 reverb");
    CHECK(midi_map_put_scoped(map, scope, &count, MIDI_MAP_V2_MAX, &g_tap, MM_SCOPE_GLOBAL) == 2, "put global tap");
    CHECK(midi_map_put_scoped(map, scope, &count, MIDI_MAP_V2_MAX, &g_hold, MM_SCOPE_GLOBAL) == 3, "put global hold");
    CHECK(midi_map_put_scoped(map, scope, &count, MIDI_MAP_V2_MAX, &p2_tap, 2u) == 4, "put preset 2 tap");
    CHECK(midi_map_put_scoped(map, scope, &count, MIDI_MAP_V2_MAX, &p2_hold, 2u) == 5, "put preset 2 hold");
    CHECK(count == 6u, "6 scoped entries stored");

    /* Updating same control+function in same scope replaces in place, leaving other scope intact. */
    CHECK(midi_map_put_scoped(map, scope, &count, MIDI_MAP_V2_MAX, &p2_rev, 2u) == 1 && count == 6u, "idempotent put in same scope");

    /* 3. Shadowing on Preset 2 vs Global fallback on Preset 0. */
    runlog_t log;
    midi_press_t presses[MIDI_PRESS_MAX];
    memset(&log, 0, sizeof(log));
    memset(presses, 0, sizeof(presses));
    midi_map_msg_t cc20 = { MM_TYPE_CC, 0u, 20u, 127u, 1 };
    midi_map_dispatch_scoped(map, scope, count, 0u, presses, &cc20, 10u, 1u, log_run, &log);
    CHECK(log.n == 1 && log.action[0] == MM_ACT_TOGGLE_FX && log.arg0[0] == 2u, "preset 0 falls back to global Drive");

    memset(&log, 0, sizeof(log));
    midi_map_dispatch_scoped(map, scope, count, 2u, presses, &cc20, 10u, 1u, log_run, &log);
    CHECK(log.n == 1 && log.action[0] == MM_ACT_TOGGLE_FX && log.arg0[0] == 8u, "preset 2 shadows global Drive with Reverb");

    /* 4. LED shadowing: on preset 2, entry 0 (Global) is inactive and entry 1 (Preset 2) is active. */
    CHECK(midi_map_led_entry_active(map, scope, count, 0u, 0u) == 1, "preset 0: global LED active");
    CHECK(midi_map_led_entry_active(map, scope, count, 1u, 0u) == 0, "preset 0: preset 2 LED inactive");
    CHECK(midi_map_led_entry_active(map, scope, count, 0u, 2u) == 0, "preset 2: global LED shadowed");
    CHECK(midi_map_led_entry_active(map, scope, count, 1u, 2u) == 1, "preset 2: preset 2 LED active");

    /* 5. Tap / Hold isolation across preset switch: hold started on Preset 2 cancelled if switched to Preset 0. */
    memset(&log, 0, sizeof(log));
    memset(presses, 0, sizeof(presses));
    midi_map_msg_t cc21_dn = { MM_TYPE_CC, 0u, 21u, 127u, 1 };
    midi_map_msg_t cc21_up = { MM_TYPE_CC, 0u, 21u, 0u, 0 };
    midi_map_dispatch_scoped(map, scope, count, 2u, presses, &cc21_dn, 100u, 1u, log_run, &log);
    midi_map_tick_scoped(map, scope, count, 2u, presses, 160u, log_run, &log);
    CHECK(log.n == 1 && log.action[0] == MM_ACT_NEXT_BANK, "preset 2 hold fires MM_ACT_NEXT_BANK (shadowing global Tuner)");
    midi_map_dispatch_scoped(map, scope, count, 2u, presses, &cc21_up, 170u, 1u, log_run, &log);
    CHECK(log.n == 1, "release after hold fires nothing");

    /* Start hold on Preset 2, then switch to Preset 0 before 0.6 s -> tick clears press, nothing fires. */
    memset(&log, 0, sizeof(log));
    midi_map_dispatch_scoped(map, scope, count, 2u, presses, &cc21_dn, 200u, 1u, log_run, &log);
    midi_map_tick_scoped(map, scope, count, 0u, presses, 265u, log_run, &log);
    midi_map_dispatch_scoped(map, scope, count, 0u, presses, &cc21_up, 270u, 1u, log_run, &log);
    CHECK(log.n == 0, "preset switch mid-hold cancels stale timed press");

    /* Regression: Hold fires on Preset 2 (jumping to Preset 15 which has a non-timed override on CC 21);
     * releasing on Preset 15 MUST clear presses[] so returning to Preset 2 accepts the next press. */
    midi_map_entry_t p15_cc21 = { MM_TYPE_CC, 0u, 21u, MM_ACT_TOGGLE_FX, 7u, 0u };
    CHECK(midi_map_put_scoped(map, scope, &count, MIDI_MAP_V2_MAX, &p15_cc21, 15u) >= 0, "put p15 non-timed cc21");
    memset(&log, 0, sizeof(log));
    midi_map_dispatch_scoped(map, scope, count, 2u, presses, &cc21_dn, 300u, 1u, log_run, &log);
    midi_map_tick_scoped(map, scope, count, 2u, presses, 360u, log_run, &log);
    CHECK(log.n == 1 && log.action[0] == MM_ACT_NEXT_BANK, "hold fired on Preset 2");
    midi_map_dispatch_scoped(map, scope, count, 15u, presses, &cc21_up, 370u, 1u, log_run, &log);
    CHECK(presses[0].used == 0u, "release on non-timed override clears tracked held press");
    memset(&log, 0, sizeof(log));
    midi_map_dispatch_scoped(map, scope, count, 2u, presses, &cc21_dn, 400u, 1u, log_run, &log);
    midi_map_tick_scoped(map, scope, count, 2u, presses, 460u, log_run, &log);
    CHECK(log.n == 1 && log.action[0] == MM_ACT_NEXT_BANK, "returning to Preset 2 fires hold again cleanly");
    midi_map_dispatch_scoped(map, scope, count, 2u, presses, &cc21_up, 470u, 1u, log_run, &log);

    /* 6. Fill all 256 entries cleanly and reject 257th. */
    for (uint16_t k = count; k < MIDI_MAP_V2_MAX; k++) {
        midi_map_entry_t e = { MM_TYPE_NOTE, (uint8_t)(k & 15u), (uint8_t)((k >> 4) & 0x7Fu),
                               MM_ACT_SELECT_BANK, (uint8_t)(k % MM_NUM_BANKS), 0u };
        CHECK(midi_map_put_scoped(map, scope, &count, MIDI_MAP_V2_MAX, &e, (uint8_t)(k % 150u)) == (int)k,
              "fill up to 256 entries");
    }
    CHECK(count == MIDI_MAP_V2_MAX, "table reaches full 256 entries");
    midi_map_entry_t extra = { MM_TYPE_CC, 15u, 127u, MM_ACT_PREV_BANK, 0u, 0u };
    CHECK(midi_map_put_scoped(map, scope, &count, MIDI_MAP_V2_MAX, &extra, MM_SCOPE_GLOBAL) == -1,
          "257th entry rejected when table full");
}

int main(void) {
    slot_150_midi_select_and_bank_select();
    bank_select_still_fires_other_pc_mappings();
    scoped_256_entry_shadowing_tap_hold_and_leds();
    mmc_transport_buttons_reach_the_map();
    only_openrigs_sdp_reboot_reboots();
    tap_and_hold_on_one_button();
    tap_tempo_is_a_button_on_the_press();
    a_type_button_names_its_block();
    one_pedal_moves_several_settings_of_a_block();
    freeze_trigger_handles_pc_mmc_and_cc_note();
    press_mappings_still_run_at_once();
    several_buttons_are_timed_apart();
    alt_learn_keeps_tap_or_hold();
    alt_learn_moves_only_that_buttons_preset();
    one_control_holds_several_functions();
    releases_and_presses_decode_the_way_mappings_expect();
    every_matching_mapping_runs();
    nothing_is_built_in();
    the_app_messages_carry_the_old_numbers();
    if (g_fail) return 1;
    printf("test_midi_map: all passed\n");
    return 0;
}
