/* Host unit tests for per-type settings (ptype.c, fw v1.3.55):
 *   sh fw/tests/run_host_tests.sh
 * The pedal owns the type switch (the app, its keys and the MIDI map all call pt_switch_type) and
 * every preset remembers each block's settings per type. The live-state setters, SDRAM and flash
 * are stand-ins here; the type table is the generated one the pedal uses. */
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

#include "../ptype.c"

static int g_fail;
#define CHECK(cond, what) do { if (!(cond)) { printf("FAIL %s:%d %s\n", __FILE__, __LINE__, what); g_fail = 1; } } while (0)

/* ---- stand-ins ---- */
static dsp_state_t g_st;
static eq_ext_cfg_t g_eq_blk[FX_ASSIGNABLE_SLOTS];
static int g_eqs_ready = 1;
static int g_freeze_on, g_freeze_releases, g_tempo_applies;
static uint8_t g_flash[PT_V2_BYTES];
static uint8_t g_legacy_flash[PT_SECTOR_BYTES];
static int g_flash_writes;
static int g_legacy_writes;
static int g_installed = 1;

int qspi_is_openrig_installed(void) { return g_installed; }

dsp_state_t *dsp_state(void) { return &g_st; }
void dsp_set_fx_model(uint8_t block, uint8_t model) {
    uint8_t m = model & 0x7Fu;
    uint8_t prev_cat = fx_effective_cat(block, g_st.fx[block].model);
    uint8_t next_cat = fx_effective_cat(block, m);
    g_st.fx[block].model = m;
    if (prev_cat != next_cat) g_st.fx_out_vol[block] = 0u;
}
void dsp_set_fx_param(uint8_t block, uint8_t pidx, uint8_t val) {
    g_st.fx[block].p[pidx] = val & 0x7Fu;
    if (pidx == 0u) g_st.tempo.div[block] = TEMPO_FREE;
}
void dsp_set_fx_enable(uint8_t block, uint8_t en) { g_st.fx[block].enabled = en ? 1u : 0u; }
void dsp_set_eq_cut(int slot_or_live, uint8_t lo, uint8_t hi) { (void)slot_or_live; g_st.eq_cut.lo_cc = lo; g_st.eq_cut.hi_cc = hi; }
void dsp_set_fx_tone(int slot_or_live, const fx_tone_cfg_t *c) { (void)slot_or_live; g_st.fx_tone = *c; }
int  eqs_ready(void) { return g_eqs_ready; }
void dsp_set_eq_ext(int slot_or_live, const eq_ext_cfg_t *c) {
    (void)slot_or_live;
    g_st.eq_ext = *c;
    for (int i = 0; i < FX_ASSIGNABLE_SLOTS; i++) g_eq_blk[i] = *c;
}
void dsp_set_eq_ext_block(int slot_or_live, int blk, const eq_ext_cfg_t *c) {
    (void)slot_or_live;
    int sidx = (blk >= 0 && blk < FX_NUM_BLOCKS) ? fx_slot_index((uint8_t)blk) : -1;
    if (sidx >= 0 && g_eqs_ready) {
        g_eq_blk[sidx] = *c;
        if (blk == FX_EQ) g_st.eq_ext = *c;
    } else {
        dsp_set_eq_ext(slot_or_live, c);
    }
}
void dsp_get_eq_ext(int slot_or_live, int blk, eq_ext_cfg_t *out) {
    (void)slot_or_live;
    int sidx = (blk >= 0 && blk < FX_NUM_BLOCKS) ? fx_slot_index((uint8_t)blk) : -1;
    *out = (sidx >= 0 && g_eqs_ready) ? g_eq_blk[sidx] : g_st.eq_ext;
}
void dsp_set_cab_mic(int unit, const cab_mic_cfg_t *c) { g_st.cab_mic[unit] = *c; }
int dsp_tempo_apply(void) { g_tempo_applies++; return 0; }
void cab_ir_default_mic(cab_mic_cfg_t *m, int unit) { memset(m, 0, sizeof(*m)); m->mic1_pos = (uint8_t)(20 + unit); m->room_mix = 9u; }
int freeze_is_active(void) { return g_freeze_on; }
void freeze_set_trigger(int pressed) { if (!pressed) { g_freeze_releases++; g_freeze_on = 0; } }
void *sdram_alloc(size_t bytes) { return calloc(1, bytes); }
int qspi_ro_read(uint32_t off, uint8_t *dst, uint32_t len) {
    if (off >= PT_V2_FLASH_OFF && off + len <= PT_V2_FLASH_OFF + PT_V2_BYTES) {
        memcpy(dst, g_flash + (off - PT_V2_FLASH_OFF), len);
        return 1;
    }
    if (off == PT_FLASH_OFF && len <= PT_SECTOR_BYTES) {
        memcpy(dst, g_legacy_flash, len);
        return 1;
    }
    return 0;
}
int qspi_write_sector_verified(uint32_t off, const uint8_t *data, uint32_t len) {
    if (off == PT_FLASH_OFF) { g_legacy_writes++; return 0; }
    if (off < PT_V2_FLASH_OFF || off + len > PT_V2_FLASH_OFF + PT_V2_BYTES || len > PT_SECTOR_BYTES) return 0;
    uint32_t rel = off - PT_V2_FLASH_OFF;
    memset(g_flash + rel, 0xFF, PT_SECTOR_BYTES);
    memcpy(g_flash + rel, data, len);
    g_flash_writes++;
    return 1;
}
uint32_t qspi_crc32_update(uint32_t c, const uint8_t *d, uint32_t n) {
    for (uint32_t i = 0; i < n; i++) {
        c ^= d[i];
        for (int k = 0; k < 8; k++) c = (c >> 1) ^ (0xEDB88320u & (0u - (c & 1u)));
    }
    return c;
}
uint32_t qspi_crc32(const uint8_t *d, uint32_t n) { return ~qspi_crc32_update(0xFFFFFFFFu, d, n); }

