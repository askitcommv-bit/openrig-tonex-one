//! ToneX One NAM A2-Lite hardware manager: auto-connects over USB MIDI, persists PC-managed
//! Setlists (unlimited banks of 16 presets) in `pod_store::data_dir()/tonex_presets.json`,
//! syncs knobs, stomp, freely reorderable 9-block onboard FX chains, and Dual-NAM captures live!

use crate::tonex_audio::{
    self, AudioEndpoint, AudioMonitorConfig, AudioMonitorStatus, DualRigTelemetry,
    TonexAudioBridge,
};
use eframe::egui;
use openrig_core::views::eq_panel::MultiBandEqCfg;
use pod_midi::router::TonexAction;
use pod_midi::tonex::{
    self, default_block_lanes, default_cab_mics, default_fx_blocks, default_fx_params_for_category,
    fx_effective_block, fx_encode_model, fx_is_assignable, fx_sub_model, TonexCabMicCfg,
    TonexEvent, TonexFxBlock, TonexFxState, TonexKnobMap, TonexKnobTarget, TonexMidi, TonexSplitCfg, TonexTelemetry, CC_AB_SLOT_A,
    CC_AB_SLOT_B, CC_BASS, CC_BYPASS, CC_COLOR, CC_GAIN, CC_HP_BOOST, CC_INPUT_TRIM, CC_MID,
    CC_ROUTE, CC_STOMP_MODE, CC_TRAILS, CC_TREBLE, CC_TUNER, CC_TUNER_HOLD, CC_TUNER_MUTE,
    CC_USB_REAMP, CC_VOLUME, CC_VOL_FOLLOW, DEFAULT_CHAIN_ORDER, FX_CAB1, FX_CAB2, FX_COMP,
    FX_DELAY, FX_DRIVE, FX_EQ, FX_FILTER, FX_GATE, FX_MOD, FX_MOD2, FX_NAM1, FX_NAM2,
    FX_NUM_BLOCKS, FX_PITCH, FX_REVERB, NUM_SLOTS,
};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

fn default_chain_order() -> [u8; FX_NUM_BLOCKS] {
    DEFAULT_CHAIN_ORDER
}

fn default_fx_blocks_vec() -> [TonexFxBlock; FX_NUM_BLOCKS] {
    default_fx_blocks()
}

fn default_block_lanes_arr() -> [u8; FX_NUM_BLOCKS] {
    default_block_lanes()
}

fn deserialize_block_lanes<'de, D>(de: D) -> Result<[u8; FX_NUM_BLOCKS], D::Error>
where
    D: serde::Deserializer<'de>,
{
    let raw: Vec<u8> = Deserialize::deserialize(de)?;
    let mut out = default_block_lanes();
    for (i, &ln) in raw.iter().take(FX_NUM_BLOCKS).enumerate() {
        out[i] = ln & 3;
    }
    Ok(out)
}

/// A chain order the app can use: every one of the 14 blocks exactly once.
fn full_chain_order(v: &[u8]) -> Option<[u8; FX_NUM_BLOCKS]> {
    let mut out = DEFAULT_CHAIN_ORDER;
    let mut seen = 0u16;
    if v.len() != FX_NUM_BLOCKS {
        return None;
    }
    for (i, &b) in v.iter().enumerate() {
        if (b as usize) >= FX_NUM_BLOCKS {
            return None;
        }
        out[i] = b;
        seen |= 1u16 << b;
    }
    (seen == (1u16 << FX_NUM_BLOCKS) - 1).then_some(out)
}

/// Deserializes legacy 9-block, v2.0 12-block, or v2.1 14-block `chain_order` seamlessly!
fn deserialize_chain_order<'de, D>(de: D) -> Result<[u8; FX_NUM_BLOCKS], D::Error>
where
    D: serde::Deserializer<'de>,
{
    let raw: Vec<u8> = Deserialize::deserialize(de)?;
    if let Some(out) = full_chain_order(&raw) {
        return Ok(out);
    }
    // Older layouts are migrated, then checked like a current one: a damaged file must never
    // reach the editor, which indexes the blocks by these numbers.
    if raw.len() == 12 {
        // v2.0 12-block order: insert CAB 1 + CAB 2 right after NAM 1!
        let mut v: Vec<u8> = Vec::with_capacity(FX_NUM_BLOCKS);
        for &b in &raw {
            v.push(b);
            if b == FX_NAM1 as u8 {
                v.push(FX_CAB1 as u8);
                v.push(FX_CAB2 as u8);
            }
        }
        if let Some(out) = full_chain_order(&v) {
            return Ok(out);
        }
    }
    if raw.len() == 9 {
        // Legacy v1.x 9-block order: insert Pitch + Filter before Drive, CAB1+CAB2 after NAM1, Mod 2 after Mod 1.
        let mut v: Vec<u8> = Vec::with_capacity(FX_NUM_BLOCKS);
        for &b in &raw {
            if b == FX_DRIVE as u8 {
                v.push(FX_PITCH as u8);
                v.push(FX_FILTER as u8);
            }
            v.push(b);
            if b == FX_NAM1 as u8 {
                v.push(FX_CAB1 as u8);
                v.push(FX_CAB2 as u8);
            }
            if b == FX_MOD as u8 {
                v.push(FX_MOD2 as u8);
            }
        }
        if let Some(out) = full_chain_order(&v) {
            return Ok(out);
        }
    }
    Ok(DEFAULT_CHAIN_ORDER)
}

/// Deserializes legacy 9-block, v2.0 12-block, or v2.1 14-block `fx` arrays seamlessly!
fn deserialize_fx_blocks<'de, D>(de: D) -> Result<[TonexFxBlock; FX_NUM_BLOCKS], D::Error>
where
    D: serde::Deserializer<'de>,
{
    let raw: Vec<TonexFxBlock> = Deserialize::deserialize(de)?;
    let mut out = default_fx_blocks();
    if raw.len() == FX_NUM_BLOCKS || raw.len() == 12 {
        for (i, &b) in raw.iter().enumerate() {
            out[i] = b;
        }
        return Ok(out);
    }
    if raw.len() == 9 {
        for (i, &b) in raw.iter().enumerate() {
            out[i] = b;
        }
        // Migrate legacy v1.x p[3] model encodings into dedicated `model` field
        out[FX_DRIVE].model = if out[FX_DRIVE].p[3] < 43 { 0 } else if out[FX_DRIVE].p[3] < 85 { 1 } else { 2 };
        out[FX_DRIVE].p[3] = 0; // clean blend default
        let old_mod_p3 = out[FX_MOD].p[3];
        if old_mod_p3 < 43 {
            out[FX_MOD].model = 0; // Stereo Chorus
        } else if old_mod_p3 < 85 {
            out[FX_MOD].model = 2; // Classic Flanger
        } else {
            out[FX_MOD].model = 0;
            // Old Tremolo moved to Mod 2 if it was enabled
            if out[FX_MOD].enabled {
                out[FX_MOD].enabled = false;
                out[FX_MOD2].enabled = true;
                out[FX_MOD2].model = 3; // Optical Tremolo
                out[FX_MOD2].p = out[FX_MOD].p;
            }
        }
        out[FX_MOD].p[3] = 24;
        out[FX_DELAY].model = if out[FX_DELAY].p[3] >= 64 { 1 } else { 0 };
        out[FX_DELAY].p[3] = 72;
    }
    Ok(out)
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TonexPreset {
    pub name: String,
    pub capture_path: Option<String>,
    #[serde(default)]
    pub nam2_capture_path: Option<String>,
    #[serde(default)]
    pub nam2_name: String,
    #[serde(default)]
    pub nam1_meta_note: String,
    #[serde(default)]
    pub nam2_meta_note: String,
    #[serde(default)]
    pub cab1_ir_path: Option<String>,
    #[serde(default)]
    pub cab1_ir_name: String,
    #[serde(default)]
    pub cab2_ir_path: Option<String>,
    #[serde(default)]
    pub cab2_ir_name: String,
    /// Cab 1's IR is used at full length (2048 samples; Firmware v1.2.11+). Its second half then
    /// takes the preset's Cab 2 IR on the pedal, so Cab 2 stays off and its IR isn't uploaded.
    #[serde(default)]
    pub cab1_ir_long: bool,
    pub gain: u8,
    pub bass: u8,
    pub mid: u8,
    pub treble: u8,
    pub volume: u8,
    pub color_idx: u8,
    pub route_mode: u8,
    #[serde(default = "default_chain_order", deserialize_with = "deserialize_chain_order")]
    pub chain_order: [u8; FX_NUM_BLOCKS],
    #[serde(default = "default_block_lanes_arr", deserialize_with = "deserialize_block_lanes")]
    pub block_lane: [u8; FX_NUM_BLOCKS],
    #[serde(default)]
    pub split: TonexSplitCfg,
    #[serde(default = "default_cab_mics")]
    pub cab_mics: [TonexCabMicCfg; 2],
    #[serde(default = "MultiBandEqCfg::default_10band")]
    pub eq_ext: MultiBandEqCfg,
    /// This preset's own knob map (used when its knob mode is Custom; kept when it isn't).
    #[serde(default)]
    pub knobs: TonexKnobMap,
    /// Factory / Global / Custom knob assignments; see [`TonexPreset::knob_mode`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub knob_mode: Option<KnobMode>,
    #[serde(default = "default_fx_blocks_vec", deserialize_with = "deserialize_fx_blocks")]
    pub fx: [TonexFxBlock; FX_NUM_BLOCKS],
}

/// A question asked before loading a cab IR or switching Cab 2 on when a long (2048-sample) IR is
/// involved: a long IR runs on Cab 1 and uses Cab 2's memory. Drawn by `views::tonex::show_ir_prompt`.
#[derive(Debug, Clone, PartialEq)]
pub enum IrPrompt {
    /// The picked IR is long (`cab_unit` is the cab it was picked for).
    LongIr { slot: u8, cab_unit: u8, path: String },
    /// Cab 1 plays a long IR and the user tried `then` on Cab 2.
    MemoryFull { slot: u8, then: Cab2Action },
}

#[derive(Debug, Clone, PartialEq)]
pub enum Cab2Action {
    LoadIr(String),
    Enable,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IrPromptChoice {
    /// Load the full IR into Cab 1 (Cab 2 turns off).
    LoadLong,
    /// Load the IR's 1024-sample version into the cab it was picked for.
    LoadShort,
    /// Shorten Cab 1's IR to 1024 samples, then do what was tried on Cab 2.
    ShortenCab1,
    Cancel,
}

/// Which knob assignments a preset uses on the pedal's Main / Bass / Mid / Treble knobs.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum KnobMode {
    /// The knobs' usual jobs (Volume / tone stack; ALT: Amp gain / gate / delay mix / reverb mix).
    #[default]
    Factory,
    /// The shared map every preset set to Global uses.
    Global,
    /// This preset's own map.
    Custom,
}

impl KnobMode {
    pub fn label(self) -> &'static str {
        match self {
            KnobMode::Factory => "Factory",
            KnobMode::Global => "Global",
            KnobMode::Custom => "Custom",
        }
    }

    /// The map the pedal uses for a preset in this mode.
    pub fn resolve(self, custom: TonexKnobMap, global: TonexKnobMap) -> TonexKnobMap {
        match self {
            KnobMode::Factory => TonexKnobMap::default(),
            KnobMode::Global => global,
            KnobMode::Custom => custom,
        }
    }
}

impl TonexPreset {
    /// Presets saved before modes existed (v1.2.22) have none: Custom if they assign a knob.
    pub fn knob_mode(&self) -> KnobMode {
        self.knob_mode.unwrap_or(if self.knobs == TonexKnobMap::default() { KnobMode::Factory } else { KnobMode::Custom })
    }
}

impl Default for TonexPreset {
    fn default() -> Self {
        TonexPreset {
            name: String::new(),
            capture_path: None,
            nam2_capture_path: None,
            nam2_name: String::new(),
            nam1_meta_note: String::new(),
            nam2_meta_note: String::new(),
            cab1_ir_path: None,
            cab1_ir_name: String::new(),
            cab2_ir_path: None,
            cab2_ir_name: String::new(),
            cab1_ir_long: false,
            gain: 64,
            bass: 64,
            mid: 64,
            treble: 64,
            volume: 64,
            color_idx: 0,
            route_mode: 0,
            chain_order: DEFAULT_CHAIN_ORDER,
            block_lane: default_block_lanes(),
            split: TonexSplitCfg::default(),
            cab_mics: default_cab_mics(),
            eq_ext: MultiBandEqCfg::default_10band(),
            knobs: TonexKnobMap::default(),
            knob_mode: None,
            fx: default_fx_blocks(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TonexSetlist {
    pub name: String,
    pub slots: Vec<TonexPreset>,
}

impl TonexSetlist {
    fn default_setlist(name: &str) -> Self {
        let mut slots = vec![TonexPreset::default(); NUM_SLOTS];
        slots[0].name = "Factory A2-Lite".into();
        slots[0].color_idx = 0;

        slots[1].name = "Lead Boost".into();
        slots[1].gain = 92;
        slots[1].bass = 70;
        slots[1].mid = 83;
        slots[1].treble = 79;
        slots[1].color_idx = 2;
        slots[1].fx[FX_GATE].enabled = true;
        slots[1].fx[FX_DRIVE].enabled = true;
        slots[1].fx[FX_DELAY].enabled = true;
        slots[1].fx[FX_REVERB].enabled = true;

        slots[2].name = "Ambient Stereo".into();
        slots[2].gain = 53;
        slots[2].bass = 79;
        slots[2].mid = 53;
        slots[2].treble = 86;
        slots[2].volume = 70;
        slots[2].color_idx = 1;
        slots[2].fx[FX_COMP].enabled = true;
        slots[2].fx[FX_MOD].enabled = true;
        slots[2].fx[FX_DELAY].enabled = true;
        slots[2].fx[FX_REVERB].enabled = true;

        slots[3].name = "Crunch Rhythm".into();
        slots[3].gain = 76;
        slots[3].bass = 74;
        slots[3].mid = 76;
        slots[3].treble = 76;
        slots[3].volume = 66;
        slots[3].color_idx = 3;
        slots[3].fx[FX_GATE].enabled = true;
        slots[3].fx[FX_DRIVE].enabled = true;
        slots[3].fx[FX_DRIVE].model = 1; // Klon Centaur

        TonexSetlist { name: name.into(), slots }
    }
}

fn default_vol_follow() -> bool {
    true
}

fn default_hp_boost_cc() -> u8 {
    0 // 0.0 dB unity default (user can boost up to +12.0 dB)
}

fn default_input_trim_cc() -> u8 {
    64 // 0.0 dB unity default (-15.0 .. +15.0 dB hybrid AK4619VN analog + digital trim)
}

fn default_ab_slot_b() -> u8 {
    1 // Slot 2
}

fn default_ext_count() -> u8 {
    4 // A/B/C/D
}

fn default_ext_led_mode() -> u8 {
    1 // 1-of-4 + Bank Color (4/bank)
}

fn default_ext_bank_colors() -> [u8; 4] {
    [0, 2, 1, 3] // Green, Red, Blue, Yellow
}

fn default_ext_slots() -> [u8; NUM_SLOTS] {
    [0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15]
}

#[derive(Debug, Clone)]
pub struct DuplicateDraft {
    pub src_slot: u8,
    pub dst_setlist: usize,
    pub name: String,
}

/// What the active preset changed compared with its saved copy, per part of the rig: drives the
/// unsaved markers on the rig screen (red names with `*`, red setting labels, saved ticks).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct UnsavedChanges {
    /// Per block: the saved block, when its on/off, type or a setting differs.
    pub fx: [Option<TonexFxBlock>; FX_NUM_BLOCKS],
    /// Per block: moved to another place in the chain or another lane.
    pub moved: [bool; FX_NUM_BLOCKS],
    /// Saved master volume, when it differs (and the volume doesn't follow the knob).
    pub volume: Option<u8>,
    pub color_idx: Option<u8>,
    pub route_mode: Option<u8>,
    /// Saved split / merge settings, when they differ.
    pub split: Option<TonexSplitCfg>,
    /// Per cab block (Cab 1, Cab 2): mic setup differs.
    pub cab_mics: [bool; 2],
    /// The multi-band EQ's bands or cuts differ.
    pub eq_ext: bool,
    /// The pedal-knob assignments (or their Factory / Global / Custom mode) differ.
    pub knobs: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct SavedSnapshot {
    slot: u8,
    gain: u8,
    bass: u8,
    mid: u8,
    treble: u8,
    volume: u8,
    color_idx: u8,
    route_mode: u8,
    chain_order: [u8; FX_NUM_BLOCKS],
    block_lane: [u8; FX_NUM_BLOCKS],
    split: TonexSplitCfg,
    cab_mics: [TonexCabMicCfg; 2],
    eq_ext: MultiBandEqCfg,
    knobs: TonexKnobMap,
    knob_mode: KnobMode,
    fx: [TonexFxBlock; FX_NUM_BLOCKS],
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct PresetBank {
    #[serde(default)]
    slots: Vec<TonexPreset>,
    #[serde(default)]
    setlists: Vec<TonexSetlist>,
    #[serde(default)]
    active_setlist: usize,
    /// Which setlist index was last pushed/synced to the connected ToneX One pedal (`None` if unknown).
    #[serde(default)]
    pedal_setlist: Option<usize>,
    #[serde(default)]
    audio: AudioMonitorConfig,
    #[serde(default = "default_vol_follow")]
    vol_follow_knob: bool,
    #[serde(default = "default_hp_boost_cc")]
    hp_boost_cc: u8,
    #[serde(default = "default_input_trim_cc")]
    input_trim_cc: u8,
    #[serde(default)]
    stomp_mode: u8,
    #[serde(default)]
    ab_slot_a: u8,
    #[serde(default = "default_ab_slot_b")]
    ab_slot_b: u8,
    #[serde(default = "default_ext_count")]
    ext_count: u8,
    #[serde(default = "default_ext_led_mode")]
    ext_led_mode: u8,
    #[serde(default = "default_ext_bank_colors")]
    ext_bank_colors: [u8; 4],
    #[serde(default = "default_ext_slots")]
    ext_slots: [u8; NUM_SLOTS],
    #[serde(default = "default_vol_follow")]
    trails_enabled: bool,
    #[serde(default = "default_vol_follow")]
    tuner_hold_enabled: bool,
    #[serde(default = "default_vol_follow")]
    tuner_mute: bool,
    #[serde(default = "default_vol_follow")]
    auto_level_nam: bool,
    #[serde(default)]
    artist_setlist_seeded: bool,
    /// Knob map shared by presets whose knob mode is Global.
    #[serde(default)]
    global_knobs: TonexKnobMap,
}

impl PresetBank {
    fn default_bank() -> Self {
        PresetBank {
            slots: Vec::new(),
            setlists: vec![
                TonexSetlist::default_setlist("Main Setlist"),
                crate::tonex_artists::showcase_setlist(),
            ],
            active_setlist: 0,
            pedal_setlist: None,
            audio: AudioMonitorConfig::default(),
            vol_follow_knob: default_vol_follow(),
            hp_boost_cc: default_hp_boost_cc(),
            input_trim_cc: default_input_trim_cc(),
            stomp_mode: 0,
            ab_slot_a: 0,
            ab_slot_b: default_ab_slot_b(),
            ext_count: default_ext_count(),
            ext_led_mode: default_ext_led_mode(),
            ext_bank_colors: default_ext_bank_colors(),
            ext_slots: default_ext_slots(),
            trails_enabled: true,
            tuner_hold_enabled: true,
            tuner_mute: true,
            auto_level_nam: true,
            artist_setlist_seeded: true,
            global_knobs: TonexKnobMap::default(),
        }
    }

    fn normalize(mut self) -> Self {
        if self.setlists.is_empty() {
            if self.slots.len() == NUM_SLOTS {
                self.setlists.push(TonexSetlist { name: "Main Setlist".into(), slots: std::mem::take(&mut self.slots) });
            } else {
                self.setlists.push(TonexSetlist::default_setlist("Main Setlist"));
            }
        }
        if !self.artist_setlist_seeded {
            let has_showcase = self
                .setlists
                .iter()
                .any(|s| s.name.eq_ignore_ascii_case(crate::tonex_artists::SHOWCASE_SETLIST_NAME));
            if !has_showcase {
                self.setlists.push(crate::tonex_artists::showcase_setlist());
            }
            self.artist_setlist_seeded = true;
        }
        for sl in &mut self.setlists {
            sl.slots.resize_with(NUM_SLOTS, TonexPreset::default);
        }
        if self.active_setlist >= self.setlists.len() {
            self.active_setlist = 0;
        }
        if self.pedal_setlist.is_some_and(|i| i >= self.setlists.len()) {
            self.pedal_setlist = None;
        }
        self
    }
}

pub enum TonexIntent {
    Reconnect,
    SelectSlot(u8),
    SelectSetlist(usize),
    NewSetlist,
    RenameSetlist { idx: usize, name: String },
    DeleteSetlist(usize),
    SetCc { cc: u8, value: u8 },
    ToggleBypass,
    RenameSlot { slot: u8, name: String },
    SaveSlot(u8),
    RevertSlot(u8),
    /// Auto-save of edits made on the pedal on / off (Firmware v1.3.6+).
    SetAutosave(bool),
    OpenDuplicateModal(u8),
    DuplicateSlot { src_slot: u8, dst_setlist: usize, dst_slot: u8, name: String },
    SwapSlots { a: u8, b: u8 },
    SetExtStompCfg { count: u8, led_mode: u8, bank_colors: [u8; 4], slots: [u8; NUM_SLOTS] },
    PickCaptureFile { slot: u8, nam_unit: u8 },
    UploadCaptureFile { slot: u8, nam_unit: u8, path: String },
    ClearNam2(u8),
    PickIrFile { slot: u8, cab_unit: u8 },
    ClearIr { slot: u8, cab_unit: u8 },
    SetAutoLevelNam(bool),
    BrowseTone3000 { slot: u8, nam_unit: u8 },
    SelectNode(TonexSelection),
    SetFxEnable { block: usize, enabled: bool },
    SetFxModel { block: usize, model: u8 },
    SetFxParam { block: usize, pidx: usize, value: u8 },
    MoveFxBlockTo { block: usize, to_pos: usize },
    SetSplitCfg(TonexSplitCfg),
    SetCabMic { unit: usize, cfg: TonexCabMicCfg },
    SetEqExt(MultiBandEqCfg),
    /// Reassign a pedal knob on the active preset: `layer` 0 = Main / 1 = ALT, `knob` 0..2 =
    /// Bass / Mid / Treble; `None` puts it back on its built-in job.
    SetKnob { layer: usize, knob: usize, target: Option<TonexKnobTarget> },
    /// Which knob map the active preset uses.
    SetKnobMode(KnobMode),
    /// Answer to the pending [`IrPrompt`].
    IrPromptAnswer(IrPromptChoice),
    /// Answer to the "two delays on: each up to 217 ms" prompt: true = shorten and go ahead.
    DelayCapAnswer(bool),
    SetBlockLane { block: usize, lane: u8 },
    MoveBlockToLane { block: usize, lane: u8, target_pos: Option<usize> },
    ApplyFxPreset { block: usize, model: u8, p: [u8; 4] },
    SaveFxFavorite { block: usize, name: String },
    DeleteFxFavorite { block: usize, name: String },
    ToggleAbCompare,
    ClearAbCompare,
    TapTempo,
    SetBpm(f32),
    SetTempoSync { block: usize, subdiv: TempoSubdiv },
    PushAllSaved,
    RebootToSdp,
    SetAudioConfig(AudioMonitorConfig),
    RefreshAudioDevices,
    // PC DI Riff Looper (INPUT · STAGE 0)
    DiLoopToggleRecord,
    DiLoopTogglePlay,
    DiLoopStop,
    DiLoopClear,
    DiLoopSetAutoStart(bool),
    DiLoopSetTrim { start: f32, end: f32 },
    DiLoopSetGainDb(f32),
    /// The OS volume slider of the ToneX One's output, 0.0 ..= 1.0 (also unmutes).
    DiLoopSetOsVolume(f32),
    DiLoopSaveAs(String),
    DiLoopLoadPath(PathBuf),
    DiLoopImportWav,
    DiLoopDeleteSaved(PathBuf),
    // Portable Export / Import (with embedded .nam & .wav IR assets!)
    ExportPreset(u8),
    ImportPreset(u8),
    ExportSetlist,
    ImportSetlist,
    ExportFullBackup,
    ImportFullBackup,
    LoadArtistSetlist,
    // Signal-flow FX clipboard & dynamic block type assignment (FW v1.2.6+)
    CopyFxBlock(usize),
    PasteFxBlock(usize),
    SetBlockCategory { block: usize, target_cat_block: usize },
}

/// Human-readable title for a canonical FX block category.
/// What waits on the "two delays on: each up to 217 ms" prompt.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DelayCapPending {
    /// turn this block on
    Enable(usize),
    /// turn this block into a delay
    Category { block: usize },
}

/// Two delays on wouldn't fit in the pedal's 435 ms of delay memory: these would be shortened
/// (block, set time in ms, new Time p0). Asked first.
#[derive(Debug, Clone, PartialEq)]
pub struct DelayCapPrompt {
    pub pending: DelayCapPending,
    pub long: Vec<(usize, f32, u8)>,
}

pub fn block_category_title(eff_blk: usize) -> &'static str {
    match eff_blk {
        FX_GATE => "Noise Gate",
        FX_COMP => "Compressor",
        FX_PITCH => "Pitch / Octave",
        FX_FILTER => "Filter / Wah",
        FX_DRIVE => "Drive / Fuzz",
        FX_NAM1 => "Amp / NAM 1",
        FX_NAM2 => "Amp / NAM 2",
        FX_CAB1 => "Cabinet & Mics 1",
        FX_CAB2 => "Cabinet & Mics 2",
        FX_EQ => "Tone Stack EQ",
        FX_MOD => "Modulation 1 (Chorus/Flanger)",
        FX_MOD2 => "Modulation 2 (Phaser/Trem)",
        FX_DELAY => "Stereo Delay",
        FX_REVERB => "Stereo Reverb",
        _ => "FX Block",
    }
}

/// In-memory clipboard holding a copied signal-flow block (effect type + all settings + assets)
/// so the user can right-click Copy on one preset and Paste onto any compatible slot on another.
#[derive(Debug, Clone)]
pub struct CopiedFxBlock {
    pub src_block: usize,
    pub eff_block: usize,
    pub label: String,
    pub fx: TonexFxBlock,
    pub cab_mic: Option<TonexCabMicCfg>,
    pub eq_ext: Option<MultiBandEqCfg>,
    pub capture_path: Option<String>,
    pub capture_name: String,
    pub meta_note: String,
    pub ir_path: Option<String>,
    pub ir_name: String,
    pub tempo_sync: Option<TempoSubdiv>,
}

impl CopiedFxBlock {
    /// True if this copied block can be pasted onto destination slot `dst_block`.
    pub fn can_paste_onto(&self, dst_block: usize) -> bool {
        if dst_block >= FX_NUM_BLOCKS {
            return false;
        }
        match (self.src_block, dst_block) {
            (FX_NAM1 | FX_NAM2, FX_NAM1 | FX_NAM2) => true,
            (FX_CAB1 | FX_CAB2, FX_CAB1 | FX_CAB2) => true,
            (s, d) if fx_is_assignable(s) && fx_is_assignable(d) => true,
            _ => false,
        }
    }
}

/// What the rig screen has selected (IN, a block, the split/merge nodes, OUT): the shared
/// OpenRig node type, so the core signal-flow and inspector views can be used as they are.
pub use openrig_core::rig::NodeId as TonexSelection;
/// Which inspector cards are listed (shared with every OpenRig app).
pub use openrig_core::rig::InspectorFilter;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum TempoSubdiv {
    #[default]
    Free,
    Quarter,    // 1/4
    Dotted8th,  // 1/8d
    Eighth,     // 1/8
    Triplet8th, // 1/8t
    Half,       // 1/2
}

impl TempoSubdiv {
    pub fn label(self) -> &'static str {
        match self {
            TempoSubdiv::Free => "Free",
            TempoSubdiv::Quarter => "1/4",
            TempoSubdiv::Dotted8th => "1/8d",
            TempoSubdiv::Eighth => "1/8",
            TempoSubdiv::Triplet8th => "1/8t",
            TempoSubdiv::Half => "1/2",
        }
    }

    /// Delay period in milliseconds at `bpm`.
    pub fn delay_ms(self, bpm: f32) -> f32 {
        let q = 60_000.0 / bpm.clamp(40.0, 240.0);
        match self {
            TempoSubdiv::Free => q,
            TempoSubdiv::Quarter => q,
            TempoSubdiv::Dotted8th => q * 0.75,
            TempoSubdiv::Eighth => q * 0.5,
            TempoSubdiv::Triplet8th => q / 3.0,
            TempoSubdiv::Half => q * 2.0,
        }
    }

    /// LFO frequency in Hz at `bpm`.
    pub fn lfo_hz(self, bpm: f32) -> f32 {
        let bps = bpm.clamp(40.0, 240.0) / 60.0;
        match self {
            TempoSubdiv::Free => bps,
            TempoSubdiv::Half => bps * 0.5,
            TempoSubdiv::Quarter => bps,
            TempoSubdiv::Dotted8th => bps * (4.0 / 3.0),
            TempoSubdiv::Eighth => bps * 2.0,
            TempoSubdiv::Triplet8th => bps * 3.0,
        }
    }
}

pub struct AbCompareState {
    /// Other side's snapshot (when viewing A, holds B; when viewing B, holds A).
    other: SavedSnapshot,
    /// `false` = listening to A (live edit), `true` = listening to B (reference snapshot).
    pub listening_b: bool,
}

/// Progress of reading the pedal's MIDI table back (see [`TonexManager::check_pedal_map`]).
struct MapReadback {
    next: u8,
    count: Option<u8>,
    learned: Vec<tonex::PedalMapEntry>,
    asked: Instant,
    done: bool,
}

pub enum PedalMapCheck {
    /// Still reading: don't sync yet.
    Wait,
    /// Mappings made on the pedal, to take into the app before syncing (often none).
    Ready(Vec<pod_midi::map::Mapping>),
}

pub struct TonexManager {
    ctx: egui::Context,
    device: Option<TonexMidi>,
    /// Non-blocking background USB-MIDI connect probe so WinMM `midiInOpen`/`midiOutOpen`
    /// can never freeze the UI thread if ToneX One's USB driver is wedged.
    connect_probe: Option<std::sync::mpsc::Receiver<Result<TonexMidi, String>>>,
    last_probe: Instant,
    last_ping: Instant,
    bank_path: PathBuf,
    audio_bridge: TonexAudioBridge,
    pub audio: AudioMonitorConfig,
    pub output_devices: Vec<AudioEndpoint>,
    pub input_devices: Vec<AudioEndpoint>,
    pub setlists: Vec<TonexSetlist>,
    pub active_setlist: usize,
    /// Which setlist index is currently loaded on the connected pedal (`None` if unknown).
    pub pedal_setlist: Option<usize>,
    /// Slot selected in the UI (0..15) for editing / loading captures.
    pub selected_slot: u8,
    /// Slot currently playing on the ToneX One hardware DSP (0..15).
    pub active_slot: u8,
    pub valid_mask: u16,
    pub cpu_pct: u8,
    pub fw_ver: Option<(u8, u8, u8)>,
    /// The running firmware was started from flash (installed) or loaded into RAM; `None` when
    /// unknown (firmware before v1.2.13).
    pub fw_from_flash: Option<bool>,
    /// The installed (flash) firmware compared with the running one: known when the running one
    /// started from flash, else asked once per connection (firmware v1.2.14+).
    pub fw_installed: Option<tonex::InstalledFirmware>,
    fw_installed_asked: bool,
    pub gain: u8,
    pub bass: u8,
    pub mid: u8,
    pub treble: u8,
    pub volume: u8,
    pub bypass: bool,
    pub route_mode: u8,
    pub color_idx: u8,
    pub vol_follow_knob: bool,
    pub hp_boost_cc: u8,
    pub input_trim_cc: u8,
    pub stomp_mode: u8,
    pub ab_slot_a: u8,
    pub ab_slot_b: u8,
    pub ext_count: u8,
    pub ext_led_mode: u8,
    pub ext_bank_colors: [u8; 4],
    pub ext_slots: [u8; NUM_SLOTS],
    pub trails_enabled: bool,
    pub tuner_hold_enabled: bool,
    pub tuner_mute: bool,
    pub tuner_active: bool,
    pub tuner_locked: bool,
    pub tuner_note: u8,
    pub tuner_cents: i8,
    pub dup_modal: Option<DuplicateDraft>,
    /// Inline preset rename state in the sidebar: `(slot, draft_text, just_opened)`.
    pub renaming_slot: Option<(u8, String, bool)>,
    pub nam1_ready: bool,
    pub nam2_ready: bool,
    pub cab1_ir_ready: bool,
    pub cab2_ir_ready: bool,
    pub auto_level_nam: bool,
    pub chain_order: [u8; FX_NUM_BLOCKS],
    pub block_lane: [u8; FX_NUM_BLOCKS],
    pub split: TonexSplitCfg,
    pub cab_mics: [TonexCabMicCfg; 2],
    pub eq_ext: MultiBandEqCfg,
    /// The active preset's own knob map, and which map it uses (Factory / Global / Custom).
    pub knobs: TonexKnobMap,
    pub knob_mode: KnobMode,
    /// The shared map for presets set to Global (an app setting, saved with the bank).
    pub global_knobs: TonexKnobMap,
    pub show_knob_drawer: bool,
    /// Pending long-IR question (see [`IrPrompt`]).
    pub ir_prompt: Option<IrPrompt>,
    /// Slots whose pedal RAM holds unsaved edits written by the app (bit per slot; marked on the
    /// pedal too, so its flash saves keep their saved copies).
    draft_on_pedal: u16,

    pub fx: [TonexFxBlock; FX_NUM_BLOCKS],
    pub selected_node: TonexSelection,
    pub scroll_to_node: bool,
    pub inspector_filter: InspectorFilter,
    pub show_hardware_drawer: bool,
    #[allow(dead_code)]
    pub show_pc_audio: bool,
    pub di_looper: crate::di_looper::DiLooper,
    pub di_save_name: String,
    di_pre_rec_route: Option<u8>,
    pub fx_favorites: crate::fx_favorites::FxFavorites,
    pub fav_name_draft: String,
    pub copied_fx: Option<CopiedFxBlock>,
    pub ab_compare: Option<AbCompareState>,
    pub bpm: f32,
    tap_times: Vec<Instant>,
    pub delay_sync: TempoSubdiv,
    pub mod1_sync: TempoSubdiv,
    pub mod2_sync: TempoSubdiv,
    pub cpu_warn_popup: bool,
    /// "Can't add another …": shown as a modal (title, explanation) instead of changing anything.
    pub limit_prompt: Option<(String, String)>,
    /// "Two delays on: each up to 217 ms": asked before an action that would shorten a delay.
    pub delay_cap_prompt: Option<DelayCapPrompt>,
    cpu_warn_armed: bool,
    pub midi_map_synced: bool,
    /// The MIDI map sent to the pedal still has to be saved to its flash (Firmware v1.2.15+).
    midi_map_save_pending: bool,
    /// Reading the pedal's MIDI table back before the first sync after connecting (Firmware
    /// v1.3.0+), so mappings made on the pedal (ALT + controller button) are taken in, not erased.
    map_readback: Option<MapReadback>,
    /// The pedal's auto-save of edits made on it (Firmware v1.3.6+); `None` until the pedal
    /// answers (older firmware never does, and the switch stays hidden).
    pub autosave: Option<tonex::AutosaveState>,
    /// Presets the pedal saved on its own that are being read back (bit n = slot n).
    autosave_reading: u16,
    /// Slots taken in from the pedal during the current read-back, for the status line.
    autosave_taken: Vec<u8>,
    connected_at: Instant,
    synced_after_connect: bool,
    baseline: Option<SavedSnapshot>,
    /// Per-slot unsaved edits kept in memory when switching presets (not written to ToneX One
    /// or saved to disk until the user clicks Save).
    unsaved_drafts: [Option<SavedSnapshot>; NUM_SLOTS],
    pending_mic_send: [Option<TonexCabMicCfg>; 2],
    last_mic_tx: Instant,
    pending_eq_send: Option<MultiBandEqCfg>,
    last_eq_tx: Instant,
    hw_in_peak: f32,
    hw_out_peak: f32,
    /// Compressor meters per assignable slot (fx_slot_index order), with meter ballistics.
    comp_meter: [pod_midi::tonex_comp::CompMeter; 10],
    pub backup_job: Option<crate::flash_backup::StockBackupJob>,
    pub flash_op_job: Option<crate::flash_ops::FlashOpJob>,
    pub demo_connected: bool,
    pub status: Option<String>,
    pub error: Option<String>,
    /// Why the preset bank was restored from its backup or reset (see `load_bank`). Shown until
    /// the user dismisses it; `error` is cleared by every successful action.
    pub bank_note: Option<String>,
    /// A bank file couldn't be read or moved aside: don't save over it this session.
    keep_bank_files: bool,
}

/// What [`load_bank`] found.
struct LoadedBank {
    bank: Option<PresetBank>,
    /// Tells the user what happened when a file was damaged or couldn't be read.
    note: Option<String>,
    /// A bank file is still where it was but couldn't be read or moved aside (locked by a sync
    /// tool or antivirus, no permission): saving would overwrite it, so this session doesn't.
    keep_files: bool,
}

/// Reads the preset bank, else its `.bak`. A file that is there but isn't a readable bank (cut off
/// by a crash, edited by hand, written by a newer version) is moved aside to `<name>.broken-<time>`
/// (`move_aside`; not in screenshot mode, which mustn't touch the user's files). Left in place, the
/// next save would copy it over the good `.bak`, and the one after that the defaults over both:
/// every setlist gone without a word.
fn load_bank(bank_path: &Path, bak_path: &Path, move_aside: bool) -> LoadedBank {
    let mut problems: Vec<String> = Vec::new();
    let mut keep_files = false;
    // File names only: they all sit in the app's data folder, and a long banner hides its Dismiss.
    let name = |p: &Path| p.file_name().map_or_else(|| p.display().to_string(), |n| n.to_string_lossy().into_owned());
    for path in [bank_path, bak_path] {
        // A sync tool or virus scanner can hold the file for a moment at startup.
        let mut read = std::fs::read(path);
        for _ in 0..3 {
            match &read {
                Err(e) if e.kind() != std::io::ErrorKind::NotFound => {
                    std::thread::sleep(Duration::from_millis(300));
                    read = std::fs::read(path);
                }
                _ => break,
            }
        }
        let bytes = match read {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
            Err(e) => {
                keep_files = true;
                problems.push(format!("{} couldn't be read ({e})", name(path)));
                continue;
            }
            Ok(bytes) => bytes,
        };
        let err = match serde_json::from_slice::<PresetBank>(&bytes) {
            Ok(bank) => return LoadedBank { bank: Some(bank), note: bank_note(&problems, true, keep_files), keep_files },
            Err(e) => e,
        };
        let secs = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs());
        let mut broken = PathBuf::new();
        for n in 0.. {
            let mut name = path.as_os_str().to_owned();
            name.push(if n == 0 { format!(".broken-{secs}") } else { format!(".broken-{secs}-{n}") });
            broken = PathBuf::from(name);
            if !broken.exists() {
                break;
            }
        }
        if move_aside && std::fs::rename(path, &broken).is_ok() {
            problems.push(format!("damaged, kept as {} ({err})", name(&broken)));
        } else {
            keep_files = true;
            problems.push(format!("{} is damaged ({err})", name(path)));
        }
    }
    LoadedBank { bank: None, note: bank_note(&problems, false, keep_files), keep_files }
}

/// The message for [`load_bank`]'s problems, if there were any.
fn bank_note(problems: &[String], from_backup: bool, keep_files: bool) -> Option<String> {
    if problems.is_empty() {
        return None;
    }
    let loaded = if from_backup { "the backup copy was loaded" } else { "the factory presets were loaded" };
    let saving = if keep_files { " Changes won't be saved this session, so nothing is overwritten." } else { "" };
    Some(format!("Presets couldn't be read, so {loaded}: {}.{saving}", problems.join("; ")))
}

impl TonexManager {
    pub fn new(ctx: egui::Context) -> Self {
        let bank_path = pod_store::data_dir().join("tonex_presets.json");
        let bak_path = pod_store::data_dir().join("tonex_presets.json.bak");
        let shot = crate::demo_scenes::active_scene().is_some();
        let loaded = load_bank(&bank_path, &bak_path, !shot);
        let (loaded_raw, keep_bank_files) = (loaded.bank, loaded.keep_files);
        let bank_note = if shot { None } else { loaded.note };
        let needs_seed_save = loaded_raw.as_ref().is_some_and(|b| !b.artist_setlist_seeded);
        let mut bank = loaded_raw
            .map(PresetBank::normalize)
            .unwrap_or_else(PresetBank::default_bank);

        let output_devices = tonex_audio::list_output_devices();
        let input_devices = tonex_audio::list_input_devices();
        if bank.audio.output_device_id.is_none() {
            bank.audio.output_device_id = output_devices
                .iter()
                .find(|d| d.name.contains("Headphones"))
                .or_else(|| output_devices.first())
                .map(|d| d.id.clone());
        }
        let in_shot_mode = crate::demo_scenes::active_scene().is_some();
        let audio_cfg = if in_shot_mode {
            let mut c = bank.audio.clone();
            c.listen_enabled = false;
            c.input_send_enabled = false;
            c
        } else {
            bank.audio.clone()
        };
        let audio_bridge = TonexAudioBridge::start(audio_cfg);

        let mut mgr = TonexManager {
            ctx,
            device: None,
            connect_probe: None,
            last_probe: Instant::now() - Duration::from_secs(5),
            last_ping: Instant::now(),
            bank_path,
            audio_bridge,
            audio: bank.audio,
            output_devices,
            input_devices,
            setlists: bank.setlists,
            active_setlist: bank.active_setlist,
            pedal_setlist: bank.pedal_setlist,
            selected_slot: 0,
            active_slot: 0,
            valid_mask: 0,
            cpu_pct: 0,
            fw_ver: None,
            fw_from_flash: None,
            fw_installed: None,
            fw_installed_asked: false,
            gain: 64,
            bass: 64,
            mid: 64,
            treble: 64,
            volume: 64,
            bypass: false,
            route_mode: 0,
            color_idx: 0,
            vol_follow_knob: bank.vol_follow_knob,
            hp_boost_cc: bank.hp_boost_cc,
            input_trim_cc: bank.input_trim_cc.min(127),
            stomp_mode: bank.stomp_mode.min(2),
            ab_slot_a: bank.ab_slot_a & 0x0F,
            ab_slot_b: bank.ab_slot_b & 0x0F,
            ext_count: bank.ext_count.clamp(2, NUM_SLOTS as u8),
            ext_led_mode: bank.ext_led_mode.min(3),
            ext_bank_colors: bank.ext_bank_colors,
            ext_slots: bank.ext_slots,
            trails_enabled: bank.trails_enabled,
            tuner_hold_enabled: bank.tuner_hold_enabled,
            tuner_mute: bank.tuner_mute,
            tuner_active: false,
            tuner_locked: false,
            tuner_note: 0,
            tuner_cents: 0,
            dup_modal: None,
            renaming_slot: None,
            nam1_ready: true,
            nam2_ready: false,
            cab1_ir_ready: false,
            cab2_ir_ready: false,
            auto_level_nam: bank.auto_level_nam,
            chain_order: DEFAULT_CHAIN_ORDER,
            block_lane: default_block_lanes(),
            split: TonexSplitCfg::default(),
            cab_mics: default_cab_mics(),
            eq_ext: MultiBandEqCfg::default_10band(),
            knobs: TonexKnobMap::default(),
            knob_mode: KnobMode::Factory,
            global_knobs: bank.global_knobs,
            show_knob_drawer: false,
            ir_prompt: None,
            draft_on_pedal: 0,

            fx: default_fx_blocks(),
            selected_node: TonexSelection::Block(FX_NAM1),
            scroll_to_node: false,
            // Focused: the clicked block's settings get the whole inspector (short screens).
            inspector_filter: InspectorFilter::SelectedOnly,
            show_hardware_drawer: false,
            show_pc_audio: false,
            di_looper: crate::di_looper::DiLooper::start(),
            di_save_name: String::new(),
            di_pre_rec_route: None,
            fx_favorites: crate::fx_favorites::FxFavorites::load(),
            fav_name_draft: String::new(),
            copied_fx: None,
            ab_compare: None,
            bpm: 120.0,
            tap_times: Vec::new(),
            delay_sync: TempoSubdiv::Free,
            mod1_sync: TempoSubdiv::Free,
            mod2_sync: TempoSubdiv::Free,
            cpu_warn_popup: false,
            limit_prompt: None,
            delay_cap_prompt: None,
            cpu_warn_armed: true,
            midi_map_synced: false,
            midi_map_save_pending: false,
            map_readback: None,
            autosave: None,
            autosave_reading: 0,
            autosave_taken: Vec::new(),
            connected_at: Instant::now(),
            synced_after_connect: false,
            baseline: None,
            unsaved_drafts: [const { None }; NUM_SLOTS],
            pending_mic_send: [None, None],
            last_mic_tx: Instant::now() - Duration::from_secs(1),
            pending_eq_send: None,
            last_eq_tx: Instant::now() - Duration::from_secs(1),
            hw_in_peak: 0.0,
            hw_out_peak: 0.0,
            comp_meter: Default::default(),
            backup_job: None,
            flash_op_job: None,
            demo_connected: false,
            status: None,
            error: None,
            bank_note,
            keep_bank_files,
        };
        if !in_shot_mode {
            if needs_seed_save {
                mgr.save_bank();
            }
            mgr.try_connect();
        }
        mgr
    }

    pub fn presets(&self) -> &[TonexPreset] {
        &self.setlists[self.active_setlist].slots
    }

    /// Whether presets are not being saved this session (see `load_bank`).
    pub fn bank_not_saving(&self) -> bool {
        self.keep_bank_files
    }

    /// True when a pedal is connected and the currently displayed setlist is the one loaded on it.
    pub fn is_active_setlist_on_pedal(&self) -> bool {
        self.is_connected() && self.pedal_setlist == Some(self.active_setlist)
    }

    /// The setlist currently loaded on the connected pedal when it differs from `active_setlist`.
    pub fn other_pedal_setlist(&self) -> Option<(usize, &str)> {
        if !self.is_connected() {
            return None;
        }
        let p = self.pedal_setlist?;
        if p == self.active_setlist {
            return None;
        }
        self.setlists.get(p).map(|sl| (p, sl.name.as_str()))
    }

    /// Best-effort match of the live pedal's active slot against PC setlists when `pedal_setlist`
    /// is unknown (e.g. first launch after upgrade). Returns `Some(idx)` only when a single setlist
    /// uniquely matches the pedal's live parameters on `t.active_slot`.
    fn infer_pedal_setlist(&self, t: &tonex::TonexTelemetry) -> Option<usize> {
        infer_pedal_setlist_from_bank(&self.setlists, t)
    }

    /// Makes setlist `idx` the active one and puts its saved presets on the pedal (unless that
    /// setlist is already the one loaded on the pedal). Unsaved drafts belong to the setlist being
    /// left, so they go.
    fn switch_setlist(&mut self, idx: usize) {
        self.active_setlist = idx;
        self.unsaved_drafts = [const { None }; NUM_SLOTS];
        self.save_bank();
        if self.device.is_some() {
            let already_on_pedal = self.pedal_setlist == Some(idx);
            if !already_on_pedal {
                self.apply(TonexIntent::PushAllSaved);
            }
            let slot = self.active_slot;
            if let Some(dev) = self.device.as_mut() {
                let _ = dev.select_slot(slot);
                let _ = dev.ping();
                let _ = dev.request_fx_state();
            }
            self.baseline = None;
            if already_on_pedal {
                self.status = Some(format!(
                    "Switched to \"{}\" (active on pedal)",
                    self.setlists[self.active_setlist].name
                ));
            }
        }
    }