/* A preset like the pedal's default chain: every slot its own category, sub-model 0. */
static void fresh(void) {
    memset(&g_st, 0, sizeof(g_st));
    for (uint8_t b = 0; b < FX_NUM_BLOCKS; b++) g_st.fx[b].model = 0u;
    g_st.fx[FX_CAB1].model = 1u;
    g_st.fx[FX_CAB2].model = 2u;
    g_st.fx_tone.dly_hi_cc = g_st.fx_tone.rev_hi_cc = 127u;
    g_st.eq_cut.hi_cc = 127u;
    g_eqs_ready = 1;
    memset(g_eq_blk, 0, sizeof(g_eq_blk));
    g_freeze_on = g_freeze_releases = 0;
    pt_init();
}

static uint8_t model_of(uint8_t cat, uint8_t sub) { return (uint8_t)((cat << 3) | sub); }
static void knobs(uint8_t b, uint8_t a, uint8_t c, uint8_t d, uint8_t e) {
    g_st.fx[b].p[0] = a; g_st.fx[b].p[1] = c; g_st.fx[b].p[2] = d; g_st.fx[b].p[3] = e;
}
static int knobs_are(uint8_t b, const uint8_t want[4]) { return memcmp(g_st.fx[b].p, want, 4) == 0; }

/* ---- tests ---- */

static void a_new_type_starts_from_its_own_defaults_and_the_old_one_is_remembered(void) {
    fresh();
    knobs(FX_REVERB, 11, 22, 33, 44);
    g_st.fx_tone.rev_lo_cc = 40u;
    g_st.fx_tone.rev_hi_cc = 90u;
    uint8_t now = 0;
    CHECK(pt_switch_type(FX_REVERB, 1u, 0u, &now) == PT_OK && now == 1u, "Hall -> Plate switches");
    CHECK(knobs_are(FX_REVERB, TT_FX[FXCAT_REVERB][1].p), "Plate, never played here, starts from Plate's defaults");
    CHECK(g_st.fx_tone.rev_lo_cc == 0u && g_st.fx_tone.rev_hi_cc == 127u, "and from its own wet cuts (off)");
    knobs(FX_REVERB, 5, 6, 7, 8);
    CHECK(pt_switch_type(FX_REVERB, 0u, 0u, &now) == PT_OK, "back to Hall");
    const uint8_t hall[4] = { 11, 22, 33, 44 };
    CHECK(knobs_are(FX_REVERB, hall), "Hall's knobs come back");
    CHECK(g_st.fx_tone.rev_lo_cc == 40u && g_st.fx_tone.rev_hi_cc == 90u, "with Hall's wet cuts");
    CHECK(pt_switch_type(FX_REVERB, 1u, 0u, &now) == PT_OK, "Plate again");
    const uint8_t plate[4] = { 5, 6, 7, 8 };
    CHECK(knobs_are(FX_REVERB, plate), "Plate's own tweaks came back too");
    CHECK(pt_count(PT_SLOT_LIVE) == 1, "only the type not playing is in the memory");
}