    pub fn presets_mut(&mut self) -> &mut [TonexPreset] {
        &mut self.setlists[self.active_setlist].slots
    }

    pub fn current_preset(&self) -> &TonexPreset {
        let idx = (self.selected_slot as usize).min(NUM_SLOTS - 1);
        &self.presets()[idx]
    }

    fn live_snapshot(&self) -> SavedSnapshot {
        SavedSnapshot {
            slot: self.active_slot,
            gain: self.gain,
            bass: self.bass,
            mid: self.mid,
            treble: self.treble,
            volume: self.volume,
            color_idx: self.color_idx,
            route_mode: self.route_mode,
            chain_order: self.chain_order,
            block_lane: self.block_lane,
            split: self.split,
            cab_mics: self.cab_mics,
            eq_ext: self.eq_ext,
            knobs: self.knobs,
            knob_mode: self.knob_mode,
            fx: self.fx,
        }
    }

    /// True if the active ToneX One preset has unsaved edits compared to its last saved/loaded state.
    pub fn is_dirty(&self) -> bool {
        let Some(base) = &self.baseline else { return false };
        if base.slot != self.active_slot {
            return false;
        }
        let cur = self.live_snapshot();
        base.gain != cur.gain
            || base.bass != cur.bass
            || base.mid != cur.mid
            || base.treble != cur.treble
            || (!self.vol_follow_knob && base.volume != cur.volume)
            || base.color_idx != cur.color_idx
            || base.route_mode != cur.route_mode
            || base.chain_order != cur.chain_order
            || base.block_lane != cur.block_lane
            || base.split != cur.split
            || base.cab_mics != cur.cab_mics
            || base.eq_ext != cur.eq_ext
            || base.knobs != cur.knobs
            || base.knob_mode != cur.knob_mode
            || base.fx != cur.fx
    }

    /// What differs from the saved preset, or `None` when nothing does (or the saved copy isn't known).
    pub fn unsaved_changes(&self) -> Option<UnsavedChanges> {
        let base = self.baseline.as_ref().filter(|b| b.slot == self.active_slot)?;
        if !self.is_dirty() {
            return None;
        }
        let cur = self.live_snapshot();
        let mut c = UnsavedChanges::default();
        let pos = |order: &[u8; FX_NUM_BLOCKS], b: usize| order.iter().position(|&x| x as usize == b);
        for b in 0..FX_NUM_BLOCKS {
            if base.fx[b] != cur.fx[b] {
                c.fx[b] = Some(base.fx[b]);
            }
            c.moved[b] = pos(&base.chain_order, b) != pos(&cur.chain_order, b)
                || (cur.split.enabled && base.block_lane[b] != cur.block_lane[b]);
        }
        c.volume = (!self.vol_follow_knob && base.volume != cur.volume).then_some(base.volume);
        c.color_idx = (base.color_idx != cur.color_idx).then_some(base.color_idx);
        c.route_mode = (base.route_mode != cur.route_mode).then_some(base.route_mode);
        c.split = (base.split != cur.split).then_some(base.split);
        c.cab_mics = [base.cab_mics[0] != cur.cab_mics[0], base.cab_mics[1] != cur.cab_mics[1]];
        c.eq_ext = base.eq_ext != cur.eq_ext;
        c.knobs = base.knobs != cur.knobs || base.knob_mode != cur.knob_mode;
        Some(c)
    }

    pub fn is_slot_dirty(&self, slot: u8) -> bool {
        let idx = (slot as usize).min(NUM_SLOTS - 1);
        if self.active_slot == slot {
            self.is_dirty()
        } else {
            self.unsaved_drafts[idx].is_some()
        }
    }

    /// Stashes the active slot's unsaved edits into `unsaved_drafts` before switching away so
    /// switching presets never discards unsaved changes.
    fn stash_active_if_dirty(&mut self) {
        let slot = self.active_slot.min(NUM_SLOTS as u8 - 1);
        let idx = slot as usize;
        if self.is_dirty() {
            self.unsaved_drafts[idx] = Some(self.live_snapshot());
            // Some live edits (EQ) already sit in its slot RAM: keep them out of flash saves.
            self.mark_slot_draft(slot, true);
        } else {
            self.unsaved_drafts[idx] = None;
            if self.draft_on_pedal & (1 << slot) != 0 {
                // Edits written into the slot earlier were undone by hand: put the saved preset back.
                let saved = self.preset_snapshot(slot);
                self.write_snapshot_to_slot(slot, &saved, false);
            }
        }
    }

    fn mark_slot_draft(&mut self, slot: u8, draft: bool) {
        if draft {
            self.draft_on_pedal |= 1 << slot;
        } else {
            self.draft_on_pedal &= !(1 << slot);
        }
        if let Some(dev) = self.device.as_mut() {
            let _ = dev.set_slot_draft(slot, draft);
        }
    }

    /// The preset in slot `slot` as last saved (the app's copy, which the pedal is synced to).
    fn preset_snapshot(&self, slot: u8) -> SavedSnapshot {
        let p = &self.presets()[(slot as usize).min(NUM_SLOTS - 1)];
        SavedSnapshot {
            slot,
            gain: p.gain,
            bass: p.bass,
            mid: p.mid,
            treble: p.treble,
            volume: p.volume,
            color_idx: p.color_idx,
            route_mode: p.route_mode,
            chain_order: p.chain_order,
            block_lane: p.block_lane,
            split: p.split,
            cab_mics: p.cab_mics,
            eq_ext: p.eq_ext,
            knobs: p.knobs,
            knob_mode: p.knob_mode(),
            fx: p.fx,
        }
    }

    /// Writes `snap` into the pedal's slot `slot` (RAM; not the active preset) and marks whether
    /// that slot now holds unsaved edits, so a flash save keeps its saved copy.
    fn write_snapshot_to_slot(&mut self, slot: u8, snap: &SavedSnapshot, draft: bool) {
        let knobs = snap.knob_mode.resolve(snap.knobs, self.global_knobs).to_wire();
        if let Some(dev) = self.device.as_mut() {
            let _ = dev.write_slot_state(
                slot,
                snap.gain,
                snap.bass,
                snap.mid,
                snap.treble,
                snap.volume,
                snap.color_idx & 7,
                snap.route_mode & 3,
                &snap.chain_order,
                &snap.fx,
                &snap.block_lane,
                &snap.split,
                &snap.cab_mics,
            );
            let _ = dev.set_eq_ext(slot, &snap.eq_ext.to_bytes(), [snap.eq_ext.low_cut_cc, snap.eq_ext.high_cut_cc]);
            let _ = dev.set_knob_map(slot, &knobs);
        }
        self.mark_slot_draft(slot, draft);
    }

    /// Pushes a snapshot's live parameters + FX chain to ToneX One's active DSP WITHOUT saving
    /// to the hardware slot (`cmd 0x20`).
    fn apply_snapshot_live(&mut self, snap: &SavedSnapshot) {
        self.set_from_snapshot(snap);
        self.send_snapshot_live(snap);
    }

    /// Shows `snap` in the editor (no MIDI).
    fn set_from_snapshot(&mut self, snap: &SavedSnapshot) {
        self.gain = snap.gain;
        self.bass = snap.bass;
        self.mid = snap.mid;
        self.treble = snap.treble;
        if !self.vol_follow_knob {
            self.volume = snap.volume;
        }
        self.color_idx = snap.color_idx;
        self.route_mode = snap.route_mode;
        self.chain_order = snap.chain_order;
        self.block_lane = snap.block_lane;
        self.split = snap.split;
        self.cab_mics = snap.cab_mics;
        self.eq_ext = snap.eq_ext;
        self.knobs = snap.knobs;
        self.knob_mode = snap.knob_mode;
        self.fx = snap.fx;
    }

    /// Plays `snap` on the pedal's live preset without saving it to the hardware slot.
    fn send_snapshot_live(&mut self, snap: &SavedSnapshot) {
        if let Some(dev) = self.device.as_mut() {
            let _ = dev.set_cc(CC_GAIN, snap.gain);
            let _ = dev.set_cc(CC_BASS, snap.bass);
            let _ = dev.set_cc(CC_MID, snap.mid);
            let _ = dev.set_cc(CC_TREBLE, snap.treble);
            let _ = dev.set_cc(CC_COLOR, snap.color_idx & 7);
            let route_cc = match snap.route_mode {
                0 => 0,
                1 => 64,
                _ => 127,
            };
            let _ = dev.set_cc(CC_ROUTE, route_cc);
            if !self.vol_follow_knob {
                let _ = dev.set_cc(CC_VOLUME, snap.volume);
            }
            let _ = dev.set_split_cfg(&snap.split, &snap.block_lane);
            let _ = dev.set_cab_mic(0, &snap.cab_mics[0]);
            let _ = dev.set_cab_mic(1, &snap.cab_mics[1]);
            let _ = dev.set_eq_ext(0x7F, &snap.eq_ext.to_bytes(), [snap.eq_ext.low_cut_cc, snap.eq_ext.high_cut_cc]);
            let _ = dev.set_knob_map(0x7F, &snap.knob_mode.resolve(snap.knobs, self.global_knobs).to_wire());
        }
        self.push_fx_chain_to_device(snap.chain_order, snap.fx);
    }

    /// Toggles visibility of a workspace panel (`openrig_core::ui_prefs`), used by keyboard/MIDI bindings.
    pub fn toggle_panel(&self, key: &str) {
        let visible = openrig_core::widgets::panel_visible(&self.ctx, key);
        openrig_core::ui_prefs::set_panel_folded(&self.ctx, key, visible);
        self.ctx.request_repaint();
    }

    pub fn is_connected(&self) -> bool {
        self.device.is_some() || self.backup_running() || self.flash_op_running() || self.demo_connected
    }

    #[allow(dead_code)]
    pub fn port_name(&self) -> Option<&str> {
        self.device
            .as_ref()
            .map(TonexMidi::port_name)
            .or_else(|| self.demo_connected.then_some("ToneX One MIDI"))
    }

    pub fn audio_status(&self) -> AudioMonitorStatus {
        self.audio_bridge.status()
    }

    pub fn audio_telemetry(&self) -> DualRigTelemetry {
        self.audio_bridge.telemetry()
    }

    /// Live meters of the compressor in block `blk` (neutral when it isn't one or is idle).
    pub fn comp_meter(&self, blk: usize) -> pod_midi::tonex_comp::CompMeter {
        pod_midi::tonex::fx_slot_index(blk).map_or_else(Default::default, |i| self.comp_meter[i])
    }

    pub fn audio_peaks(&self) -> (f32, f32) {
        let (w_in, _w_out) = self.audio_bridge.peaks();
        // Keep ToneX Out reflecting the pedal's own hardware DSP output level — never mix in the
        // PC mirror's post-Monitor-Vol peak (which has its own meter beside Monitor Vol).
        (self.hw_in_peak.max(w_in), self.hw_out_peak)
    }

    /// Starts a non-blocking background USB-MIDI connect probe (at most one in flight at a time).
    pub fn try_connect(&mut self) {
        if self.device.is_some() || self.connect_probe.is_some() {
            return;
        }
        self.last_probe = Instant::now();
        let (tx, rx) = std::sync::mpsc::channel();
        let wake_ctx = self.ctx.clone();
        let done_ctx = self.ctx.clone();
        if std::thread::Builder::new()
            .name("tonex-midi-probe".into())
            .spawn(move || {
                let res = TonexMidi::connect(Arc::new(move || wake_ctx.request_repaint()))
                    .map_err(|e| e.to_string());
                let _ = tx.send(res);
                done_ctx.request_repaint();
            })
            .is_ok()
        {
            self.connect_probe = Some(rx);
        }
    }

    fn finish_connect(&mut self, mut dev: TonexMidi) {
        let _ = dev.set_cc(CC_VOL_FOLLOW, if self.vol_follow_knob { 127 } else { 0 });
        let _ = dev.set_cc(CC_HP_BOOST, self.hp_boost_cc);
        let _ = dev.set_cc(CC_INPUT_TRIM, self.input_trim_cc);
        let mode_cc = match self.stomp_mode { 0 => 0, 1 => 64, _ => 127 };
        let _ = dev.set_cc(CC_STOMP_MODE, mode_cc);
        let _ = dev.set_cc(CC_AB_SLOT_A, self.ab_slot_a & 0x0F);
        let _ = dev.set_cc(CC_AB_SLOT_B, self.ab_slot_b & 0x0F);
        let _ = dev.set_ext_stomp_cfg(self.ext_count, self.ext_led_mode, &self.ext_bank_colors, &self.ext_slots);
        let _ = dev.set_cc(CC_TRAILS, if self.trails_enabled { 127 } else { 0 });
        let _ = dev.set_cc(CC_TUNER_HOLD, if self.tuner_hold_enabled { 127 } else { 0 });
        let _ = dev.set_cc(CC_TUNER_MUTE, if self.tuner_mute { 127 } else { 0 });
        let _ = dev.set_cc(CC_USB_REAMP, if self.audio.input_send_enabled { 127 } else { 0 });
        let _ = dev.request_fx_state();
        let _ = dev.request_autosave_state();
        self.device = Some(dev);
        self.autosave = None;
        self.autosave_reading = 0;
        self.autosave_taken.clear();
        self.synced_after_connect = false;
        self.midi_map_synced = false;
        self.map_readback = None;
        self.connected_at = Instant::now();
        self.baseline = None;
        self.unsaved_drafts = [const { None }; NUM_SLOTS];
        self.error = None;
        self.status = Some("Connected to ToneX One".into());
        self.last_ping = Instant::now();
        if self.audio.listen_enabled || self.audio.input_send_enabled {
            self.audio_bridge.update_config(self.audio.clone());
        }
    }

    fn poll_connect_probe(&mut self) {
        let Some(rx) = self.connect_probe.as_ref() else {
            return;
        };
        match rx.try_recv() {
            Ok(Ok(dev)) => {
                self.connect_probe = None;
                self.finish_connect(dev);
            }
            Ok(Err(_)) | Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                self.connect_probe = None;
                self.last_probe = Instant::now();
                self.hw_in_peak = 0.0;
                self.hw_out_peak = 0.0;
                self.comp_meter = Default::default();
            }
            Err(std::sync::mpsc::TryRecvError::Empty) => {}
        }
    }

    pub fn backup_running(&self) -> bool {
        self.backup_job.as_ref().is_some_and(|j| j.is_running())
    }

    pub fn backup_status(&self) -> crate::flash_backup::BackupStatus {
        self.backup_job
            .as_ref()
            .map(|j| j.status())
            .unwrap_or(crate::flash_backup::BackupStatus::Idle)
    }

    pub fn flash_op_running(&self) -> bool {
        self.flash_op_job.as_ref().is_some_and(|j| j.is_running())
    }

    pub fn flash_op_status(&self) -> crate::flash_ops::FlashOpStatus {
        self.flash_op_job
            .as_ref()
            .map(|j| j.status())
            .unwrap_or(crate::flash_ops::FlashOpStatus::Idle)
    }

    pub fn fw_version_label(&self) -> Option<String> {
        self.fw_ver.map(|(maj, min, pat)| {
            if maj == 2 && pat == 0 {
                format!("v{maj}.{min}")
            } else {
                format!("v{maj}.{min}.{pat}")
            }
        })
    }

    /// The pedal runs older OpenRig firmware than the one bundled with this app.
    pub fn fw_update_available(&self) -> bool {
        match self.fw_ver {
            Some((2, _, _)) => true, // legacy v2.x numbering (before the 1.2.x line)
            Some(v) => v < crate::sdp::BUNDLED_FW_VER,
            None => false,
        }
    }

    /// The pedal runs newer OpenRig firmware than the one bundled with this app (installed by a newer
    /// OpenRig, or a developer build): nothing to update from here.
    pub fn fw_newer_than_bundled(&self) -> bool {
        matches!(self.fw_ver, Some(v) if v.0 == 1 && v > crate::sdp::BUNDLED_FW_VER)
    }

    pub fn is_fw_current(&self) -> bool {
        self.fw_ver == Some(crate::sdp::BUNDLED_FW_VER)
    }

    pub fn supports_flash_backup(&self) -> bool {
        match self.fw_ver {
            Some(v) if v == crate::sdp::BUNDLED_FW_VER => true,
            Some((2, min, _)) if min >= 3 => true, // legacy v2.3 / v2.4
            Some((1, min, pat)) if (min, pat) >= (2, 3) => true,
            Some((maj, _, _)) if maj >= 3 => true,
            _ => false,
        }
    }

    pub fn start_stock_backup(&mut self) -> Result<(), String> {
        let Some(label) = self.fw_version_label() else {
            return Err("OpenRig Firmware is not connected. Run Step 1 first.".into());
        };
        if !self.supports_flash_backup() {
            return Err(format!(
                "Pedal is running {label}. Click Step 1 ('Reload {} in RAM') first.",
                crate::sdp::BUNDLED_FW_VERSION
            ));
        }
        let Some(dev) = self.device.take() else {
            return Err("ToneX One MIDI device is busy or not connected.".into());
        };
        let job = crate::flash_backup::StockBackupJob::start(dev, self.fw_ver, self.ctx.clone());
        self.backup_job = Some(job);
        Ok(())
    }

    pub fn cancel_stock_backup(&mut self) {
        if let Some(job) = self.backup_job.as_ref() {
            job.cancel();
        }
    }

    pub fn start_install_openrig(&mut self) -> Result<(), String> {
        let kind = crate::flash_ops::FlashOpKind::InstallOpenRig;
        if self.fw_ver.is_none() {
            let msg = "OpenRig Firmware is not connected. Run Step 1 first.".to_string();
            self.flash_op_job = Some(crate::flash_ops::FlashOpJob::failed(kind, msg.clone()));
            return Err(msg);
        }
        if !self.is_fw_current() {
            let msg = format!(
                "Click Step 1 ('Load {} in RAM') first.",
                crate::sdp::BUNDLED_FW_VERSION
            );
            self.flash_op_job = Some(crate::flash_ops::FlashOpJob::failed(kind, msg.clone()));
            return Err(msg);
        }
        if self.backup_running() || self.flash_op_running() {
            let msg = "Another flash operation is already running.".to_string();
            return Err(msg);
        }
        let Some(dev) = self.device.take() else {
            let msg = "ToneX One MIDI device is busy or not connected.".to_string();
            self.flash_op_job = Some(crate::flash_ops::FlashOpJob::failed(kind, msg.clone()));
            return Err(msg);
        };
        self.flash_op_job = Some(crate::flash_ops::FlashOpJob::start(kind, dev, self.ctx.clone()));
        Ok(())
    }

    pub fn start_restore_stock(&mut self, bin_path: PathBuf) -> Result<(), String> {
        let kind = crate::flash_ops::FlashOpKind::RestoreStock(bin_path);
        if self.fw_ver.is_none() {
            let msg = "OpenRig Firmware is not connected. Run Step 1 first.".to_string();
            self.flash_op_job = Some(crate::flash_ops::FlashOpJob::failed(kind, msg.clone()));
            return Err(msg);
        }
        if !self.is_fw_current() {
            let msg = format!(
                "Click Step 1 ('Load {} in RAM') first.",
                crate::sdp::BUNDLED_FW_VERSION
            );
            self.flash_op_job = Some(crate::flash_ops::FlashOpJob::failed(kind, msg.clone()));
            return Err(msg);
        }
        if self.backup_running() || self.flash_op_running() {
            let msg = "Another flash operation is already running.".to_string();
            return Err(msg);
        }
        let Some(dev) = self.device.take() else {
            let msg = "ToneX One MIDI device is busy or not connected.".to_string();
            self.flash_op_job = Some(crate::flash_ops::FlashOpJob::failed(kind, msg.clone()));
            return Err(msg);
        };
        self.flash_op_job = Some(crate::flash_ops::FlashOpJob::start(kind, dev, self.ctx.clone()));
        Ok(())
    }

    pub fn cancel_flash_op(&mut self) {
        if let Some(job) = self.flash_op_job.as_ref() {
            job.cancel();
        }
    }

    pub fn pump(&mut self) {
        if crate::demo_scenes::active_scene().is_some() {
            return;
        }
        // Handle 30s auto-stop of DI recording -> switch ToneX One into USB Re-Amp & restore Stereo Wet!
        if self.di_looper.take_auto_finished_rec() {
            self.finish_di_record_routing(true);
        }
        let di_mode = self.di_looper.snapshot().mode;
        if di_mode != crate::di_looper::LooperMode::Idle {
            self.ctx.request_repaint_after(Duration::from_millis(33));
        }

        // Flush any 60 Hz coalesced Dual-Mic Studio edits smoothly to ToneX One!
        if (self.pending_mic_send[0].is_some() || self.pending_mic_send[1].is_some())
            && self.last_mic_tx.elapsed() >= Duration::from_millis(16)
        {
            self.last_mic_tx = Instant::now();
            let mut failed = false;
            for u in 0..2 {
                if let Some(cfg) = self.pending_mic_send[u].take() {
                    if let Some(dev) = self.device.as_mut() {
                        if dev.set_cab_mic(u as u8, &cfg).is_err() {
                            failed = true;
                        }
                    }
                }
            }
            if failed {
                self.handle_disconnect();
                return;
            }
        }
        if self.pending_mic_send[0].is_some() || self.pending_mic_send[1].is_some() {
            self.ctx.request_repaint_after(Duration::from_millis(16));
        }

        // Flush any 60 Hz coalesced Multi-Band Graphic / Parametric EQ edits smoothly to ToneX One!
        if self.pending_eq_send.is_some() && self.last_eq_tx.elapsed() >= Duration::from_millis(16) {
            self.last_eq_tx = Instant::now();
            if let Some(cfg) = self.pending_eq_send.take() {
                if let Some(dev) = self.device.as_mut() {
                    if dev.set_eq_ext(0x7F, &cfg.to_bytes(), [cfg.low_cut_cc, cfg.high_cut_cc]).is_err() {
                        self.handle_disconnect();
                        return;
                    }
                }
            }
        }
        if self.pending_eq_send.is_some() {
            self.ctx.request_repaint_after(Duration::from_millis(16));
        }

        // Reclaim TonexMidi cleanly as soon as the fast background backup thread finishes!
        if let Some(job) = self.backup_job.as_mut() {
            if let Some(dev) = job.try_reclaim_device() {
                self.device = Some(dev);
                self.last_ping = Instant::now();
            } else if job.is_running() {
                self.ctx.request_repaint_after(Duration::from_millis(40));
                return;
            }
        }

        // Reclaim or cleanly release TonexMidi as soon as a flash install/restore job finishes!
        if let Some(job) = self.flash_op_job.as_mut() {
            if let Some(maybe_dev) = job.try_reclaim_device() {
                if let Some(dev) = maybe_dev {
                    self.device = Some(dev);
                    self.last_ping = Instant::now();
                    // A verified install keeps the pedal running (no reboot): what is in flash now is
                    // the bundled image, which is what Step 1 put in RAM.
                    if matches!(
                        job.status(),
                        crate::flash_ops::FlashOpStatus::Done { kind: crate::flash_ops::FlashOpKind::InstallOpenRig, .. }
                    ) {
                        self.fw_installed = Some(tonex::InstalledFirmware::Same);
                        self.fw_installed_asked = true;
                    }
                } else {
                    // Pedal cold-rebooted after verified install/restore; wait ~2s for USB re-enumeration
                    self.device = None;
                    self.fw_ver = None;
                    self.fw_from_flash = None;
                    self.fw_installed = None;
                    self.fw_installed_asked = false;
                    self.hw_in_peak = 0.0;
                    self.hw_out_peak = 0.0;
                    self.comp_meter = Default::default();
                    self.synced_after_connect = false;
                    self.midi_map_synced = false;
                    self.map_readback = None;
                    self.last_probe = Instant::now();
                }
            } else if job.is_running() {
                self.ctx.request_repaint_after(Duration::from_millis(40));
                return;
            }
        }

        if self.device.is_none() {
            self.poll_connect_probe();
            if self.device.is_none()
                && self.connect_probe.is_none()
                && self.last_probe.elapsed() >= Duration::from_secs(2)
            {
                self.try_connect();
            }
            return;
        }
        if self.device.as_ref().is_some_and(TonexMidi::is_stalled) {
            self.handle_disconnect();
            return;
        }
        if self.last_ping.elapsed() >= Duration::from_millis(1500) {
            self.last_ping = Instant::now();
            if let Some(dev) = self.device.as_mut() {
                if dev.ping().is_err() {
                    self.handle_disconnect();
                    return;
                }
            }
        }
        let mut events = Vec::new();
        if let Some(dev) = self.device.as_ref() {
            while let Some(ev) = dev.poll() {
                events.push(ev);
            }
        }
        for ev in events {
            match ev {
                TonexEvent::Telemetry(t) => self.apply_telemetry(t),
                TonexEvent::InstalledFirmware(i) => self.fw_installed = Some(i),
                TonexEvent::MidiMapSaved(tonex::MidiMapSave::Saved) => {
                    self.status = Some("MIDI mappings saved on the pedal".into());
                }
                TonexEvent::MidiMapEntry { index, count, entry } => self.on_pedal_map_entry(index, count, entry),
                TonexEvent::MidiMapSaved(tonex::MidiMapSave::Failed) => {
                    self.error = Some("Couldn't save the MIDI mappings on the pedal's flash. They still work until it's unplugged; saving a preset saves them too.".into());
                }
                TonexEvent::FxState(fx) => self.apply_fx_state(fx),
                TonexEvent::AutosaveState(a) => self.on_autosave_state(a),
                TonexEvent::SlotState { slot, state } => self.on_stored_preset(slot, state.as_deref()),
                TonexEvent::Meters { in_db7, out_db7, comp } => {
                    for (m, &[g, i, o]) in self.comp_meter.iter_mut().zip(comp.iter()) {
                        m.follow(&pod_midi::tonex_comp::CompMeter::from_wire(g, i, o));
                    }
                    let db7_to_lin = |v: u8| -> f32 {
                        if v == 0 { 0.0 } else { 10.0_f32.powf((v as f32 * 0.5 - 63.5) / 20.0) }
                    };
                    self.hw_in_peak = db7_to_lin(in_db7).max(self.hw_in_peak * 0.72);
                    self.hw_out_peak = db7_to_lin(out_db7).max(self.hw_out_peak * 0.72);
                }
                TonexEvent::Tuner { active, note, cents, locked } => {
                    self.tuner_active = active;
                    self.tuner_note = note;
                    self.tuner_cents = cents;
                    self.tuner_locked = locked;
                }
                TonexEvent::Cc { cc, value } => {
                    self.apply_cc_local(cc, value);
                    if cc == CC_STOMP_MODE {
                        self.save_bank();
                    }
                }
                TonexEvent::ProgramChange(slot) => {
                    let s = slot & 0x0F;
                    if s != self.active_slot {
                        self.stash_active_if_dirty();
                        self.active_slot = s;
                        self.selected_slot = s;
                        self.baseline = None;
                    }
                    if let Some(dev) = self.device.as_mut() {
                        let _ = dev.ping();
                        let _ = dev.request_fx_state();
                    }
                }
                TonexEvent::UploadCommitAck { slot, ok } => {
                    if ok {
                        let s = slot & 0x0F;
                        self.valid_mask |= 1u16 << s;
                        if s == self.active_slot {
                            self.baseline = None;
                            if let Some(dev) = self.device.as_mut() {
                                let _ = dev.ping();
                                let _ = dev.request_fx_state();
                            }
                        }
                        self.error = None;
                    } else {
                        self.error = Some(format!("ToneX rejected capture commit for slot {}", slot + 1));
                    }
                }
                TonexEvent::IrCommitAck { slot, unit, ok } => {
                    if ok {
                        if slot == self.active_slot {
                            if unit == 0 {
                                self.cab1_ir_ready = true;
                            } else {
                                self.cab2_ir_ready = true;
                            }
                            if let Some(dev) = self.device.as_mut() {
                                let _ = dev.request_fx_state();
                            }
                        }
                        self.error = None;
                    } else {
                        self.error = Some(format!("ToneX rejected Cab IR commit for slot {} CAB {}", slot + 1, unit + 1));
                    }
                }
                TonexEvent::SaveAck { slot, ok } if ok => {
                    self.status = Some(format!("Saved preset & FX chain to slot {}", slot + 1));
                }
                TonexEvent::CloneAck { slot, ok } if ok => {
                    self.valid_mask |= 1u16 << (slot & 0x0F);
                }
                _ => {}
            }
        }
    }

    fn apply_telemetry(&mut self, t: TonexTelemetry) {
        self.fw_ver = Some((t.fw_major, t.fw_minor, t.fw_patch));
        self.fw_from_flash = t.booted_from_flash;
        match t.booted_from_flash {
            Some(true) => self.fw_installed = Some(tonex::InstalledFirmware::Same),
            // Loaded into RAM (e.g. a Step 1 test): ask the pedal what's in flash, once.
            Some(false) if !self.fw_installed_asked && (t.fw_major, t.fw_minor, t.fw_patch) >= (1, 2, 14) => {
                self.fw_installed_asked = true;
                if let Some(dev) = self.device.as_mut() {
                    let _ = dev.request_installed_match();
                }
            }
            _ => {}
        }
        self.save_midi_map_if_due();
        let new_slot = t.active_slot.min((NUM_SLOTS - 1) as u8);
        if new_slot != self.active_slot {
            self.stash_active_if_dirty();
            self.active_slot = new_slot;
            self.selected_slot = new_slot;
            self.baseline = None;
        }
        self.cpu_pct = t.cpu_pct;
        if t.cpu_pct >= 90 && self.cpu_warn_armed {
            self.cpu_warn_popup = true;
            self.cpu_warn_armed = false;
        } else if t.cpu_pct < 85 {
            self.cpu_warn_armed = true;
        }
        self.valid_mask = t.valid_mask;
        self.gain = t.gain;
        self.bass = t.bass;
        self.mid = t.mid;
        self.treble = t.treble;
        self.volume = t.volume;
        self.bypass = t.bypass;
        self.route_mode = t.route_mode;
        self.color_idx = t.color_idx;
        self.fx[FX_NAM1].p[0] = t.gain;
        self.fx[FX_EQ].p[0] = t.bass;
        self.fx[FX_EQ].p[1] = t.mid;
        self.fx[FX_EQ].p[2] = t.treble;

        // Once per connection, align with the setlist actually loaded on the pedal (so plugging in
        // while viewing another setlist switches to the pedal's setlist rather than pretending or
        // clobbering it), then silently restore any missing RAM captures/slots for that setlist.
        if !self.synced_after_connect {
            self.synced_after_connect = true;
            let known_on_pedal = self
                .pedal_setlist
                .filter(|&i| i < self.setlists.len())
                .or_else(|| self.infer_pedal_setlist(&t));
            let mut switched_on_connect = false;
            if let Some(p_idx) = known_on_pedal {
                self.pedal_setlist = Some(p_idx);
                if p_idx != self.active_setlist {
                    self.active_setlist = p_idx;
                    self.selected_slot = self.active_slot;
                    self.unsaved_drafts = [const { None }; NUM_SLOTS];
                    self.baseline = None;
                    switched_on_connect = true;
                    self.save_bank();
                }
            } else {
                self.pedal_setlist = Some(self.active_setlist);
                self.save_bank();
            }
            let presets = self.presets().to_vec();
            let mut restored = 0usize;
            for (i, p) in presets.iter().enumerate() {
                let slot = i as u8;
                let loaded_hw = (self.valid_mask & (1u16 << i)) != 0;
                let has_file = p.capture_path.is_some() || p.nam2_capture_path.is_some();
                let is_named_missing = !loaded_hw && !p.name.trim().is_empty();
                if has_file || is_named_missing {
                    if self.push_preset_to_hw(slot, true) {
                        restored += 1;
                    }
                }
            }
            if restored > 0 || switched_on_connect {
                if let Some(dev) = self.device.as_mut() {
                    let _ = dev.ping();
                    let _ = dev.request_fx_state();
                }
                self.baseline = None;
                let name = &self.setlists[self.active_setlist].name;
                self.status = Some(if switched_on_connect && restored > 0 {
                    format!("Connected — switched to \"{name}\" (on pedal) and synced {restored} preset(s)")
                } else if switched_on_connect {
                    format!("Connected — switched to \"{name}\" (active on pedal)")
                } else {
                    format!("Connected — silently synced {restored} preset(s) from \"{name}\" to ToneX One RAM")
                });
            }
        }
    }

    /// The pedal's auto-save setting. Presets it saved on its own (auto-save, or a controller's
    /// Save button) while OpenRig wasn't connected are read back and taken in.
    fn on_autosave_state(&mut self, a: tonex::AutosaveState) {
        self.autosave = Some(a);
        let new = a.saved_mask & !self.autosave_reading;
        if new == 0 {
            return;
        }
        self.autosave_reading |= new;
        if let Some(dev) = self.device.as_mut() {
            for slot in (0..NUM_SLOTS as u8).filter(|s| new & (1 << s) != 0) {
                let _ = dev.request_slot_state(slot);
            }
        }
    }

    /// A preset as stored on the pedal, asked for by [`Self::on_autosave_state`]: its sound
    /// replaces the app's copy (so Revert, restores and duplicates keep what the pedal saved), then
    /// the pedal is told it was taken in.
    fn on_stored_preset(&mut self, slot: u8, stored: Option<&tonex::StoredPreset>) {
        let slot = slot & 0x0F;
        let bit = 1u16 << slot;
        if self.autosave_reading & bit == 0 {
            return;
        }
        self.autosave_reading &= !bit;
        let idx = slot as usize;
        if let Some(sp) = stored {
            if let Some(p) = self.presets_mut().get_mut(idx) {
                p.gain = sp.gain;
                p.bass = sp.bass;
                p.mid = sp.mid;
                p.treble = sp.treble;
                p.volume = sp.volume;
                p.color_idx = sp.color_idx;
                p.route_mode = sp.route_mode;
                p.chain_order = sp.fx.order;
                p.block_lane = sp.fx.lanes;
                p.split = sp.fx.split;
                p.fx = sp.fx.blocks;
            }
            self.unsaved_drafts[idx] = None;
            self.draft_on_pedal &= !bit;
            self.autosave_taken.push(slot);
        }
        if let Some(dev) = self.device.as_mut() {
            let _ = dev.autosave_taken(bit);
        }
        if self.autosave_reading == 0 && !self.autosave_taken.is_empty() {
            self.save_bank();
            let names: Vec<String> = self
                .autosave_taken
                .iter()
                .map(|&s| {
                    let name = self.presets()[s as usize].name.trim();
                    if name.is_empty() { format!("slot {}", s + 1) } else { format!("{} {}", s + 1, name) }
                })
                .collect();
            let n = names.len();
            self.status = Some(format!(
                "Took in {} saved on the pedal: {}",
                if n == 1 { "1 preset".to_string() } else { format!("{n} presets") },
                names.join(", ")
            ));
            self.autosave_taken.clear();
        }
    }

    fn apply_fx_state(&mut self, st: TonexFxState) {
        let slot = st.slot.min((NUM_SLOTS - 1) as u8);
        let slot_changed = self.active_slot != slot;
        if slot_changed {
            self.stash_active_if_dirty();
        }
        self.active_slot = slot;
        self.nam1_ready = st.nam1_ready;
        self.nam2_ready = st.nam2_ready;
        self.cab1_ir_ready = st.cab1_ir_ready;
        self.cab2_ir_ready = st.cab2_ir_ready;
        self.chain_order = st.order;
        self.block_lane = st.lanes;
        self.split = st.split;
        self.cab_mics = st.cab_mics;
        let preset_eq = self.presets()[slot as usize].eq_ext;
        if let Some(raw_eq) = st.eq_ext {
            self.eq_ext = MultiBandEqCfg::from_bytes(&raw_eq);
            // Older firmware doesn't report the cuts: keep the preset's own.
            let [lo, hi] = st.eq_cuts.unwrap_or([preset_eq.low_cut_cc, preset_eq.high_cut_cc]);
            self.eq_ext.low_cut_cc = lo;
            self.eq_ext.high_cut_cc = hi;
        } else {
            self.eq_ext = preset_eq;
        }
        // The pedal only knows the map in use; the mode and the preset's own map live in the app.
        if slot_changed || self.baseline.as_ref().is_none_or(|b| b.slot != slot) {
            let (mode, knobs) = {
                let p = &self.presets()[slot as usize];
                (p.knob_mode(), p.knobs)
            };
            self.knob_mode = mode;
            self.knobs = knobs;
        }
        if self.knob_mode == KnobMode::Custom {
            if let Some(raw) = st.knobs {
                self.knobs = TonexKnobMap::from_wire(&raw);
            }
        }
        self.fx = st.blocks;
        self.gain = st.blocks[FX_NAM1].p[0];
        self.bass = st.blocks[FX_EQ].p[0];
        self.mid = st.blocks[FX_EQ].p[1];
        self.treble = st.blocks[FX_EQ].p[2];
        if slot_changed || self.baseline.as_ref().is_none_or(|b| b.slot != slot) {
            // Unsaved edits were written into the slot before switching to it (see SelectSlot), so
            // the pedal now reports them: unsaved compared with the preset as saved in the app.
            self.baseline = Some(if self.unsaved_drafts[slot as usize].take().is_some() {
                self.preset_snapshot(slot)
            } else {
                self.live_snapshot()
            });
        }
    }



    fn apply_cc_local(&mut self, cc: u8, value: u8) {
        match cc {
            CC_GAIN => {
                self.gain = value;
                self.fx[FX_NAM1].p[0] = value;
            }
            CC_BASS => {
                self.bass = value;
                self.fx[FX_EQ].p[0] = value;
            }
            CC_MID => {
                self.mid = value;
                self.fx[FX_EQ].p[1] = value;
            }
            CC_TREBLE => {
                self.treble = value;
                self.fx[FX_EQ].p[2] = value;
            }
            CC_VOLUME => self.volume = value,
            CC_BYPASS => self.bypass = value >= 64,
            CC_ROUTE => self.route_mode = if value < 32 { 0 } else if value < 96 { 1 } else { 2 },
            CC_COLOR => self.color_idx = value & 7,
            CC_VOL_FOLLOW => self.vol_follow_knob = value >= 64,
            CC_HP_BOOST => self.hp_boost_cc = value.min(127),
            CC_INPUT_TRIM => self.input_trim_cc = value.min(127),
            CC_STOMP_MODE => self.stomp_mode = if value < 43 { 0 } else if value < 85 { 1 } else { 2 },
            CC_AB_SLOT_A => self.ab_slot_a = value & 0x0F,
            CC_AB_SLOT_B => self.ab_slot_b = value & 0x0F,
            CC_TRAILS => self.trails_enabled = value >= 64,
            CC_TUNER => {
                self.tuner_active = value >= 64;
                if !self.tuner_active {
                    self.tuner_locked = false;
                }
            }
            CC_TUNER_HOLD => self.tuner_hold_enabled = value >= 64,
            CC_TUNER_MUTE => self.tuner_mute = value >= 64,
            _ => {}
        }
    }

    /// What the controller's lights show (the same as the pedal sends to a controller plugged into it).
    pub fn led_state(&self) -> tonex::TonexLedState {
        tonex::TonexLedState {
            active_slot: self.active_slot,
            bypass: self.bypass,
            tuner: self.tuner_active,
            trails: self.trails_enabled,
            fx_enabled: std::array::from_fn(|i| self.fx[i].enabled),
            stomp_mode: self.stomp_mode,
            split: self.split.enabled,
        }
    }

    /// Before the first sync after connecting: reads the pedal's MIDI table (Firmware v1.3.0+) and
    /// returns the mappings made on the pedal since OpenRig last synced (ALT + controller button),
    /// for the app to take in; the sync would otherwise erase them. `Wait` while it reads.
    pub fn check_pedal_map(&mut self) -> PedalMapCheck {
        match self.fw_ver {
            None if self.connected_at.elapsed() < Duration::from_secs(2) => return PedalMapCheck::Wait,
            Some(v) if v >= (1, 3, 0) => {}
            _ => return PedalMapCheck::Ready(Vec::new()),
        }
        let Some(rb) = self.map_readback.as_mut() else {
            if let Some(dev) = self.device.as_mut() {
                let _ = dev.request_midi_map_entry(0);
            }
            self.map_readback = Some(MapReadback { next: 0, count: None, learned: Vec::new(), asked: Instant::now(), done: false });
            return PedalMapCheck::Wait;
        };
        if rb.done {
            return PedalMapCheck::Ready(Vec::new());
        }
        let finished = rb.count.is_some_and(|c| rb.next >= c);
        if !finished && rb.asked.elapsed() < Duration::from_millis(800) {
            return PedalMapCheck::Wait;
        }
        rb.done = true; /* read, or no answer: sync anyway */
        PedalMapCheck::Ready(rb.learned.iter().filter_map(tonex::pedal_entry_mapping).collect())
    }

    fn on_pedal_map_entry(&mut self, index: u8, count: u8, entry: Option<tonex::PedalMapEntry>) {
        let Some(rb) = self.map_readback.as_mut().filter(|rb| !rb.done && rb.next == index) else { return };
        rb.count = Some(count);
        if let Some(e) = entry.filter(|e| e.learned_on_pedal()) {
            rb.learned.push(e);
        }
        rb.next = index + 1;
        if rb.next < count {
            rb.asked = Instant::now();
            if let Some(dev) = self.device.as_mut() {
                let _ = dev.request_midi_map_entry(rb.next);
            }
        }
    }

    /// Replaces the pedal's MIDI table with `map`; `lit` = the controller's usual "lit" value, for
    /// the pad lights of mappings without their own (Firmware v1.3.0+).
    pub fn sync_midi_map_to_device(&mut self, map: &pod_midi::map::MidiMap, lit: u8) {
        let lights = self.fw_ver >= Some((1, 3, 0));
        if let Some(dev) = self.device.as_mut() {
            if let Ok(n) = dev.sync_midi_map(map, lights, lit) {
                self.midi_map_synced = true;
                self.midi_map_save_pending = true;
                if n > 0 {
                    self.status = Some(format!("Synced {n} MIDI mapping(s) to ToneX One onboard memory"));
                }
            }
        }
        self.save_midi_map_if_due();
    }

    /// Can the running firmware put the pedal into SDP mode by itself? A reset only does when the
    /// pedal was powered up in SDP mode (RAM boot); started from flash, it takes Firmware v1.2.16+
    /// (enters the boot ROM's serial downloader).
    pub fn can_reboot_to_sdp(&self) -> bool {
        self.fw_from_flash == Some(false) || self.fw_ver >= Some((1, 2, 16))
    }

    /// Saves the synced MIDI map to the pedal's flash, so it survives a power cycle without a
    /// preset save. Only on firmware started from flash (never over an install from a RAM test);
    /// the pedal writes only when the table changed.
    fn save_midi_map_if_due(&mut self) {
        if !self.midi_map_save_pending || self.fw_from_flash != Some(true) || self.fw_ver < Some((1, 2, 15)) {
            return;
        }
        if let Some(dev) = self.device.as_mut() {
            if dev.save_midi_map().is_ok() {
                self.midi_map_save_pending = false;
            }
        }
    }

    pub fn apply_midi_action(&mut self, action: TonexAction) {
        match action {
            TonexAction::SelectSlot(slot) => self.apply(TonexIntent::SelectSlot(slot)),
            TonexAction::ToggleBypass => self.apply(TonexIntent::ToggleBypass),
            TonexAction::ToggleTuner => {
                let v = if self.tuner_active { 0 } else { 127 };
                self.apply(TonexIntent::SetCc { cc: CC_TUNER, value: v });
            }
            TonexAction::ToggleTrails => {
                let v = if self.trails_enabled { 0 } else { 127 };
                self.apply(TonexIntent::SetCc { cc: CC_TRAILS, value: v });
            }
            TonexAction::ToggleBlock(block) => {
                // From a controller mid-song: no dialog. With two delays on, the pedal plays both at
                // up to 217 ms and the Time knob's note says so.
                if block < FX_NUM_BLOCKS {
                    self.set_fx_enable(block, !self.fx[block].enabled);
                }
            }
            TonexAction::SaveSlot => self.apply(TonexIntent::SaveSlot(self.active_slot)),
            TonexAction::SetStompMode(mode) => {
                let v = match mode { 0 => 0, 1 => 64, _ => 127 };
                self.apply(TonexIntent::SetCc { cc: CC_STOMP_MODE, value: v });
            }
            TonexAction::AbCompare => self.apply(TonexIntent::ToggleAbCompare),
            TonexAction::TapTempo => self.apply(TonexIntent::TapTempo),
            TonexAction::ToggleSplit => {
                let mut sp = self.split;
                sp.enabled = !sp.enabled;
                self.apply(TonexIntent::SetSplitCfg(sp));
            }
            TonexAction::SetSplitBlend(v) => {
                let mut sp = self.split;
                sp.blend_cc = v & 0x7F;
                self.apply(TonexIntent::SetSplitCfg(sp));
            }
            TonexAction::ToggleDiRec => self.apply(TonexIntent::DiLoopToggleRecord),
            TonexAction::ToggleDiPlay => self.apply(TonexIntent::DiLoopTogglePlay),
            TonexAction::TogglePanel(panel) => self.toggle_panel(&panel),
            TonexAction::SetCc { cc, value } => self.apply(TonexIntent::SetCc { cc, value }),
        }
    }

    fn apply_tempo_sync_all(&mut self) {
        let bpm = self.bpm;
        for blk in 0..FX_NUM_BLOCKS {
            let eff = fx_effective_block(blk, self.fx[blk].model);
            let sub = fx_sub_model(blk, self.fx[blk].model);
            if eff == FX_DELAY && self.delay_sync != TempoSubdiv::Free {
                let ms = self.delay_sync.delay_ms(bpm);
                let is_slap = sub == 5;
                let (min_ms, span) = if is_slap { (35.0, 115.0) } else { (40.0, 395.0) };
                let v = (((ms - min_ms) / span).clamp(0.0, 1.0) * 127.0).round() as u8;
                self.apply(TonexIntent::SetFxParam { block: blk, pidx: 0, value: v });
            } else if eff == FX_MOD && self.mod1_sync != TempoSubdiv::Free {
                let hz = self.mod1_sync.lfo_hz(bpm);
                let v = (((hz - 0.12) / 5.5).clamp(0.0, 1.0) * 127.0).round() as u8;
                self.apply(TonexIntent::SetFxParam { block: blk, pidx: 0, value: v });
            } else if eff == FX_MOD2 && self.mod2_sync != TempoSubdiv::Free {
                let hz = self.mod2_sync.lfo_hz(bpm);
                let max_hz = if sub == 3 || sub == 4 { 10.5 } else { 6.5 };
                let v = (((hz - 0.15) / max_hz).clamp(0.0, 1.0) * 127.0).round() as u8;
                self.apply(TonexIntent::SetFxParam { block: blk, pidx: 0, value: v });
            }
        }
    }

    fn push_fx_chain_to_device(&mut self, order: [u8; FX_NUM_BLOCKS], blocks: [TonexFxBlock; FX_NUM_BLOCKS]) {
        if let Some(dev) = self.device.as_mut() {
            let _ = dev.set_fx_order(&order);
            for (blk, fb) in blocks.iter().enumerate() {
                let _ = dev.set_fx_enable(blk as u8, fb.enabled);
                let _ = dev.set_fx_model(blk as u8, fb.model);
                for (pidx, &val) in fb.p.iter().enumerate() {
                    let _ = dev.set_fx_param(blk as u8, pidx as u8, val);
                }
            }
        }
    }