static void the_same_type_is_no_switch_and_feedbacker_hold_is_a_mode(void) {
    fresh();
    uint8_t fb = model_of(FXCAT_FEEDBACK, 1u);
    CHECK(pt_switch_type(FX_MOD2, fb, 0u, 0) == PT_OK, "Mod 2 slot becomes a Feedbacker (Octave)");
    knobs(FX_MOD2, 1, 2, 3, 4);
    int before = pt_count(PT_SLOT_LIVE);
    uint8_t now = 0;
    CHECK(pt_switch_type(FX_MOD2, (uint8_t)(fb | 4u), 0u, &now) == PT_SAME, "Hold on is the same type");
    const uint8_t mine[4] = { 1, 2, 3, 4 };
    CHECK(now == (fb | 4u) && g_st.fx[FX_MOD2].model == (fb | 4u) && knobs_are(FX_MOD2, mine), "Hold set, knobs kept");
    CHECK(pt_count(PT_SLOT_LIVE) == before, "nothing remembered for a mode change");
    CHECK(pt_switch_type(FX_MOD2, (uint8_t)(model_of(FXCAT_MOD2, 0u)), 0u, 0) == PT_OK, "back to a phaser");
    CHECK(pt_switch_type(FX_MOD2, (uint8_t)(fb | 4u), 0u, 0) == PT_OK && knobs_are(FX_MOD2, mine),
          "the Feedbacker's memory holds whatever Hold says");
}

static void the_preset_holds_two_delays_reverbs_pitches_mod1s_and_two_rotaries(void) {
    fresh();
    CHECK(pt_switch_type(FX_GATE, model_of(FXCAT_DELAY, 0u), 0u, 0) == PT_OK, "a second delay fits");
    uint8_t before = g_st.fx[FX_COMP].model;
    uint8_t now = 0x55u;
    CHECK(pt_switch_type(FX_COMP, model_of(FXCAT_DELAY, 2u), 0u, &now) == PT_LIMIT, "a third delay is refused");
    CHECK(g_st.fx[FX_COMP].model == before && now == before, "and nothing changed");
    CHECK(pt_switch_type(FX_GATE, model_of(FXCAT_DELAY, 3u), 0u, 0) == PT_OK, "another delay type in a delay slot is fine");
    CHECK(pt_switch_type(FX_MOD2, 5u, 0u, 0) == PT_OK, "one rotary");
    CHECK(pt_switch_type(FX_FILTER, model_of(FXCAT_MOD2, 5u), 0u, 0) == PT_OK, "two rotaries");
    CHECK(pt_switch_type(FX_DRIVE, model_of(FXCAT_MOD2, 5u), 0u, 0) == PT_ROTARY, "a third rotary is refused");
    CHECK(pt_switch_type(FX_DRIVE, model_of(FXCAT_MOD2, 1u), 0u, 0) == PT_OK, "another Mod 2 is fine");
    CHECK(pt_switch_type(FX_DRIVE, model_of(FXCAT_MOD, 0u), 0u, 0) == PT_OK, "a second Mod 1 chorus fits");
    CHECK(pt_switch_type(FX_COMP, model_of(FXCAT_MOD, 1u), 0u, 0) == PT_LIMIT, "a third Mod 1 chorus is refused");
    CHECK(pt_switch_type(FX_COMP, model_of(FXCAT_MOD, FXMOD_MODERN_STEREO), 0u, 0) == PT_OK, "Modern Stereo Widener stacks past 2 choruses");
    CHECK(pt_switch_type(FX_EQ, model_of(FXCAT_MOD, FXMOD_CLASSIC_STEREO), 0u, 0) == PT_OK, "Classic Haas Widener stacks freely");
    CHECK(pt_switch_type(FX_REVERB, model_of(FXCAT_MOD, FXMOD_STEREO_EXPANDER), 0u, 0) == PT_OK, "Stereo Expander stacks freely");
    CHECK(pt_switch_type(FX_COMP, model_of(FXCAT_MOD, 0u), 0u, 0) == PT_LIMIT, "switching stereo expander to chorus still respects 2-chorus cap");
    uint8_t cat_now = 0u;
    CHECK(pt_switch_type(FX_GATE, model_of(FXCAT_MOD, 0u), PT_SW_CATEGORY, &cat_now) == PT_OK &&
              cat_now == model_of(FXCAT_MOD, FXMOD_MODERN_STEREO),
          "category switch to Mod 1 with 2 choruses full lands on Modern Stereo Widener");
    /* On default FX_MOD slot itself, fallback must use canonical 0x05 spelling (and return PT_SAME cleanly). */
    fresh();
    CHECK(pt_switch_type(FX_MOD, model_of(FXCAT_DRIVE, 0u), 0u, 0) == PT_OK, "FX_MOD moves to Drive (Chorus saved in g_pt)");
    CHECK(pt_switch_type(FX_GATE, model_of(FXCAT_MOD, 0u), 0u, 0) == PT_OK, "chorus 1 on FX_GATE");
    CHECK(pt_switch_type(FX_COMP, model_of(FXCAT_MOD, 1u), 0u, 0) == PT_OK, "chorus 2 on FX_COMP");
    cat_now = 0u;
    CHECK(pt_switch_type(FX_MOD, 0u, PT_SW_CATEGORY, &cat_now) == PT_OK &&
              cat_now == (uint8_t)FXMOD_MODERN_STEREO && g_st.fx[FX_MOD].model == (uint8_t)FXMOD_MODERN_STEREO,
          "FX_MOD category fallback uses canonical 0x05 encoding");
    CHECK(pt_switch_type(FX_MOD, 0u, PT_SW_CATEGORY, &cat_now) == PT_SAME &&
              cat_now == (uint8_t)FXMOD_MODERN_STEREO && g_st.fx[FX_MOD].model == (uint8_t)FXMOD_MODERN_STEREO,
          "FX_MOD category re-select returns PT_SAME with canonical 0x05");
    CHECK(pt_switch_type(20u, 0u, 0u, 0) == PT_BAD && pt_switch_type(FX_CAB1, 40u, 0u, 0) == PT_BAD, "no such block / cab");
}

static void a_category_switch_brings_back_the_last_type_of_it(void) {
    fresh();
    CHECK(pt_switch_type(FX_DELAY, 3u, 0u, 0) == PT_OK, "Delay slot: Analog BBD");
    knobs(FX_DELAY, 70, 60, 50, 40);
    g_st.tempo.div[FX_DELAY] = 5u;
    CHECK(pt_switch_type(FX_DELAY, model_of(FXCAT_REVERB, 0u), PT_SW_CATEGORY, 0) == PT_OK, "Delay slot becomes a reverb");
    CHECK(g_st.tempo.div[FX_DELAY] == TEMPO_FREE, "the reverb doesn't keep the delay's beat division");
    uint8_t now = 0;
    CHECK(pt_switch_type(FX_DELAY, model_of(FXCAT_DELAY, 0u), PT_SW_CATEGORY, &now) == PT_OK, "back to a delay");
    const uint8_t mine[4] = { 70, 60, 50, 40 };
    CHECK(fx_sub_model(now) == 3u && knobs_are(FX_DELAY, mine), "Analog BBD with its settings, not Tape");
    CHECK(g_st.tempo.div[FX_DELAY] == 5u, "and its beat division");
    fresh();
    CHECK(pt_switch_type(FX_GATE, model_of(FXCAT_DELAY, 4u), PT_SW_CATEGORY, &now) == PT_OK && fx_sub_model(now) == 4u,
          "no delay played here before: the type asked for");
}

static void settings_two_blocks_share_follow_a_type_only_when_it_is_alone(void) {
    fresh();
    CHECK(pt_switch_type(FX_GATE, model_of(FXCAT_DELAY, 0u), 0u, 0) == PT_OK, "two delays");
    g_st.fx_tone.dly_lo_cc = 33u;
    g_st.fx_tone.flags |= FX_TONE_FLAG_KILL_DRY;
    CHECK(pt_switch_type(FX_DELAY, 2u, 0u, 0) == PT_OK, "one delay changes type");
    CHECK(g_st.fx_tone.dly_lo_cc == 33u && (g_st.fx_tone.flags & FX_TONE_FLAG_KILL_DRY),
          "the cuts and Kill Dry both delays play through stay");
    fresh();
    g_st.fx_tone.dly_lo_cc = 33u;
    CHECK(pt_switch_type(FX_DELAY, 2u, 0u, 0) == PT_OK && g_st.fx_tone.dly_lo_cc == 0u, "a lone delay's cuts follow its type");
    g_st.fx_tone.rev_lo_cc = 77u;
    CHECK(pt_switch_type(FX_DELAY, 1u, 0u, 0) == PT_OK && g_st.fx_tone.rev_lo_cc == 77u, "the reverb's cuts are not the delay's");
}

static void eq_types_keep_their_own_bands_and_cuts(void) {
    fresh();
    CHECK(pt_switch_type(FX_EQ, 4u, 0u, 0) == PT_OK, "EQ: 3-band parametric");
    CHECK(g_st.eq_ext.bands[0].freq_cc == TT_EQ_START[2][0] &&
              g_st.eq_ext.flags == TT_EQ_START[2][31],
          "it starts from the 3-band layout");
    g_st.eq_ext.bands[1].gain_cc = 100u;
    dsp_set_eq_ext_block(-1, FX_EQ, &g_st.eq_ext);
    dsp_set_eq_cut(-1, 12u, 100u);
    g_st.fx_tone.flags |= (uint8_t)(3u << FX_TONE_EQ_LO_SLOPE_SH);
    CHECK(pt_switch_type(FX_EQ, 5u, 0u, 0) == PT_OK, "10-band graphic");
    CHECK(g_st.eq_ext.bands[0].freq_cc == TT_EQ_START[5][0] && g_st.eq_ext.bands[1].gain_cc == 64u, "flat ISO bands");
    CHECK(g_st.eq_cut.lo_cc == 0u && g_st.eq_cut.hi_cc == 127u && ((g_st.fx_tone.flags >> 2) & 15u) == 0u, "its own cuts");
    CHECK(pt_switch_type(FX_EQ, 4u, 0u, 0) == PT_OK, "back to the parametric");
    CHECK(g_st.eq_ext.bands[1].gain_cc == 100u && g_st.eq_cut.lo_cc == 12u && ((g_st.fx_tone.flags >> 2) & 15u) == 3u,
          "its bands, cuts and slope came back");
}