    /// Uploads (or clones from Slot 0 if factory-capture) a saved Setlist preset into ToneX One RAM
    /// along with its full 9-block FX chain, order, knobs, and LED color.
    /// When `silent` is true, writes directly to background RAM (`cmd 0x35` + silent commit) without
    /// ever switching away from the currently audible preset!
    /// The knob map the active preset uses on the pedal.
    pub fn effective_knobs(&self) -> TonexKnobMap {
        self.knob_mode.resolve(self.knobs, self.global_knobs)
    }

    /// How many presets in the active setlist use the Global knob map (the active one as edited).
    pub fn global_knob_users(&self) -> usize {
        (0..NUM_SLOTS)
            .filter(|&i| if i as u8 == self.active_slot { self.knob_mode == KnobMode::Global } else { self.presets()[i].knob_mode() == KnobMode::Global })
            .count()
    }

    fn send_live_knobs(&mut self) {
        let wire = self.effective_knobs().to_wire();
        if let Some(dev) = self.device.as_mut() {
            if dev.set_knob_map(0x7F, &wire).is_err() {
                self.handle_disconnect();
            }
        }
    }

    /// Sends the Global map to every preset on the pedal that uses it (and live, if the active one does).
    fn push_global_knobs(&mut self) {
        let wire = self.global_knobs.to_wire();
        let slots: Vec<u8> = (0..NUM_SLOTS as u8)
            .filter(|&i| i != self.active_slot && (self.valid_mask & (1u16 << i)) != 0)
            .filter(|&i| self.presets()[i as usize].knob_mode() == KnobMode::Global)
            .collect();
        let live = self.knob_mode == KnobMode::Global;
        if let Some(dev) = self.device.as_mut() {
            for i in slots {
                let _ = dev.set_knob_map(i, &wire);
            }
            if live && dev.set_knob_map(0x7F, &wire).is_err() {
                self.handle_disconnect();
            }
        }
    }

    fn push_preset_to_hw(&mut self, slot: u8, silent: bool) -> bool {
        let slot = slot & 0x0F;
        if self.device.is_none() {
            return false;
        }
        let p = self.presets()[slot as usize].clone();
        let global_knobs = self.global_knobs;
        let mut uploaded_any = false;
        let mut ready = false;
        if let Some(path) = &p.capture_path {
            if Path::new(path).exists() && self.upload_file_unit_ex(slot, 0, path, silent) {
                ready = true;
                uploaded_any = true;
            }
        }
        if !ready {
            let already_hw = (self.valid_mask & (1u16 << slot)) != 0;
            if already_hw {
                ready = true;
            } else if !p.name.trim().is_empty() && (self.valid_mask & 1u16) != 0 {
                if let Some(dev) = self.device.as_mut() {
                    let _ = dev.clone_slot(0, slot);
                }
                ready = true;
            }
        }
        if !ready {
            return false;
        }
        if let Some(path2) = &p.nam2_capture_path {
            if Path::new(path2).exists() && self.upload_file_unit_ex(slot, 1, path2, silent) {
                uploaded_any = true;
            }
        }
        if let Some(ir1) = &p.cab1_ir_path {
            if Path::new(ir1).exists() && self.upload_ir_file_ex(slot, 0, ir1, silent) {
                uploaded_any = true;
            }
        }
        if let Some(ir2) = &p.cab2_ir_path {
            if Path::new(ir2).exists() && self.upload_ir_file_ex(slot, 1, ir2, silent) {
                uploaded_any = true;
            }
        }
        // Only pause briefly if a heavy NAM/IR upload just committed; built-in Amp/Cab slots sync instantaneously!
        if uploaded_any {
            std::thread::sleep(Duration::from_millis(2));
        }
        if let Some(dev) = self.device.as_mut() {
            let _ = dev.write_slot_state(
                slot,
                p.gain,
                p.bass,
                p.mid,
                p.treble,
                p.volume,
                p.color_idx & 7,
                p.route_mode & 3,
                &p.chain_order,
                &p.fx,
                &p.block_lane,
                &p.split,
                &p.cab_mics,
            );
            let _ = dev.set_eq_ext(slot, &p.eq_ext.to_bytes(), [p.eq_ext.low_cut_cc, p.eq_ext.high_cut_cc]);
            let _ = dev.set_knob_map(slot, &p.knob_mode().resolve(p.knobs, global_knobs).to_wire());
            let _ = dev.set_slot_draft(slot, false); // the saved preset

            // A setlist push writes up to 16 slots back to back: let the pedal take this one in first.
            let _ = dev.flow_barrier();
            self.draft_on_pedal &= !(1 << slot);
        }
        self.valid_mask |= 1u16 << slot;
        true
    }