static void two_eq_blocks_keep_independent_bands_across_type_switches(void) {
    fresh();
    CHECK(pt_switch_type(FX_EQ, 5u, 0u, 0) == PT_OK, "block A: 10-band graphic");
    eq_ext_cfg_t eq_a, eq_b, got_a, got_b;
    dsp_get_eq_ext(-1, FX_EQ, &eq_a);
    eq_a.bands[0].gain_cc = 110u;
    dsp_set_eq_ext_block(-1, FX_EQ, &eq_a);

    CHECK(pt_switch_type(FX_MOD, model_of(FXCAT_EQ, 4u), 0u, 0) == PT_OK, "block B: 3-band parametric");
    dsp_get_eq_ext(-1, FX_MOD, &eq_b);
    eq_b.bands[1].gain_cc = 20u;
    dsp_set_eq_ext_block(-1, FX_MOD, &eq_b);

    dsp_get_eq_ext(-1, FX_EQ, &got_a);
    CHECK(got_a.bands[0].gain_cc == 110u, "setting block B leaves block A untouched");

    /* Switch block B away to Drive and back to 3-band parametric */
    CHECK(pt_switch_type(FX_MOD, model_of(FXCAT_DRIVE, 0u), 0u, 0) == PT_OK, "block B -> Drive");
    dsp_get_eq_ext(-1, FX_EQ, &got_a);
    CHECK(got_a.bands[0].gain_cc == 110u, "switching block B away leaves block A untouched");

    CHECK(pt_switch_type(FX_MOD, model_of(FXCAT_EQ, 4u), 0u, 0) == PT_OK, "block B -> 3-band parametric again");
    dsp_get_eq_ext(-1, FX_MOD, &got_b);
    dsp_get_eq_ext(-1, FX_EQ, &got_a);
    CHECK(got_b.bands[1].gain_cc == 20u, "block B's own parametric bands restored");
    CHECK(got_a.bands[0].gain_cc == 110u, "block A still untouched on restore");

    /* Switch block B between two multiband EQ types while block A is also multiband EQ */
    CHECK(pt_switch_type(FX_MOD, model_of(FXCAT_EQ, 6u), 0u, 0) == PT_OK, "block B -> 10-band parametric");
    dsp_get_eq_ext(-1, FX_MOD, &got_b);
    dsp_get_eq_ext(-1, FX_EQ, &got_a);
    CHECK(got_b.bands[1].gain_cc == 64u, "10-band parametric starts at its own defaults");
    CHECK(got_a.bands[0].gain_cc == 110u, "block A untouched when block B switches EQ sub-models");

    CHECK(pt_switch_type(FX_MOD, model_of(FXCAT_EQ, 4u), 0u, 0) == PT_OK, "block B -> back to 3-band parametric");
    dsp_get_eq_ext(-1, FX_MOD, &got_b);
    dsp_get_eq_ext(-1, FX_EQ, &got_a);
    CHECK(got_b.bands[1].gain_cc == 20u && got_a.bands[0].gain_cc == 110u,
          "block B restores 3-band curve while block A stays at 110");

    /* Legacy fallback without eq_store: shared EQ is preserved when two EQ blocks exist */
    fresh();
    g_eqs_ready = 0;
    CHECK(pt_switch_type(FX_MOD, model_of(FXCAT_EQ, 4u), 0u, 0) == PT_OK, "legacy: second EQ");
    g_st.eq_ext.bands[0].gain_cc = 95u;
    CHECK(pt_switch_type(FX_MOD, model_of(FXCAT_EQ, 5u), 0u, 0) == PT_OK, "legacy: switch second EQ");
    CHECK(g_st.eq_ext.bands[0].gain_cc == 95u, "legacy: shared EQ kept when another EQ exists");
}