    pub fn apply(&mut self, intent: TonexIntent) {
        match intent {
            TonexIntent::Reconnect => self.try_connect(),
            TonexIntent::SelectSlot(slot) => {
                let slot = slot & 0x0F;
                self.selected_slot = slot;
                let loaded_hw = (self.valid_mask & (1u16 << slot)) != 0;
                if slot == self.active_slot && loaded_hw {
                    // Already on this slot — don't reload and wipe any unsaved live edits!
                    return;
                }
                if slot != self.active_slot {
                    self.stash_active_if_dirty();
                }
                if loaded_hw {
                    // Unsaved edits go into the slot first, so the pedal switches straight to them
                    // (nothing is sent after the switch, and every report it sends shows them).
                    if let Some(draft) = self.unsaved_drafts[slot as usize].clone() {
                        if self.device.is_some() {
                            self.write_snapshot_to_slot(slot, &draft, true);
                        }
                    }
                    if let Some(dev) = self.device.as_mut() {
                        if let Err(e) = dev.select_slot(slot) {
                            self.error = Some(format!("MIDI error: {e}"));
                        } else {
                            self.active_slot = slot;
                            self.baseline = None;
                            self.error = None;
                            let _ = dev.ping();
                            let _ = dev.request_fx_state();
                        }
                    }
                } else if self.device.is_some() {
                    // Slot exists in the PC Setlist (or was duplicated) but isn't in RAM yet:
                    // push it silently and then activate it cleanly!
                    if self.push_preset_to_hw(slot, true) {
                        if let Some(dev) = self.device.as_mut() {
                            let _ = dev.select_slot(slot);
                            let _ = dev.ping();
                            let _ = dev.request_fx_state();
                        }
                        self.active_slot = slot;
                        self.baseline = None;
                        self.error = None;
                    }
                }
            }
            TonexIntent::SelectSetlist(idx) => {
                if idx < self.setlists.len() && idx != self.active_setlist {
                    self.switch_setlist(idx);
                }
            }
            TonexIntent::NewSetlist => {
                let n = self.setlists.len() + 1;
                self.setlists.push(TonexSetlist::default_setlist(&format!("Setlist {n}")));
                self.active_setlist = self.setlists.len() - 1;
                self.save_bank();
            }
            TonexIntent::RenameSetlist { idx, name } => {
                if let Some(sl) = self.setlists.get_mut(idx) {
                    sl.name = name;
                    self.save_bank();
                }
            }
            TonexIntent::DeleteSetlist(idx) => {
                if self.setlists.len() > 1 && idx < self.setlists.len() {
                    let was_active = idx == self.active_setlist;
                    self.setlists.remove(idx);
                    self.pedal_setlist = adjust_setlist_index_after_delete(self.pedal_setlist, idx);
                    if was_active {
                        // Its neighbour takes over: the pedal must get its presets, not keep the deleted ones.
                        self.switch_setlist(idx.min(self.setlists.len() - 1));
                    } else {
                        // Keep the same setlist active, whose index moves down when one before it goes.
                        if idx < self.active_setlist {
                            self.active_setlist -= 1;
                        }
                        self.save_bank();
                    }
                }
            }
            TonexIntent::SetCc { cc, value } => {
                self.apply_cc_local(cc, value);
                if matches!(cc, CC_VOL_FOLLOW | CC_HP_BOOST | CC_INPUT_TRIM | CC_STOMP_MODE | CC_AB_SLOT_A | CC_AB_SLOT_B | CC_TRAILS | CC_TUNER_HOLD | CC_TUNER_MUTE) {
                    self.save_bank();
                }
                if let Some(dev) = self.device.as_mut() {
                    if let Err(e) = dev.set_cc(cc, value) {
                        self.error = Some(format!("MIDI error: {e}"));
                    }
                }
            }
            TonexIntent::ToggleBypass => {
                let val = if self.bypass { 0 } else { 127 };
                self.apply(TonexIntent::SetCc { cc: CC_BYPASS, value: val });
            }
            TonexIntent::RenameSlot { slot, name } => {
                if let Some(p) = self.presets_mut().get_mut(slot as usize) {
                    p.name = name;
                    self.save_bank();
                }
            }
            TonexIntent::SaveSlot(slot) => {
                let slot = slot & 0x0F;
                let idx = (slot as usize).min(NUM_SLOTS - 1);
                // If saving a non-active slot that has a stashed unsaved draft, save ITS draft
                // silently to ToneX One background RAM (cmd 0x35) without interrupting playback!
                let snap = if slot == self.active_slot {
                    self.unsaved_drafts[idx] = None;
                    self.live_snapshot()
                } else if let Some(draft) = self.unsaved_drafts[idx].take() {
                    draft
                } else {
                    self.live_snapshot()
                };
                if let Some(p) = self.presets_mut().get_mut(idx) {
                    p.gain = snap.gain;
                    p.bass = snap.bass;
                    p.mid = snap.mid;
                    p.treble = snap.treble;
                    p.volume = snap.volume;
                    p.color_idx = snap.color_idx;
                    p.route_mode = snap.route_mode;
                    p.chain_order = snap.chain_order;
                    p.block_lane = snap.block_lane;
                    p.split = snap.split;
                    p.cab_mics = snap.cab_mics;
                    p.eq_ext = snap.eq_ext;
                    p.knobs = snap.knobs;
                    p.knob_mode = Some(snap.knob_mode);
                    p.fx = snap.fx;
                }
                self.save_bank();
                if let Some(dev) = self.device.as_mut() {
                    if slot == self.active_slot {
                        let _ = dev.set_eq_ext(0x7F, &snap.eq_ext.to_bytes(), [snap.eq_ext.low_cut_cc, snap.eq_ext.high_cut_cc]);
                        let _ = dev.set_knob_map(0x7F, &snap.knob_mode.resolve(snap.knobs, self.global_knobs).to_wire());
                        let _ = dev.save_slot_params(slot); // also clears the slot's unsaved mark
                    }
                }
                if slot == self.active_slot {
                    self.draft_on_pedal &= !(1 << slot);
                } else {
                    self.write_snapshot_to_slot(slot, &snap, false);
                }
                if slot == self.active_slot {
                    self.baseline = Some(snap);
                }
                self.status = Some(format!("Saved preset & FX chain to slot {}", slot + 1));
            }
            TonexIntent::SetAutosave(on) => {
                if let Some(dev) = self.device.as_mut() {
                    let _ = dev.set_autosave(on); // the pedal answers with its new state
                }
                if let Some(a) = self.autosave.as_mut() {
                    a.enabled = on;
                }
                self.status = Some(if on {
                    "Auto-save on: edits made on the pedal are saved once you stop playing".into()
                } else {
                    "Auto-save off".into()
                });
            }
            TonexIntent::RevertSlot(slot) => {
                let slot = slot & 0x0F;
                let idx = (slot as usize).min(NUM_SLOTS - 1);
                self.unsaved_drafts[idx] = None;
                // Its RAM may hold unsaved edits written into it: put the saved preset back first.
                if self.draft_on_pedal & (1 << slot) != 0 {
                    let saved = self.preset_snapshot(slot);
                    self.write_snapshot_to_slot(slot, &saved, false);
                }
                if slot != self.active_slot {
                    self.status = Some(format!("Discarded unsaved changes on slot {}", slot + 1));
                } else if let Some(base) = self.baseline.clone().filter(|b| b.slot == slot) {
                    self.apply_snapshot_live(&base);
                    self.status = Some(format!("Reset unsaved changes on slot {}", slot + 1));
                } else if let Some(dev) = self.device.as_mut() {
                    let _ = dev.select_slot(slot);
                    let _ = dev.ping();
                    let _ = dev.request_fx_state();
                    self.baseline = None;
                    self.status = Some(format!("Reloaded slot {} from ToneX One", slot + 1));
                }
            }
            TonexIntent::OpenDuplicateModal(src_slot) => {
                let s = src_slot & 0x0F;
                let base_name = self.presets()[s as usize].name.clone();
                let name = if base_name.trim().is_empty() {
                    format!("Slot {} Copy", s + 1)
                } else {
                    format!("{base_name} (Copy)")
                };
                self.dup_modal = Some(DuplicateDraft {
                    src_slot: s,
                    dst_setlist: self.active_setlist,
                    name,
                });
            }
            TonexIntent::DuplicateSlot { src_slot, dst_setlist, dst_slot, name } => {
                let src = src_slot & 0x0F;
                let dst = dst_slot & 0x0F;
                if dst_setlist >= self.setlists.len() {
                    return;
                }
                // Snapshot source preset (using live parameters if duplicating the active slot!)
                let mut cloned = self.presets()[src as usize].clone();
                if src == self.active_slot {
                    cloned.gain = self.gain;
                    cloned.bass = self.bass;
                    cloned.mid = self.mid;
                    cloned.treble = self.treble;
                    cloned.volume = self.volume;
                    cloned.color_idx = self.color_idx;
                    cloned.route_mode = self.route_mode;
                    cloned.chain_order = self.chain_order;
                    cloned.block_lane = self.block_lane;
                    cloned.split = self.split;
                    cloned.cab_mics = self.cab_mics;
                    cloned.eq_ext = self.eq_ext;
                    cloned.knobs = self.knobs;
                    cloned.knob_mode = Some(self.knob_mode);
                    cloned.fx = self.fx;
                }
                let trimmed = name.trim();
                if !trimmed.is_empty() {
                    cloned.name = trimmed.chars().take(24).collect();
                }
                self.setlists[dst_setlist].slots[dst as usize] = cloned.clone();
                self.save_bank();

                // If duplicating within the active setlist and connected to ToneX One, mirror to hardware RAM!
                if dst_setlist == self.active_setlist && self.device.is_some() {
                    let src_hw = (self.valid_mask & (1u16 << src)) != 0;
                    if src == self.active_slot {
                        if let Some(dev) = self.device.as_mut() {
                            let _ = dev.save_slot_params(src);
                        }
                    }
                    if src_hw {
                        if let Some(dev) = self.device.as_mut() {
                            let _ = dev.clone_slot(src, dst);
                            let _ = dev.select_slot(dst);
                            self.valid_mask |= 1u16 << dst;
                            self.active_slot = dst;
                            self.selected_slot = dst;
                            let _ = dev.ping();
                            let _ = dev.request_fx_state();
                        }
                    } else if let Some(path) = &cloned.capture_path {
                        let _ = self.upload_file_unit(dst, 0, path);
                        if let Some(path2) = &cloned.nam2_capture_path {
                            let _ = self.upload_file_unit(dst, 1, path2);
                        }
                        self.push_fx_chain_to_device(cloned.chain_order, cloned.fx);
                        if let Some(dev) = self.device.as_mut() {
                            let _ = dev.save_slot_params(dst);
                        }
                        self.selected_slot = dst;
                    }
                }
                let dst_sl_name = self.setlists[dst_setlist].name.clone();
                self.status = Some(format!(
                    "Duplicated \"{}\" -> {} Slot {}",
                    cloned.name,
                    dst_sl_name,
                    dst + 1
                ));
            }
            TonexIntent::SwapSlots { a, b } => {
                let a = a & 0x0F;
                let b = b & 0x0F;
                if a == b {
                    return;
                }
                let was_dirty = self.is_dirty();
                let live_save = if self.active_slot == a || self.active_slot == b {
                    Some((
                        self.gain,
                        self.bass,
                        self.mid,
                        self.treble,
                        self.volume,
                        self.color_idx,
                        self.route_mode,
                        self.chain_order,
                        self.fx,
                    ))
                } else {
                    None
                };

                self.presets_mut().swap(a as usize, b as usize);
                self.unsaved_drafts.swap(a as usize, b as usize);
                if let Some(d) = self.unsaved_drafts[a as usize].as_mut() {
                    d.slot = a;
                }
                if let Some(d) = self.unsaved_drafts[b as usize].as_mut() {
                    d.slot = b;
                }
                self.save_bank();

                let mut new_active = self.active_slot;
                if self.active_slot == a {
                    new_active = b;
                } else if self.active_slot == b {
                    new_active = a;
                }
                if self.selected_slot == a {
                    self.selected_slot = b;
                } else if self.selected_slot == b {
                    self.selected_slot = a;
                }
                if let Some(base) = self.baseline.as_mut() {
                    if base.slot == a {
                        base.slot = b;
                    } else if base.slot == b {
                        base.slot = a;
                    }
                }

                if self.device.is_some() {
                    let hw_a = (self.valid_mask & (1u16 << a)) != 0;
                    let hw_b = (self.valid_mask & (1u16 << b)) != 0;
                    let p_a = self.presets()[a as usize].clone();
                    let p_b = self.presets()[b as usize].clone();
                    let both_have_files = p_a.capture_path.is_some() && p_b.capture_path.is_some();

                    if hw_a && hw_b && both_have_files {
                        let _ = self.push_preset_to_hw(a, true);
                        let _ = self.push_preset_to_hw(b, true);
                    } else if hw_a && hw_b {
                        if let Some(tmp) = (0..NUM_SLOTS as u8)
                            .find(|&t| t != a && t != b && (self.valid_mask & (1u16 << t)) == 0)
                        {
                            if let Some(dev) = self.device.as_mut() {
                                let _ = dev.clone_slot(a, tmp);
                                let _ = dev.clone_slot(b, a);
                                let _ = dev.clone_slot(tmp, b);
                            }
                        } else {
                            let _ = self.push_preset_to_hw(a, true);
                            let _ = self.push_preset_to_hw(b, true);
                        }
                    } else if hw_a && !hw_b {
                        if let Some(dev) = self.device.as_mut() {
                            let _ = dev.clone_slot(a, b);
                        }
                        self.valid_mask |= 1u16 << b;
                        if p_a.capture_path.is_some() || p_a.nam2_capture_path.is_some() {
                            let _ = self.push_preset_to_hw(a, true);
                        }
                    } else if hw_b && !hw_a {
                        if let Some(dev) = self.device.as_mut() {
                            let _ = dev.clone_slot(b, a);
                        }
                        self.valid_mask |= 1u16 << a;
                        if p_b.capture_path.is_some() || p_b.nam2_capture_path.is_some() {
                            let _ = self.push_preset_to_hw(b, true);
                        }
                    } else {
                        if p_a.capture_path.is_some() || p_a.nam2_capture_path.is_some() {
                            let _ = self.push_preset_to_hw(a, true);
                        }
                        if p_b.capture_path.is_some() || p_b.nam2_capture_path.is_some() {
                            let _ = self.push_preset_to_hw(b, true);
                        }
                    }

                    if new_active != self.active_slot {
                        self.active_slot = new_active;
                        if let Some(dev) = self.device.as_mut() {
                            let _ = dev.select_slot(new_active);
                        }
                        if was_dirty {
                            if let Some((g, ba, mi, tr, vo, co, ro, ord, fx)) = live_save {
                                self.gain = g;
                                self.bass = ba;
                                self.mid = mi;
                                self.treble = tr;
                                self.volume = vo;
                                self.color_idx = co;
                                self.route_mode = ro;
                                self.chain_order = ord;
                                self.fx = fx;
                                if let Some(dev) = self.device.as_mut() {
                                    let _ = dev.set_cc(CC_GAIN, g);
                                    let _ = dev.set_cc(CC_BASS, ba);
                                    let _ = dev.set_cc(CC_MID, mi);
                                    let _ = dev.set_cc(CC_TREBLE, tr);
                                    let _ = dev.set_cc(CC_COLOR, co & 7);
                                    let route_cc = match ro {
                                        0 => 0,
                                        1 => 64,
                                        _ => 127,
                                    };
                                    let _ = dev.set_cc(CC_ROUTE, route_cc);
                                    if !self.vol_follow_knob {
                                        let _ = dev.set_cc(CC_VOLUME, vo);
                                    }
                                }
                                self.push_fx_chain_to_device(ord, fx);
                            }
                        }
                        if let Some(dev) = self.device.as_mut() {
                            let _ = dev.ping();
                            let _ = dev.request_fx_state();
                        }
                    }
                } else {
                    self.active_slot = new_active;
                }

                self.status = Some(format!("Swapped Slot {:02} ↔ Slot {:02}", a + 1, b + 1));
            }
            TonexIntent::SetExtStompCfg { count, led_mode, bank_colors, slots } => {
                self.ext_count = count.clamp(2, NUM_SLOTS as u8);
                self.ext_led_mode = led_mode.min(3);
                self.ext_bank_colors = bank_colors;
                self.ext_slots = slots;
                self.save_bank();
                if let Some(dev) = self.device.as_mut() {
                    let _ = dev.set_ext_stomp_cfg(
                        self.ext_count,
                        self.ext_led_mode,
                        &self.ext_bank_colors,
                        &self.ext_slots,
                    );
                }
            }
            TonexIntent::PickCaptureFile { slot, nam_unit } => {
                if let Some(path) = rfd::FileDialog::new()
                    .add_filter("NAM A2 Capture", &["nam", "namb"])
                    .pick_file()
                {
                    let path_str = path.to_string_lossy().into_owned();
                    self.upload_file_unit(slot, nam_unit, &path_str);
                }
            }
            TonexIntent::UploadCaptureFile { slot, nam_unit, path } => {
                self.upload_file_unit(slot, nam_unit, &path);
            }
            TonexIntent::ClearNam2(slot) => {
                let idx = (slot as usize).min(NUM_SLOTS - 1);
                if let Some(p) = self.presets_mut().get_mut(idx) {
                    p.nam2_capture_path = None;
                    p.nam2_name.clear();
                    p.nam2_meta_note.clear();
                    p.fx[FX_NAM2].enabled = false;
                }
                self.nam2_ready = false;
                self.fx[FX_NAM2].enabled = false;
                self.save_bank();
                if let Some(dev) = self.device.as_mut() {
                    let _ = dev.clear_nam2(slot);
                }
                self.status = Some(format!("Cleared NAM 2 on slot {}", slot + 1));
            }
            TonexIntent::PickIrFile { slot, cab_unit } => {
                if let Some(path) = rfd::FileDialog::new()
                    .add_filter("Cabinet Impulse Response (.wav)", &["wav", "WAV"])
                    .pick_file()
                {
                    let path_str = path.to_string_lossy().into_owned();
                    self.request_ir_load(slot, cab_unit, path_str);
                }
            }
            TonexIntent::IrPromptAnswer(choice) => self.answer_ir_prompt(choice),
            TonexIntent::ClearIr { slot, cab_unit } => {
                let slot = slot & 0x0F;
                let unit = cab_unit & 1;
                let blk = if unit == 0 { FX_CAB1 } else { FX_CAB2 };
                let def_model = if unit == 0 { 1 } else { 2 };
                if let Some(p) = self.presets_mut().get_mut(slot as usize) {
                    if unit == 0 {
                        p.cab1_ir_path = None;
                        p.cab1_ir_name.clear();
                    } else {
                        p.cab2_ir_path = None;
                        p.cab2_ir_name.clear();
                    }
                    if p.fx[blk].model == 0 {
                        p.fx[blk].model = def_model;
                    }
                }
                if slot == self.active_slot {
                    if unit == 0 {
                        self.cab1_ir_ready = false;
                    } else {
                        self.cab2_ir_ready = false;
                    }
                    if self.fx[blk].model == 0 {
                        self.fx[blk].model = def_model;
                    }
                }
                self.save_bank();
                if let Some(dev) = self.device.as_mut() {
                    let _ = dev.clear_ir_unit(slot, unit);
                }
                self.status = Some(format!("Cleared custom .wav IR on CAB {}", unit + 1));
            }
            TonexIntent::SetAutoLevelNam(on) => {
                self.auto_level_nam = on;
                self.save_bank();
            }
            TonexIntent::SetSplitCfg(sp) => {
                self.split = sp;
                if let Some(dev) = self.device.as_mut() {
                    let _ = dev.set_split_cfg(&self.split, &self.block_lane);
                }
            }
            TonexIntent::SetCabMic { unit, cfg } => {
                let u = unit & 1;
                self.cab_mics[u] = cfg;
                if self.last_mic_tx.elapsed() >= Duration::from_millis(16) {
                    self.last_mic_tx = Instant::now();
                    self.pending_mic_send[u] = None;
                    if let Some(dev) = self.device.as_mut() {
                        if dev.set_cab_mic(u as u8, &cfg).is_err() {
                            self.handle_disconnect();
                        }
                    }
                } else {
                    self.pending_mic_send[u] = Some(cfg);
                }
            }
            TonexIntent::SetKnob { layer, knob, target } => {
                if layer < 2 && knob < 4 {
                    // Edits the map the preset uses: a Factory preset becomes Custom first.
                    if self.knob_mode == KnobMode::Factory {
                        self.knob_mode = KnobMode::Custom;
                        self.knobs = TonexKnobMap::default();
                    }
                    let map = if self.knob_mode == KnobMode::Global { &mut self.global_knobs } else { &mut self.knobs };
                    match target {
                        Some(t) => map.assign(layer, knob, t),
                        None => map.clear(layer, knob),
                    }
                    if self.knob_mode == KnobMode::Global {
                        self.save_bank();
                        self.push_global_knobs();
                    } else {
                        self.send_live_knobs();
                    }
                }
            }
            TonexIntent::SetKnobMode(mode) => {
                self.knob_mode = mode;
                self.send_live_knobs();
            }
            TonexIntent::SetEqExt(cfg) => {
                self.eq_ext = cfg;
                if self.last_eq_tx.elapsed() >= Duration::from_millis(16) {
                    self.last_eq_tx = Instant::now();
                    self.pending_eq_send = None;
                    if let Some(dev) = self.device.as_mut() {
                        if dev.set_eq_ext(0x7F, &cfg.to_bytes(), [cfg.low_cut_cc, cfg.high_cut_cc]).is_err() {
                            self.handle_disconnect();
                        }
                    }
                } else {
                    self.pending_eq_send = Some(cfg);
                }
            }
            TonexIntent::SetBlockLane { block, lane } => {
                if block < FX_NUM_BLOCKS {
                    self.block_lane[block] = lane & 3;
                    if let Some(dev) = self.device.as_mut() {
                        let _ = dev.set_split_cfg(&self.split, &self.block_lane);
                    }
                }
            }
            TonexIntent::MoveBlockToLane { block, lane, target_pos } => {
                if block < FX_NUM_BLOCKS {
                    self.block_lane[block] = lane & 3;
                    if let Some(to_pos) = target_pos {
                        if let Some(from_pos) = self.chain_order.iter().position(|&b| b as usize == block) {
                            let dst = to_pos.min(FX_NUM_BLOCKS - 1);
                            if from_pos != dst {
                                let mut v = self.chain_order.to_vec();
                                let item = v.remove(from_pos);
                                v.insert(dst, item);
                                for (i, b) in v.into_iter().enumerate() {
                                    self.chain_order[i] = b;
                                }
                                let ord = self.chain_order;
                                if let Some(dev) = self.device.as_mut() {
                                    let _ = dev.set_fx_order(&ord);
                                }
                            }
                        }
                    }
                    if let Some(dev) = self.device.as_mut() {
                        let _ = dev.set_split_cfg(&self.split, &self.block_lane);
                    }
                }
            }
            TonexIntent::BrowseTone3000 { .. } => {
                // Handled in App so it opens the TONE3000 window targeted to (slot, nam_unit)
            }
            TonexIntent::SelectNode(node) => {
                if let TonexSelection::Block(blk) = node {
                    if blk >= FX_NUM_BLOCKS {
                        return;
                    }
                }
                self.selected_node = node;
                self.scroll_to_node = true;
            }
            TonexIntent::SetFxEnable { block, enabled } if block == FX_CAB2 && enabled && self.cab1_long(self.active_slot) => {
                let _ = enabled;
                self.ir_prompt = Some(IrPrompt::MemoryFull { slot: self.active_slot, then: Cab2Action::Enable });
            }
            TonexIntent::SetFxEnable { block, enabled } => {
                if block < FX_NUM_BLOCKS {
                    if enabled && !self.fx[block].enabled {
                        let mut after = self.fx;
                        after[block].enabled = true;
                        let long = self.delay_fit_plan(&after, block);
                        if !long.is_empty() {
                            self.delay_cap_prompt = Some(DelayCapPrompt { pending: DelayCapPending::Enable(block), long });
                            return;
                        }
                    }
                    self.set_fx_enable(block, enabled);
                }
            }
            TonexIntent::DelayCapAnswer(go) => {
                if let Some(p) = self.delay_cap_prompt.take() {
                    if go {
                        for &(b, _, p0) in &p.long {
                            self.apply(TonexIntent::SetFxParam { block: b, pidx: 0, value: p0 });
                        }
                        match p.pending {
                            DelayCapPending::Enable(b) => self.set_fx_enable(b, true),
                            DelayCapPending::Category { block } => self.set_block_category(block, FX_DELAY, true),
                        }
                    }
                }
            }
            TonexIntent::SetFxModel { block, model } => {
                if block < FX_NUM_BLOCKS {
                    let m = model & 0x7F;
                    if fx_is_assignable(block) {
                        if let Some(why) = self.fx_limit_reason(block, fx_effective_block(block, m), fx_sub_model(block, m)) {
                            self.limit_prompt = Some(why);
                            return;
                        }
                    }
                    let prev_m = self.fx[block].model;
                    self.fx[block].model = m;
                    // Cab 1 back on its long IR: it takes Cab 2's memory again, so Cab 2 goes off.
                    if block == FX_CAB1 && m == 0 && prev_m != 0 && self.cab1_long(self.active_slot) && self.fx[FX_CAB2].enabled {
                        self.apply(TonexIntent::SetFxEnable { block: FX_CAB2, enabled: false });
                        self.status = Some("Cab 2 turned off: Cab 1's IR is 2048 samples and uses its memory".into());
                    }
                    // When switching AMP/NAM1 or AMP/NAM2 from NAM (0) -> Built-in Amp (1..16),
                    // initialize sensible amp defaults (Master=64, Voice=64, Level=64) if Level was 0!
                    if (block == FX_NAM1 || block == FX_NAM2) && prev_m == 0 && m >= 1 && self.fx[block].p[3] == 0 {
                        self.fx[block].p[1] = 64; // Master/Sag
                        self.fx[block].p[2] = 64; // Tone/Presence
                        self.fx[block].p[3] = 64; // Level 0 dB
                        if let Some(dev) = self.device.as_mut() {
                            let _ = dev.set_fx_param(block as u8, 1, 64);
                            let _ = dev.set_fx_param(block as u8, 2, 64);
                            let _ = dev.set_fx_param(block as u8, 3, 64);
                        }
                    }
                    // Back from a Built-in Amp (1..16) to NAM (0): the amp's Master / Voice / Level mean
                    // other things to a capture (Voice would play as Wet/Dry Mix, blending in dry DI), so
                    // they go back to the NAM defaults: Level 0 dB, 100% wet. Gain (CC 14, the Main knob)
                    // drives the input in both, so it stays.
                    if (block == FX_NAM1 || block == FX_NAM2) && prev_m >= 1 && m == 0 {
                        let d = default_fx_blocks()[block].p;
                        self.fx[block].p[1..].copy_from_slice(&d[1..]);
                        if let Some(dev) = self.device.as_mut() {
                            // The capture first, so the amp never plays these values.
                            let _ = dev.set_fx_model(block as u8, m);
                            for (pidx, &v) in d.iter().enumerate().skip(1) {
                                let _ = dev.set_fx_param(block as u8, pidx as u8, v);
                            }
                        }
                    }
                    // When switching an EQ block into 3-Band Parametric (4) or 10-Band Parametric (6)
                    // while currently flat on the other layout's default frequencies, load musical defaults!
                    if fx_effective_block(block, m) == FX_EQ {
                        let sub = fx_sub_model(block, m);
                        if sub == 4 && self.eq_ext == MultiBandEqCfg::default_10band() {
                            self.eq_ext = MultiBandEqCfg::default_3band_parametric();
                            if let Some(dev) = self.device.as_mut() {
                                let _ = dev.set_eq_ext(0x7F, &self.eq_ext.to_bytes(), [self.eq_ext.low_cut_cc, self.eq_ext.high_cut_cc]);
                            }
                        } else if (sub == 5 || sub == 6) && self.eq_ext == MultiBandEqCfg::default_3band_parametric() {
                            self.eq_ext = MultiBandEqCfg::default_10band();
                            if let Some(dev) = self.device.as_mut() {
                                let _ = dev.set_eq_ext(0x7F, &self.eq_ext.to_bytes(), [self.eq_ext.low_cut_cc, self.eq_ext.high_cut_cc]);
                            }
                        }
                    }
                    // A different compressor model: its knobs mean different things (Ratio, Speed,
                    // Attack...), so it starts from that model's own settings.
                    if fx_effective_block(block, m) == FX_COMP
                        && fx_effective_block(block, prev_m) == FX_COMP
                        && fx_sub_model(block, m) != fx_sub_model(block, prev_m)
                    {
                        let d = pod_midi::tonex_comp::comp_model(fx_sub_model(block, m)).defaults;
                        self.fx[block].p = d;
                        if let Some(dev) = self.device.as_mut() {
                            for (pidx, &v) in d.iter().enumerate() {
                                let _ = dev.set_fx_param(block as u8, pidx as u8, v);
                            }
                        }
                    }
                    if let Some(dev) = self.device.as_mut() {
                        let _ = dev.set_fx_model(block as u8, m);
                    }
                }
            }
            TonexIntent::SetFxParam { block, pidx, value } => {
                if block < FX_NUM_BLOCKS && pidx < 4 {
                    let v = value.min(127);
                    self.fx[block].p[pidx] = v;
                    if block == FX_NAM1 && pidx == 0 { self.gain = v; }
                    if block == FX_EQ && pidx == 0 { self.bass = v; }
                    if block == FX_EQ && pidx == 1 { self.mid = v; }
                    if block == FX_EQ && pidx == 2 { self.treble = v; }
                    if let Some(dev) = self.device.as_mut() {
                        let _ = dev.set_fx_param(block as u8, pidx as u8, v);
                    }
                }
            }
            TonexIntent::MoveFxBlockTo { block, to_pos } => {
                if let Some(from_pos) = self.chain_order.iter().position(|&b| b as usize == block) {
                    let dst = to_pos.min(FX_NUM_BLOCKS - 1);
                    if from_pos != dst {
                        let mut v = self.chain_order.to_vec();
                        let item = v.remove(from_pos);
                        v.insert(dst, item);
                        for (i, b) in v.into_iter().enumerate() {
                            self.chain_order[i] = b;
                        }
                        let ord = self.chain_order;
                        if let Some(dev) = self.device.as_mut() {
                            let _ = dev.set_fx_order(&ord);
                        }
                    }
                }
            }
            TonexIntent::ApplyFxPreset { block, model, p } => {
                if block < FX_NUM_BLOCKS {
                    let eff_blk = fx_effective_block(block, self.fx[block].model);
                    let encoded = fx_encode_model(block, eff_blk, model);
                    self.fx[block].enabled = true;
                    self.fx[block].model = encoded;
                    self.fx[block].p = p;
                    if block == FX_NAM1 { self.gain = p[0]; }
                    if block == FX_EQ && eff_blk == FX_EQ {
                        self.bass = p[0];
                        self.mid = p[1];
                        self.treble = p[2];
                    }
                    if let Some(dev) = self.device.as_mut() {
                        let _ = dev.set_fx_enable(block as u8, true);
                        let _ = dev.set_fx_model(block as u8, encoded);
                        for (pidx, &val) in p.iter().enumerate() {
                            let _ = dev.set_fx_param(block as u8, pidx as u8, val & 0x7F);
                        }
                    }
                }
            }
            TonexIntent::SaveFxFavorite { block, name } => {
                if block < FX_NUM_BLOCKS {
                    let fb = self.fx[block];
                    let eff_blk = fx_effective_block(block, fb.model);
                    let sub_m = fx_sub_model(block, fb.model);
                    self.fx_favorites.add(eff_blk, name.clone(), sub_m, fb.p);
                    self.status = Some(format!("Saved favorite \"{}\"", name.trim()));
                }
            }
            TonexIntent::DeleteFxFavorite { block, name } => {
                let eff_blk = if block < FX_NUM_BLOCKS {
                    fx_effective_block(block, self.fx[block].model)
                } else {
                    block
                };
                self.fx_favorites.remove(eff_blk, &name);
            }
            TonexIntent::ToggleAbCompare => {
                let cur = self.live_snapshot();
                if let Some(mut ab) = self.ab_compare.take() {
                    let next = ab.other;
                    ab.other = cur;
                    ab.listening_b = !ab.listening_b;
                    self.apply_snapshot_live(&next);
                    self.status = Some(if ab.listening_b {
                        "A/B Compare: listening to Reference B".into()
                    } else {
                        "A/B Compare: listening to Live A".into()
                    });
                    self.ab_compare = Some(ab);
                } else {
                    self.ab_compare = Some(AbCompareState {
                        other: cur,
                        listening_b: false,
                    });
                    self.status = Some("Captured Reference B — tweak rig and click A/B to compare!".into());
                }
            }
            TonexIntent::ClearAbCompare => {
                self.ab_compare = None;
                self.status = Some("Exited A/B compare (kept current tone)".into());
            }
            TonexIntent::TapTempo => {
                let now = Instant::now();
                if self.tap_times.last().is_some_and(|t| now.duration_since(*t) > Duration::from_secs(2)) {
                    self.tap_times.clear();
                }
                self.tap_times.push(now);
                if self.tap_times.len() > 5 {
                    self.tap_times.remove(0);
                }
                if self.tap_times.len() >= 2 {
                    let intervals: Vec<f32> = self
                        .tap_times
                        .windows(2)
                        .map(|w| w[1].duration_since(w[0]).as_secs_f32())
                        .filter(|&dt| dt > 0.15 && dt < 2.0)
                        .collect();
                    if !intervals.is_empty() {
                        let avg = intervals.iter().sum::<f32>() / intervals.len() as f32;
                        self.bpm = (60.0 / avg).clamp(40.0, 240.0).round();
                        self.apply_tempo_sync_all();
                        self.status = Some(format!("Tap Tempo: {:.0} BPM", self.bpm));
                    }
                }
            }
            TonexIntent::SetBpm(bpm) => {
                self.bpm = bpm.clamp(40.0, 240.0);
                self.apply_tempo_sync_all();
            }
            TonexIntent::SetTempoSync { block, subdiv } => {
                let eff = if block < FX_NUM_BLOCKS {
                    fx_effective_block(block, self.fx[block].model)
                } else {
                    block
                };
                match eff {
                    FX_DELAY => self.delay_sync = subdiv,
                    FX_MOD => self.mod1_sync = subdiv,
                    FX_MOD2 => self.mod2_sync = subdiv,
                    _ => {}
                }
                self.apply_tempo_sync_all();
            }
            TonexIntent::PushAllSaved => {
                let presets = self.presets().to_vec();
                let mut pushed = 0usize;
                for (i, p) in presets.iter().enumerate() {
                    let slot = i as u8;
                    if p.capture_path.is_some() || p.nam2_capture_path.is_some() || !p.name.trim().is_empty() {
                        if self.push_preset_to_hw(slot, true) {
                            pushed += 1;
                        }
                    }
                }
                if let Some(dev) = self.device.as_mut() {
                    let _ = dev.ping();
                    let _ = dev.request_fx_state();
                }
                if self.device.is_some() {
                    self.pedal_setlist = Some(self.active_setlist);
                    self.save_bank();
                }
                self.baseline = None;
                self.status = Some(format!(
                    "Silently pushed {pushed} preset(s) from \"{}\" to ToneX One RAM",
                    self.setlists[self.active_setlist].name
                ));
            }
            TonexIntent::RebootToSdp => {
                if let Some(dev) = self.device.as_mut() {
                    let _ = dev.reboot_to_sdp();
                }
                self.device = None;
                self.status = Some("Rebooted ToneX One into SDP mode".into());
            }
            TonexIntent::SetAudioConfig(new_cfg) => {
                let send_changed = self.audio.input_send_enabled != new_cfg.input_send_enabled;
                let send_on = new_cfg.input_send_enabled;
                self.audio = new_cfg;
                self.audio_bridge.update_config(self.audio.clone());
                if send_changed {
                    if let Some(dev) = self.device.as_mut() {
                        let _ = dev.set_cc(CC_USB_REAMP, if send_on { 127 } else { 0 });
                    }
                }
                self.save_bank();
            }
            TonexIntent::RefreshAudioDevices => {
                self.output_devices = tonex_audio::list_output_devices();
                self.input_devices = tonex_audio::list_input_devices();
            }
            TonexIntent::DiLoopToggleRecord => {
                use crate::di_looper::LooperMode;
                let mode = self.di_looper.snapshot().mode;
                if matches!(mode, LooperMode::Armed | LooperMode::Recording) {
                    let has_audio = self.di_looper.stop_record_and_play();
                    self.finish_di_record_routing(has_audio);
                } else {
                    // Remember previous route_mode (except internal Test Riff -> restore to Stereo Wet)
                    let restore_mode = if self.route_mode == 2 { 0 } else { self.route_mode };
                    self.di_pre_rec_route = Some(restore_mode);
                    // Turn off USB Re-Amp during recording so we record live 1/4" guitar cleanly,
                    // and switch ToneX One to L=Wet / R=Dry so Right USB channel carries pure dry DI!
                    if let Some(dev) = self.device.as_mut() {
                        let _ = dev.set_cc(CC_USB_REAMP, 0);
                        let _ = dev.set_cc(CC_ROUTE, 64); // L=Wet / R=Dry
                    }
                    self.route_mode = 1;
                    self.di_looper.start_record();
                }
            }
            TonexIntent::DiLoopTogglePlay => {
                use crate::di_looper::LooperMode;
                let snap = self.di_looper.snapshot();
                match snap.mode {
                    LooperMode::Playing => {
                        self.di_looper.stop();
                        self.set_di_reamp(false);
                    }
                    LooperMode::Armed | LooperMode::Recording => {
                        let has_audio = self.di_looper.stop_record_and_play();
                        self.finish_di_record_routing(has_audio);
                    }
                    LooperMode::Idle => {
                        if self.di_looper.start_play() {
                            if self.route_mode == 2 {
                                self.route_mode = 0;
                                if let Some(dev) = self.device.as_mut() {
                                    let _ = dev.set_cc(CC_ROUTE, 0);
                                }
                            }
                            self.set_di_reamp(true);
                        }
                    }
                }
            }
            TonexIntent::DiLoopStop => {
                use crate::di_looper::LooperMode;
                let mode = self.di_looper.snapshot().mode;
                self.di_looper.stop();
                if matches!(mode, LooperMode::Armed | LooperMode::Recording) {
                    self.finish_di_record_routing(false);
                } else {
                    self.set_di_reamp(false);
                }
            }
            TonexIntent::DiLoopClear => {
                self.di_looper.clear();
                self.finish_di_record_routing(false);
            }
            TonexIntent::DiLoopSetAutoStart(on) => {
                self.di_looper.set_auto_start(on);
            }
            TonexIntent::DiLoopSetTrim { start, end } => {
                self.di_looper.set_trim(start, end);
            }
            TonexIntent::DiLoopSetGainDb(db) => {
                self.di_looper.set_gain_db(db);
            }
            TonexIntent::DiLoopSetOsVolume(level) => {
                self.di_looper.set_os_volume(level);
            }
            TonexIntent::DiLoopSaveAs(name) => match self.di_looper.save_current_as(&name) {
                Ok(_) => {
                    self.di_save_name.clear();
                    self.status = Some(format!("Saved DI riff \"{}\" to library", name.trim()));
                }
                Err(e) => self.error = Some(format!("Could not save DI riff: {e}")),
            },
            TonexIntent::DiLoopLoadPath(path) => match self.di_looper.load_wav(&path) {
                Ok(name) => {
                    self.di_save_name = name.clone();
                    if self.di_looper.start_play() {
                        if self.route_mode == 2 {
                            self.route_mode = 0;
                            if let Some(dev) = self.device.as_mut() {
                                let _ = dev.set_cc(CC_ROUTE, 0);
                            }
                        }
                        self.set_di_reamp(true);
                    }
                    self.status = Some(format!("Looping DI riff \"{name}\" → ToneX One"));
                }
                Err(e) => self.error = Some(format!("Could not load DI riff: {e}")),
            },
            TonexIntent::DiLoopImportWav => {
                if let Some(path) = rfd::FileDialog::new()
                    .add_filter("Dry Guitar DI Riff (.wav)", &["wav", "WAV"])
                    .pick_file()
                {
                    self.apply(TonexIntent::DiLoopLoadPath(path));
                }
            }
            TonexIntent::DiLoopDeleteSaved(path) => {
                self.di_looper.delete_saved(&path);
            }
            TonexIntent::ExportPreset(slot) => {
                let s = (slot & 0x0F) as usize;
                let mut preset = self.presets()[s].clone();
                if slot == self.active_slot {
                    preset.gain = self.gain;
                    preset.bass = self.bass;
                    preset.mid = self.mid;
                    preset.treble = self.treble;
                    preset.volume = self.volume;
                    preset.color_idx = self.color_idx;
                    preset.route_mode = self.route_mode;
                    preset.chain_order = self.chain_order;
                    preset.block_lane = self.block_lane;
                    preset.split = self.split;
                    preset.cab_mics = self.cab_mics;
                    preset.eq_ext = self.eq_ext;
                    preset.knobs = self.knobs;
                    preset.knob_mode = Some(self.knob_mode);
                    preset.fx = self.fx;
                }
                let def_name = if preset.name.trim().is_empty() {
                    format!("Slot_{:02}.txpreset", s + 1)
                } else {
                    format!("{}.txpreset", preset.name.trim())
                };
                if let Some(path) = rfd::FileDialog::new()
                    .set_file_name(&def_name)
                    .add_filter("ToneX One Preset Bundle", &["txpreset", "json"])
                    .save_file()
                {
                    match crate::tonex_bundle::export_preset(&path, preset) {
                        Ok(n) => {
                            self.error = None;
                            self.status = Some(format!(
                                "Exported preset ({n} embedded NAM/IR file(s)) -> {}",
                                path.file_name().and_then(|s| s.to_str()).unwrap_or("preset")
                            ));
                        }
                        Err(e) => self.error = Some(format!("Export preset failed: {e}")),
                    }
                }
            }
            TonexIntent::ImportPreset(slot) => {
                let s = slot & 0x0F;
                if let Some(path) = rfd::FileDialog::new()
                    .add_filter("ToneX One Preset Bundle", &["txpreset", "json"])
                    .pick_file()
                {
                    match crate::tonex_bundle::import_bundle(&path) {
                        Ok((crate::tonex_bundle::BundlePayload::Preset { preset }, n)) => {
                            let name = preset.name.clone();
                            self.presets_mut()[s as usize] = preset;
                            self.unsaved_drafts[s as usize] = None;
                            self.save_bank();
                            if self.device.is_some() {
                                let _ = self.push_preset_to_hw(s, true);
                                if s == self.active_slot {
                                    if let Some(dev) = self.device.as_mut() {
                                        let _ = dev.select_slot(s);
                                        let _ = dev.ping();
                                        let _ = dev.request_fx_state();
                                    }
                                    self.baseline = None;
                                }
                            }
                            self.error = None;
                            self.status = Some(format!(
                                "Imported preset \"{name}\" into Slot {:02} ({n} asset(s) unpacked)",
                                s + 1
                            ));
                        }
                        Ok(_) => self.error = Some("That file is a Setlist or Backup, not a single Preset — use Share/Backup -> Import instead.".into()),
                        Err(e) => self.error = Some(format!("Import preset failed: {e}")),
                    }
                }
            }
            TonexIntent::ExportSetlist => {
                let mut sl = self.setlists[self.active_setlist].clone();
                let a = self.active_slot as usize;
                if let Some(p) = sl.slots.get_mut(a) {
                    p.gain = self.gain;
                    p.bass = self.bass;
                    p.mid = self.mid;
                    p.treble = self.treble;
                    p.volume = self.volume;
                    p.color_idx = self.color_idx;
                    p.route_mode = self.route_mode;
                    p.chain_order = self.chain_order;
                    p.block_lane = self.block_lane;
                    p.split = self.split;
                    p.cab_mics = self.cab_mics;
                    p.eq_ext = self.eq_ext;
                    p.knobs = self.knobs;
                    p.knob_mode = Some(self.knob_mode);
                    p.fx = self.fx;
                }
                let def_name = format!("{}.txsetlist", sl.name.trim());
                if let Some(path) = rfd::FileDialog::new()
                    .set_file_name(&def_name)
                    .add_filter("ToneX One Setlist Bundle", &["txsetlist", "json"])
                    .save_file()
                {
                    match crate::tonex_bundle::export_setlist(&path, sl) {
                        Ok(n) => {
                            self.error = None;
                            self.status = Some(format!(
                                "Exported setlist ({n} embedded NAM/IR file(s)) -> {}",
                                path.file_name().and_then(|s| s.to_str()).unwrap_or("setlist")
                            ));
                        }
                        Err(e) => self.error = Some(format!("Export setlist failed: {e}")),
                    }
                }
            }
            TonexIntent::ImportSetlist => {
                if let Some(path) = rfd::FileDialog::new()
                    .add_filter("ToneX One Setlist Bundle", &["txsetlist", "json"])
                    .pick_file()
                {
                    match crate::tonex_bundle::import_bundle(&path) {
                        Ok((crate::tonex_bundle::BundlePayload::Setlist { mut setlist }, n)) => {
                            setlist.slots.resize_with(NUM_SLOTS, TonexPreset::default);
                            let name = setlist.name.clone();
                            self.setlists.push(setlist);
                            self.active_setlist = self.setlists.len() - 1;
                            self.unsaved_drafts = [const { None }; NUM_SLOTS];
                            self.save_bank();
                            self.error = None;
                            self.status = Some(format!(
                                "Imported setlist \"{name}\" ({n} asset(s) unpacked) — click \"Push to Pedal\" to load onto ToneX One"
                            ));
                        }
                        Ok(_) => self.error = Some("That file is not a Setlist bundle (try Import Preset or Import Full Backup).".into()),
                        Err(e) => self.error = Some(format!("Import setlist failed: {e}")),
                    }
                }
            }
            TonexIntent::ExportFullBackup => {
                let mut setlists = self.setlists.clone();
                let a = self.active_slot as usize;
                if let Some(p) = setlists.get_mut(self.active_setlist).and_then(|sl| sl.slots.get_mut(a)) {
                    p.gain = self.gain;
                    p.bass = self.bass;
                    p.mid = self.mid;
                    p.treble = self.treble;
                    p.volume = self.volume;
                    p.color_idx = self.color_idx;
                    p.route_mode = self.route_mode;
                    p.chain_order = self.chain_order;
                    p.block_lane = self.block_lane;
                    p.split = self.split;
                    p.cab_mics = self.cab_mics;
                    p.eq_ext = self.eq_ext;
                    p.knobs = self.knobs;
                    p.knob_mode = Some(self.knob_mode);
                    p.fx = self.fx;
                }
                let payload = crate::tonex_bundle::BundlePayload::FullBackup {
                    setlists,
                    active_setlist: self.active_setlist,
                    fx_favorites: self.fx_favorites.items.clone(),
                    vol_follow_knob: self.vol_follow_knob,
                    hp_boost_cc: self.hp_boost_cc,
                    input_trim_cc: self.input_trim_cc,
                    stomp_mode: self.stomp_mode,
                    ab_slot_a: self.ab_slot_a,
                    ab_slot_b: self.ab_slot_b,
                    ext_count: self.ext_count,
                    ext_led_mode: self.ext_led_mode,
                    ext_bank_colors: self.ext_bank_colors,
                    ext_slots: self.ext_slots,
                    trails_enabled: self.trails_enabled,
                    tuner_hold_enabled: self.tuner_hold_enabled,
                    tuner_mute: self.tuner_mute,
                    auto_level_nam: self.auto_level_nam,
                };
                if let Some(path) = rfd::FileDialog::new()
                    .set_file_name("ToneX-One-Full-Backup.txbackup")
                    .add_filter("ToneX One Complete Backup", &["txbackup", "json"])
                    .save_file()
                {
                    match crate::tonex_bundle::export_full_backup(&path, payload) {
                        Ok(n) => {
                            self.error = None;
                            self.status = Some(format!(
                                "Exported complete backup ({} setlists, {n} embedded NAM/IR file(s))",
                                self.setlists.len()
                            ));
                        }
                        Err(e) => self.error = Some(format!("Export backup failed: {e}")),
                    }
                }
            }
            TonexIntent::ImportFullBackup => {
                if let Some(path) = rfd::FileDialog::new()
                    .add_filter("ToneX One Complete Backup", &["txbackup", "json"])
                    .pick_file()
                {
                    match crate::tonex_bundle::import_bundle(&path) {
                        Ok((
                            crate::tonex_bundle::BundlePayload::FullBackup {
                                mut setlists,
                                active_setlist,
                                fx_favorites,
                                vol_follow_knob,
                                hp_boost_cc,
                                input_trim_cc,
                                stomp_mode,
                                ab_slot_a,
                                ab_slot_b,
                                ext_count,
                                ext_led_mode,
                                ext_bank_colors,
                                ext_slots,
                                trails_enabled,
                                tuner_hold_enabled,
                                tuner_mute,
                                auto_level_nam,
                            },
                            n,
                        )) => {
                            if setlists.is_empty() {
                                self.error = Some("Backup contains no setlists".into());
                                return;
                            }
                            for sl in &mut setlists {
                                sl.slots.resize_with(NUM_SLOTS, TonexPreset::default);
                            }
                            self.setlists = setlists;
                            self.active_setlist = active_setlist.min(self.setlists.len() - 1);
                            self.pedal_setlist = None;
                            self.unsaved_drafts = [const { None }; NUM_SLOTS];
                            for fav in fx_favorites {
                                self.fx_favorites.add(fav.block, fav.name, fav.model, fav.p);
                            }
                            self.vol_follow_knob = vol_follow_knob;
                            self.hp_boost_cc = hp_boost_cc.min(127);
                            self.input_trim_cc = input_trim_cc.min(127);
                            self.stomp_mode = stomp_mode.min(2);
                            self.ab_slot_a = ab_slot_a & 0x0F;
                            self.ab_slot_b = ab_slot_b & 0x0F;
                            self.ext_count = ext_count.clamp(2, NUM_SLOTS as u8);
                            self.ext_led_mode = ext_led_mode.min(3);
                            self.ext_bank_colors = ext_bank_colors;
                            self.ext_slots = ext_slots;
                            self.trails_enabled = trails_enabled;
                            self.tuner_hold_enabled = tuner_hold_enabled;
                            self.tuner_mute = tuner_mute;
                            self.auto_level_nam = auto_level_nam;
                            self.save_bank();
                            self.error = None;
                            self.status = Some(format!(
                                "Restored full backup ({} setlist(s), {n} asset(s) unpacked) — click \"Push to Pedal\" to sync",
                                self.setlists.len()
                            ));
                        }
                        Ok(_) => self.error = Some("That file is not a Full Backup bundle.".into()),
                        Err(e) => self.error = Some(format!("Import backup failed: {e}")),
                    }
                }
            }
            TonexIntent::LoadArtistSetlist => {
                let fresh = crate::tonex_artists::showcase_setlist();
                let target_idx = if let Some(existing) = self
                    .setlists
                    .iter()
                    .position(|s| s.name.eq_ignore_ascii_case(crate::tonex_artists::SHOWCASE_SETLIST_NAME))
                {
                    self.setlists[existing] = fresh;
                    existing
                } else {
                    self.setlists.push(fresh);
                    self.setlists.len() - 1
                };
                self.active_setlist = target_idx;
                self.unsaved_drafts = [const { None }; NUM_SLOTS];
                self.save_bank();
                if self.device.is_some() {
                    self.apply(TonexIntent::PushAllSaved);
                    let slot = self.active_slot;
                    if let Some(dev) = self.device.as_mut() {
                        let _ = dev.select_slot(slot);
                        let _ = dev.ping();
                        let _ = dev.request_fx_state();
                    }
                    self.baseline = None;
                }
                self.error = None;
                self.status = Some("Loaded 16-slot \"Showcase\" preset setlist!".into());
            }
            TonexIntent::CopyFxBlock(block) => {
                if block < FX_NUM_BLOCKS {
                    let fb = self.fx[block];
                    let eff_block = fx_effective_block(block, fb.model);
                    let preset = self.current_preset().clone();
                    let (capture_path, capture_name, meta_note) = match block {
                        FX_NAM1 => {
                            let nm = preset
                                .capture_path
                                .as_deref()
                                .and_then(|p| Path::new(p).file_stem().and_then(|s| s.to_str()))
                                .unwrap_or("Factory A2-Lite")
                                .to_string();
                            (preset.capture_path.clone(), nm, preset.nam1_meta_note.clone())
                        }
                        FX_NAM2 => (
                            preset.nam2_capture_path.clone(),
                            preset.nam2_name.clone(),
                            preset.nam2_meta_note.clone(),
                        ),
                        _ => (None, String::new(), String::new()),
                    };
                    let (cab_mic, ir_path, ir_name) = match block {
                        FX_CAB1 => (
                            Some(self.cab_mics[0]),
                            preset.cab1_ir_path.clone(),
                            preset.cab1_ir_name.clone(),
                        ),
                        FX_CAB2 => (
                            Some(self.cab_mics[1]),
                            preset.cab2_ir_path.clone(),
                            preset.cab2_ir_name.clone(),
                        ),
                        _ => (None, None, String::new()),
                    };
                    let tempo_sync = match eff_block {
                        FX_DELAY => Some(self.delay_sync),
                        FX_MOD => Some(self.mod1_sync),
                        FX_MOD2 => Some(self.mod2_sync),
                        _ => None,
                    };
                    let label = block_category_title(eff_block).to_string();
                    self.copied_fx = Some(CopiedFxBlock {
                        src_block: block,
                        eff_block,
                        label: label.clone(),
                        fx: fb,
                        cab_mic,
                        eq_ext: (eff_block == FX_EQ).then_some(self.eq_ext),
                        capture_path,
                        capture_name,
                        meta_note,
                        ir_path,
                        ir_name,
                        tempo_sync,
                    });
                    self.status = Some(format!(
                        "Copied {label} — right-click any block on another preset to paste"
                    ));
                }
            }
            TonexIntent::PasteFxBlock(dst_block) => {
                let Some(copied) = self.copied_fx.clone() else {
                    return;
                };
                if !copied.can_paste_onto(dst_block) {
                    self.status = Some(format!(
                        "Cannot paste {} onto {}",
                        copied.label,
                        block_category_title(fx_effective_block(
                            dst_block,
                            self.fx[dst_block].model
                        ))
                    ));
                    return;
                }
                let slot = self.selected_slot;
                match dst_block {
                    FX_NAM1 | FX_NAM2 => {
                        let dst_unit = if dst_block == FX_NAM1 { 0u8 } else { 1u8 };
                        let fb = copied.fx;
                        self.fx[dst_block] = fb;
                        if dst_block == FX_NAM1 {
                            self.gain = fb.p[0];
                            let p = &mut self.presets_mut()[slot as usize];
                            p.capture_path = copied.capture_path.clone();
                            p.nam1_meta_note = copied.meta_note.clone();
                        } else {
                            let p = &mut self.presets_mut()[slot as usize];
                            p.nam2_capture_path = copied.capture_path.clone();
                            p.nam2_name = copied.capture_name.clone();
                            p.nam2_meta_note = copied.meta_note.clone();
                        }
                        if fb.model == 0 {
                            if let Some(ref path) = copied.capture_path {
                                if Path::new(path).exists() && self.device.is_some() {
                                    let _ = self.upload_file_unit_ex(slot, dst_unit, path, false);
                                }
                            }
                        }
                        if let Some(dev) = self.device.as_mut() {
                            let _ = dev.set_fx_enable(dst_block as u8, fb.enabled);
                            let _ = dev.set_fx_model(dst_block as u8, fb.model & 0x7F);
                            for (pidx, &val) in fb.p.iter().enumerate() {
                                let _ = dev.set_fx_param(dst_block as u8, pidx as u8, val & 0x7F);
                            }
                        }
                        self.status = Some(format!("Pasted {} settings", copied.label));
                    }
                    FX_CAB1 | FX_CAB2 => {
                        let dst_unit = if dst_block == FX_CAB1 { 0usize } else { 1usize };
                        let fb = copied.fx;
                        self.fx[dst_block] = fb;
                        if let Some(mic) = copied.cab_mic {
                            self.cab_mics[dst_unit] = mic;
                            if let Some(dev) = self.device.as_mut() {
                                let _ = dev.set_cab_mic(dst_unit as u8, &mic);
                            }
                        }
                        {
                            let p = &mut self.presets_mut()[slot as usize];
                            if dst_unit == 0 {
                                p.cab1_ir_path = copied.ir_path.clone();
                                p.cab1_ir_name = copied.ir_name.clone();
                            } else {
                                p.cab2_ir_path = copied.ir_path.clone();
                                p.cab2_ir_name = copied.ir_name.clone();
                            }
                        }
                        if fb.model == 0 {
                            if let Some(ref path) = copied.ir_path {
                                if Path::new(path).exists() && self.device.is_some() {
                                    self.request_ir_load(slot, dst_unit as u8, path.clone());
                                }
                            }
                        }
                        if let Some(dev) = self.device.as_mut() {
                            let _ = dev.set_fx_enable(dst_block as u8, fb.enabled);
                            let _ = dev.set_fx_model(dst_block as u8, fb.model & 0x7F);
                            for (pidx, &val) in fb.p.iter().enumerate() {
                                let _ = dev.set_fx_param(dst_block as u8, pidx as u8, val & 0x7F);
                            }
                        }
                        self.status = Some(format!("Pasted {} settings", copied.label));
                    }
                    _ => {
                        let sub_m = fx_sub_model(copied.src_block, copied.fx.model);
                        match self.assign_fx_slot_category(
                            dst_block,
                            copied.eff_block,
                            sub_m,
                            copied.fx.p,
                            copied.fx.enabled,
                        ) {
                            Ok(note) => {
                                if let Some(eq_cfg) = copied.eq_ext {
                                    self.eq_ext = eq_cfg;
                                    if let Some(dev) = self.device.as_mut() {
                                        let _ = dev.set_eq_ext(0x7F, &eq_cfg.to_bytes(), [eq_cfg.low_cut_cc, eq_cfg.high_cut_cc]);
                                    }
                                }
                                if let Some(sync) = copied.tempo_sync {
                                    match copied.eff_block {
                                        FX_DELAY => self.delay_sync = sync,
                                        FX_MOD => self.mod1_sync = sync,
                                        FX_MOD2 => self.mod2_sync = sync,
                                        _ => {}
                                    }
                                }
                                self.status = Some(format!("Pasted {} ({note})", copied.label));
                            }
                            Err(why) => self.limit_prompt = Some(why),
                        }
                    }
                }
            }
            TonexIntent::SetBlockCategory {
                block,
                target_cat_block,
            } => self.set_block_category(block, target_cat_block, false),
        }
    }