static void cabs_amps_freeze_and_the_tempo(void) {
    fresh();
    g_st.cab_mic[0].mic1_pos = 99u;
    CHECK(pt_switch_type(FX_CAB1, 5u, 0u, 0) == PT_OK, "cab 1: another built-in cab");
    CHECK(g_st.cab_mic[0].mic1_pos == 20u && knobs_are(FX_CAB1, TT_CAB[5].p), "its own mics and knobs");
    CHECK(pt_switch_type(FX_CAB1, 1u, 0u, 0) == PT_OK && g_st.cab_mic[0].mic1_pos == 99u, "the first cab's mics came back");
    g_st.cab1_ir_long = 1u;
    g_st.fx[FX_CAB2].enabled = 1u;
    CHECK(pt_switch_type(FX_CAB1, CAB_MODEL_CUSTOM, 0u, 0) == PT_OK && !g_st.fx[FX_CAB2].enabled,
          "Cab 1 back on its long IR turns Cab 2 off");
    CHECK(pt_switch_type(FX_NAM1, 3u, 0u, 0) == PT_OK && knobs_are(FX_NAM1, TT_AMP[3].p), "a built-in amp: its defaults");
    CHECK(pt_switch_type(FX_NAM2, 17u, 0u, 0) == PT_BAD, "no amp 17");

    fresh();
    g_freeze_on = 1;
    CHECK(pt_switch_type(FX_PITCH, model_of(FXCAT_FREEZE, 0u), 0u, 0) == PT_OK && g_freeze_releases == 0, "Freeze, Latch");
    g_freeze_on = 1;
    CHECK(pt_switch_type(FX_PITCH, model_of(FXCAT_FREEZE, 1u), 0u, 0) == PT_OK && g_freeze_releases == 1,
          "Momentary lets go of the latched drone");
    int applies = g_tempo_applies;
    CHECK(pt_switch_type(FX_MOD, 2u, 0u, 0) == PT_OK && g_tempo_applies == applies + 1, "synced blocks follow at once");
}

static void the_memory_goes_with_the_preset_save_load_copy_clear(void) {
    fresh();
    memset(g_flash, 0xFF, sizeof(g_flash));
    memset(g_legacy_flash, 0xFF, sizeof(g_legacy_flash));
    g_flash_writes = 0;
    g_legacy_writes = 0;
    g_pt_boot_from_flash = 0u;
    CHECK(pt_save_flash(0u) == 0 && g_flash_writes == 0, "RAM boot refuses ptype flash write");
    g_pt_boot_from_flash = 1u;
    knobs(FX_REVERB, 1, 2, 3, 4);
    CHECK(pt_switch_type(FX_REVERB, 2u, 0u, 0) == PT_OK, "live: Spring, Hall remembered");
    pt_slot_save(3);
    pt_slot_save(149); /* high slot > 15 */
    CHECK(pt_count(3) == 1 && pt_count(149) == 1, "saving slot 3 and 149 keeps them");
    pt_slot_copy(3, 7);
    CHECK(pt_count(7) == 1, "a copied preset has it");
    pt_slot_clear(7);
    CHECK(pt_count(7) == 0, "a cleared one doesn't");
    CHECK(pt_save_flash(0u) && g_flash_writes >= 1 && g_legacy_writes == 0, "written to v2 region only");
    pt_init();
    CHECK(pt_count(3) == 0 && pt_count(149) == 0, "a fresh store is empty");
    pt_load_flash(0);
    CHECK(pt_count(3) == 1 && pt_count(149) == 1, "slot 3 and 149 memory come back from v2 flash");
    CHECK(pt_save_flash(0u) == 0, "pt_load_flash(0) stays RAM-only and refuses write");
    g_pt_boot_from_flash = 1u; /* simulate flash boot for remaining save tests */
    pt_slot_load(3);
    g_st.fx[FX_REVERB].model = 2u;
    CHECK(pt_switch_type(FX_REVERB, 0u, 0u, 0) == PT_OK, "and the preset brings it in");
    const uint8_t hall[4] = { 1, 2, 3, 4 };
    CHECK(knobs_are(FX_REVERB, hall), "Hall's settings after a power cycle");

    /* A slot with unsaved edits keeps what flash holds for it when another one is saved. */
    pt_wire_put(5u, 1, (const uint8_t[]){ FX_GATE, 8u, 6u, 0u, 9, 9, 9, 9, 0 }, 9);
    CHECK(pt_save_flash(0u), "slot 5 saved with a Gate memory");
    pt_slot_clear(5);
    pt_wire_put(5u, 1, (const uint8_t[]){ FX_COMP, 16u, 6u, 0u, 1, 1, 1, 1, 0 }, 9);
    CHECK(pt_save_flash((uint16_t)(1u << 5)), "another save while slot 5 holds a draft");
    pt_init();
    pt_load_flash(0);
    uint8_t out[64];
    int cur = 0;
    int n = pt_wire_get(5u, &cur, out, (int)sizeof(out));
    CHECK(n == 9 && out[0] == FX_GATE, "flash still has slot 5 as saved, not its draft");
    pt_init();
    memset(g_flash, 0xA5, sizeof(g_flash));
    pt_load_flash(0);
    CHECK(pt_count(3) == 0, "a sector that isn't ours reads as no memory");
}