    fn set_fx_enable(&mut self, block: usize, enabled: bool) {
        self.fx[block].enabled = enabled;
        if let Some(dev) = self.device.as_mut() {
            let _ = dev.set_fx_enable(block as u8, enabled);
        }
    }

    /// The delay that is on in `fx` besides `block`, if any.
    fn other_delay_on(fx: &[TonexFxBlock; FX_NUM_BLOCKS], block: usize) -> Option<usize> {
        (0..FX_NUM_BLOCKS).find(|&b| b != block && fx_is_assignable(b) && fx[b].enabled && fx_effective_block(b, fx[b].model) == FX_DELAY)
    }

    fn delay_need(fx: &[TonexFxBlock; FX_NUM_BLOCKS], b: usize) -> u32 {
        pod_midi::tonex::delay_need_samples(fx_sub_model(b, fx[b].model), fx[b].p[0])
    }

    /// How far `block`'s delay Time can go while another delay is on: (largest Time p0, the other
    /// delay's block). `None` when no other delay is on (the whole 435 ms is free).
    pub fn delay_time_limit(&self, block: usize) -> Option<(u8, usize)> {
        let other = Self::other_delay_on(&self.fx, block)?;
        let avail = pod_midi::tonex::DELAY_LINE_SAMPLES.saturating_sub(Self::delay_need(&self.fx, other));
        let max = pod_midi::tonex::delay_max_p0(fx_sub_model(block, self.fx[block].model), avail).unwrap_or(0);
        Some((max, other))
    }

    /// With `newcomer` on as in `fx`: the delays to shorten so both fit in the delay memory
    /// (block, set time, new Time), the newcomer first. Empty when they fit.
    fn delay_fit_plan(&self, fx: &[TonexFxBlock; FX_NUM_BLOCKS], newcomer: usize) -> Vec<(usize, f32, u8)> {
        use pod_midi::tonex::{delay_max_p0, delay_need_samples, delay_time_ms, DELAY_LINE_SAMPLES};
        let Some(other) = Self::other_delay_on(fx, newcomer) else { return Vec::new() };
        if !(fx[newcomer].enabled && fx_effective_block(newcomer, fx[newcomer].model) == FX_DELAY) {
            return Vec::new();
        }
        let (sn, so) = (fx_sub_model(newcomer, fx[newcomer].model), fx_sub_model(other, fx[other].model));
        let (pn, po) = (fx[newcomer].p[0], fx[other].p[0]);
        if delay_need_samples(sn, pn) + delay_need_samples(so, po) <= DELAY_LINE_SAMPLES {
            return Vec::new();
        }
        if let Some(p) = delay_max_p0(sn, DELAY_LINE_SAMPLES.saturating_sub(delay_need_samples(so, po))) {
            return vec![(newcomer, delay_time_ms(sn, pn), p)];
        }
        /* the other one uses (nearly) all of it: newcomer at its shortest, the other gets the rest */
        let po_new = delay_max_p0(so, DELAY_LINE_SAMPLES - delay_need_samples(sn, 0)).unwrap_or(0);
        let mut plan = vec![(other, delay_time_ms(so, po), po_new)];
        if pn != 0 {
            plan.insert(0, (newcomer, delay_time_ms(sn, pn), 0));
        }
        plan
    }

    /// Turns `block` into `target_cat_block` with its default settings. A slot that becomes the
    /// second delay starts within the delay memory the other one leaves; if even its shortest Time
    /// doesn't fit, asks first (unless `confirmed`).
    fn set_block_category(&mut self, block: usize, target_cat_block: usize, confirmed: bool) {
        if !fx_is_assignable(block) || !fx_is_assignable(target_cat_block) {
            return;
        }
        let cur_eff = fx_effective_block(block, self.fx[block].model);
        if cur_eff == target_cat_block {
            return;
        }
        let (def_sub, mut def_p) = default_fx_params_for_category(target_cat_block);
        let keep_enabled = self.fx[block].enabled;
        if target_cat_block == FX_DELAY {
            if let Some(why) = self.fx_limit_reason(block, target_cat_block, def_sub) {
                self.limit_prompt = Some(why);
                return;
            }
            let mut after = self.fx;
            after[block] = TonexFxBlock { enabled: keep_enabled, model: fx_encode_model(block, FX_DELAY, def_sub), p: def_p };
            if let Some(other) = Self::other_delay_on(&after, block) {
                /* new: no setting of the user's to lose, so it starts within what's left */
                let avail = pod_midi::tonex::DELAY_LINE_SAMPLES.saturating_sub(Self::delay_need(&after, other));
                if let Some(p) = pod_midi::tonex::delay_max_p0(def_sub, avail) {
                    def_p[0] = def_p[0].min(p);
                    after[block].p = def_p;
                }
            }
            let long = self.delay_fit_plan(&after, block);
            if !long.is_empty() && !confirmed {
                self.delay_cap_prompt = Some(DelayCapPrompt { pending: DelayCapPending::Category { block }, long });
                return;
            }
        }
        match self.assign_fx_slot_category(block, target_cat_block, def_sub, def_p, keep_enabled) {
            Ok(note) => {
                self.error = None;
                self.status = Some(note);
            }
            Err(why) => self.limit_prompt = Some(why),
        }
    }

    /// Slots (other than `except`) whose effect is `cat_block`, and among them how many use `model`.
    fn count_category(&self, cat_block: usize, except: usize, model: Option<u8>) -> usize {
        (0..FX_NUM_BLOCKS)
            .filter(|&b| {
                b != except
                    && fx_is_assignable(b)
                    && fx_effective_block(b, self.fx[b].model) == cat_block
                    && model.is_none_or(|m| fx_sub_model(b, self.fx[b].model) == m)
            })
            .count()
    }

    /// Why `block` can't become `cat_block` (model `sub_model`): the preset already holds as many of
    /// that effect as the pedal has memory for. (title, explanation) for the modal, or `None`.
    pub fn fx_limit_reason(&self, block: usize, cat_block: usize, sub_model: u8) -> Option<(String, String)> {
        let cur_eff = fx_effective_block(block, self.fx[block].model);
        if let Some(limit) = pod_midi::tonex::fx_category_limit(cat_block) {
            if cur_eff != cat_block && self.count_category(cat_block, block, None) >= limit {
                let (name, extra) = match cat_block {
                    FX_DELAY => ("delays", " While both are on they share the pedal's delay line, so each goes up to 217 ms (one delay alone: 435 ms)."),
                    FX_REVERB => ("reverbs", ""),
                    FX_PITCH => ("pitch / octave effects", ""),
                    _ => ("Mod 1 effects (chorus, flanger, vibrato)", ""),
                };
                return Some((
                    format!("This preset already has {limit} {name}"),
                    format!(
                        "The pedal has memory for {limit} {name} per preset, and this one already uses both.{extra}\n\n\
                         To add another here, first change one of the others to a different effect."
                    ),
                ));
            }
        }
        if cat_block == FX_MOD2 && sub_model == pod_midi::tonex::MOD2_ROTARY_MODEL {
            let here_rotary = cur_eff == FX_MOD2 && fx_sub_model(block, self.fx[block].model) == sub_model;
            if !here_rotary && self.count_category(FX_MOD2, block, Some(sub_model)) >= pod_midi::tonex::ROTARY_LIMIT {
                return Some((
                    "This preset already has 2 rotary speakers".into(),
                    "The pedal has memory for 2 Rotary Speakers per preset (other Mod 2 effects have no limit).\n\n\
                     To add another here, first change one of the others to a different Mod 2 effect."
                        .into(),
                ));
            }
        }
        None
    }

    /// Assigns `block` to effect category `target_cat_block` with `(sub_model, params, enabled)`.
    /// Never changes another slot: when the preset already holds as many of that effect as the
    /// pedal has memory for ([`pod_midi::tonex::fx_category_limit`], rotary speakers), nothing
    /// changes and the (title, explanation) for the "can't add" modal comes back.
    fn assign_fx_slot_category(
        &mut self,
        block: usize,
        target_cat_block: usize,
        sub_model: u8,
        params: [u8; 4],
        enabled: bool,
    ) -> Result<String, (String, String)> {
        if let Some(why) = self.fx_limit_reason(block, target_cat_block, sub_model) {
            return Err(why);
        }

        let encoded = fx_encode_model(block, target_cat_block, sub_model);
        self.fx[block].enabled = enabled;
        self.fx[block].model = encoded;
        self.fx[block].p = params;
        if block == FX_EQ && target_cat_block == FX_EQ {
            self.bass = params[0];
            self.mid = params[1];
            self.treble = params[2];
        }
        if let Some(dev) = self.device.as_mut() {
            let _ = dev.set_fx_enable(block as u8, enabled);
            let _ = dev.set_fx_model(block as u8, encoded);
            for (pidx, &val) in params.iter().enumerate() {
                let _ = dev.set_fx_param(block as u8, pidx as u8, val & 0x7F);
            }
        }

        Ok(format!("Changed block to {}", block_category_title(target_cat_block)))
    }