static void the_wire_round_trips_and_refuses_bad_records(void) {
    fresh();
    knobs(FX_DELAY, 10, 20, 30, 40);
    CHECK(pt_switch_type(FX_DELAY, 4u, 0u, 0) == PT_OK, "a delay memory");
    CHECK(pt_switch_type(FX_EQ, 6u, 0u, 0) == PT_OK, "an EQ memory");
    uint8_t buf[300];
    int cur = 0, n = pt_wire_get(PT_SLOT_LIVE, &cur, buf, (int)sizeof(buf));
    CHECK(cur == 2 && n > 0, "both records out");
    int c2 = 0;
    CHECK(pt_wire_get(PT_SLOT_LIVE, &c2, buf, 20) == 0 || c2 == 1, "a small buffer takes whole records only");
    CHECK(pt_wire_put(9u, 1, buf, n) && pt_count(9u) == 2, "they go into slot 9 as they are");
    const uint8_t bad[] = { FX_DELAY, 9u, 3u, 0u, 1, 2 };
    CHECK(!pt_wire_put(9u, 0, bad, (int)sizeof(bad)) && pt_count(9u) == 2, "a record shorter than its mask says is skipped");
    const uint8_t high[] = { FX_DELAY, 9u, 6u, 0u, 1, 2, 3, 0x80, 0 };
    CHECK(!pt_wire_put(9u, 0, high, (int)sizeof(high)), "an 8-bit byte is refused");
    CHECK(pt_wire_put(9u, 1, buf, 0) && pt_count(9u) == 0, "an empty first part clears the slot");
}

static void a_full_store_forgets_the_oldest_saved_memory_first(void) {
    fresh();
    uint8_t rec[3 + 6] = { FX_GATE, 0u, 6u, 0u, 1, 2, 3, 4, 0 };
    for (int i = 0; i < 2000; i++) {
        rec[0] = (uint8_t)(i % 10 == 3 ? 0 : i % 10);
        rec[1] = (uint8_t)(i & 0x7F);
        pt_wire_put((uint8_t)(i % 16), 0, rec, (int)sizeof(rec));
    }
    CHECK(g_pt_used <= PT_RAM_BYTES, "never past the store");
    pt_wire_put(PT_SLOT_LIVE, 1, rec, (int)sizeof(rec));
    for (int i = 0; i < 1000; i++) { rec[1] = (uint8_t)(i & 0x7F); pt_wire_put((uint8_t)(i % 16), 0, rec, (int)sizeof(rec)); }
    CHECK(pt_count(PT_SLOT_LIVE) == 1, "the live preset's memory stays");
    g_pt_boot_from_flash = 1u;
    CHECK(pt_save_flash(0u), "a full store still saves");
    pt_hdr_t h;
    memcpy(&h, g_flash, sizeof(h));
    CHECK(h.magic == PT_V2_MAGIC && h.used <= PT_SECTOR_RECS, "what fits in the sector");
}

static void empty_valid_v2_does_not_resurrect_legacy_v1(void) {
    fresh();
    /* Write a valid legacy v1 record for slot 2 into g_legacy_flash. */
    uint8_t rec[PT_REC_HDR + 6] = { 2u, FX_GATE, 8u, 6u, 0u, 5, 5, 5, 5, 0 };
    pt_hdr_t lh = { PT_MAGIC, (uint16_t)sizeof(rec), 1u, 0u };
    lh.crc32 = pt_crc(&lh, rec);
    memset(g_legacy_flash, 0xFF, sizeof(g_legacy_flash));
    memcpy(g_legacy_flash, &lh, sizeof(lh));
    memcpy(g_legacy_flash + sizeof(lh), rec, sizeof(rec));

    /* Clear v2 flash and confirm migration reads legacy v1 record. */
    memset(g_flash, 0xFF, sizeof(g_flash));
    pt_load_flash(0);
    CHECK(pt_count(2) == 1, "migrates legacy v1 when v2 is absent");

    /* Clear RAM and save an EMPTY valid v2 store (PTV2 with 0 records). */
    pt_slot_clear(2);
    g_pt_boot_from_flash = 1u;
    CHECK(pt_save_flash(0u), "saves empty valid v2 header");

    /* Reload: MUST NOT resurrect legacy v1 record! */
    pt_init();
    pt_load_flash(0);
    CHECK(pt_count(2) == 0, "empty valid v2 does not resurrect legacy v1");
}

static void boot_auth_independent_of_preset_load(void) {
    fresh();
    memset(g_flash, 0xFF, sizeof(g_flash));
    g_flash_writes = 0;
    g_installed = 1;

    /* Without calling pt_load_flash(), pt_set_boot_from_flash(1) authorizes saving ptype. */
    pt_set_boot_from_flash(1);
    knobs(FX_REVERB, 12, 23, 34, 45);
    uint8_t now = 0;
    CHECK(pt_switch_type(FX_REVERB, model_of(fx_effective_cat(FX_REVERB, g_st.fx[FX_REVERB].model), 1), 0, &now) == PT_OK,
          "switch type ok");
    pt_slot_save(0);
    CHECK(pt_save_flash_bits(NULL) == 1, "ptype save allowed when flash-boot auth set directly");
    CHECK(g_flash_writes > 0, "ptype actually wrote v2 flash");

    /* Turning boot auth off must refuse writes. */
    pt_set_boot_from_flash(0);
    CHECK(pt_save_flash_bits(NULL) == 0, "ptype save refused when flash-boot auth cleared");
}

/* v1.4.15 (#158): what an expression pedal makes of a setting besides the knobs */
static void a_controller_sets_what_the_type_has(void) {
    const uint8_t tape = model_of(FXCAT_DRIVE2, 4), sag = model_of(FXCAT_DRIVE2, 5);
    for (uint8_t b = 0; b < FX_NUM_BLOCKS; b++) {
        CHECK(pt_extra_value(b, 0u, MM_EX_OUTPUT_LEVEL, 0u) == 1 && pt_extra_value(b, 0u, MM_EX_OUTPUT_LEVEL, 64u) == 64
                  && pt_extra_value(b, 0u, MM_EX_OUTPUT_LEVEL, 127u) == 127,
              "every block has an Output Level, and its heel is the lowest level, not 'never set' (0 dB)");
    }
    CHECK(pt_extra_value(FX_NUM_BLOCKS, 0u, MM_EX_OUTPUT_LEVEL, 64u) == -1, "no such block");
    CHECK(pt_extra_value(FX_DRIVE, tape, 0u, 0u) == 0 && pt_extra_value(FX_DRIVE, tape, 0u, 127u) == 127, "Tape Hiss from none");
    CHECK(pt_extra_value(FX_DRIVE, tape, 1u, 0u) == 0 && pt_extra_value(FX_DRIVE, tape, 1u, 64u) == 1
              && pt_extra_value(FX_DRIVE, tape, 1u, 127u) == 2,
          "Tape Mode: three choices over the travel");
    CHECK(pt_extra_value(FX_DRIVE, sag, 1u, 0u) == 1, "Sag's Volume Collapse from 0 %, not its default 60 %");
    CHECK(pt_extra_value(FX_DRIVE, 0u, 0u, 64u) == -1, "an Overdrive has none of its own");
    CHECK(pt_extra_value(FX_DELAY, 0u, MM_EX_DUCKING, 9u) == 9 && pt_extra_value(FX_REVERB, 0u, MM_EX_DUCKING, 9u) == -1,
          "only a Delay ducks");
    CHECK(pt_extra_value(FX_DELAY, 0u, 0u, 9u) == -1, "a Delay's own byte 0 is Kill Dry, a switch with its own mapping");
    CHECK(pt_extra_value(FX_NAM1, 3u, 0u, 64u) == -1 && pt_extra_value(FX_REVERB, 0u, 99u, 64u) == -1, "nothing there");
}

static void category_switch_resets_fx_out_vol_while_submodel_switch_keeps_it(void) {
    fresh();
    g_st.fx_out_vol[FX_DELAY] = 90u;
    uint8_t now = 0u;
    CHECK(pt_switch_type(FX_DELAY, 2u, 0u, &now) == PT_OK, "Delay sub-model switch ok");
    CHECK(g_st.fx_out_vol[FX_DELAY] == 90u, "sub-model switch in same category keeps fx_out_vol");
    CHECK(pt_switch_type(FX_DELAY, model_of(FXCAT_COMP, 0u), 0u, &now) == PT_OK, "Delay -> Comp switch ok");
    CHECK(g_st.fx_out_vol[FX_DELAY] == 0u, "category switch clears fx_out_vol to unity (0)");
}

int main(void) {
    a_new_type_starts_from_its_own_defaults_and_the_old_one_is_remembered();
    the_same_type_is_no_switch_and_feedbacker_hold_is_a_mode();
    the_preset_holds_two_delays_reverbs_pitches_mod1s_and_two_rotaries();
    a_category_switch_brings_back_the_last_type_of_it();
    settings_two_blocks_share_follow_a_type_only_when_it_is_alone();
    eq_types_keep_their_own_bands_and_cuts();
    two_eq_blocks_keep_independent_bands_across_type_switches();
    cabs_amps_freeze_and_the_tempo();
    the_memory_goes_with_the_preset_save_load_copy_clear();
    the_wire_round_trips_and_refuses_bad_records();
    a_full_store_forgets_the_oldest_saved_memory_first();
    empty_valid_v2_does_not_resurrect_legacy_v1();
    boot_auth_independent_of_preset_load();
    a_controller_sets_what_the_type_has();
    category_switch_resets_fx_out_vol_while_submodel_switch_keeps_it();
    if (!g_fail) printf("test_ptype: all passed\n");
    return g_fail;
}