    fn set_di_reamp(&mut self, playing: bool) {
        let want_reamp = playing || self.audio.input_send_enabled;
        if let Some(dev) = self.device.as_mut() {
            let _ = dev.set_cc(CC_USB_REAMP, if want_reamp { 127 } else { 0 });
        }
    }

    fn finish_di_record_routing(&mut self, start_playing: bool) {
        let restore = self.di_pre_rec_route.take().unwrap_or(0);
        self.route_mode = restore;
        let route_cc = if restore == 1 { 64 } else { 0 };
        if let Some(dev) = self.device.as_mut() {
            let _ = dev.set_cc(CC_ROUTE, route_cc);
        }
        self.set_di_reamp(start_playing);
    }

    pub fn upload_file_unit(&mut self, slot: u8, nam_unit: u8, path_str: &str) -> bool {
        let ok = self.upload_file_unit_ex(slot, nam_unit, path_str, false);
        if ok {
            self.active_slot = slot & 0x0F;
            self.selected_slot = slot & 0x0F;
            self.baseline = None;
        }
        ok
    }

    pub fn upload_file_unit_ex(&mut self, slot: u8, nam_unit: u8, path_str: &str, silent: bool) -> bool {
        let slot = slot & 0x0F;
        let unit = nam_unit & 1;
        let path = Path::new(path_str);
        match tonex::extract_a2lite_with_meta(path) {
            Ok(extracted) => {
                let name = extracted.name;
                let weights = extracted.weights;
                let blk = if unit == 0 { FX_NAM1 } else { FX_NAM2 };

                // Only apply Auto-Level Match & auto-enable when the user EXPLICITLY loads a new
                // capture (!silent). During silent background sync (startup / Push Setlist / Swap),
                // NEVER mutate the user's saved block enabled/bypassed state or custom Block Level!
                let mut meta_parts: Vec<String> = Vec::new();
                let mut matched_lvl_cc: Option<u8> = None;
                if let Some(lufs) = extracted.loudness_db {
                    meta_parts.push(format!("Loudness {lufs:.1} dB"));
                    if !silent && self.auto_level_nam {
                        // Show the gain the Level really gives: the block tops out near +6 dB.
                        let (cc, applied_db) = tonex::nam_level_cc_for_db((-18.0 - lufs).clamp(-9.0, 9.0));
                        matched_lvl_cc = Some(cc);
                        meta_parts.push(format!("Auto-Match {applied_db:+.1} dB"));
                    }
                }
                if let Some(in_dbu) = extracted.input_level_dbu {
                    meta_parts.push(format!("Cal {in_dbu:+.1} dBu"));
                }
                if let Some(sr) = extracted.sample_rate.filter(|sr| (sr - 48_000.0).abs() > 0.5) {
                    // The pedal runs NAM at 48 kHz: a capture trained at another rate plays shifted in tone.
                    meta_parts.push(format!("Trained at {:.1} kHz, pedal runs 48 kHz", sr / 1000.0));
                }
                let meta_note = meta_parts.join(" · ");

                let (final_name, g, b, m, t, v, c, lvl) = if silent {
                    let p = &self.presets()[slot as usize];
                    let nm = if unit == 0 {
                        if p.name.trim().is_empty() { name.clone() } else { p.name.clone() }
                    } else if p.nam2_name.trim().is_empty() {
                        name.clone()
                    } else {
                        p.nam2_name.clone()
                    };
                    (nm, p.gain, p.bass, p.mid, p.treble, p.volume, p.color_idx, None)
                } else {
                    let p = &mut self.presets_mut()[slot as usize];
                    let final_name = if unit == 0 {
                        if p.name.trim().is_empty() || p.name == "Factory A2-Lite" {
                            p.name = name.clone();
                        }
                        p.capture_path = Some(path_str.to_string());
                        p.nam1_meta_note = meta_note.clone();
                        p.fx[FX_NAM1].enabled = true;
                        p.name.clone()
                    } else {
                        p.nam2_name = name.clone();
                        p.nam2_capture_path = Some(path_str.to_string());
                        p.nam2_meta_note = meta_note.clone();
                        p.fx[FX_NAM2].enabled = true;
                        name.clone()
                    };
                    if let Some(cc) = matched_lvl_cc {
                        p.fx[blk].p[1] = cc;
                    }
                    // The saved block's Level goes with the commit so a reload of the slot keeps it
                    // (#14). A Built-in Amp in the block has no Level there (p[1] is its Master).
                    let lvl = (p.fx[blk].model == 0).then_some(p.fx[blk].p[1]);
                    let vals = (final_name, p.gain, p.bass, p.mid, p.treble, p.volume, p.color_idx, lvl);
                    self.save_bank();
                    vals
                };

                if let Some(dev) = self.device.as_mut() {
                    match dev.upload_capture_unit_ex(slot, unit, &final_name, &weights, g, b, m, t, v, c, lvl, silent) {
                        Ok(()) => {
                            if !silent {
                                if let Some(cc) = matched_lvl_cc {
                                    self.fx[blk].p[1] = cc;
                                    let _ = dev.set_fx_param(blk as u8, 1, cc);
                                }
                                let tag = if unit == 0 { "NAM 1" } else { "NAM 2" };
                                let extra = if meta_note.is_empty() { String::new() } else { format!(" ({meta_note})") };
                                self.status = Some(format!("Loaded \"{final_name}\" into Slot {} {tag}{extra}", slot + 1));
                            }
                            self.error = None;
                            true
                        }
                        Err(e) => {
                            self.error = Some(format!("Upload failed: {e}"));
                            false
                        }
                    }
                } else {
                    self.error = Some("ToneX One is not connected over USB MIDI".into());
                    false
                }
            }
            Err(e) => {
                self.error = Some(format!("{e}"));
                false
            }
        }
    }

    /// Cab 1 of `slot` plays a long IR (its Custom IR, used at full length).
    pub fn cab1_long(&self, slot: u8) -> bool {
        let slot = (slot & 0x0F) as usize;
        let cab1_model = if slot == self.active_slot as usize { self.fx[FX_CAB1].model } else { self.presets()[slot].fx[FX_CAB1].model };
        self.presets()[slot].cab1_ir_long && cab1_model == 0
    }

    fn cab2_enabled(&self, slot: u8) -> bool {
        let slot = (slot & 0x0F) as usize;
        if slot == self.active_slot as usize { self.fx[FX_CAB2].enabled } else { self.presets()[slot].fx[FX_CAB2].enabled }
    }

    /// Loading an IR picked by the user: loads it, or asks first when a long IR is involved.
    fn request_ir_load(&mut self, slot: u8, cab_unit: u8, path: String) {
        let (slot, unit) = (slot & 0x0F, cab_unit & 1);
        let ir = match tonex::extract_wav_ir_full(Path::new(&path)) {
            Ok(ir) => ir,
            Err(e) => {
                self.error = Some(format!("Cab IR load failed: {e}"));
                return;
            }
        };
        if ir.long.is_some() {
            if unit == 0 && !self.cab2_enabled(slot) {
                self.load_ir(slot, 0, &path, &ir, true, false);
            } else {
                self.ir_prompt = Some(IrPrompt::LongIr { slot, cab_unit: unit, path });
            }
        } else if unit == 1 && self.cab1_long(slot) {
            self.ir_prompt = Some(IrPrompt::MemoryFull { slot, then: Cab2Action::LoadIr(path) });
        } else {
            self.load_ir(slot, unit, &path, &ir, false, false);
        }
    }

    fn answer_ir_prompt(&mut self, choice: IrPromptChoice) {
        let Some(prompt) = self.ir_prompt.take() else { return };
        let read = |s: &mut Self, path: &str| match tonex::extract_wav_ir_full(Path::new(path)) {
            Ok(ir) => Some(ir),
            Err(e) => {
                s.error = Some(format!("Cab IR load failed: {e}"));
                None
            }
        };
        match (prompt, choice) {
            (_, IrPromptChoice::Cancel) => {}
            (IrPrompt::LongIr { slot, path, .. }, IrPromptChoice::LoadLong) => {
                if let Some(ir) = read(self, &path) {
                    self.load_ir(slot, 0, &path, &ir, true, false);
                }
            }
            (IrPrompt::LongIr { slot, cab_unit, path }, IrPromptChoice::LoadShort) => {
                if cab_unit == 1 && self.cab1_long(slot) {
                    self.ir_prompt = Some(IrPrompt::MemoryFull { slot, then: Cab2Action::LoadIr(path) });
                } else if let Some(ir) = read(self, &path) {
                    self.load_ir(slot, cab_unit, &path, &ir, false, false);
                }
            }
            (IrPrompt::MemoryFull { slot, then }, IrPromptChoice::ShortenCab1) => {
                // Re-load Cab 1's IR at 1024 samples (with its fade-out), which frees Cab 2's memory.
                if let Some(path1) = self.presets()[slot as usize].cab1_ir_path.clone() {
                    if let Some(ir) = read(self, &path1) {
                        self.load_ir(slot, 0, &path1, &ir, false, false);
                    }
                }
                self.presets_mut()[slot as usize].cab1_ir_long = false;
                self.save_bank();
                match then {
                    Cab2Action::LoadIr(path) => {
                        if let Some(ir) = read(self, &path) {
                            self.load_ir(slot, 1, &path, &ir, false, false);
                        }
                    }
                    Cab2Action::Enable => self.apply(TonexIntent::SetFxEnable { block: FX_CAB2, enabled: true }),
                }
            }
            _ => {}
        }
    }

    /// Re-sends a preset's IR file to the pedal (preset push, block paste): at the length the
    /// preset uses. Cab 2's IR is skipped while Cab 1 plays a long IR (its slot holds the second half).
    pub fn upload_ir_file_ex(&mut self, slot: u8, cab_unit: u8, path_str: &str, silent: bool) -> bool {
        let (slot, unit) = (slot & 0x0F, cab_unit & 1);
        let long_wanted = self.presets()[slot as usize].cab1_ir_long;
        if unit == 1 && long_wanted {
            return false;
        }
        match tonex::extract_wav_ir_full(Path::new(path_str)) {
            Ok(ir) => {
                let long = unit == 0 && long_wanted && ir.long.is_some();
                self.load_ir(slot, unit, path_str, &ir, long, silent)
            }
            Err(e) => {
                self.error = Some(format!("Cab IR load failed: {e}"));
                false
            }
        }
    }

    /// Uploads `ir` to `slot`'s cab `unit` (`long`: the full 2048-sample version into Cab 1) and
    /// records it in the preset unless `silent`.
    fn load_ir(&mut self, slot: u8, unit: u8, path_str: &str, ir: &tonex::WavIr, long: bool, silent: bool) -> bool {
        let long = long && unit == 0 && ir.long.is_some();
        let blk = if unit == 0 { FX_CAB1 } else { FX_CAB2 };
        let name = ir.name.clone();
        if !silent {
            let p = &mut self.presets_mut()[slot as usize];
            if unit == 0 {
                p.cab1_ir_path = Some(path_str.to_string());
                p.cab1_ir_name = name.clone();
                p.cab1_ir_long = long;
            } else {
                p.cab2_ir_path = Some(path_str.to_string());
                p.cab2_ir_name = name.clone();
                p.cab1_ir_long = false; // its slot held the long IR's second half
            }
            p.fx[blk].model = 0; // Custom .wav IR
            p.fx[blk].enabled = true;
            if long {
                p.fx[FX_CAB2].enabled = false;
            }
            self.save_bank();
            if slot == self.active_slot {
                self.fx[blk].model = 0;
                self.fx[blk].enabled = true;
                if long {
                    self.fx[FX_CAB2].enabled = false;
                }
            }
        }
        let Some(dev) = self.device.as_mut() else {
            self.error = Some("ToneX One is not connected over USB MIDI".into());
            return false;
        };
        let res = match (&ir.long, long) {
            (Some((pcm, scale)), true) => dev.upload_ir_long(slot, &name, pcm, *scale, silent),
            _ => dev.upload_ir_unit(slot, unit, &name, &ir.short, ir.short_scale, silent),
        };
        match res {
            Ok(()) => {
                self.error = None;
                if !silent {
                    self.status = Some(if long {
                        format!("Loaded 2048-sample IR \"{name}\" into Slot {} CAB 1 (CAB 2 is off while it's loaded)", slot + 1)
                    } else {
                        format!("Loaded 1024-sample IR \"{name}\" into Slot {} CAB {}", slot + 1, unit + 1)
                    });
                }
                true
            }
            Err(e) => {
                self.error = Some(format!("Cab IR upload failed: {e}"));
                false
            }
        }
    }

    fn handle_disconnect(&mut self) {
        self.device = None;
        self.autosave = None;
        self.autosave_reading = 0;
        self.autosave_taken.clear();
        self.pending_mic_send = [None, None];
        self.pending_eq_send = None;
        self.hw_in_peak = 0.0;
        self.hw_out_peak = 0.0;
        if self.di_looper.snapshot().mode != crate::di_looper::LooperMode::Idle {
            self.di_looper.stop();
        }
        if let Some(job) = self.backup_job.as_ref() {
            job.cancel();
        }
        if let Some(job) = self.flash_op_job.as_ref() {
            job.cancel();
        }
        self.status = Some("ToneX One disconnected — waiting to reconnect…".into());
    }

    fn save_bank(&self) {
        if self.keep_bank_files {
            return;
        }
        let bank = PresetBank {
            slots: Vec::new(),
            setlists: self.setlists.clone(),
            active_setlist: self.active_setlist,
            pedal_setlist: self.pedal_setlist,
            audio: self.audio.clone(),
            vol_follow_knob: self.vol_follow_knob,
            hp_boost_cc: self.hp_boost_cc,
            input_trim_cc: self.input_trim_cc,
            stomp_mode: self.stomp_mode,
            ab_slot_a: self.ab_slot_a,
            ab_slot_b: self.ab_slot_b,
            ext_count: self.ext_count,
            ext_led_mode: self.ext_led_mode,
            ext_bank_colors: self.ext_bank_colors,
            ext_slots: self.ext_slots,
            trails_enabled: self.trails_enabled,
            tuner_hold_enabled: self.tuner_hold_enabled,
            tuner_mute: self.tuner_mute,
            auto_level_nam: self.auto_level_nam,
            artist_setlist_seeded: true,
            global_knobs: self.global_knobs,
        };
        if let Ok(json) = serde_json::to_string_pretty(&bank) {
            if self.bank_path.exists() {
                let bak = self.bank_path.with_extension("json.bak");
                let _ = std::fs::copy(&self.bank_path, &bak);
            }
            let _ = pod_store::write_atomic(&self.bank_path, json.as_bytes());
        }
    }
}

impl Drop for TonexManager {
    fn drop(&mut self) {
        // Always cleanly disengage temporary DI Looper USB Re-Amp & L=Wet/R=Dry recording routing
        // on exit so Windows Speakers audio immediately returns to clean true stereo!
        let di_mode = self.di_looper.snapshot().mode;
        if di_mode != crate::di_looper::LooperMode::Idle {
            self.di_looper.stop();
        }
        if let Some(dev) = self.device.as_mut() {
            if !self.audio.input_send_enabled {
                let _ = dev.set_cc(CC_USB_REAMP, 0);
            }
            if let Some(restore) = self.di_pre_rec_route.take() {
                let _ = dev.set_cc(CC_ROUTE, if restore == 1 { 64 } else { 0 });
            }
        }
    }
}

#[cfg(test)]
mod knob_mode_tests {
    use super::*;

    #[test]
    fn mode_resolves_and_old_presets_get_a_mode() {
        let mut custom = TonexKnobMap::default();
        custom.assign(1, 1, TonexKnobTarget { block: FX_DELAY as u8, pidx: 2 });
        let mut global = TonexKnobMap::default();
        global.assign(0, 0, TonexKnobTarget { block: FX_DRIVE as u8, pidx: 0 });
        assert_eq!(KnobMode::Factory.resolve(custom, global), TonexKnobMap::default());
        assert_eq!(KnobMode::Global.resolve(custom, global), global);
        assert_eq!(KnobMode::Custom.resolve(custom, global), custom);

        // v1.2.22 presets carry no mode: Custom when they assign a knob, else Factory.
        let mut p = TonexPreset::default();
        assert_eq!(p.knob_mode(), KnobMode::Factory);
        p.knobs = custom;
        assert_eq!(p.knob_mode(), KnobMode::Custom);
        p.knob_mode = Some(KnobMode::Global);
        assert_eq!(p.knob_mode(), KnobMode::Global);
        let json = serde_json::to_string(&TonexPreset::default()).unwrap();
        assert!(!json.contains("knob_mode"), "unset mode isn't written");
    }
}

#[cfg(test)]
mod preset_data_tests {
    use super::*;

    fn scratch_dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("openrig-test-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn broken_copies(dir: &Path) -> usize {
        std::fs::read_dir(dir).unwrap().filter(|e| e.as_ref().unwrap().file_name().to_string_lossy().contains(".broken-")).count()
    }

    #[test]
    fn a_damaged_bank_is_kept_aside_and_the_backup_loaded() {
        let dir = scratch_dir("bank");
        let (bank, bak) = (dir.join("tonex_presets.json"), dir.join("tonex_presets.json.bak"));
        let good = serde_json::to_string(&PresetBank::default_bank()).unwrap();

        // Nothing there yet (first start): defaults, no note, saving allowed.
        let l = load_bank(&bank, &bak, true);
        assert!(l.bank.is_none() && l.note.is_none() && !l.keep_files);

        // Cut off mid-write, good backup: the backup loads, the damaged file is kept, the backup stays.
        std::fs::write(&bank, &good[..good.len() / 2]).unwrap();
        std::fs::write(&bak, &good).unwrap();
        let l = load_bank(&bank, &bak, true);
        assert!(l.bank.is_some() && !l.keep_files);
        assert!(l.note.unwrap().contains("backup copy was loaded"));
        assert!(!bank.exists(), "moved aside, so the next save can't copy it over the backup");
        assert_eq!(std::fs::read_to_string(&bak).unwrap(), good);
        assert_eq!(broken_copies(&dir), 1);

        // Both damaged: factory presets, both kept.
        std::fs::write(&bank, "{").unwrap();
        std::fs::write(&bak, "not json").unwrap();
        let l = load_bank(&bank, &bak, true);
        assert!(l.bank.is_none() && !l.keep_files);
        assert!(l.note.unwrap().contains("factory presets were loaded"));
        assert!(!bank.exists() && !bak.exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_bank_that_cant_be_read_or_moved_is_never_saved_over() {
        let dir = scratch_dir("locked");
        let (bank, bak) = (dir.join("tonex_presets.json"), dir.join("tonex_presets.json.bak"));
        let good = serde_json::to_string(&PresetBank::default_bank()).unwrap();

        // Unreadable (here: a directory in its place, like a locked file): left alone, no saving.
        std::fs::create_dir(&bank).unwrap();
        std::fs::write(&bak, &good).unwrap();
        let l = load_bank(&bank, &bak, true);
        assert!(l.bank.is_some() && l.keep_files);
        assert!(l.note.unwrap().contains("won't be saved"));
        std::fs::remove_dir(&bank).unwrap();

        // Screenshot mode: a damaged bank stays where it is, and nothing is saved over it.
        std::fs::write(&bank, "{").unwrap();
        let l = load_bank(&bank, &bak, false);
        assert!(l.bank.is_some() && l.keep_files);
        assert_eq!(std::fs::read_to_string(&bank).unwrap(), "{");
        assert_eq!(broken_copies(&dir), 0);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[derive(Deserialize)]
    struct Order {
        #[serde(deserialize_with = "deserialize_chain_order")]
        order: [u8; FX_NUM_BLOCKS],
    }

    fn order(json: &str) -> [u8; FX_NUM_BLOCKS] {
        serde_json::from_str::<Order>(&format!("{{\"order\":{json}}}")).unwrap().order
    }

    #[test]
    fn damaged_chain_orders_fall_back_to_the_default() {
        // A good v2.0 12-block order still migrates, with both cabs after NAM 1.
        let v2: Vec<u8> = DEFAULT_CHAIN_ORDER.iter().copied().filter(|&b| b != FX_CAB1 as u8 && b != FX_CAB2 as u8).collect();
        let migrated = order(&serde_json::to_string(&v2).unwrap());
        assert!(full_chain_order(&migrated).is_some());
        let nam1 = migrated.iter().position(|&b| b == FX_NAM1 as u8).unwrap();
        assert_eq!(&migrated[nam1 + 1..nam1 + 3], &[FX_CAB1 as u8, FX_CAB2 as u8]);

        // Out-of-range or repeated blocks in an old layout must not reach the editor.
        assert_eq!(order("[3,200,0,1,2,4,5,6,7,8,9,10]"), DEFAULT_CHAIN_ORDER);
        assert_eq!(order("[0,0,0,0,0,0,0,0,0,0,0,3]"), DEFAULT_CHAIN_ORDER);
        assert_eq!(order("[0,1,2,3,200,5,6,7,8]"), DEFAULT_CHAIN_ORDER);
        assert_eq!(order("[0,1,2,3,4,5,6,7,8,9,10,11,12,99]"), DEFAULT_CHAIN_ORDER);
    }

    #[test]
    fn pedal_setlist_index_adjusts_across_deletes() {
        assert_eq!(adjust_setlist_index_after_delete(Some(0), 0), None);
        assert_eq!(adjust_setlist_index_after_delete(Some(2), 0), Some(1));
        assert_eq!(adjust_setlist_index_after_delete(Some(1), 2), Some(1));
        assert_eq!(adjust_setlist_index_after_delete(None, 0), None);
    }

    #[test]
    fn infer_pedal_setlist_matches_unique_telemetry_only() {
        let mut a = TonexSetlist::default_setlist("Main");
        a.slots[0].gain = 88;
        a.slots[0].color_idx = 3;
        let mut b = TonexSetlist::default_setlist("Live");
        b.slots[0].gain = 42;
        b.slots[0].color_idx = 5;
        let setlists = vec![a, b];

        let mut t = tonex::TonexTelemetry {
            num_slots: 16,
            active_slot: 0,
            valid_mask: 1,
            gain: 42,
            bass: 64,
            mid: 64,
            treble: 64,
            volume: 64,
            color_idx: 5,
            route_mode: 0,
            bypass: false,
            cpu_pct: 20,
            fw_major: 1,
            fw_minor: 3,
            fw_patch: 18,
            booted_from_flash: Some(true),
        };
        assert_eq!(infer_pedal_setlist_from_bank(&setlists, &t), Some(1));

        // Ambiguous when two setlists share identical active slot defaults -> None.
        t.active_slot = 1;
        t.valid_mask = 1 << 1;
        t.gain = 64;
        t.color_idx = 0;
        assert_eq!(infer_pedal_setlist_from_bank(&setlists, &t), None);
    }
}

fn adjust_setlist_index_after_delete(current: Option<usize>, deleted: usize) -> Option<usize> {
    match current {
        Some(p) if p == deleted => None,
        Some(p) if deleted < p => Some(p - 1),
        other => other,
    }
}

fn infer_pedal_setlist_from_bank(setlists: &[TonexSetlist], t: &tonex::TonexTelemetry) -> Option<usize> {
    let slot = (t.active_slot as usize).min(NUM_SLOTS - 1);
    if (t.valid_mask & (1u16 << slot)) == 0 {
        return None;
    }
    let mut matches = setlists.iter().enumerate().filter_map(|(idx, sl)| {
        let p = sl.slots.get(slot)?;
        let same = p.gain == t.gain
            && p.bass == t.bass
            && p.mid == t.mid
            && p.treble == t.treble
            && p.color_idx == t.color_idx
            && p.route_mode == t.route_mode;
        same.then_some(idx)
    });
    let first = matches.next()?;
    if matches.next().is_some() {
        None
    } else {
        Some(first)
    }
}
