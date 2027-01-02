//! ToneX One NAM A2-Lite hardware manager: auto-connects over USB MIDI, persists PC-managed
//! Setlists (unlimited banks of 16 presets) in `pod_store::data_dir()/tonex_presets.json`,
//! syncs knobs, stomp, freely reorderable 9-block onboard FX chains, and Dual-NAM captures live!

use crate::tonex_audio::{
    self, AudioEndpoint, AudioMonitorConfig, AudioMonitorStatus, DualRigTelemetry,
    TonexAudioBridge,
};
use eframe::egui;
use openrig_core::views::eq_panel::MultiBandEqCfg;
use openrig_core::views::eq_spectrum::{SpectrumFeed, SpectrumFrame};
use crate::pedal_session::PedalSession;
use crate::intent::Intent;
use pod_midi::router::TonexAction;
use pod_midi::tonex_extras::own_plays;
use pod_midi::tonex_out::{self, OutMode, Output};
use pod_midi::tonex_tempo::{self as tempo, TapCounter};
pub use pod_midi::tonex_tempo::{TempoSubdiv, TonexTempoCfg};
use pod_midi::tonex::{
    self, default_block_lanes, default_cab_mics, default_fx_blocks, default_fx_params_for_category,
    fx_effective_block, fx_encode_model, fx_is_assignable, fx_slot_can_run, fx_sub_model,
    fx_is_dyneq, fx_is_multiband_eq, TonexCabMicCfg, TonexDynEqCfg, TonexDynEqSet, TonexEqBlockCut, TonexEqCutExt, TonexEvent, TonexFxBlock, TonexFxState,
    TonexFxToneCfg, TonexKnobMap, TonexMtapCfg, TonexNamCalCfg, TonexNamOutMode,
    TonexFsHoldCfg, TonexFsModeCfg, TonexFsOptsCfg, TonexV16PresetExtras,
    TonexKnobTarget, TonexMidi, TonexSplitCfg, TonexTelemetry, CC_AB_SLOT_A, CC_AB_SLOT_B, CC_BASS,
    CC_BYPASS, CC_COLOR, CC_FREEZE, CC_GAIN, CC_HP_BOOST, CC_INPUT_TRIM, CC_MID, CC_PB_FOCUS,
    CC_ROUTE, CC_STOMP_HOLD_ACT, CC_STOMP_MODE, CC_TRAILS, CC_TREBLE, CC_TUNER, CC_TUNER_HOLD,
    CC_TUNER_MUTE, CC_USB_REAMP, CC_VOLUME, CC_VOL_FOLLOW, DEFAULT_CHAIN_ORDER, DYNEQ_BANDS, FX_ACOUSTIC,
    FX_CAB1, FX_CAB2, FX_COMP, FX_DELAY, FX_DRIVE, FX_DYNEQ, FX_EQ, FX_FILTER, FX_DRIVE2, FX_FEEDBACK, FX_FREEZE, FX_GATE, FX_MOD,
    FX_MOD2, FX_NAM1, FX_NAM2, FX_NUM_BLOCKS, FX_PITCH, FX_REVERB, ALL_LOOPS, LOOPER_CLEAR_LOOP,
    LOOPER_CLEAR_SELECTED, LOOPER_LEVEL, LOOPER_PRESS, LOOPER_SELECT, LOOPER_STATE, LOOPER_STOP_ALL, LOOPER_STOP_ONE, LOOPER_TAP,
    LOOPER_TONE_BASS, LOOP_TONE_FLAT, LEGACY_NUM_SLOTS, MAX_NUM_SLOTS, NUM_SLOTS,
};
use pod_midi::tonex::TypeMemRecord;

mod captures;
mod copy_slot;
mod delay_fit;
mod firmware_known;
mod fx_extra;
#[cfg(test)]
mod recording_pedal;
mod restore_backup;
#[cfg(test)]
mod same_preset;
mod scenes;
mod swap_slots;
mod type_mem;
pub mod hw_check;
pub mod block_settings;
pub use block_settings::BlockExtras;
use captures::{CaptureLoad, CAPTURE_KEPT_NOTE};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

/// How the app names itself to the pedal in HELLO (at most 16 characters): "OpenRig 1.5.16", and
/// a pre-release shortened to fit ("1.5.16-pedal.2" -> "OpenRig 1.5.16p2").
fn editor_name() -> String {
    editor_name_for(env!("CARGO_PKG_VERSION"))
}

fn editor_name_for(version: &str) -> String {
    let max = pod_midi::tonex_proto::HELLO_NAME_MAX;
    let mut name = format!("OpenRig {version}");
    if name.len() > max {
        if let Some((base, pre)) = version.split_once('-') {
            let tag = pre.chars().next().unwrap_or('p');
            let n: String = pre.chars().filter(char::is_ascii_digit).collect();
            name = format!("OpenRig {base}{tag}{n}");
        }
    }
    name.truncate(max);
    name
}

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

/// A preset's Multi-Band EQ settings (#92, firmware v1.3.77): the preset's own (`preset`, what
/// firmware before v1.3.77 plays on every Multi-Band EQ block) and each block's own (`blocks`, by
/// `FX_*` index). Serialized flat (`MultiBandEqCfg` fields + `blocks`), so old presets keep
/// loading and older apps read the preset's settings.
fn deserialize_eq_blocks<'de, D>(de: D) -> Result<BTreeMap<usize, MultiBandEqCfg>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    let raw: BTreeMap<String, MultiBandEqCfg> = Deserialize::deserialize(de)?;
    let mut out = BTreeMap::new();
    for (k, v) in raw {
        let blk = k.parse::<usize>().map_err(serde::de::Error::custom)?;
        if blk >= FX_NUM_BLOCKS {
            return Err(serde::de::Error::custom(format!("invalid EQ block index {blk}")));
        }
        if out.insert(blk, v).is_some() {
            return Err(serde::de::Error::custom(format!("duplicate EQ block index {blk}")));
        }
    }
    Ok(out)
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct TonexEqExtSet {
    #[serde(flatten)]
    pub preset: MultiBandEqCfg,
    #[serde(
        default,
        skip_serializing_if = "BTreeMap::is_empty",
        deserialize_with = "deserialize_eq_blocks"
    )]
    pub blocks: BTreeMap<usize, MultiBandEqCfg>,
}

impl From<MultiBandEqCfg> for TonexEqExtSet {
    fn from(preset: MultiBandEqCfg) -> Self {
        Self { preset, blocks: BTreeMap::new() }
    }
}

impl TonexEqExtSet {
    pub fn for_block(&self, blk: usize) -> MultiBandEqCfg {
        self.blocks.get(&blk).copied().unwrap_or(self.preset)
    }

    pub fn set_block(&mut self, blk: usize, cfg: MultiBandEqCfg) {
        if blk < FX_NUM_BLOCKS {
            self.blocks.insert(blk, cfg);
        }
    }

    pub fn set_all(&mut self, cfg: MultiBandEqCfg) {
        *self = Self::from(cfg);
    }

    pub fn first_or_default(&self) -> MultiBandEqCfg {
        self.blocks
            .get(&FX_EQ)
            .copied()
            .or_else(|| self.blocks.values().next().copied())
            .unwrap_or(self.preset)
    }

    /// The one setting firmware before v1.3.77 can play: the first Multi-Band EQ block's bands in
    /// chain order, with `FX_EQ`'s Low / High Cut.
    pub fn shared(&self, order: &[u8; FX_NUM_BLOCKS], fx: &[TonexFxBlock; FX_NUM_BLOCKS]) -> MultiBandEqCfg {
        let mut cfg = order
            .iter()
            .map(|&b| b as usize)
            .find(|&b| fx_is_multiband_eq(fx, b))
            .map_or_else(|| self.first_or_default(), |b| self.for_block(b));
        let primary = self.for_block(FX_EQ);
        cfg.low_cut_cc = primary.low_cut_cc;
        cfg.high_cut_cc = primary.high_cut_cc;
        cfg
    }

    /// Plays the same as `other`: `FX_EQ`'s cuts and every block that plays a Multi-Band EQ in
    /// either chain have the same settings.
    pub fn same_sound(
        &self,
        other: &Self,
        fx_a: &[TonexFxBlock; FX_NUM_BLOCKS],
        fx_b: &[TonexFxBlock; FX_NUM_BLOCKS],
    ) -> bool {
        let (pa, pb) = (self.for_block(FX_EQ), other.for_block(FX_EQ));
        if pa.low_cut_cc != pb.low_cut_cc || pa.high_cut_cc != pb.high_cut_cc {
            return false;
        }
        (0..FX_NUM_BLOCKS)
            .filter(|&b| fx_is_multiband_eq(fx_a, b) || fx_is_multiband_eq(fx_b, b))
            .all(|b| self.for_block(b).to_bytes() == other.for_block(b).to_bytes())
    }
}

fn eq_ext_set_from_fx_state(st: &TonexFxState, fallback: &TonexEqExtSet) -> TonexEqExtSet {
    let Some(raw_eq) = st.eq_ext else {
        return fallback.clone();
    };
    let mut preset = MultiBandEqCfg::from_bytes(&raw_eq);
    let def_fx = fallback.for_block(FX_EQ);
    let [lo, hi] = st.eq_cuts.unwrap_or([def_fx.low_cut_cc, def_fx.high_cut_cc]);
    preset.low_cut_cc = lo;
    preset.high_cut_cc = hi;
    let mut set = TonexEqExtSet::from(preset);
    for (b, raw_opt) in st.eq_ext_blocks.iter().enumerate() {
        if let Some(raw) = raw_opt {
            let mut cfg = MultiBandEqCfg::from_bytes(raw);
            if b == FX_EQ {
                cfg.low_cut_cc = lo;
                cfg.high_cut_cc = hi;
            }
            set.set_block(b, cfg);
        }
    }
    set
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TonexPreset {
    pub name: String,
    pub capture_path: Option<String>,
    /// Display name of the NAM 1 capture (e.g. pulled from the pedal when no local file path existed).
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub nam1_name: String,
    #[serde(default)]
    pub nam2_capture_path: Option<String>,
    #[serde(default)]
    pub nam2_name: String,
    #[serde(default)]
    pub nam1_meta_note: String,
    #[serde(default)]
    pub nam2_meta_note: String,
    /// The player's own notes for this preset (song, cues, pickup…): app-only, never sent to the pedal.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub notes: String,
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
    /// Cab 1's assigned persistent 200 ms (9600-sample) Acoustic IR hardware slot `0..=5` (Firmware v1.4.37+).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cab1_ac200_slot: Option<u8>,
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
    #[serde(default)]
    pub eq_ext: TonexEqExtSet,
    /// This preset's own knob map (used when its knob mode is Custom; kept when it isn't).
    #[serde(default)]
    pub knobs: TonexKnobMap,
    /// Factory / Global / Custom knob assignments; see [`TonexPreset::knob_mode`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub knob_mode: Option<KnobMode>,
    /// Per-preset Auto-Level Match override (`None` inherits the bank default `auto_level_nam`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub auto_level_nam: Option<bool>,
    /// Cached `.nam`/`.namb` metadata for NAM 1 & NAM 2 so Input Calibration and Output Mode
    /// (`Raw` / `Normalized` / `Calibrated`) switch live without re-uploading the capture.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub nam1_loudness_db: Option<f32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub nam2_loudness_db: Option<f32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub nam1_input_dbu: Option<f32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub nam2_input_dbu: Option<f32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub nam1_output_dbu: Option<f32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub nam2_output_dbu: Option<f32>,
    /// Per-block NAM metadata calibration & 3-mode output (FW v1.3.62+).
    #[serde(default, skip_serializing_if = "TonexNamCalCfg::is_default")]
    pub nam_cal: TonexNamCalCfg,
    /// Per-slot extra EQ block HP/LP cuts beyond primary `FX_EQ` (FW v1.3.62+).
    #[serde(default, skip_serializing_if = "TonexEqCutExt::is_empty")]
    pub eq_cut_ext: TonexEqCutExt,
    /// Delay/Reverb Low & High Cut + Delay Kill Dry + Gate Clean-Input Sidechain (FW v1.3.28+).
    #[serde(default)]
    pub fx_tone: TonexFxToneCfg,
    /// 4-Tap delays with their own taps (FW v1.3.46+). Empty: the original taps.
    #[serde(default, skip_serializing_if = "TonexMtapCfg::is_empty")]
    pub mtap: TonexMtapCfg,
    /// Dynamic EQ 4-band settings (FW v1.3.61+, #33): the preset's and, from FW v1.3.73 (#79), each
    /// block's own. Default omitted from JSON.
    #[serde(default, skip_serializing_if = "TonexDynEqSet::is_default")]
    pub dyneq: TonexDynEqSet,
    /// Per block: the beat division its Delay Time / Mod Rate follows (v1.4.84; on the pedal from
    /// FW v1.3.52). All Free: nothing synced, nothing written.
    #[serde(default, skip_serializing_if = "TonexTempoCfg::is_free")]
    pub tempo: TonexTempoCfg,
    #[serde(default = "default_fx_blocks_vec", deserialize_with = "deserialize_fx_blocks")]
    pub fx: [TonexFxBlock; FX_NUM_BLOCKS],
    /// What each block's other types were set to in this preset (v1.4.87, on the pedal from FW
    /// v1.3.55): the pedal's own records, kept as they are ([`type_mem`]).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub type_mem: Vec<TypeMemRecord>,
    /// Firmware v1.6 per-preset extras (`#95`, `#84`, `#90`, `#93`, `#64`, `#77`, looper position).
    #[serde(default, skip_serializing_if = "TonexV16PresetExtras::is_default")]
    pub v16_extras: TonexV16PresetExtras,
    /// Per-preset gapless Scenes / Snapshots (1..=4 scenes, FW v1.4.40+).
    #[serde(default, skip_serializing_if = "pod_midi::tonex_scenes::TonexSceneBank::is_single_unnamed")]
    pub scenes: pod_midi::tonex_scenes::TonexSceneBank,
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
    /// The knobs' usual jobs (Volume / tone stack; ALT: Amp gain / gate / compressor / reverb mix, as printed on the pedal).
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
    fn nam_asset(&self, unit: u8) -> NamAsset {
        if unit & 1 == 0 {
            NamAsset {
                path: self.capture_path.clone(),
                name: self.nam1_name.clone(),
                meta_note: self.nam1_meta_note.clone(),
                loudness_db: self.nam1_loudness_db,
                input_dbu: self.nam1_input_dbu,
                output_dbu: self.nam1_output_dbu,
                saved_enabled: self.fx[FX_NAM1].enabled,
            }
        } else {
            NamAsset {
                path: self.nam2_capture_path.clone(),
                name: self.nam2_name.clone(),
                meta_note: self.nam2_meta_note.clone(),
                loudness_db: self.nam2_loudness_db,
                input_dbu: self.nam2_input_dbu,
                output_dbu: self.nam2_output_dbu,
                saved_enabled: self.fx[FX_NAM2].enabled,
            }
        }
    }

    fn set_nam_asset(&mut self, unit: u8, a: &NamAsset) {
        if unit & 1 == 0 {
            self.capture_path = a.path.clone();
            self.nam1_name = a.name.clone();
            self.nam1_meta_note = a.meta_note.clone();
            self.nam1_loudness_db = a.loudness_db;
            self.nam1_input_dbu = a.input_dbu;
            self.nam1_output_dbu = a.output_dbu;
            self.fx[FX_NAM1].enabled = a.saved_enabled;
        } else {
            self.nam2_capture_path = a.path.clone();
            self.nam2_name = a.name.clone();
            self.nam2_meta_note = a.meta_note.clone();
            self.nam2_loudness_db = a.loudness_db;
            self.nam2_input_dbu = a.input_dbu;
            self.nam2_output_dbu = a.output_dbu;
            self.fx[FX_NAM2].enabled = a.saved_enabled;
        }
    }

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
            nam1_name: String::new(),
            nam2_capture_path: None,
            nam2_name: String::new(),
            nam1_meta_note: String::new(),
            nam2_meta_note: String::new(),
            notes: String::new(),
            cab1_ir_path: None,
            cab1_ir_name: String::new(),
            cab2_ir_path: None,
            cab2_ir_name: String::new(),
            cab1_ir_long: false,
            cab1_ac200_slot: None,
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
            eq_ext: TonexEqExtSet::default(),
            knobs: TonexKnobMap::default(),
            knob_mode: None,
            auto_level_nam: None,
            nam1_loudness_db: None,
            nam2_loudness_db: None,
            nam1_input_dbu: None,
            nam2_input_dbu: None,
            nam1_output_dbu: None,
            nam2_output_dbu: None,
            nam_cal: TonexNamCalCfg::default(),
            eq_cut_ext: TonexEqCutExt::default(),
            fx_tone: TonexFxToneCfg::default(),
            mtap: TonexMtapCfg::default(),
            dyneq: TonexDynEqSet::default(),
            tempo: TonexTempoCfg::default(),
            fx: default_fx_blocks(),
            type_mem: Vec::new(),
            v16_extras: TonexV16PresetExtras::default(),
            scenes: pod_midi::tonex_scenes::TonexSceneBank::default(),
        }
    }
}

/// Pedal firmware v1.4.15: the footswitch options (react on press, cycle this bank, ...) and the
/// chord-proof Drop Tune.
pub const V1415_FW: (u8, u8, u8) = (1, 4, 15);

/// Number of slots per bank on 150-slot firmware (10 banks x 15 slots).
pub const BANK_SIZE: usize = 15;

/// Number of banks for `total_slots` (1 for legacy 16-slot firmware, `ceil(n/15)` for > 16).
pub fn num_banks_for_slots(total_slots: usize) -> usize {
    if total_slots > 16 {
        total_slots.div_ceil(BANK_SIZE)
    } else {
        1
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TonexSetlist {
    pub name: String,
    pub slots: Vec<TonexPreset>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub bank_names: Vec<String>,
}

/// A preset with anything in it: a name, a capture or an IR (what a push to the pedal looks at).
pub fn preset_holds_something(p: &TonexPreset) -> bool {
    !p.name.trim().is_empty()
        || p.capture_path.is_some()
        || p.nam2_capture_path.is_some()
        || p.cab1_ir_path.is_some()
        || p.cab1_ac200_slot.is_some()
        || p.cab2_ir_path.is_some()
}

/// Slots per bank on the TONEX Pedal's footswitches (A/B/C): a page of [`BANK_SIZE`] is five.
pub const PEDAL_BANK_SLOTS: usize = 3;

/// Slot `s` (0-based) by the TONEX Pedal's banks: bank from 01 as the pedal's display numbers
/// them ("BANK 07" holds slots 19-21), then its footswitch A/B/C ("07A").
pub fn pedal_slot_label(s: usize) -> String {
    format!("{:02}{}", s / PEDAL_BANK_SLOTS + 1, ['A', 'B', 'C'][s % PEDAL_BANK_SLOTS])
}

impl TonexSetlist {
    /// Returns the display label for 0-based page `bank` (of [`BANK_SIZE`] slots) within
    /// `total_slots`. Uses `"{:02} {name}"` when a custom non-empty name is set, else
    /// `"Bank {:02} ({start}-{end})"`. With `pedal_banks` (a TONEX Pedal) the page is named by
    /// the pedal banks it holds, from 01 as the pedal's display does: `"Banks 01-05"`,
    /// `"01-05 {name}"` (its rows show 01A…05C, the menu's tooltip the slot numbers).
    pub fn bank_label(&self, bank: usize, total_slots: usize, pedal_banks: bool) -> String {
        let start_n = bank * BANK_SIZE + 1;
        let end_n = ((bank + 1) * BANK_SIZE).min(total_slots);
        let custom = self.bank_names.get(bank).map(|s| s.trim()).filter(|s| !s.is_empty());
        if pedal_banks {
            let banks = format!("{:02}-{:02}", (start_n - 1) / PEDAL_BANK_SLOTS + 1, (end_n.max(start_n) - 1) / PEDAL_BANK_SLOTS + 1);
            match custom {
                Some(custom) => format!("{banks} {custom}"),
                None => format!("Banks {banks}"),
            }
        } else if let Some(custom) = custom {
            format!("{:02} {custom}", bank + 1)
        } else {
            format!("Bank {:02} ({start_n}-{end_n})", bank + 1)
        }
    }

    /// How many presets page `bank` (of [`BANK_SIZE`] slots) holds: the page menu shows it, so
    /// the used pages of 150 slots are seen at a glance.
    pub fn page_used(&self, bank: usize) -> usize {
        self.slots.iter().skip(bank * BANK_SIZE).take(BANK_SIZE).filter(|p| preset_holds_something(p)).count()
    }

    /// Grows this setlist to hold at least `count` slots (clamped to `16..=150`), never shrinking
    /// an existing larger setlist.
    pub fn ensure_slot_count(&mut self, count: usize) {
        let target = count.clamp(LEGACY_NUM_SLOTS, MAX_NUM_SLOTS);
        if self.slots.len() < target {
            self.slots.resize_with(target, TonexPreset::default);
        }
    }

    /// A setlist of 16 empty slots ("Slot N (Empty)"): what "+ New setlist" makes. The demo
    /// presets of `default_setlist` are only for the first run's Main Setlist.
    fn empty(name: impl Into<String>) -> Self {
        TonexSetlist { name: name.into(), slots: vec![TonexPreset::default(); NUM_SLOTS], bank_names: Vec::new() }
    }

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

        // Keep legacy gain/EQ knobs mirrored into fx[FX_NAM1]/fx[FX_EQ] (matching firmware
        // dsp_sync_legacy_knobs_to_fx) so selecting slots 2..4 doesn't immediately show unsaved.
        for s in &mut slots {
            s.fx[FX_NAM1].p[0] = s.gain;
            s.fx[FX_EQ].p[0] = s.bass;
            s.fx[FX_EQ].p[1] = s.mid;
            s.fx[FX_EQ].p[2] = s.treble;
        }

        TonexSetlist { name: name.into(), slots, bank_names: Vec::new() }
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

/// Snapshot of capabilities passed into the background [`AutoPushJob`] worker thread.
struct AutoPushCaps {
    max_slots: usize,
    out_modes: bool,
    tempo_fw: bool,
    eq_per_block: bool,
    v16_fw: bool,
    v144_fw: bool,
    ext_ctrl_fw: bool,
    pedal_fs_fw: bool,
    scenes_fw: bool,
    ac200_ir_fw: bool,
    dyneq_fw: bool,
    dyneq_block_fw: bool,
    nam_cal_fw: bool,
    global_knobs: TonexKnobMap,
    valid_mask: u16,
    already_hw: Vec<bool>,
}

struct AutoPushResult {
    setlist_idx: usize,
    pushed: usize,
    rejected_high: usize,
    first_error: Option<String>,
    loaded_slots: Vec<u8>,
    uploaded_names: Vec<(u8, String)>,
}

/// Non-blocking background worker owning `TonexMidi` for an auto RAM boot setlist push.
/// Performs all file reads (NAM / IR), paced MIDI uploads, and bounded clone ACK waits off the UI thread.
struct AutoPushJob {
    rx: std::sync::mpsc::Receiver<(TonexMidi, AutoPushResult)>,
}

impl AutoPushJob {
    fn start(
        mut dev: TonexMidi,
        setlist_idx: usize,
        snapshot: Vec<(u8, TonexPreset)>,
        caps: AutoPushCaps,
        ctx: egui::Context,
    ) -> Self {
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let mut pushed = 0usize;
            let mut rejected_high = 0usize;
            let mut first_error: Option<String> = None;
            let mut loaded_slots = Vec::new();
            let mut uploaded_names = Vec::new();

            let record_err = |slot: u8, slot_ok: &mut bool, first_error: &mut Option<String>, msg: String| {
                *slot_ok = false;
                if first_error.is_none() {
                    *first_error = Some(format!("Auto-push slot {} failed: {msg}", slot + 1));
                }
            };

            for (slot, p) in snapshot {
                if (slot as usize) >= caps.max_slots {
                    rejected_high += 1;
                    continue;
                }
                let mut slot_ok = true;
                let mut have_capture = false;
                if let Some(path) = &p.capture_path {
                    if !path.is_empty() && !Path::new(path).exists() {
                        record_err(slot, &mut slot_ok, &mut first_error, format!("NAM 1 file missing: {path}"));
                        continue;
                    }
                    if !path.is_empty() {
                        match tonex::extract_a2lite_with_meta(Path::new(path)) {
                            Ok(extracted) => {
                                let final_name = if !p.nam1_name.is_empty() {
                                    p.nam1_name.as_str()
                                } else if !p.name.trim().is_empty() {
                                    p.name.trim()
                                } else {
                                    extracted.name.as_str()
                                };
                                let lvl = p.fx[FX_NAM1].p[1];
                                match dev.upload_capture_unit_ex(
                                    slot,
                                    0,
                                    final_name,
                                    &extracted.weights,
                                    p.gain,
                                    p.bass,
                                    p.mid,
                                    p.treble,
                                    p.volume,
                                    p.color_idx & 7,
                                    Some(lvl),
                                    true,
                                ) {
                                    Ok(()) => {
                                        have_capture = true;
                                        uploaded_names.push((slot, final_name.to_string()));
                                        loaded_slots.push(slot);
                                    }
                                    Err(e) => {
                                        record_err(slot, &mut slot_ok, &mut first_error, format!("NAM 1 upload: {e}"));
                                        continue;
                                    }
                                }
                            }
                            Err(e) => {
                                record_err(slot, &mut slot_ok, &mut first_error, format!("NAM 1 read: {e}"));
                                continue;
                            }
                        }
                    }
                }
                let already_hw = caps.already_hw.get(slot as usize).copied().unwrap_or(false);
                if !have_capture
                    && !already_hw
                    && p.nam1_name.is_empty()
                    && !p.name.trim().is_empty()
                    && (caps.valid_mask & 1u16) != 0
                {
                    if let Err(e) = dev.clone_slot(0, slot) {
                        record_err(slot, &mut slot_ok, &mut first_error, format!("clone command: {e}"));
                        continue;
                    }
                    let deadline = Instant::now() + Duration::from_millis(400);
                    let mut ack = None;
                    while Instant::now() < deadline {
                        match dev.poll_timeout(Duration::from_millis(10)) {
                            Some(TonexEvent::CloneAck { slot: s, ok }) if s == slot => {
                                ack = Some(ok);
                                break;
                            }
                            Some(_) | None => {}
                        }
                    }
                    if ack == Some(true) {
                        loaded_slots.push(slot);
                    } else {
                        record_err(slot, &mut slot_ok, &mut first_error, "clone failed or timed out".to_string());
                        continue;
                    }
                }
                if let Some(path2) = &p.nam2_capture_path {
                    if !path2.is_empty() && !Path::new(path2).exists() {
                        record_err(slot, &mut slot_ok, &mut first_error, format!("NAM 2 file missing: {path2}"));
                    } else if !path2.is_empty() {
                        match tonex::extract_a2lite_with_meta(Path::new(path2)) {
                            Ok(extracted) => {
                                let final_name = if !p.nam2_name.is_empty() {
                                    p.nam2_name.as_str()
                                } else {
                                    extracted.name.as_str()
                                };
                                let lvl = p.fx[FX_NAM2].p[1];
                                if let Err(e) = dev.upload_capture_unit_ex(
                                    slot,
                                    1,
                                    final_name,
                                    &extracted.weights,
                                    p.gain,
                                    p.bass,
                                    p.mid,
                                    p.treble,
                                    p.volume,
                                    p.color_idx & 7,
                                    Some(lvl),
                                    true,
                                ) {
                                    record_err(slot, &mut slot_ok, &mut first_error, format!("NAM 2 upload: {e}"));
                                }
                            }
                            Err(e) => {
                                record_err(slot, &mut slot_ok, &mut first_error, format!("NAM 2 read: {e}"));
                            }
                        }
                    }
                }
                if let Some(ac_slot) = p.cab1_ac200_slot {
                    if caps.ac200_ir_fw {
                        if let Err(e) = dev.assign_ac200_to_slot(slot, Some(ac_slot), true) {
                            record_err(slot, &mut slot_ok, &mut first_error, format!("Acoustic IR slot {}: {e}", ac_slot + 1));
                        }
                    }
                } else if let Some(ir1) = &p.cab1_ir_path {
                    if !ir1.is_empty() && !Path::new(ir1).exists() {
                        record_err(slot, &mut slot_ok, &mut first_error, format!("Cab IR 1 file missing: {ir1}"));
                    } else if !ir1.is_empty() {
                        match tonex::extract_wav_ir_full(Path::new(ir1)) {
                            Ok(ir) => {
                                let name = if !p.cab1_ir_name.is_empty() {
                                    p.cab1_ir_name.as_str()
                                } else {
                                    Path::new(ir1)
                                        .file_stem()
                                        .and_then(|s| s.to_str())
                                        .unwrap_or("IR")
                                };
                                let res = match (&ir.long, p.cab1_ir_long) {
                                    (Some((pcm, scale)), true) => {
                                        dev.upload_ir_long(slot, name, pcm, *scale, true)
                                    }
                                    _ => dev.upload_ir_unit(slot, 0, name, &ir.short, ir.short_scale, true),
                                };
                                if let Err(e) = res {
                                    record_err(slot, &mut slot_ok, &mut first_error, format!("Cab IR 1 upload: {e}"));
                                }
                            }
                            Err(e) => {
                                record_err(slot, &mut slot_ok, &mut first_error, format!("Cab IR 1 read: {e}"));
                            }
                        }
                    }
                }
                if let Some(ir2) = &p.cab2_ir_path {
                    if !p.cab1_ir_long && p.cab1_ac200_slot.is_none() {
                        if !ir2.is_empty() && !Path::new(ir2).exists() {
                            record_err(slot, &mut slot_ok, &mut first_error, format!("Cab IR 2 file missing: {ir2}"));
                        } else if !ir2.is_empty() {
                            match tonex::extract_wav_ir_full(Path::new(ir2)) {
                            Ok(ir) => {
                                let name = if !p.cab2_ir_name.is_empty() {
                                    p.cab2_ir_name.as_str()
                                } else {
                                    Path::new(ir2)
                                        .file_stem()
                                        .and_then(|s| s.to_str())
                                        .unwrap_or("IR")
                                };
                                if let Err(e) = dev.upload_ir_unit(slot, 1, name, &ir.short, ir.short_scale, true) {
                                    record_err(slot, &mut slot_ok, &mut first_error, format!("Cab IR 2 upload: {e}"));
                                }
                            }
                                Err(e) => {
                                    record_err(slot, &mut slot_ok, &mut first_error, format!("Cab IR 2 read: {e}"));
                                }
                            }
                        }
                    }
                }
                if let Err(e) = dev.write_slot_state(
                    slot,
                    p.gain,
                    p.bass,
                    p.mid,
                    p.treble,
                    p.volume,
                    p.color_idx & 7,
                    tonex_out::slot_wire(p.route_mode, caps.out_modes),
                    &p.chain_order,
                    &p.fx,
                    &p.block_lane,
                    &p.split,
                    &p.cab_mics,
                ) {
                    record_err(slot, &mut slot_ok, &mut first_error, format!("write slot state: {e}"));
                }
                TonexManager::send_eq_ext_set_opt(
                    &mut dev,
                    Some(slot),
                    &p.eq_ext,
                    caps.eq_per_block,
                    &p.chain_order,
                    &p.fx,
                );
                if let Err(e) = dev.set_fx_tone_opt(Some(slot), &p.fx_tone) {
                    record_err(slot, &mut slot_ok, &mut first_error, format!("fx tone: {e}"));
                }
                if let Err(e) = dev.set_mtap_opt(Some(slot), &p.mtap) {
                    record_err(slot, &mut slot_ok, &mut first_error, format!("mtap: {e}"));
                }
                if caps.dyneq_fw {
                    if let Err(e) = dev.set_dyneq_set_opt(
                        Some(slot),
                        &p.dyneq,
                        caps.dyneq_block_fw,
                        &p.chain_order,
                        &p.fx,
                    ) {
                        record_err(slot, &mut slot_ok, &mut first_error, format!("dyneq: {e}"));
                    }
                }
                if caps.nam_cal_fw {
                    if let Err(e) = dev.set_nam_cal_opt(Some(slot), &p.nam_cal) {
                        record_err(slot, &mut slot_ok, &mut first_error, format!("nam cal: {e}"));
                    }
                    for &e in &p.eq_cut_ext.entries {
                        if !e.is_empty() {
                            if let Err(err) = dev.set_eq_block_cut_opt(
                                Some(slot),
                                e.blk,
                                e.lo_cc,
                                e.hi_cc,
                                e.lo_slope,
                                e.hi_slope,
                            ) {
                                record_err(slot, &mut slot_ok, &mut first_error, format!("eq cut: {err}"));
                            }
                        }
                    }
                }
                if caps.tempo_fw {
                    if let Err(e) = dev.set_tempo_sync_opt(Some(slot), &p.tempo) {
                        record_err(slot, &mut slot_ok, &mut first_error, format!("tempo: {e}"));
                    }
                }
                if caps.v16_fw {
                    if let Err(e) = dev.set_v16_preset_flags(Some(slot), p.v16_extras.flags) {
                        record_err(slot, &mut slot_ok, &mut first_error, format!("preset flags: {e}"));
                    }
                    if let Err(e) = dev.set_v16_looper_pos(Some(slot), p.v16_extras.looper_pos) {
                        record_err(slot, &mut slot_ok, &mut first_error, format!("looper pos: {e}"));
                    }
                    for b in 0..FX_NUM_BLOCKS {
                        if let Err(e) = dev.set_v16_fx_out_vol(
                            Some(slot),
                            b as u8,
                            p.v16_extras.fx_out_vol[b],
                        ) {
                            record_err(slot, &mut slot_ok, &mut first_error, format!("fx out vol: {e}"));
                        }
                        if fx_is_assignable(b) {
                            if let Err(e) = dev.set_v16_fx_ext_p(
                                Some(slot),
                                b as u8,
                                p.v16_extras.fx_ext_p[b],
                            ) {
                                record_err(slot, &mut slot_ok, &mut first_error, format!("fx ext p: {e}"));
                            }
                        }
                    }
                    if caps.v144_fw {
                        if let Err(e) = dev.set_v16_env_trig(Some(slot), &p.v16_extras.env_trig) {
                            record_err(slot, &mut slot_ok, &mut first_error, format!("env trig: {e}"));
                        }
                    }
                }
                let resolved_knobs = p.knob_mode().resolve(p.knobs, caps.global_knobs);
                if let Err(e) = dev.set_knob_map_opt(
                    Some(slot),
                    &resolved_knobs.to_wire(),
                ) {
                    record_err(slot, &mut slot_ok, &mut first_error, format!("knob map: {e}"));
                }
                if caps.ext_ctrl_fw {
                    if let Err(e) = dev.set_ext_ctrl(Some(slot), resolved_knobs.ext_ctrl) {
                        record_err(slot, &mut slot_ok, &mut first_error, format!("ext ctrl: {e}"));
                    }
                }
                if caps.pedal_fs_fw {
                    if let Err(e) = dev.set_pedal_fs(Some(slot), &p.v16_extras.pedal_fs) {
                        record_err(slot, &mut slot_ok, &mut first_error, format!("pedal fs: {e}"));
                    }
                }
                if caps.scenes_fw {
                    let bank = scenes::normalized_preset_scenes(&p);
                    if let Err(e) = scenes::send_bank_to_device(&mut dev, Some(slot), &bank) {
                        record_err(slot, &mut slot_ok, &mut first_error, format!("scenes: {e}"));
                    }
                }
                if let Err(e) = dev.set_slot_draft(slot, false) {
                    record_err(slot, &mut slot_ok, &mut first_error, format!("slot draft: {e}"));
                }
                if slot_ok {
                    pushed += 1;
                }
            }

            let _ = tx.send((
                dev,
                AutoPushResult {
                    setlist_idx,
                    pushed,
                    rejected_high,
                    first_error,
                    loaded_slots,
                    uploaded_names,
                },
            ));
            ctx.request_repaint();
        });
        Self { rx }
    }
}

/// Collects the exact non-empty slot snapshot for an auto-push (includes IR-only unnamed presets).
fn collect_auto_push_snapshot(slots: &[TonexPreset]) -> Vec<(u8, TonexPreset)> {
    slots
        .iter()
        .enumerate()
        .filter_map(|(i, p)| preset_holds_something(p).then_some((i as u8, p.clone())))
        .collect()
}

#[derive(Debug, Clone, Default)]
pub struct DuplicateDraft {
    pub src_slot: u8,
    pub to: openrig_core::rig::DuplicateTo,
}

/// The preset "Swap with…" was asked for, and where the window looks for the other one.
#[derive(Debug, Clone, Default)]
pub struct SwapDraft {
    pub src_slot: u8,
    pub with: openrig_core::rig::SlotSearch,
}

/// Pending confirmation before pushing a browsed setlist onto the pedal when the pedal's
/// currently loaded setlist still has unsaved in-session drafts.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PushSetlistPrompt {
    pub target_setlist: usize,
    /// Its slots with unsaved edits: [`TonexManager::setlist_dirty_slots`], as they are now.
    pub pedal_setlist: usize,
}

/// Which saved setlist is currently loaded on the connected ToneX One pedal.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum PedalSetlist {
    /// Not yet matched to a saved setlist (fresh connect / first launch / backup restore).
    #[default]
    Unknown,
    /// Matched to `setlists[idx]` on the pedal.
    Known(usize),
    /// The setlist previously on the pedal was replaced in the app (e.g. starter-pack
    /// reinstall): every setlist is browsed (no live writes, no telemetry inference) until
    /// Push to Pedal.
    Replaced,
}

impl PedalSetlist {
    pub fn known(self) -> Option<usize> {
        match self {
            Self::Known(i) => Some(i),
            Self::Unknown | Self::Replaced => None,
        }
    }

    pub fn is_known(self) -> bool {
        matches!(self, Self::Known(_))
    }

    /// Reconstructs `PedalSetlist` from the persisted `PresetBank` DTO fields, handling
    /// missing, conflicting (`replaced == true` overrides any stale index), or out-of-range values.
    pub fn from_persisted(pedal_setlist: Option<usize>, pedal_setlist_replaced: bool, setlists_len: usize) -> Self {
        if pedal_setlist_replaced {
            Self::Replaced
        } else if let Some(idx) = pedal_setlist.filter(|&i| i < setlists_len) {
            Self::Known(idx)
        } else {
            Self::Unknown
        }
    }

    /// Converts `PedalSetlist` back to the persisted `PresetBank` DTO fields.
    pub fn to_persisted(self) -> (Option<usize>, bool) {
        match self {
            Self::Unknown => (None, false),
            Self::Known(i) => (Some(i), false),
            Self::Replaced => (None, true),
        }
    }

    /// Updates the tracked pedal setlist index when setlist `deleted` is removed.
    pub fn adjust_after_delete(self, deleted: usize) -> Self {
        match self {
            Self::Known(p) if p == deleted => Self::Unknown,
            Self::Known(p) if deleted < p => Self::Known(p - 1),
            other => other,
        }
    }
}

/// Which active effect block currently owns the shared Freeze / Hold trigger (CC 33).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TriggerOwner {
    /// Neither Audio Freeze nor Feedbacker is active on the trigger.
    None,
    /// Enabled Audio Freeze in Latch mode toggles on trigger taps.
    LatchFreeze,
    /// Enabled Audio Freeze in Momentary mode holds while the trigger is down.
    MomentaryFreeze,
    /// Enabled Feedbacker sings while the trigger is held (when no Freeze owns the trigger).
    FeedbackerHold,
}

impl TriggerOwner {
    pub fn holds(self) -> bool {
        matches!(self, Self::MomentaryFreeze | Self::FeedbackerHold)
    }
}

/// Remembered folder + recent file paths shared by NAM capture and Cab IR file pickers.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct AssetHistory {
    #[serde(default)]
    pub last_dir: Option<String>,
    #[serde(default)]
    pub recent: Vec<String>,
}

impl AssetHistory {
    pub fn record(&mut self, path: &str) {
        if let Some(dir) = Path::new(path).parent().and_then(|p| p.to_str()) {
            if !dir.is_empty() {
                self.last_dir = Some(dir.to_string());
            }
        }
        self.recent.retain(|p| p != path);
        self.recent.insert(0, path.to_string());
        self.recent.truncate(10);
    }
}

/// What the active preset changed compared with its saved copy, per part of the rig: drives the
/// unsaved markers on the rig screen (red names with `*`, red setting labels, saved ticks).
/// Normalizes a v1.6 per-block output level byte where `0` and `64` both represent unity (`0.0 dB`).
pub fn norm_fx_out_vol(v: u8) -> u8 {
    pod_midi::tonex_extras::OUTPUT_LEVEL.plays(v)
}

/// Compares two [`TonexV16PresetExtras`] by what they play with each preset's effects ([`own_plays`]): a
/// default written out is the same as one never set, and a setting the type doesn't have doesn't count.
pub fn v16_extras_same_sound(
    a: &TonexV16PresetExtras,
    b: &TonexV16PresetExtras,
    fx_a: &[TonexFxBlock; FX_NUM_BLOCKS],
    fx_b: &[TonexFxBlock; FX_NUM_BLOCKS],
) -> bool {
    a.flags == b.flags
        && a.looper_pos == b.looper_pos
        && (0..FX_NUM_BLOCKS).all(|i| own_plays(i, fx_a[i].model, a.fx_ext_p[i]) == own_plays(i, fx_b[i].model, b.fx_ext_p[i]))
        && a.env_trig == b.env_trig
        && a.pedal_fs.sanitized() == b.pedal_fs.sanitized()
        && (0..FX_NUM_BLOCKS).all(|i| norm_fx_out_vol(a.fx_out_vol[i]) == norm_fx_out_vol(b.fx_out_vol[i]))
}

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
    /// Per cab block (Cab 1, Cab 2): mic setup or custom IR differs.
    pub cab_mics: [bool; 2],
    /// Per block: the multi-band EQ's bands (or `FX_EQ`'s cuts) differ.
    pub eq_ext: [bool; FX_NUM_BLOCKS],
    /// Saved delay / reverb wet cuts, Kill Dry, gate sidechain and EQ cut slopes, when any differs.
    pub fx_tone: Option<TonexFxToneCfg>,
    /// Per block: its 4-Tap per-tap settings differ.
    pub mtap: [bool; FX_NUM_BLOCKS],
    /// Per block: the Dynamic EQ settings it plays differ.
    pub dyneq: [bool; FX_NUM_BLOCKS],
    /// Per-unit NAM metadata calibration differs.
    pub nam_cal: [bool; 2],
    /// Per block: extra EQ block HP/LP cuts differ.
    pub eq_cut_ext: [bool; FX_NUM_BLOCKS],
    /// Per block: the saved beat division, when the live one differs.
    pub tempo: [Option<TempoSubdiv>; FX_NUM_BLOCKS],
    /// Per block: its Time / Rate follows the tempo in both copies, so a different p0 is the BPM's
    /// doing, not an edit.
    pub synced: [bool; FX_NUM_BLOCKS],
    /// Saved v1.6 preset extras, when any field differs.
    pub v16_extras: Option<TonexV16PresetExtras>,
    /// The pedal-knob assignments (or their Factory / Global / Custom mode) differ.
    pub knobs: bool,
    /// Types (block, [`pod_midi::tonex::type_key`]) whose settings differ from the saved preset,
    /// the ones not playing included (FW v1.3.55+, [`type_mem`]).
    pub types: Vec<(u8, u8)>,
}

/// What of the shared tone settings (`TonexFxToneCfg`) differs for a block playing effect
/// `eff_block`, by setting name: a delay's wet cuts and Kill Dry, a reverb's wet cuts, the gate's
/// key source, the EQ's cut slopes, the Audio Freeze's Motion.
pub fn resolve_delay_kill_dry(fx_tone: &TonexFxToneCfg, ext_p0: u8) -> bool {
    match ext_p0 {
        tonex::DLY_KILL_DRY_OFF => false,
        tonex::DLY_KILL_DRY_ON => true,
        _ => fx_tone.dly_kill_dry(),
    }
}

pub fn fx_tone_changes(eff_block: usize, saved: &TonexFxToneCfg, live: &TonexFxToneCfg) -> Vec<&'static str> {
    let mut out = Vec::new();
    let mut check = |changed: bool, name: &'static str| {
        if changed {
            out.push(name);
        }
    };
    match eff_block {
        FX_DELAY => {
            check(saved.dly_lo_cc != live.dly_lo_cc, "Wet Low Cut");
            check(saved.dly_hi_cc != live.dly_hi_cc, "Wet High Cut");
            check(saved.dly_duck_cc != live.dly_duck_cc, "Ducking");
            check(saved.dly_kill_dry() != live.dly_kill_dry(), "Kill Dry");
        }
        FX_FREEZE => check(saved.frz_motion_pct() != live.frz_motion_pct(), "Motion"),
        FX_REVERB => {
            check(saved.rev_lo_cc != live.rev_lo_cc, "Wet Low Cut");
            check(saved.rev_hi_cc != live.rev_hi_cc, "Wet High Cut");
            check(saved.shimmer_interval() != live.shimmer_interval(), "Interval");
        }
        FX_COMP => check(saved.comp_hiss_guard() != live.comp_hiss_guard(), "Hiss Guard"),
        FX_GATE => check(saved.gate_sidechain() != live.gate_sidechain(), "Key Source"),
        FX_EQ => check(
            saved.eq_lo_slope() != live.eq_lo_slope() || saved.eq_hi_slope() != live.eq_hi_slope(),
            "Cut slopes",
        ),
        _ => {}
    }
    out
}

/// Undo steps kept per preset; the oldest go first.
const UNDO_MAX_STEPS: usize = 100;
/// Edits of the same setting closer together than this are one undo step (a slider drag, a
/// mouse wheel, a MIDI knob sweep).
const UNDO_MERGE_WINDOW: Duration = Duration::from_millis(1000);
/// Tap Tempo taps can be up to 2 s apart (30 BPM): a tap sequence is one step.
const UNDO_TEMPO_MERGE_WINDOW: Duration = Duration::from_millis(2500);

/// Is `b` synced to the tempo in both presets? Then its Time / Rate follows the BPM: not an edit.
fn synced_in_both(a: &TonexTempoCfg, b: &TonexTempoCfg, block: usize) -> bool {
    a.get(block) != TempoSubdiv::Free && a.get(block) == b.get(block)
}

/// Same block settings, apart from a Time / Rate (p0) that follows the tempo (as the pedal compares,
/// `dsp_live_differs_from_slot`).
fn same_block(a: &TonexFxBlock, b: &TonexFxBlock, synced: bool) -> bool {
    if !synced {
        return a == b;
    }
    let mut a = *a;
    a.p[0] = b.p[0];
    a == *b
}

/// `cur` with every field that differs between `from` and `to` set to `to`'s value (per FX block
/// setting; the chain order as a whole). The custom IRs are never part of a step.
/// Writes `snap`'s settings into preset `p` (Save).
fn snapshot_into_preset(p: &mut TonexPreset, snap: &SavedSnapshot) {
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
    p.cab1_ir_path = snap.cab_ir[0].clone();
    p.cab1_ir_name = snap.cab_ir_name[0].clone();
    p.cab2_ir_path = snap.cab_ir[1].clone();
    p.cab2_ir_name = snap.cab_ir_name[1].clone();
    p.cab1_ir_long = snap.cab1_ir_long;
    p.cab1_ac200_slot = snap.cab1_ac200_slot;
    p.set_nam_asset(0, &snap.nam[0]);
    p.set_nam_asset(1, &snap.nam[1]);
    p.eq_ext = snap.eq_ext.clone();
    p.fx_tone = snap.fx_tone;
    p.mtap = snap.mtap;
    p.dyneq = snap.dyneq;
    p.nam_cal = snap.nam_cal;
    p.eq_cut_ext = snap.eq_cut_ext.clone();
    p.tempo = snap.tempo;
    p.knobs = snap.knobs;
    p.knob_mode = Some(snap.knob_mode);
    p.fx = snap.fx;
    p.type_mem = snap.type_mem.clone();
    p.v16_extras = snap.v16_extras;
    p.scenes = snap.scenes.clone();
}

fn patch_snapshot(cur: &SavedSnapshot, from: &SavedSnapshot, to: &SavedSnapshot) -> SavedSnapshot {
    let mut out = cur.clone();
    macro_rules! take {
        ($($f:ident),*) => {$(
            if from.$f != to.$f {
                out.$f = to.$f.clone();
            }
        )*};
    }
    take!(gain, bass, mid, treble, volume, color_idx, route_mode, chain_order, block_lane, split, eq_ext, fx_tone, mtap, dyneq, nam_cal, eq_cut_ext, tempo, knobs, knob_mode, type_mem, v16_extras, scenes);
    for u in 0..2 {
        if from.nam[u].path != to.nam[u].path {
            out.nam[u] = to.nam[u].clone();
        }
    }
    for u in 0..2 {
        if from.cab_mics[u] != to.cab_mics[u] {
            out.cab_mics[u] = to.cab_mics[u];
        }
    }
    for b in 0..FX_NUM_BLOCKS {
        let (f, t, o) = (&from.fx[b], &to.fx[b], &mut out.fx[b]);
        if f.enabled != t.enabled {
            o.enabled = t.enabled;
        }
        if f.model != t.model {
            o.model = t.model;
        }
        for i in 0..f.p.len() {
            if f.p[i] != t.p[i] {
                o.p[i] = t.p[i];
            }
        }
    }
    out
}

/// [`patch_snapshot`] for the pedal-wide settings.
fn patch_globals(cur: UndoGlobals, from: UndoGlobals, to: UndoGlobals) -> UndoGlobals {
    let mut out = cur;
    macro_rules! take {
        ($($f:ident),*) => {$(
            if from.$f != to.$f {
                out.$f = to.$f;
            }
        )*};
    }
    take!(volume, vol_follow_knob, hp_boost_cc, input_trim_cc, bpm, global_knobs);
    out
}

/// Pedal-wide settings that live outside the preset but are edited next to it (Input / Output).
#[derive(Debug, Clone, Copy, PartialEq)]
struct UndoGlobals {
    volume: u8,
    vol_follow_knob: bool,
    hp_boost_cc: u8,
    input_trim_cc: u8,
    /// The pedal's tempo (each preset holds the divisions that follow it).
    bpm: f32,
    /// The knob map shared by presets set to Global (edited as a Global preset's knobs).
    global_knobs: TonexKnobMap,
}

/// "Load capture <file name>" for the undo button's hover text.
fn capture_undo_label(path: &str) -> String {
    let stem = Path::new(path).file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
    if stem.is_empty() { "Load capture".into() } else { format!("Load capture \"{stem}\"") }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(super) struct FlowSlotMasks {
    pub empty: [bool; FX_NUM_BLOCKS],
    pub removed: [bool; FX_NUM_BLOCKS],
}

/// One undo (or redo) step: the preset's live edit state (and the pedal-wide Input / Output
/// settings) before and after the edit. Undo and redo put back only what the step itself changed,
/// so later changes made elsewhere (the pedal's knobs, another preset's Input Trim…) stay.
#[derive(Debug, Clone)]
struct UndoStep {
    before: SavedSnapshot,
    after: SavedSnapshot,
    g_before: UndoGlobals,
    g_after: UndoGlobals,
    flow_before: FlowSlotMasks,
    flow_after: FlowSlotMasks,
    label: String,
    /// Edits with the same key inside [`UNDO_MERGE_WINDOW`] fold into this step.
    merge_key: Option<String>,
    at: Instant,
    /// The redo steps this step replaced: back, if merging ends it where it started.
    dropped_future: Vec<UndoStep>,
    /// A NAM capture loaded (or NAM 2 cleared): undo / redo load the other capture back.
    capture: Option<CaptureSwap>,
}

/// One NAM unit's capture as the preset keeps it: what a capture load changes, and what undo
/// puts back by loading that file onto the pedal again. The preset that's playing has a live
/// copy (`TonexManager::live_nam`): a capture load is an unsaved edit until Save (v1.5.14).
#[derive(Debug, Clone, PartialEq, Default, Serialize)]
pub struct NamAsset {
    pub path: Option<String>,
    pub name: String,
    pub meta_note: String,
    pub loudness_db: Option<f32>,
    pub input_dbu: Option<f32>,
    pub output_dbu: Option<f32>,
    /// The block's saved on / off (Clear NAM 2 turns it off in the saved preset too).
    saved_enabled: bool,
}

// Snapshots compare captures by file (`snapshots_equal`); the loudness figures are read from it.
impl Eq for NamAsset {}

impl NamAsset {
    /// Can this capture be put back? Its file must still be on this computer. "No NAM 2" can
    /// always come back (the pedal clears it); a NAM 1 without a file (the factory capture, or
    /// one pulled from the pedal) can't.
    fn restorable(&self, unit: u8) -> bool {
        match &self.path {
            Some(p) => Path::new(p).is_file(),
            None => unit == 1,
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
struct CaptureSwap {
    unit: u8,
    before: NamAsset,
    after: NamAsset,
    /// The preset's notes around the load (a credit note can come with it).
    notes_before: String,
    notes_after: String,
}

#[derive(Debug, Clone, Default)]
struct UndoHistory {
    past: Vec<UndoStep>,
    future: Vec<UndoStep>,
    /// The newest step was just recorded (no undo / redo since): only then may edits merge into it.
    mergeable: bool,
}

/// What an intent does to the undo history.
enum UndoKind {
    /// An edit of the live preset: record the state before it, if it changed anything.
    Record { label: String, merge_key: Option<String> },
    /// Loads a NAM capture into `slot` (or clears NAM 2): one step whose undo loads the previous
    /// capture back. Forgets the slot's steps instead when that one can't be put back.
    Capture { slot: u8, unit: u8, label: String },
    /// Loads files onto the pedal (IRs) or replaces the preset in this slot: its steps can't be
    /// replayed any more.
    ForgetSlot(u8),
    /// Changes which presets are where: every preset's steps go.
    ForgetAll,
    /// Like `ForgetSlot` / `ForgetAll` (`None`), but only when it changed something: these open
    /// a file dialog first, which can be cancelled, or an import that can fail.
    ForgetIfChanged(Option<u8>),
    /// Doesn't touch the live preset's settings.
    Keep,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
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
    cab_ir: [Option<String>; 2],
    cab_ir_name: [String; 2],
    cab1_ir_long: bool,
    cab1_ac200_slot: Option<u8>,
    /// NAM 1 and NAM 2 captures.
    nam: [NamAsset; 2],
    eq_ext: TonexEqExtSet,
    fx_tone: TonexFxToneCfg,
    mtap: TonexMtapCfg,
    dyneq: TonexDynEqSet,
    nam_cal: TonexNamCalCfg,
    eq_cut_ext: TonexEqCutExt,
    tempo: TonexTempoCfg,
    knobs: TonexKnobMap,
    knob_mode: KnobMode,
    fx: [TonexFxBlock; FX_NUM_BLOCKS],
    /// The per-type memory (FW v1.3.55+; [`type_mem`]).
    type_mem: Vec<TypeMemRecord>,
    /// Firmware v1.6 per-preset extras.
    v16_extras: TonexV16PresetExtras,
    /// Per-preset gapless Scenes / Snapshots (1..=4 scenes, FW v1.4.40+).
    scenes: pod_midi::tonex_scenes::TonexSceneBank,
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
    /// Legacy DTO companion flag for [`PedalSetlist::Replaced`].
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pedal_setlist_replaced: bool,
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
    #[serde(default)]
    stomp_hold_action: u8,
    #[serde(default)]
    stomp_lock_mask: u16,
    #[serde(default = "default_vol_follow")]
    tuner_mute: bool,
    #[serde(default = "default_vol_follow")]
    auto_level_nam: bool,
    #[serde(default)]
    artist_setlist_seeded: bool,
    /// Knob map shared by presets whose knob mode is Global.
    #[serde(default)]
    global_knobs: TonexKnobMap,
    #[serde(default)]
    nam_history: AssetHistory,
    #[serde(default)]
    ir_history: AssetHistory,
}

impl PresetBank {
    fn default_bank() -> Self {
        #[cfg(test)]
        {
            static CACHED: std::sync::OnceLock<PresetBank> = std::sync::OnceLock::new();
            return CACHED.get_or_init(Self::build_default_bank).clone();
        }
        #[cfg(not(test))]
        Self::build_default_bank()
    }

    fn build_default_bank() -> Self {
        PresetBank {
            slots: Vec::new(),
            setlists: vec![
                TonexSetlist::default_setlist("Main Setlist"),
                crate::tonex_artists::showcase_setlist(),
            ],
            active_setlist: 0,
            pedal_setlist: None,
            pedal_setlist_replaced: false,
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
            stomp_hold_action: 0,
            stomp_lock_mask: 0,
            tuner_mute: true,
            auto_level_nam: true,
            artist_setlist_seeded: true,
            global_knobs: TonexKnobMap::default(),
            nam_history: AssetHistory::default(),
            ir_history: AssetHistory::default(),
        }
    }

    fn normalize(mut self) -> Self {
        if self.setlists.is_empty() {
            if self.slots.len() == NUM_SLOTS {
                self.setlists.push(TonexSetlist { name: "Main Setlist".into(), slots: std::mem::take(&mut self.slots), bank_names: Vec::new() });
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
            if sl.slots.len() < LEGACY_NUM_SLOTS {
                sl.slots.resize_with(LEGACY_NUM_SLOTS, TonexPreset::default);
            } else if sl.slots.len() > MAX_NUM_SLOTS {
                sl.slots.truncate(MAX_NUM_SLOTS);
            }
            // Repair older default "Main Setlist" slots where gain/B/M/T were set without
            // mirroring into fx[FX_NAM1].p[0] / fx[FX_EQ].p[0..3] (caused instant false unsaved).
            for s in &mut sl.slots {
                if s.fx[FX_NAM1].p[0] == 64 && s.gain != 64 && s.fx[FX_EQ].p[0] == 64 && s.bass != 64 {
                    s.fx[FX_NAM1].p[0] = s.gain;
                    s.fx[FX_EQ].p[0] = s.bass;
                    s.fx[FX_EQ].p[1] = s.mid;
                    s.fx[FX_EQ].p[2] = s.treble;
                }
            }
        }
        if self.active_setlist >= self.setlists.len() {
            self.active_setlist = 0;
        }
        if self.pedal_setlist_replaced {
            self.pedal_setlist = None;
        } else if self.pedal_setlist.is_some_and(|i| i >= self.setlists.len()) {
            self.pedal_setlist = None;
        }
        self
    }
}

/// How the status line starts while the pedal switches its USB audio device (and reconnects).
const USB_SWITCH_STATUS: &str = "Switching the pedal to";
/// After a preset went to the pedal: until the pedal has answered that it is in its flash, and then.
const STORING_NOTE: &str = " (storing it on the pedal…)";
const STORED_NOTE: &str = " (saved to pedal flash)";

/// A file picked in a dialog a [`TonexIntent`] asked for (`PickCaptureFile`, `ExportPreset`…),
/// with what to do with it. The answer comes in a later intent, as on Android the picker answers
/// frames later (see [`crate::file_requests`]).
pub enum PickedFile {
    Capture { slot: u8, nam_unit: u8, path: PathBuf },
    Ir { slot: u8, cab_unit: u8, path: PathBuf },
    Ac200Ir { ac_slot: u8, assign_to_slot: Option<u8>, path: PathBuf },
    ExportPreset { slot: u8, path: PathBuf },
    ImportPreset { slot: u8, path: PathBuf },
    ExportSetlist(PathBuf),
    ImportSetlist(PathBuf),
    ExportFullBackup(PathBuf),
    ImportFullBackup(PathBuf),
}

pub enum TonexIntent {
    Reconnect,
    /// Selects a connected BLE-MIDI adapter `(link_id, display_name)` as the pedal link (Beta),
    /// or `None` to return to USB-C discovery.
    SetBlePedalPort(Option<(String, String)>),
    SelectSlot(u8),
    SelectSetlist(usize),
    NewSetlist,
    RenameSetlist { idx: usize, name: String },
    DeleteSetlist(usize),
    SetCc { cc: u8, value: u8 },
    ToggleBypass,
    RenameSlot { slot: u8, name: String },
    /// Set a preset's notes (saved to the bank at once; app-only, nothing goes to the pedal).
    SetSlotNotes { setlist: usize, slot: u8, notes: String },
    /// Save a preset's own unsaved edits: the live ones of the preset playing, or the kept draft of another.
    SaveSlot(u8),
    /// "Save Current Rig Here": asks first when the slot holds something ([`TonexManager::save_here_prompt`]).
    AskSaveRigHere(u8),
    CancelSaveRigHere,
    /// The rig as it plays now goes into this slot, captures and IRs too; the preset playing stays on.
    SaveRigHere(u8),
    /// The backup [`TonexManager::restore_prompt`] asks about takes the place of everything here.
    RestoreBackup,
    CancelRestoreBackup,
    RevertSlot(u8),
    /// Save the pedal's stored preset for `slot` into `tonex_presets.json` (resolves PedalDiffersFromPc).
    PullSlotFromPedal(u8),
    /// Ask confirmation before pulling a single slot from the pedal (overwriting the current slot; #45).
    AskPullSlotFromPedal(u8),
    /// Ask confirmation before pulling all 16 slots from the pedal (overwrite current setlist vs new; #45).
    AskPullAllFromPedal,
    /// Import all 16 stored presets, names, per-type settings, and onboard MIDI mappings from the pedal into a new setlist.
    PullAllFromPedal,
    /// Import all 16 stored presets from the pedal, overwriting the active setlist in place (#45).
    PullAllFromPedalOverwrite,
    CancelPullPrompt,
    /// Hide the fresh-install "Import from pedal?" banner for this session.
    DismissFreshPedalPrompt,
    /// Push the PC saved preset for `slot` onto the pedal (resolves PedalDiffersFromPc).
    PushSlotToPedal(u8),
    /// Auto-save of edits made on the pedal on / off (Firmware v1.3.6+).
    SetAutosave(bool),
    /// The USB audio device the pedal offers (Firmware v1.3.53+): saved on the pedal, which then
    /// leaves the USB bus and comes back as that device.
    SetUsbAudioMode(tonex::UsbAudioMode),
    /// The hardware check (#25): ask for the read-only report.
    RequestHwReport,
    /// The hardware check: each LED's colour order (BASS, MID, TREBLE, ALT), saved with `save`.
    SetLedOrder { orders: hw_check::LedOrders, save: bool },
    /// The hardware check: light all four LEDs in palette colour `Some(c)` (fw LED_SET), or give
    /// them back to the pedal with `None`.
    LedOverride(Option<u8>),
    OpenDuplicateModal(u8),
    RenameBank { bank: usize, name: String },
    StepBank { forward: bool },
    SelectBank(usize),
    /// "Clear Preset…" (GitHub #26): asks first, in [`TonexManager::clear_prompt`].
    AskClearSlot(u8),
    /// Empties `slot` of the active setlist: in the app, and on the pedal with firmware v1.3.49+.
    ClearSlot(u8),
    CancelClearSlot,
    DuplicateSlot { src_slot: u8, dst_setlist: usize, dst_slot: u8, name: String },
    /// "Swap with…": opens the window that asks for the other slot.
    OpenSwapModal(u8),
    /// Two presets of the setlist shown trade places.
    SwapSlots { a: u8, b: u8 },
    /// `slot` of the setlist shown trades places with slot `with` of another setlist.
    SwapWithSetlist { slot: u8, setlist: usize, with: u8 },
    SetExtStompCfg { count: u8, led_mode: u8, bank_colors: [u8; 4], slots: [u8; NUM_SLOTS] },
    PickCaptureFile { slot: u8, nam_unit: u8 },
    UploadCaptureFile { slot: u8, nam_unit: u8, path: String },
    /// Loads a capture and adds `credit` (e.g. a TONE3000 tone, its creator and link) to the
    /// preset's notes, as one undo step: undo takes both back.
    LoadCaptureWithCredit { slot: u8, nam_unit: u8, path: String, credit: String },
    ClearNam2(u8),
    PickIrFile { slot: u8, cab_unit: u8 },
    PickAc200IrFile { ac_slot: u8, assign_to_slot: Option<u8> },
    ClearAc200IrSlot { ac_slot: u8 },
    AssignAc200Ir { slot: u8, ac_slot: Option<u8> },
    ClearIr { slot: u8, cab_unit: u8 },
    #[allow(dead_code)]
    SetAutoLevelNam(bool),
    /// One-click stage routing: Path A = Cab 1 panned hard L (FOH), Path B = no Cab panned hard R (Stage Amp).
    ApplyFohAmpSplit,
    /// Restore standard Stereo Wet output (clears FOH/Stage Amp parallel split if active).
    SetOutputStereoWet,
    /// Trigger SDRAM Audio Freeze (`true` = press / latch ON, `false` = release / latch OFF).
    SetFreezeTrigger(bool),
    /// Toggle persistent Stomp Lock (#7) on `block` so its ON/OFF state survives preset switches.
    ToggleStompLock(usize),
    BrowseTone3000 { slot: u8, nam_unit: u8 },
    /// Load a specific `.wav` IR file path (e.g. from the Recent IRs menu).
    LoadIrFile { slot: u8, cab_unit: u8, path: String },
    /// Select a node from the Signal Flow strip (scrolls the inspector to its card).
    SelectNode(TonexSelection),
    /// Focus a card clicked inside the inspector (never yanks scroll position; fixes #20).
    FocusCard(TonexSelection),
    SetFxEnable { block: usize, enabled: bool },
    SetFxModel { block: usize, model: u8 },
    SetFxParam { block: usize, pidx: usize, value: u8 },
    MoveFxBlockTo { block: usize, to_pos: usize },
    SetSplitCfg(TonexSplitCfg),
    SetCabMic { unit: usize, cfg: TonexCabMicCfg },
    SetEqExt { block: usize, cfg: MultiBandEqCfg },
    SetFxTone(TonexFxToneCfg),
    /// The live preset's 4-Tap per-tap settings (coalesced while a slider drags).
    SetMtap(TonexMtapCfg),
    /// Block `block`'s Dynamic EQ settings (every block's, with firmware before v1.3.73).
    SetDynEq { block: usize, cfg: TonexDynEqCfg },
    SetNamCalUnit { unit: usize, in_cal_on: bool, out_mode: TonexNamOutMode },
    SetEqBlockCut { blk: usize, lo_cc: u8, hi_cc: u8, lo_slope: u8, hi_slope: u8 },
    /// Firmware v1.6 per-preset flags (`#95`, `#84`, `#90`).
    SetV16PresetFlags(u16),
    /// Firmware v1.6 per-block output level trim (`#93`).
    SetV16FxOutVol { block: usize, vol: u8 },
    /// Firmware v1.6 per-block extended params (`#64`, `#77`).
    SetV16FxExtP { block: usize, params: [u8; 4] },
    /// Firmware v1.6 per-preset looper position (`0` = post, `1` = pre).
    SetV16LooperPos(u8),
    SetV16EnvTrig(pod_midi::tonex::TonexEnvTrigCfg),
    /// Firmware v1.6 global footswitch mode rotation config.
    SetV16FsModeCfg(TonexFsModeCfg),
    /// Firmware v1.6 global footswitch hold action config.
    SetV16FsHoldCfg(TonexFsHoldCfg),
    /// Global footswitch ergonomics options (trigger edge, active-switch action, bank-relative cycle).
    SetV16FsOptsCfg(TonexFsOptsCfg),
    /// Global runtime DSP audio mode (`0x6B 0x0A`): Low Latency (12 smp / 192 kHz) vs High Headroom (48 smp / 48 kHz).
    SetDspAudioMode(tonex::DspAudioMode),
    /// Reassign a pedal knob on the active preset: `layer` 0 = Main / 1 = ALT, `knob` 0..2 =
    /// Bass / Mid / Treble; `None` puts it back on its built-in job.
    SetKnob { layer: usize, knob: usize, target: Option<TonexKnobTarget> },
    /// Reassign the full-size TONEX Pedal EXT CONTROL expression pedal on the active preset
    /// (`0x6B 0x0B`, #183). `None` returns it to the built-in default (Output block Master Volume).
    SetExtCtrlKnob { target: Option<TonexKnobTarget> },
    /// Set full-size TONEX Pedal per-preset Stomp Mode FS A/B/C assignments (`0x6B 0x0D`, FW v1.4.39+).
    SetPedalFs(pod_midi::tonex::TonexPedalFsCfg),
    /// Copy the active preset's EXT CONTROL external footswitch assignments to every preset in the active setlist.
    ApplyExtFsToAllPresets,
    /// Select per-preset gapless Scene `0..=3` (FW v1.4.40+).
    SelectScene(u8),
    /// Jump directly to preset `slot` on `scene` in one action (FW v1.4.41+ atomic; fallback on older FW).
    SelectSlotScene { slot: u8, scene: u8 },
    /// Pre-set `slot`'s Startup Scene (`0..=3`) without changing the currently playing slot/scene.
    SetStartupScene { slot: u8, scene: u8 },
    /// Cycle to next (`forward: true`) or previous (`forward: false`) scene in the active preset.
    StepScene { forward: bool },
    /// Add a new scene (up to 4) duplicating `copy_from` (or the active scene if `None`) and activate it.
    AddScene { copy_from: Option<u8> },
    /// Delete scene `idx` (when count > 1) and activate a neighbor if it was active.
    DeleteScene(u8),
    /// Rename scene `idx` (11-char ASCII max; empty falls back to `"Scene N"`).
    RenameScene { idx: u8, name: String },
    /// Which knob map the active preset uses.
    SetKnobMode(KnobMode),
    /// Answer to the pending [`IrPrompt`].
    IrPromptAnswer(IrPromptChoice),
    /// Answer to the "two delays on: each up to 217 ms" prompt: true = shorten and go ahead.
    DelayCapAnswer(bool),
    SetBlockLane { block: usize, lane: u8 },
    MoveBlockToLane { block: usize, lane: u8, target_pos: Option<usize> },
    /// `extras`: a favourite's settings beyond the knobs (`None`: a studio preset, or a
    /// favourite saved before v1.5.16, which sets type and knobs only).
    ApplyFxPreset { block: usize, model: u8, p: [u8; 4], extras: Option<BlockExtras> },
    SaveFxFavorite { block: usize, name: String },
    DeleteFxFavorite { block: usize, name: String },
    ToggleAbCompare,
    ClearAbCompare,
    TapTempo,
    /// Reset the pedal's exact beat clock to Beat 1 (`0x4F 04 01`, Firmware v1.4.7+).
    BeatOne,
    SetBpm(f32),
    SetTempoSync { block: usize, subdiv: TempoSubdiv },
    PushAllSaved,
    /// Confirm pushing the currently browsed setlist over a pedal setlist that had unsaved drafts.
    ConfirmPushSetlist { save_pedal_drafts: bool },
    /// Cancel a pending [`PushSetlistPrompt`].
    CancelPushSetlist,
    RebootToSdp,
    /// Leave firmware running from RAM for the firmware installed on the pedal (v1.3.41+).
    RunInstalledFirmware,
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
    /// The file a dialog above asked for was picked: carry on with it.
    FilePicked(PickedFile),
    OpenAutoBackupsFolder,
    LoadArtistSetlist,
    // Signal-flow FX clipboard & dynamic block type assignment (FW v1.2.6+)
    CopyFxBlock(usize),
    PasteFxBlock(usize),
    PasteFxBlockAfter { after_block: usize },
    DuplicateFxBlock(usize),
    SetBlockCategory { block: usize, target_cat_block: usize },
    AddEmptyFlowBlock { after_block: Option<usize> },
    AddFlowBlock { target_cat_block: usize, after_block: Option<usize> },
    RemoveFlowBlock(usize),
    SwapFlowBlock { block: usize, target_cat_block: usize },
    /// Undo / redo the active preset's last live edit (Ctrl+Z, Ctrl+Shift+Z / Ctrl+Y).
    Undo,
    Redo,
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

/// Two delays on wouldn't fit in the pedal's 435 ms of delay memory: some would be shortened
/// ([`TonexManager::delays_to_shorten`], as they are set now). Asked first.
#[derive(Debug, Clone, PartialEq)]
pub struct DelayCapPrompt {
    pub pending: DelayCapPending,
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
        FX_EQ => "Equalizer (EQ)",
        FX_MOD => "Modulation 1 (Chorus/Flanger)",
        FX_MOD2 => "Modulation 2 (Phaser/Trem)",
        FX_DELAY => "Stereo Delay",
        FX_REVERB => "Stereo Reverb",
        FX_ACOUSTIC => "Acoustic Sim",
        FX_FREEZE => "Audio Freeze",
        FX_DRIVE2 => "Boost / Fuzz",
        FX_FEEDBACK => "Feedbacker",
        FX_DYNEQ => "Extended FX",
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
    /// Everything beyond type and knobs (taps, wet cuts, EQ, Dynamic EQ, tempo sync, cab mics).
    pub extras: BlockExtras,
    pub capture_path: Option<String>,
    pub capture_name: String,
    pub meta_note: String,
    pub nam_asset: Option<NamAsset>,
    pub nam_cal_unit: Option<tonex::TonexNamCalUnit>,
    pub ir_path: Option<String>,
    pub ir_name: String,
    pub cab1_ir_long: bool,
    pub cab1_ac200_slot: Option<u8>,
    /// The block's other types as they were set (FW v1.3.55+): they come with it.
    pub type_mem: Vec<TypeMemRecord>,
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

pub struct AbCompareState {
    /// Other side's snapshot (when viewing A, holds B; when viewing B, holds A).
    other: SavedSnapshot,
    /// `false` = listening to A (live edit), `true` = listening to B (reference snapshot).
    pub listening_b: bool,
}

/// Progress of reading the pedal's MIDI table back (see [`TonexManager::check_pedal_map`]).
struct MapReadback {
    next: u16,
    count: Option<u16>,
    learned: Vec<tonex::PedalMapEntry>,
    all: Vec<tonex::PedalMapEntry>,
    asked: Instant,
    done: bool,
}

/// Progress of bulk-importing all 16 stored presets (plus names, per-type memory, and MIDI map)
/// from a connected ToneX One into a local setlist.
#[derive(Debug, Clone)]
struct AssetPullItem {
    kind: u8, // 0=NAM1, 1=NAM2, 2=CAB1 IR, 3=CAB2 IR
    long_ir: bool,
    total_len: u16,
    scale: f32,
    name: String,
}

/// Confirmation prompt before pulling presets from ToneX One (#45).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PullPrompt {
    /// Whole setlist pull: overwrite current setlist in place vs import as a new setlist.
    Setlist,
    /// Single-slot pull: overwrite `slot` in the active setlist.
    Slot(u8),
}

/// Where an "Import all from pedal" lands. Decided when the import starts, applied only once
/// every slot has been read, so an import that stops half-way leaves every setlist as it was.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PullDest {
    /// Replace the slots of this setlist in place.
    Overwrite(usize),
    /// First run: the app's only (untouched) setlist becomes "ToneX One".
    FreshBank,
    /// A new "From ToneX One" setlist; the existing ones stay untouched.
    NewSetlist,
    /// Single-slot pull into this slot of the active setlist.
    Slot(u8),
}

#[derive(Debug, Clone)]
struct PedalPullState {
    dest: PullDest,
    pulled_presets: u8,
    pulled_captures: u8,
    pulled_irs: u8,
}

struct PulledSlotData {
    slot: u8,
    stored: Option<tonex::StoredPreset>,
    v16_extras: Option<TonexV16PresetExtras>,
    ext_ctrl: Option<Option<TonexKnobTarget>>,
    pedal_fs: Option<pod_midi::tonex::TonexPedalFsCfg>,
    scenes: Option<pod_midi::tonex_scenes::TonexSceneBank>,
    assets_meta: Option<[tonex::SlotAssetMeta; 4]>,
    downloaded: Vec<(AssetPullItem, Vec<u8>)>,
}

/// Why a pull stopped before reading every slot.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PullFailure {
    /// A send failed or the MIDI link stalled (unplugged, USB hiccup).
    LinkLost,
    /// The pedal didn't answer for this slot, even after asking twice.
    NoAnswer(u8),
    /// The worker thread died.
    WorkerDied,
}

impl PullFailure {
    fn message(self) -> String {
        let cause = match self {
            PullFailure::LinkLost => "the USB connection to the pedal was interrupted".to_string(),
            PullFailure::NoAnswer(slot) => format!("the pedal didn't answer for slot {}", slot + 1),
            PullFailure::WorkerDied => "the import stopped unexpectedly".to_string(),
        };
        format!("Import from the pedal stopped: {cause}. Nothing was changed; your setlists are as they were. Try again once the pedal is connected.")
    }
}

#[derive(Default)]
struct PulledBankData {
    presets: Option<Vec<tonex::PresetEntry>>,
    slots: Vec<PulledSlotData>,
    /// `Some` when the pull stopped before every slot was read: nothing gets applied.
    failure: Option<PullFailure>,
    /// Pedal events that arrived during the pull and weren't part of it (telemetry, auto-save
    /// notices, name changes...), handed back to the normal event handling in arrival order.
    passthrough: Vec<TonexEvent>,
}

/// What [`PedalPullJob::poll`] found.
enum PullPoll {
    Running,
    Done(Box<(TonexMidi, PulledBankData)>),
    /// The worker is gone without a result (it panicked); the device went with it.
    Died,
}

/// Events kept for replay while a pull holds the device; beyond this, telemetry is dropped first.
const PULL_PASSTHROUGH_MAX: usize = 512;

/// Wire-speed background worker for bulk / single-slot preset + asset pulls from ToneX One.
/// Temporarily borrows `TonexMidi` (same ownership model as `StockBackupJob` / `FlashOpJob`) and
/// waits on `dev.poll_timeout` so chunks stream continuously without egui frame-rate stalls.
struct PedalPullJob {
    completed: std::sync::Arc<std::sync::atomic::AtomicU8>,
    total: u8,
    cancel: std::sync::Arc<std::sync::atomic::AtomicBool>,
    done_rx: std::sync::mpsc::Receiver<(TonexMidi, PulledBankData)>,
}

/// Keeps an event the pull didn't ask for, for the app to handle once it has the device back.
fn keep_passthrough(out: &mut Vec<TonexEvent>, ev: TonexEvent) {
    if out.len() >= PULL_PASSTHROUGH_MAX {
        // Telemetry is only ever the latest reading: drop the oldest one to make room.
        if let Some(i) = out.iter().position(|e| matches!(e, TonexEvent::Telemetry(_))) {
            out.remove(i);
        } else {
            return;
        }
    }
    out.push(ev);
}

impl PedalPullJob {
    fn start(
        mut dev: TonexMidi,
        start_slot: u8,
        end_slot: u8,
        pull_assets: bool,
        pull_v16: bool,
        pull_ext_ctrl: bool,
        pull_pedal_fs: bool,
        pull_scenes: bool,
        ctx: egui::Context,
    ) -> Self {
        use std::sync::atomic::{AtomicBool, AtomicU8, Ordering};
        let total = end_slot.saturating_sub(start_slot);
        let completed = std::sync::Arc::new(AtomicU8::new(0));
        let cancel = std::sync::Arc::new(AtomicBool::new(false));
        let (done_tx, done_rx) = std::sync::mpsc::channel();
        let completed_bg = std::sync::Arc::clone(&completed);
        let cancel_bg = std::sync::Arc::clone(&cancel);

        std::thread::spawn(move || {
            let on_slot_done = || {
                completed_bg.fetch_add(1, Ordering::Relaxed);
                ctx.request_repaint();
            };
            let data = run_pedal_pull(&mut dev, start_slot, end_slot, pull_assets, pull_v16, pull_ext_ctrl, pull_pedal_fs, pull_scenes, &cancel_bg, &on_slot_done);
            let _ = done_tx.send((dev, data));
            ctx.request_repaint();
        });

        Self {
            completed,
            total,
            cancel,
            done_rx,
        }
    }

    fn completed(&self) -> u8 {
        self.completed.load(std::sync::atomic::Ordering::Relaxed)
    }

    fn cancel(&self) {
        self.cancel.store(true, std::sync::atomic::Ordering::Relaxed);
    }

    fn poll(&self) -> PullPoll {
        match self.done_rx.try_recv() {
            Ok(done) => PullPoll::Done(Box::new(done)),
            Err(std::sync::mpsc::TryRecvError::Empty) => PullPoll::Running,
            Err(std::sync::mpsc::TryRecvError::Disconnected) => PullPoll::Died,
        }
    }
}

/// Sequential state machine for paged preset discovery (`0x52` -> `0x0F`).
/// Keeps at most one `PRESETS_PAGE_GET` request in flight at a time so the pedal's
/// USB TX queue can never overflow.
#[derive(Debug, Clone, Default)]
pub(crate) struct PresetsPageDiscovery {
    pub active: bool,
    pub total_slots: usize,
    pub next_start: usize,
    pub retries: u8,
    pub sent_at: Option<Instant>,
    pub complete: bool,
}

impl PresetsPageDiscovery {
    pub const TIMEOUT: Duration = Duration::from_millis(500);
    pub const MAX_RETRIES: u8 = 3;

    pub fn is_complete(&self) -> bool {
        self.complete
    }

    pub fn is_slot_discovered(&self, slot: usize) -> bool {
        self.complete || slot < self.next_start
    }

    pub fn reset(&mut self) {
        *self = Self::default();
    }

    pub fn start(&mut self, total_slots: usize, now: Instant) -> Option<(usize, usize)> {
        if total_slots == 0 {
            self.reset();
            return None;
        }
        self.active = true;
        self.total_slots = total_slots;
        self.next_start = 0;
        self.retries = 0;
        self.sent_at = Some(now);
        self.complete = false;
        let count = total_slots.min(pod_midi::tonex_proto::PRESETS_PAGE_MAX);
        Some((0, count))
    }

    /// Reading stopped before the end (three pages in a row got no answer): goes on from there.
    pub fn resume(&mut self, now: Instant) -> Option<(usize, usize)> {
        if self.active || self.complete || self.total_slots == 0 {
            return None;
        }
        self.active = true;
        self.retries = 0;
        self.sent_at = Some(now);
        Some((self.next_start, (self.total_slots - self.next_start).clamp(1, pod_midi::tonex_proto::PRESETS_PAGE_MAX)))
    }

    pub fn on_page(
        &mut self,
        start_slot: usize,
        received_len: usize,
        total_slots: usize,
        now: Instant,
    ) -> Option<(usize, usize)> {
        if !self.active || start_slot != self.next_start {
            return None;
        }
        self.total_slots = total_slots;
        self.next_start = start_slot.saturating_add(received_len);
        self.retries = 0;
        if received_len == 0 || self.next_start >= self.total_slots {
            self.active = false;
            self.sent_at = None;
            self.complete = self.next_start >= self.total_slots;
            return None;
        }
        self.sent_at = Some(now);
        let count = (self.total_slots - self.next_start).min(pod_midi::tonex_proto::PRESETS_PAGE_MAX);
        Some((self.next_start, count))
    }

    pub fn poll_timeout(&mut self, now: Instant) -> Option<(usize, usize)> {
        if !self.active {
            return None;
        }
        let sent = self.sent_at?;
        if now.duration_since(sent) < Self::TIMEOUT {
            return None;
        }
        if self.retries >= Self::MAX_RETRIES {
            self.active = false;
            self.sent_at = None;
            return None;
        }
        self.retries = self.retries.saturating_add(1);
        self.sent_at = Some(now);
        let count = (self.total_slots.saturating_sub(self.next_start))
            .max(1)
            .min(pod_midi::tonex_proto::PRESETS_PAGE_MAX);
        Some((self.next_start, count))
    }
}

/// The pull itself, on the worker thread. Every slot in `start_slot..end_slot` must be answered
/// (the pedal answers an empty slot with a short `0x63`); otherwise the result carries a
/// [`PullFailure`] and the app applies nothing. Events the pull didn't ask for are kept in
/// `passthrough` for the app.
fn run_pedal_pull(
    dev: &mut TonexMidi,
    start_slot: u8,
    end_slot: u8,
    pull_assets: bool,
    pull_v16: bool,
    pull_ext_ctrl: bool,
    pull_pedal_fs: bool,
    pull_scenes: bool,
    cancel: &std::sync::atomic::AtomicBool,
    on_slot_done: &dyn Fn(),
) -> PulledBankData {
    use std::sync::atomic::Ordering;
    let cancelled = || cancel.load(Ordering::Relaxed);
    let mut out = PulledBankData::default();
    while let Some(ev) = dev.poll() {
        keep_passthrough(&mut out.passthrough, ev);
    }
    if dev.request_presets().is_err() || dev.is_stalled() {
        out.failure = Some(PullFailure::LinkLost);
        return out;
    }
    // Names: nice to have, so a short wait (each slot's own reply doesn't depend on them).
    let names_deadline = Instant::now() + Duration::from_millis(400);
    while Instant::now() < names_deadline && !cancelled() {
        match dev.poll_timeout(Duration::from_millis(20)) {
            Some(TonexEvent::Presets { slots: entries, .. }) => {
                out.presets = Some(entries);
                break;
            }
            Some(ev) => keep_passthrough(&mut out.passthrough, ev),
            None => {}
        }
    }

    for slot in start_slot..end_slot {
        if cancelled() {
            break;
        }
        // `Some(None)` = the pedal said the slot is empty; `None` = no answer yet.
        let mut answer: Option<Option<tonex::StoredPreset>> = None;
        for _attempt in 0..2 {
            if dev.request_slot_state(slot).is_err() || dev.is_stalled() {
                out.failure = Some(PullFailure::LinkLost);
                return out;
            }
            let deadline = Instant::now() + Duration::from_millis(900);
            while answer.is_none() && Instant::now() < deadline && !cancelled() {
                match dev.poll_timeout(Duration::from_millis(20)) {
                    Some(TonexEvent::SlotState { slot: s, state }) if s == slot => {
                        answer = Some(state.map(|b| *b));
                    }
                    Some(TonexEvent::Presets { slots: entries, .. }) => out.presets = Some(entries),
                    Some(ev) => keep_passthrough(&mut out.passthrough, ev),
                    None => {}
                }
            }
            if answer.is_some() || cancelled() {
                break;
            }
        }
        let Some(stored) = answer else {
            if !cancelled() {
                out.failure = Some(if dev.is_stalled() { PullFailure::LinkLost } else { PullFailure::NoAnswer(slot) });
            }
            break;
        };

        let mut assets_meta: Option<[tonex::SlotAssetMeta; 4]> = None;
        let mut downloaded: Vec<(AssetPullItem, Vec<u8>)> = Vec::new();
        if stored.is_some() && pull_assets && !cancelled() {
            if dev.request_slot_asset_info(slot).is_err() {
                out.failure = Some(PullFailure::LinkLost);
                return out;
            }
            let info_deadline = Instant::now() + Duration::from_millis(900);
            while Instant::now() < info_deadline && !cancelled() {
                match dev.poll_timeout(Duration::from_millis(20)) {
                    Some(TonexEvent::SlotAssetInfo { slot: s, assets }) if s == slot => {
                        assets_meta = Some(assets);
                        break;
                    }
                    Some(ev) => keep_passthrough(&mut out.passthrough, ev),
                    None => {}
                }
            }

            if let Some(ref assets) = assets_meta {
                for (kind, meta) in assets.iter().enumerate() {
                    if cancelled() {
                        break;
                    }
                    if !meta.present || meta.len == 0 {
                        continue;
                    }
                    if kind == 0 && meta.name.eq_ignore_ascii_case("Factory A2-Lite") {
                        continue;
                    }
                    let item = AssetPullItem {
                        kind: kind as u8,
                        long_ir: meta.long_ir,
                        total_len: meta.len,
                        scale: meta.scale,
                        name: meta.name.clone(),
                    };
                    let mut buf = Vec::with_capacity(item.total_len as usize);
                    let mut retries = 0u8;
                    let mut failed = false;
                    while buf.len() < item.total_len as usize && !cancelled() {
                        let off = buf.len() as u16;
                        let rem = item.total_len.saturating_sub(off).min(256);
                        if dev.request_slot_asset_chunk(slot, item.kind, off, rem).is_err() {
                            out.failure = Some(PullFailure::LinkLost);
                            return out;
                        }
                        let chunk_deadline = Instant::now() + Duration::from_millis(450);
                        let mut got_chunk = false;
                        while Instant::now() < chunk_deadline && !cancelled() {
                            match dev.poll_timeout(Duration::from_millis(15)) {
                                Some(TonexEvent::SlotAssetChunk { ok, slot: s, kind: k, offset, data, .. })
                                    if s == slot && k == item.kind =>
                                {
                                    // An empty chunk is no progress: it counts as a failed attempt.
                                    if ok && offset as usize == buf.len() && !data.is_empty() {
                                        buf.extend_from_slice(&data);
                                        retries = 0;
                                        got_chunk = true;
                                    }
                                    break;
                                }
                                Some(ev) => keep_passthrough(&mut out.passthrough, ev),
                                None => {}
                            }
                        }
                        if !got_chunk {
                            if dev.is_stalled() {
                                out.failure = Some(PullFailure::LinkLost);
                                return out;
                            }
                            if retries < 3 {
                                retries += 1;
                            } else {
                                // This file stays on the pedal only; the preset itself still imports.
                                failed = true;
                                break;
                            }
                        }
                    }
                    if !failed && buf.len() >= item.total_len as usize {
                        downloaded.push((item, buf));
                    }
                }
            }
        }

        let mut v16_extras: Option<TonexV16PresetExtras> = None;
        if stored.is_some() && pull_v16 && !cancelled() {
            if dev.get_v16_bulk_extras(Some(slot)).is_err() || dev.is_stalled() {
                out.failure = Some(PullFailure::LinkLost);
                return out;
            }
            let v16_deadline = Instant::now() + Duration::from_millis(450);
            while Instant::now() < v16_deadline && !cancelled() {
                match dev.poll_timeout(Duration::from_millis(15)) {
                    Some(TonexEvent::V16BulkExtras { target: Some(s), extras }) if s == slot => {
                        v16_extras = Some(extras);
                        break;
                    }
                    Some(ev) => keep_passthrough(&mut out.passthrough, ev),
                    None => {}
                }
            }
        }

        let mut ext_ctrl: Option<Option<TonexKnobTarget>> = None;
        if stored.is_some() && pull_ext_ctrl && !cancelled() {
            if dev.get_ext_ctrl(Some(slot)).is_err() || dev.is_stalled() {
                out.failure = Some(PullFailure::LinkLost);
                return out;
            }
            let ec_deadline = Instant::now() + Duration::from_millis(450);
            while Instant::now() < ec_deadline && !cancelled() {
                match dev.poll_timeout(Duration::from_millis(15)) {
                    Some(TonexEvent::V16ExtCtrl { target: Some(s), ext_ctrl: ec }) if s == slot => {
                        ext_ctrl = Some(ec);
                        break;
                    }
                    Some(ev) => keep_passthrough(&mut out.passthrough, ev),
                    None => {}
                }
            }
        }

        let mut pedal_fs: Option<pod_midi::tonex::TonexPedalFsCfg> = None;
        if stored.is_some() && pull_pedal_fs && !cancelled() {
            if dev.get_pedal_fs(Some(slot)).is_err() || dev.is_stalled() {
                out.failure = Some(PullFailure::LinkLost);
                return out;
            }
            let pfs_deadline = Instant::now() + Duration::from_millis(450);
            while Instant::now() < pfs_deadline && !cancelled() {
                match dev.poll_timeout(Duration::from_millis(15)) {
                    Some(TonexEvent::V16PedalFs { target: Some(s), cfg }) if s == slot => {
                        pedal_fs = Some(cfg);
                        break;
                    }
                    Some(ev) => keep_passthrough(&mut out.passthrough, ev),
                    None => {}
                }
            }
        }

        let mut pulled_scenes: Option<pod_midi::tonex_scenes::TonexSceneBank> = None;
        if stored.is_some() && pull_scenes && !cancelled() {
            match scenes::pull_slot_scenes(dev, slot, &mut out.passthrough, &cancelled) {
                Ok(sb) => pulled_scenes = sb,
                Err(f) => {
                    out.failure = Some(f);
                    return out;
                }
            }
        }

        out.slots.push(PulledSlotData {
            slot,
            stored,
            v16_extras,
            ext_ctrl,
            pedal_fs,
            scenes: pulled_scenes,
            assets_meta,
            downloaded,
        });
        on_slot_done();
    }
    if out.failure.is_none() && out.slots.len() < end_slot.saturating_sub(start_slot) as usize {
        out.failure = Some(PullFailure::LinkLost);
    }
    out
}

pub enum PedalMapCheck {
    /// Still reading: don't sync yet.
    Wait,
    /// Mappings made on the pedal, to take into the app before syncing (often none).
    Ready(Vec<pod_midi::map::Mapping>),
}

/// Single source of truth for how the active slot's live DSP, pedal stored slot, and PC preset relate.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SlotSyncState {
    /// Live DSP == Pedal Stored == PC Saved (or offline without unsaved edits).
    InSync,
    /// Live DSP has unsaved tweaks compared to the saved baseline (Save or Reset).
    UnsavedLiveEdits,
    /// Pedal's stored slot (`0x63`) differs from the PC saved preset (`tonex_presets.json`).
    PedalDiffersFromPc,
}

fn connected_status(pedal: &str) -> String {
    format!("Connected to {pedal}")
}

pub struct TonexManager {
    ctx: egui::Context,
    wake: Arc<openrig_core::wake::WakeGate>,
    device: Option<TonexMidi>,
    /// Non-blocking background USB-MIDI connect probe so WinMM `midiInOpen`/`midiOutOpen`
    /// can never freeze the UI thread if ToneX One's USB driver is wedged.
    connect_probe: Option<std::sync::mpsc::Receiver<Result<(TonexMidi, Vec<TonexEvent>), String>>>,
    /// True once at least one USB-C probe finished (prevents background BLE auto-attach from beating
    /// a plugged-in USB-C cable on launch).
    usb_probe_completed: bool,
    /// The connect probe has hung long enough that Windows' MIDI layer is stuck: said once.
    probe_stuck_reported: bool,
    last_probe: Instant,
    /// Optional BLE-MIDI pedal link `(link_id, display_name)` chosen by the user (Beta).
    /// Stores the stable Bluetooth `Link::id` (not a volatile OS port key) so selection survives
    /// reconnects on Android and desktop.
    ble_pedal_port: Option<(String, String)>,
    /// Live OS MIDI port key resolved from `ble_pedal_port`'s `link_id`.
    ble_pedal_live_key: Option<String>,
    /// Whether the selected BLE-MIDI link is currently reported `Connected` by Bluetooth state.
    ble_link_ready: bool,
    /// Suppresses automatic USB-MIDI reconnect probes while a reboot/SDP upload is in flight so
    /// WinMM never opens a dying USB port mid-detach.
    probe_paused_until: Option<Instant>,
    fw_boot_active: bool,
    last_ping: Instant,
    bank_path: PathBuf,
    bank_writer: BankWriter,
    audio_bridge: TonexAudioBridge,
    pub audio: AudioMonitorConfig,
    pub output_devices: Vec<AudioEndpoint>,
    pub input_devices: Vec<AudioEndpoint>,
    pub setlists: Vec<TonexSetlist>,
    pub active_setlist: usize,
    /// Which setlist is currently loaded on the connected pedal.
    pub pedal_setlist: PedalSetlist,
    /// Slot selected in the UI (0..15) for editing / loading captures.
    pub selected_slot: u8,
    /// Slot currently playing on the ToneX One hardware DSP (0..15).
    pub active_slot: u8,
    pub valid_mask: u16,
    pub cpu_pct: u8,
    pub temp_c: Option<u8>,
    pub fw_ver: Option<(u8, u8, u8)>,
    /// The running firmware was started from flash (installed) or loaded into RAM; `None` when
    /// unknown (firmware before v1.2.13).
    pub fw_from_flash: Option<bool>,
    /// The pedal the firmware runs on (PING), `None` until it answered. A full-size TONEX Pedal
    /// runs a RAM-only test build: nothing the app does may write its flash ([`Self::ram_only_board`]).
    pub board: Option<tonex::Board>,
    /// The last pedal that said which one it is (kept while disconnected), so how slots are
    /// numbered ([`Self::pedal_banks`]) doesn't flip at every disconnect.
    pub last_board: Option<tonex::Board>,
    /// The board's own test build on top of `fw_ver` (0 on a regular release).
    pub board_build: u8,
    /// Which version of the board the firmware found (PING; [`tonex::Board::variant_label`]).
    pub board_variant: u8,
    /// The connected unit's chip ID (PING; also in its USB serial), so two of one model differ.
    pub chip_uid: Option<u64>,
    /// The firmware's board check (v1.3.74+): `Some(false)` = this build runs on the wrong pedal
    /// (picked wrong in loader mode), so it stays silent; `None` = not asked or older firmware.
    pub board_confirmed: Option<bool>,
    /// The installed (flash) firmware compared with the running one: known when the running one
    /// started from flash, else asked once per connection (firmware v1.2.14+).
    pub fw_installed: Option<tonex::InstalledFirmware>,
    /// The pedal's USB audio setting and link (firmware v1.3.53+), asked once per connection.
    pub usb_audio: Option<tonex::UsbAudioReport>,
    /// The hardware check: the last report and the LEDs' colour order (#25).
    pub hw: hw_check::HwCheck,
    /// A USB audio switch sent to the pedal and not answered yet (see `set_usb_audio_mode`).
    usb_switch: Option<(tonex::UsbAudioMode, Instant)>,
    /// The pedal took the switch: close MIDI on the next pump, while it is still on the bus.
    usb_switch_close: bool,
    /// Live spectrum for the EQ graph (firmware v1.3.54+): the newest frame, which block it is
    /// of, and a count that moves with every frame.
    spectrum: SpectrumFrame,
    spectrum_of: Option<u8>,
    spectrum_seq: u64,
    /// The block an EQ panel on screen showed live this frame (set while drawing, see
    /// `want_spectrum`), and what the pedal was last asked for.
    spectrum_wanted: std::cell::Cell<Option<(u8, Instant)>>,
    spectrum_asked: Option<(u8, Instant)>,
    /// The pedal's per-type memory and the type switch waiting for its answer ([`type_mem`]).
    types: type_mem::TypeMemState,
    fw_installed_asked: bool,
    pub looper_sel: u8,
    pub looper_mem: u8,
    pub looper_restart: bool,
    pub looper_loops: [(u8, u8, u8, u16); 3],
    /// Each loop's Bass / Mid / Treble, 0..127, 64 = flat (firmware v1.3.41+).
    pub looper_tone: [[u8; 3]; 3],
    /// Each loop's reverse / half speed bits (`LOOP_MODE_*`, firmware v1.3.46+; `None` before).
    pub looper_modes: Option<[u8; 3]>,
    pub looper_peaks: [f32; 3],
    pub freeze_active: bool,
    pub gain: u8,
    pub bass: u8,
    pub mid: u8,
    pub treble: u8,
    pub volume: u8,
    pub bypass: bool,
    /// The live preset's output byte (`pod_midi::tonex_out`: USB / Headphones, Global or Per preset).
    pub route_mode: u8,
    /// Shared Global output values (firmware v1.3.51+, read from the pedal) and "Mix in computer
    /// playback" on the headphones: pedal settings, not part of a preset.
    pub out_usb_g: OutMode,
    pub out_hp_g: OutMode,
    pub hp_mix_usb: bool,
    /// Global TRS balanced mono output (firmware v1.4.43+, #202): Tip = +S, Ring = -S.
    pub out_bal_mono: bool,
    /// Optional separate global Left & Right analog output levels (firmware v1.4.45+, #197).
    pub out_lr_split: bool,
    pub out_level_l_cc: u8,
    pub out_level_r_cc: u8,
    /// Global Output Limiter (firmware v1.3.60+, #46): protects all 16 presets globally.
    pub out_lim_en: bool,
    /// 0..=127 -> -12.7..=0.0 dBFS in 0.1 dB steps (default 117 = -1.0 dBFS).
    pub out_lim_ceil_cc: u8,
    /// Live smoothed Output Limiter gain reduction in dB (>= 0.0).
    pub out_lim_gr_db: f32,
    /// Live Envelope / Level Trigger output meter (0..127; FW v1.4.4+).
    pub env_trig_meter_cc: u8,
    /// The pedal's internal test riff as the guitar (live only; was route 2).
    pub test_riff: bool,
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
    /// 0 = Tuner (default), 1 = Bypass (CC 34, persisted on pedal).
    pub stomp_hold_action: u8,
    /// Persistent Stomp Lock bitmask: bit `blk` preserves `fx[blk].enabled` across preset switches.
    pub stomp_lock_mask: u16,
    /// Focused block in Mode 4 Pedalboard Mode (CC 35).
    pub pb_focus: u8,
    pub tuner_mute: bool,
    /// Pedal Lock as the pedal last reported it (CC 44). The pedal's own setting: never in the
    /// bank, a bundle or the auto-backup, and never sent on connect.
    pub pedal_lock: tonex::PedalLock,
    /// Global knob pickup / soft takeover as the pedal last reported it (CC 45). The pedal's own
    /// setting: never in the bank, a bundle or the auto-backup, and never sent on connect.
    pub knob_pickup: bool,
    /// Global pre-ADC hardware analog input pad as the pedal last reported it (CC 46). The pedal's
    /// own setting: never in the bank, a bundle or the auto-backup, and never sent on connect.
    pub input_pad: bool,
    pub tuner_active: bool,
    pub tuner_locked: bool,
    pub tuner_note: u8,
    pub tuner_cents: i8,
    pub dup_modal: Option<DuplicateDraft>,
    pub swap_modal: Option<SwapDraft>,
    /// Asked for before the pedal had said which firmware it runs ([`firmware_known`]).
    waits_for_fw: Option<firmware_known::WaitingPull>,
    /// The slot whose "Clear Preset…" waits for Clear / Cancel.
    pub clear_prompt: Option<u8>,
    /// The filled slot "Save Current Rig Here" asks about.
    pub save_here_prompt: Option<u8>,
    /// The full backup that was read and waits for Replace / Cancel.
    pub restore_prompt: Option<restore_backup::RestorePrompt>,
    /// Confirmation prompt before pulling a preset or full setlist from ToneX One (#45).
    pub pull_prompt: Option<PullPrompt>,
    /// Pending confirmation before pushing a browsed setlist over unsaved pedal-setlist drafts.
    pub push_setlist_prompt: Option<PushSetlistPrompt>,
    /// Inline preset rename state in the sidebar: `(slot, draft_text, just_opened)`.
    pub renaming_slot: Option<(u8, String, bool)>,
    /// Preset notes editor: `(setlist, slot, draft_text)`.
    pub editing_notes: Option<(usize, u8, String)>,
    pub nam1_ready: bool,
    pub nam2_ready: bool,
    pub cab1_ir_ready: bool,
    pub cab2_ir_ready: bool,
    pub auto_level_nam: bool,
    pub chain_order: [u8; FX_NUM_BLOCKS],
    pub block_lane: [u8; FX_NUM_BLOCKS],
    pub split: TonexSplitCfg,
    pub cab_mics: [TonexCabMicCfg; 2],
    pub eq_ext: TonexEqExtSet,
    pub fx_tone: TonexFxToneCfg,
    /// The active preset's 4-Tap per-tap settings.
    pub mtap: TonexMtapCfg,
    /// The active preset's Dynamic EQ 4-band settings (FW v1.3.61+, #33), per block from v1.3.73 (#79).
    pub dyneq: TonexDynEqSet,
    /// Live Dynamic EQ per-band gain of each block (dB, negative = cut, positive = boost) from `0x42`.
    pub dyneq_band_db: [[f32; DYNEQ_BANDS]; FX_NUM_BLOCKS],
    /// Active preset's per-block NAM metadata calibration & 3-mode output (FW v1.3.62+).
    pub nam_cal: TonexNamCalCfg,
    /// Active preset's extra per-EQ-slot HP/LP cuts beyond primary `FX_EQ` (FW v1.3.62+).
    pub eq_cut_ext: TonexEqCutExt,
    /// Firmware v1.6 per-preset extras (`#95`, `#84`, `#90`, `#93`, `#64`, `#77`, looper position).
    pub v16_extras: TonexV16PresetExtras,
    /// Active preset's per-preset gapless Scenes / Snapshots (1..=4 scenes, FW v1.4.40+).
    pub scenes: pod_midi::tonex_scenes::TonexSceneBank,
    /// Reassembly buffer for incoming 2-part 272-byte scene snapshots (`0x53 0x0E 0x05`).
    scene_rx_parts: scenes::SceneRxParts,
    /// Pending direct Preset+Scene jump target so initial slot meta/0x63 readback preserves the jumped scene.
    pending_jump_scene: Option<(u8, u8)>,
    /// Slot whose scene bank has already been hydrated in the current slot visit (so slot-targeted
    /// Startup Scene meta replies never yank the live playing scene).
    scenes_hydrated_slot: Option<u8>,
    /// Firmware v1.6 global footswitch mode rotation config.
    pub fs_mode_cfg: TonexFsModeCfg,
    /// Firmware v1.6 global footswitch hold action config.
    pub fs_hold_cfg: TonexFsHoldCfg,
    /// Global footswitch ergonomics options (`0x6B 0x09` / `0x53 0x09`).
    pub fs_opts_cfg: TonexFsOptsCfg,
    /// True once the connected pedal answers `V16_SUB_FS_OPTS` (`0x09`).
    pub fs_opts_supported: bool,
    /// Bounded connect-time retry for `V16_SUB_FS_OPTS` (`0x09`) over lossy links (e.g. BLE-MIDI).
    fs_opts_probe_next: Option<Instant>,
    fs_opts_probe_retries: u8,
    /// Global runtime DSP audio mode reported by the pedal (`0x53 0x0A`), `None` if offline or unsupported.
    pub audio_mode: Option<tonex::DspAudioModeReport>,
    audio_mode_probe_next: Option<Instant>,
    audio_mode_probe_retries: u8,
    audio_mode_switch_pending: Option<Instant>,
    pub nam_history: AssetHistory,
    pub ir_history: AssetHistory,
    /// The active preset's own knob map, and which map it uses (Factory / Global / Custom).
    pub knobs: TonexKnobMap,
    pub knob_mode: KnobMode,
    /// The shared map for presets set to Global (an app setting, saved with the bank).
    pub global_knobs: TonexKnobMap,
    pub show_knob_drawer: bool,
    /// Pending long-IR question (see [`IrPrompt`]).
    pub ir_prompt: Option<IrPrompt>,
    /// Live custom IR paths/names on the active slot (kept separate from `presets()` until Save).
    pub live_cab_ir: [Option<String>; 2],
    pub live_cab_ir_name: [String; 2],
    pub live_cab1_ir_long: bool,
    pub live_cab1_ac200_slot: Option<u8>,
    /// Persistent 6 x 200 ms Acoustic IR slot names (`0..6`, FW v1.4.37+). `None` = empty slot.
    pub ac200_slots: [Option<String>; tonex::CAB_AC200_SLOTS],
    /// Live NAM 1 / NAM 2 captures on the active slot (kept separate from `presets()` until Save).
    live_nam: [NamAsset; 2],
    /// Per-slot stored preset read back from the pedal (`0x25` -> `0x63`), never polluted by live edits.
    pedal_stored: Vec<Option<SavedSnapshot>>,
    /// Total slots reported by the connected pedal (`16` legacy, `150` on firmware `v1.4.0+`).
    pub pedal_total_slots: usize,
    /// Per-slot populated state from `PRESETS_PAGE` (`0x0F`) replies (covers slots `0..150`).
    pub slot_filled_150: Vec<bool>,
    /// Sequential `PRESETS_PAGE_GET` (`0x52`) discovery state machine.
    presets_page_discovery: PresetsPageDiscovery,
    /// Active bank page in the Preset Sidebar / Stage View (15 slots per page when `slot_count > 16`).
    pub preset_bank: usize,
    /// Quick search/filter text for the Preset Sidebar / Stage View.
    pub preset_search: String,
    /// The pedal's side of the public SysEx protocol session: HELLO_REPLY, stored preset names,
    /// refusals already logged.
    pedal_session: PedalSession,
    /// True when this device started without any saved `tonex_presets.json` (brand-new install).
    is_fresh_bank: bool,
    /// Set when the user dismisses the first-run "Import from pedal?" prompt.
    fresh_prompt_dismissed: bool,
    /// Active bulk import of all 16 slots from the pedal (`PullAllFromPedal`).
    pedal_pull: Option<PedalPullState>,
    /// Wire-speed background worker borrowing `TonexMidi` during a live pedal pull.
    pedal_pull_job: Option<PedalPullJob>,
    auto_push_job: Option<AutoPushJob>,
    /// Suppresses delayed pre-save V16* replies for `(saved_slot, until)` without blocking clean slot-switch syncs.
    v16_save_suppress_until: Option<(u8, Instant)>,
    /// True when unsaved local edits existed before the current connection's undo reset.
    had_unsaved_before_reconnect: bool,
    /// Pedal events a pull worker held while it had the device, replayed by the next pump.
    replay_events: Vec<TonexEvent>,
    /// Set once `PullAllFromPedal` finishes so `app.rs` can also take in all onboard MIDI mappings.
    pending_pull_midi: bool,

    pub fx: [TonexFxBlock; FX_NUM_BLOCKS],
    /// Newly added Signal Flow slots waiting for the user to choose a block type (`EMPTY`).
    pub empty_blocks: [bool; FX_NUM_BLOCKS],
    /// Bypassed slots explicitly deleted from Signal Flow (hidden individually in `All` view too).
    pub removed_blocks: [bool; FX_NUM_BLOCKS],
    pub selected_node: TonexSelection,
    pub scroll_to_node: bool,
    pub inspector_filter: InspectorFilter,
    pub show_hardware_drawer: bool,
    /// The 3-loop SDRAM looper drawer, folded like the footswitch drawer. Loops keep running either way.
    pub show_looper_drawer: bool,
    pub di_looper: crate::di_looper::DiLooper,
    pub di_save_name: String,
    di_pre_rec_route: Option<u8>,
    pub fx_favorites: crate::fx_favorites::FxFavorites,
    pub fav_name_draft: String,
    pub copied_fx: Option<CopiedFxBlock>,
    pub ab_compare: Option<AbCompareState>,
    /// The pedal's tempo (from the pedal on FW v1.3.52+; kept by the app before).
    pub bpm: f32,
    /// Taps counted in the app: the BPM shows at once (the pedal counts too, from FW v1.3.52).
    tap: TapCounter,
    tap_epoch: Instant,
    /// The live preset's tempo sync: per block, the division it follows.
    pub tempo: TonexTempoCfg,
    pub cpu_warn_popup: bool,
    /// "Can't add another …": shown as a modal (title, explanation) instead of changing anything.
    pub limit_prompt: Option<(String, String)>,
    /// "Two delays on: each up to 217 ms": asked before an action that would shorten a delay.
    pub delay_cap_prompt: Option<DelayCapPrompt>,
    cpu_warn_armed: bool,
    cpu_warn_streak: u8,
    cpu_warn_suppress_until: Option<Instant>,
    pub midi_map_synced: bool,
    /// The MIDI map sent to the pedal still has to be saved to its flash (Firmware v1.2.15+).
    midi_map_save_pending: bool,
    /// Reading the pedal's MIDI table back before the first sync after connecting (Firmware
    /// v1.3.0+), so mappings made on the pedal (ALT + controller button) are taken in, not erased.
    map_readback: Option<MapReadback>,
    /// The pedal's auto-save of edits made on it (Firmware v1.3.6+); `None` until the pedal
    /// answers (older firmware never does, and the switch stays hidden).
    pub autosave: Option<tonex::AutosaveState>,
    /// Presets the pedal saved on its own that are being read back (10 pages x 16 bits = 160 slots).
    autosave_reading: [u16; 10],
    /// Slots taken in from the pedal during the current read-back, for the status line.
    autosave_taken: Vec<u8>,
    connected_at: Instant,
    synced_after_connect: bool,
    /// True once the app has connected to a ToneX One at least once in this session (distinguishes
    /// initial read-only startup connect from an unplug/replug reconnect).
    had_connected_once: bool,
    /// Slot whose initial `0x73` state (and any stashed draft replay) has already settled for the
    /// current connection & slot selection. Cleared on slot switch and disconnect.
    draft_replayed_slot: Option<u8>,
    /// Short readback-suppression window armed after replaying an unsaved draft or reverting live
    /// state so in-flight `ping()` telemetry and duplicate pre-replay `0x73` replies never clobber UI.
    suppress_hw_readback_until: Option<Instant>,
    /// One of the [`TonexManager::status_values`] was just edited here: a status answer that was on its
    /// way already still has the old ones.
    status_values_edited_until: Option<Instant>,
    baseline: Option<SavedSnapshot>,
    /// Previous `baseline` and `pedal_stored[slot]` captured before an optimistic active-slot
    /// flash save so a failed `SaveAck` restores accurate dirty state instead of clearing baseline.
    pending_save_restore: Option<(u8, Option<SavedSnapshot>, Option<SavedSnapshot>)>,
    /// Per-slot unsaved edits kept in memory for the lifetime of the current connection session
    /// (surviving preset switches, cleared when unplugging/reconnecting so the pedal's saved
    /// presets take over). Never written to ToneX One flash or disk until Save.
    unsaved_drafts: Vec<Option<SavedSnapshot>>,
    /// Unsaved drafts belonging to other setlists while browsing (keyed by setlist index) so
    /// switching the dropdown to preview another setlist never loses the pedal setlist's drafts.
    setlist_drafts: std::collections::HashMap<usize, Vec<Option<SavedSnapshot>>>,
    /// Per-slot undo / redo of live edits, for the lifetime of the open app.
    undo: Vec<UndoHistory>,
    /// > 0 while an intent runs, so intents it runs itself don't record their own undo steps.
    undo_nesting: u8,
    /// The setlist `undo` belongs to: another one active (by any route) means the history goes.
    undo_setlist: usize,
    pending_mic_send: [Option<TonexCabMicCfg>; 2],
    last_mic_tx: Instant,
    pending_eq_send: Option<(usize, MultiBandEqCfg)>,
    last_eq_tx: Instant,
    /// 4-Tap edits coalesced to one send per 16 ms while a slider drags.
    pending_mtap_send: Option<TonexMtapCfg>,
    last_mtap_tx: Instant,
    /// Dynamic EQ band edits coalesced to one send per 16 ms while a slider drags.
    /// A Dynamic EQ edit waiting for the send throttle: the block, its settings.
    pending_dyneq_send: Option<(usize, TonexDynEqCfg)>,
    last_dyneq_tx: Instant,
    hw_in_peak: f32,
    hw_out_peak: f32,
    /// Post-block output peak per chain block (`0..FX_NUM_BLOCKS`), from FW v1.3.59+ (`0x42`).
    hw_block_peaks: [f32; FX_NUM_BLOCKS],
    has_block_peaks: bool,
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
    /// Unsaved edits kept on disk across restarts (`None`: tests, screenshots, bank not saving).
    drafts_store: Option<crate::drafts_store::DraftStore>,
    drafts_checked: Instant,
    /// Drafts came from the last session: the first connect follows the pedal's preset (it may
    /// play any of them) instead of selecting the one open here.
    drafts_from_disk: bool,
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
            Ok(mut bank) => {
                normalize_legacy_presets(&mut bank);
                return LoadedBank { bank: Some(bank), note: bank_note(&problems, true, keep_files), keep_files };
            }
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

/// Mirrors legacy top-level `gain`/`bass`/`mid`/`treble` into `fx[FX_NAM1].p[0]` and
/// `fx[FX_EQ].p[0..3]` for presets saved before v1.4.91 (`#50`), matching firmware
/// `dsp_sync_legacy_knobs_to_fx` so selecting slots 2..16 never flashes false `"Unsaved"`.
fn normalize_legacy_presets(bank: &mut PresetBank) {
    let fix = |p: &mut TonexPreset| {
        if p.fx[FX_NAM1].p[0] == 64 && p.gain != 64 {
            p.fx[FX_NAM1].p[0] = p.gain;
        }
        if p.fx[FX_EQ].p[0] == 64 && p.fx[FX_EQ].p[1] == 64 && p.fx[FX_EQ].p[2] == 64
            && (p.bass != 64 || p.mid != 64 || p.treble != 64)
        {
            p.fx[FX_EQ].p[0] = p.bass;
            p.fx[FX_EQ].p[1] = p.mid;
            p.fx[FX_EQ].p[2] = p.treble;
        }
    };
    for p in &mut bank.slots {
        fix(p);
    }
    for sl in &mut bank.setlists {
        for p in &mut sl.slots {
            fix(p);
        }
    }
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
        let offline = shot || cfg!(test);
        let loaded = if cfg!(test) {
            LoadedBank { bank: None, note: None, keep_files: true }
        } else {
            load_bank(&bank_path, &bak_path, !shot)
        };
        let (loaded_raw, keep_bank_files) = (loaded.bank, loaded.keep_files);
        let bank_note = if offline { None } else { loaded.note };
        let is_fresh_bank = loaded_raw.is_none();
        let needs_seed_save = loaded_raw.as_ref().is_some_and(|b| !b.artist_setlist_seeded);
        let mut bank = loaded_raw
            .map(PresetBank::normalize)
            .unwrap_or_else(PresetBank::default_bank);

        let output_devices = if cfg!(test) { Vec::new() } else { tonex_audio::list_output_devices() };
        let input_devices = if cfg!(test) { Vec::new() } else { tonex_audio::list_input_devices() };
        if bank.audio.output_device_id.is_none() {
            bank.audio.output_device_id = output_devices
                .iter()
                .find(|d| d.name.contains("Headphones"))
                .or_else(|| output_devices.first())
                .map(|d| d.id.clone());
        }
        let audio_cfg = if offline {
            let mut c = bank.audio.clone();
            c.listen_enabled = false;
            c.input_send_enabled = false;
            c
        } else {
            bank.audio.clone()
        };
        let audio_bridge = TonexAudioBridge::start(audio_cfg);
        let pedal_setlist = PedalSetlist::from_persisted(bank.pedal_setlist, bank.pedal_setlist_replaced, bank.setlists.len());

        let mut mgr = TonexManager {
            ctx,
            wake: openrig_core::wake::WakeGate::new(),
            device: None,
            connect_probe: None,
            usb_probe_completed: false,
            probe_stuck_reported: false,
            last_probe: Instant::now() - Duration::from_secs(5),
            ble_pedal_port: None,
            ble_pedal_live_key: None,
            ble_link_ready: true,
            probe_paused_until: None,
            fw_boot_active: false,
            last_ping: Instant::now(),
            bank_path,
            bank_writer: BankWriter::default(),
            audio_bridge,
            audio: bank.audio,
            output_devices,
            input_devices,
            setlists: bank.setlists,
            active_setlist: bank.active_setlist,
            pedal_setlist,
            selected_slot: 0,
            active_slot: 0,
            valid_mask: 0,
            cpu_pct: 0,
            temp_c: None,
            fw_ver: None,
            fw_from_flash: None,
            board: None,
            last_board: None,
            board_build: 0,
            board_variant: 0,
            chip_uid: None,
            board_confirmed: None,
            fw_installed: None,
            usb_audio: None,
            hw: hw_check::HwCheck::default(),
            usb_switch: None,
            usb_switch_close: false,
            spectrum: SpectrumFrame::default(),
            spectrum_of: None,
            spectrum_seq: 0,
            spectrum_wanted: std::cell::Cell::new(None),
            spectrum_asked: None,
            types: Default::default(),
            fw_installed_asked: false,
            looper_sel: 0,
            looper_mem: 0,
            looper_restart: false,
            looper_loops: [(0, 127, 127, 0); 3],
            looper_tone: [[LOOP_TONE_FLAT; 3]; 3],
            looper_modes: None,
            looper_peaks: [0.0; 3],
            freeze_active: false,
            gain: 64,
            bass: 64,
            mid: 64,
            treble: 64,
            volume: 64,
            bypass: false,
            route_mode: 0,
            out_usb_g: OutMode::StereoAmp,
            out_hp_g: OutMode::StereoAmp,
            hp_mix_usb: true,
            out_bal_mono: false,
            out_lr_split: false,
            out_level_l_cc: tonex_out::OUT_LR_UNITY_CC,
            out_level_r_cc: tonex_out::OUT_LR_UNITY_CC,
            out_lim_en: false,
            out_lim_ceil_cc: tonex_out::DEFAULT_OUT_LIM_CEIL_CC,
            out_lim_gr_db: 0.0,
            env_trig_meter_cc: 0,
            test_riff: false,
            color_idx: 0,
            vol_follow_knob: bank.vol_follow_knob,
            hp_boost_cc: bank.hp_boost_cc,
            input_trim_cc: bank.input_trim_cc.min(127),
            stomp_mode: bank.stomp_mode.min(4),
            ab_slot_a: bank.ab_slot_a.min((MAX_NUM_SLOTS - 1) as u8),
            ab_slot_b: bank.ab_slot_b.min((MAX_NUM_SLOTS - 1) as u8),
            ext_count: bank.ext_count.clamp(2, NUM_SLOTS as u8),
            ext_led_mode: bank.ext_led_mode.min(tonex::EXT_LED_MODE_MAX),
            ext_bank_colors: bank.ext_bank_colors,
            ext_slots: bank.ext_slots,
            trails_enabled: bank.trails_enabled,
            tuner_hold_enabled: bank.tuner_hold_enabled,
            stomp_hold_action: bank.stomp_hold_action & 1,
            stomp_lock_mask: bank.stomp_lock_mask,
            pb_focus: FX_DRIVE as u8,
            tuner_mute: bank.tuner_mute,
            pedal_lock: tonex::PedalLock::Off,
            knob_pickup: false,
            input_pad: false,
            tuner_active: false,
            tuner_locked: false,
            tuner_note: 0,
            tuner_cents: 0,
            dup_modal: None,
            swap_modal: None,
            waits_for_fw: None,
            clear_prompt: None,
            save_here_prompt: None,
            restore_prompt: None,
            pull_prompt: None,
            push_setlist_prompt: None,
            renaming_slot: None,
            editing_notes: None,
            nam1_ready: true,
            nam2_ready: false,
            cab1_ir_ready: false,
            cab2_ir_ready: false,
            auto_level_nam: bank.auto_level_nam,
            chain_order: DEFAULT_CHAIN_ORDER,
            block_lane: default_block_lanes(),
            split: TonexSplitCfg::default(),
            cab_mics: default_cab_mics(),
            eq_ext: TonexEqExtSet::default(),
            fx_tone: TonexFxToneCfg::default(),
            mtap: TonexMtapCfg::default(),
            dyneq: TonexDynEqSet::default(),
            dyneq_band_db: [[0.0; DYNEQ_BANDS]; FX_NUM_BLOCKS],
            nam_cal: TonexNamCalCfg::default(),
            eq_cut_ext: TonexEqCutExt::default(),
            v16_extras: TonexV16PresetExtras::default(),
            scenes: pod_midi::tonex_scenes::TonexSceneBank::default(),
            scene_rx_parts: Default::default(),
            pending_jump_scene: None,
            scenes_hydrated_slot: None,
            fs_mode_cfg: TonexFsModeCfg::default(),
            fs_hold_cfg: TonexFsHoldCfg::default(),
            fs_opts_cfg: TonexFsOptsCfg::default(),
            fs_opts_supported: false,
            fs_opts_probe_next: None,
            fs_opts_probe_retries: 0,
            audio_mode: None,
            audio_mode_probe_next: None,
            audio_mode_probe_retries: 0,
            audio_mode_switch_pending: None,
            nam_history: bank.nam_history,
            ir_history: bank.ir_history,
            knobs: TonexKnobMap::default(),
            knob_mode: KnobMode::Factory,
            global_knobs: bank.global_knobs,
            show_knob_drawer: false,
            ir_prompt: None,
            live_cab_ir: [None, None],
            live_cab_ir_name: [String::new(), String::new()],
            live_cab1_ir_long: false,
            live_cab1_ac200_slot: None,
            ac200_slots: [None, None, None, None, None, None],
            live_nam: Default::default(),
            pedal_stored: vec![None; MAX_NUM_SLOTS],
            pedal_total_slots: LEGACY_NUM_SLOTS,
            slot_filled_150: vec![false; MAX_NUM_SLOTS],
            presets_page_discovery: PresetsPageDiscovery::default(),
            preset_bank: 0,
            preset_search: String::new(),
            pedal_session: PedalSession::default(),
            is_fresh_bank,
            fresh_prompt_dismissed: false,
            pedal_pull: None,
            pedal_pull_job: None,
            auto_push_job: None,
            v16_save_suppress_until: None,
            had_unsaved_before_reconnect: false,
            replay_events: Vec::new(),
            pending_pull_midi: false,

            fx: default_fx_blocks(),
            empty_blocks: [false; FX_NUM_BLOCKS],
            removed_blocks: [false; FX_NUM_BLOCKS],
            selected_node: TonexSelection::Block(FX_NAM1),
            scroll_to_node: false,
            // Focused: the clicked block's settings get the whole inspector (short screens).
            inspector_filter: InspectorFilter::SelectedOnly,
            show_hardware_drawer: false,
            show_looper_drawer: false,
            di_looper: crate::di_looper::DiLooper::start(),
            di_save_name: String::new(),
            di_pre_rec_route: None,
            fx_favorites: crate::fx_favorites::FxFavorites::load(),
            fav_name_draft: String::new(),
            copied_fx: None,
            ab_compare: None,
            bpm: 120.0,
            tap: TapCounter::default(),
            tap_epoch: Instant::now(),
            tempo: TonexTempoCfg::default(),
            cpu_warn_popup: false,
            limit_prompt: None,
            delay_cap_prompt: None,
            cpu_warn_armed: true,
            cpu_warn_streak: 0,
            cpu_warn_suppress_until: None,
            midi_map_synced: false,
            midi_map_save_pending: false,
            map_readback: None,
            autosave: None,
            autosave_reading: [0; 10],
            autosave_taken: Vec::new(),
            connected_at: Instant::now(),
            synced_after_connect: false,
            had_connected_once: false,
            draft_replayed_slot: None,
            suppress_hw_readback_until: None,
            status_values_edited_until: None,
            baseline: None,
            pending_save_restore: None,
            unsaved_drafts: vec![None; MAX_NUM_SLOTS],
            setlist_drafts: std::collections::HashMap::new(),
            undo: (0..MAX_NUM_SLOTS).map(|_| UndoHistory::default()).collect(),
            undo_nesting: 0,
            undo_setlist: 0,
            pending_mic_send: [None, None],
            last_mic_tx: Instant::now() - Duration::from_secs(1),
            pending_eq_send: None,
            last_eq_tx: Instant::now() - Duration::from_secs(1),
            pending_mtap_send: None,
            last_mtap_tx: Instant::now() - Duration::from_secs(1),
            pending_dyneq_send: None,
            last_dyneq_tx: Instant::now() - Duration::from_secs(1),
            hw_in_peak: 0.0,
            hw_out_peak: 0.0,
            hw_block_peaks: [0.0; FX_NUM_BLOCKS],
            has_block_peaks: false,
            comp_meter: Default::default(),
            backup_job: None,
            flash_op_job: None,
            demo_connected: false,
            status: None,
            error: None,
            bank_note,
            keep_bank_files,
            drafts_store: None,
            drafts_checked: Instant::now(),
            drafts_from_disk: false,
        };
        mgr.sync_live_ir_from_preset(0);
        if !offline && !mgr.keep_bank_files {
            let (store, file) = crate::drafts_store::DraftStore::open(pod_store::data_dir().join("tonex_drafts.json"));
            mgr.drafts_store = Some(store);
            mgr.restore_drafts(file);
        }
        mgr.show_shown_slot();
        if !offline {
            // Automatic pre-upgrade full backup on first launch of a new app version, BEFORE
            // any migration or save can touch `tonex_presets.json`.
            let payload = mgr.build_full_backup_payload(false);
            let _ = crate::auto_backup::snapshot_on_app_version_change(
                &pod_store::data_dir(),
                env!("CARGO_PKG_VERSION"),
                Some(payload),
            );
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
        self.is_connected() && self.pedal_setlist == PedalSetlist::Known(self.active_setlist)
    }

    /// True when a pedal is connected and known to hold a different setlist than `active_setlist`
    /// (browse-first mode: edits/slot clicks preview in the app without touching the pedal until
    /// "Push to Pedal" is clicked). When `pedal_setlist` is [`PedalSetlist::Unknown`] (fresh
    /// connect), the app still reads and reflects the pedal's live state cleanly.
    pub fn is_browsing_other_setlist(&self) -> bool {
        self.is_connected() && self.pedal_plays_another_setlist()
    }

    /// The pedal is known not to play the setlist shown: another one, or presets no setlist holds
    /// now ([`PedalSetlist::Replaced`]).
    fn pedal_plays_another_setlist(&self) -> bool {
        match self.pedal_setlist {
            PedalSetlist::Replaced => true,
            PedalSetlist::Known(p) => p != self.active_setlist,
            PedalSetlist::Unknown => false,
        }
    }

    /// Returns the connected pedal handle only when live preset edits belong to the pedal's
    /// active setlist (returns `None` while browsing another setlist so the pedal keeps playing
    /// undisturbed).
    fn live_device(&mut self) -> Option<&mut TonexMidi> {
        if self.is_browsing_other_setlist() {
            None
        } else {
            self.device.as_mut()
        }
    }

    /// Slots in `setlist_idx` that currently hold unsaved in-session drafts.
    pub fn setlist_dirty_slots(&self, setlist_idx: usize) -> Vec<u8> {
        if setlist_idx == self.active_setlist {
            let count = self
                .setlists
                .get(setlist_idx)
                .map(|sl| sl.slots.len())
                .unwrap_or_else(|| self.slot_count());
            (0..count as u8)
                .filter(|&s| self.is_slot_dirty(s))
                .collect()
        } else if let Some(drafts) = self.setlist_drafts.get(&setlist_idx) {
            drafts
                .iter()
                .enumerate()
                .filter_map(|(i, d)| d.is_some().then_some(i as u8))
                .collect()
        } else {
            Vec::new()
        }
    }

    /// True for CCs / parameters that belong to the active preset (as opposed to global pedal
    /// settings like Bypass, Tuner, Input Trim, HP Boost, Footswitch Mode, or Trails).
    fn is_preset_cc(cc: u8) -> bool {
        matches!(
            cc,
            CC_GAIN
                | CC_BASS
                | CC_MID
                | CC_TREBLE
                | CC_VOLUME
                | CC_COLOR
                | tonex_out::PARAM_OUT_USB
                | tonex_out::PARAM_OUT_HP
                | tonex_out::PARAM_OUT_USB_OWN
                | tonex_out::PARAM_OUT_HP_OWN
                | tonex_out::PARAM_OUT_PHASE
        )
    }

    /// The setlist currently loaded on the connected pedal when it differs from `active_setlist`.
    pub fn other_pedal_setlist(&self) -> Option<(usize, &str)> {
        if !self.is_connected() {
            return None;
        }
        let p = self.pedal_setlist.known()?;
        if p == self.active_setlist {
            return None;
        }
        self.setlists.get(p).map(|sl| (p, sl.name.as_str()))
    }

    /// Best-effort match of the live pedal's active slot against PC setlists when `pedal_setlist`
    /// is unknown (e.g. first launch after upgrade). Returns `Some(idx)` only when a single setlist
    /// uniquely matches the pedal's live parameters on `t.active_slot`.
    /// Preset slots to show: `150` on firmware `v1.4.0+`, `16` on older. Offline, and until the pedal
    /// has said what it runs, as many as the active setlist has. How far the pedal may be written is
    /// another question: [`Self::pedal_slot_count`].
    pub fn slot_count(&self) -> usize {
        if self.is_connected() {
            let sure = self.pedal_slot_count();
            if sure >= MAX_NUM_SLOTS || !self.firmware_unknown() {
                return sure;
            }
        }
        self.setlists
            .get(self.active_setlist)
            .map(|sl| sl.slots.len())
            .unwrap_or(LEGACY_NUM_SLOTS)
            .clamp(LEGACY_NUM_SLOTS, MAX_NUM_SLOTS)
    }

    /// True if `slot` is populated on the connected pedal (checks legacy 16-bit `valid_mask` for
    /// slots `0..16`, and paged `slot_filled_150` for slots `>= 16`).
    pub fn slot_is_loaded(&self, slot: usize) -> bool {
        if slot < LEGACY_NUM_SLOTS && (self.valid_mask & (1u16 << slot)) != 0 {
            return true;
        }
        self.slot_filled_150.get(slot).copied().unwrap_or(false)
    }

    pub fn set_slot_loaded(&mut self, slot: usize, loaded: bool) {
        if slot < LEGACY_NUM_SLOTS {
            if loaded {
                self.valid_mask |= 1u16 << (slot as usize).min(LEGACY_NUM_SLOTS - 1);
            } else {
                self.valid_mask &= !(1u16 << slot);
            }
        }
        if let Some(f) = self.slot_filled_150.get_mut(slot) {
            *f = loaded;
        }
    }

    /// Returns true when `slot`'s occupancy on the connected pedal is confirmed:
    /// legacy `<= 16`-slot firmware (where `valid_mask` covers all slots), slots `< 16`,
    /// or slots already covered by `PRESETS_PAGE` discovery.
    pub fn slot_occupancy_confirmed(&self, slot: usize) -> bool {
        if self.slot_count() <= LEGACY_NUM_SLOTS || slot < LEGACY_NUM_SLOTS {
            return true;
        }
        self.presets_page_discovery.is_complete()
            || self.presets_page_discovery.is_slot_discovered(slot)
    }

    /// Something needs to know what is in these slots. If the pedal's presets aren't read that far
    /// yet, the reading goes on (also when it had given up), and `Err` says how far it is.
    fn slots_read(&mut self, slots: &[u8]) -> Result<(), String> {
        if slots.iter().all(|&s| self.slot_occupancy_confirmed(s as usize)) {
            return Ok(());
        }
        if let (Some((start, count)), Some(dev)) = (self.presets_page_discovery.resume(Instant::now()), self.device.as_mut()) {
            let _ = dev.request_presets_page(start, count);
        }
        let read = self.presets_page_discovery.next_start;
        Err(format!("Reading the pedal's presets ({read} of {}): try again in a moment", self.slot_count()))
    }

    #[inline]
    fn clamp_slot(&self, slot: u8) -> u8 {
        let hw_len = self.slot_count();
        let sl_len = self
            .setlists
            .get(self.active_setlist)
            .map(|sl| sl.slots.len())
            .unwrap_or(hw_len);
        let max = hw_len.min(sl_len).saturating_sub(1).min(u8::MAX as usize) as u8;
        slot.min(max)
    }

    /// Keeps the sidebar's 15-slot bank page aligned with `slot` on 150-slot setlists.
    fn follow_bank_for_slot(&mut self, slot: u8) {
        let total = self.slot_count().min(self.presets().len());
        if total > 16 {
            let num_banks = num_banks_for_slots(total);
            self.preset_bank = ((slot as usize) / BANK_SIZE).min(num_banks.saturating_sub(1));
        } else {
            self.preset_bank = 0;
        }
    }

    #[inline]
    fn clamp_setlist_slot(&self, slot: u8) -> u8 {
        let max = self.presets().len().saturating_sub(1).min(u8::MAX as usize) as u8;
        slot.min(max)
    }

    #[inline]
    fn clamp_hw_slot(&self, slot: u8) -> u8 {
        let max = self.slot_count().saturating_sub(1).min(u8::MAX as usize) as u8;
        slot.min(max)
    }

    /// Ensures the active setlist can hold at least `count` slots (clamped to `16..=150`).
    pub fn ensure_active_setlist_len(&mut self, count: usize) {
        if let Some(sl) = self.setlists.get_mut(self.active_setlist) {
            sl.ensure_slot_count(count);
        }
    }

    /// A connected pedal with 150 slots shows them in whichever setlist is open: the pedal says
    /// its slot count once, when it connects, and a setlist made or opened after that (a starter
    /// pack of 18, "+", another setlist, Showcase, or a restored backup) would otherwise stay at
    /// its own length, with no way to reach the pedal's other banks from it. Its presets stay;
    /// the new slots are empty.
    pub(super) fn fit_active_setlist_to_pedal(&mut self) {
        if self.is_connected() && self.pedal_slot_count() >= MAX_NUM_SLOTS {
            self.ensure_active_setlist_len(MAX_NUM_SLOTS);
        }
    }

    /// Expands the active setlist to `150` slots without losing any existing presets.
    #[allow(dead_code)]
    pub fn expand_active_setlist_to_150(&mut self) {
        self.ensure_active_setlist_len(MAX_NUM_SLOTS);
        self.save_bank();
    }

    fn infer_pedal_setlist(&self, t: &tonex::TonexTelemetry) -> Option<usize> {
        infer_pedal_setlist_from_bank(&self.setlists, t, &self.slot_filled_150)
    }

    /// Switches the editor to setlist `idx` in browse-first mode (never overwrites the connected
    /// pedal automatically). Preserves unsaved drafts per setlist so browsing another setlist and
    /// switching back keeps any unsaved edits on the pedal's active setlist intact.
    fn switch_setlist(&mut self, idx: usize) {
        self.switch_setlist_to(idx, None);
    }

    /// [`Self::switch_setlist`], opening it on `slot` (else on the slot shown now). The outgoing
    /// setlist's edits are stashed under the slot they belong to before the slot changes.
    fn switch_setlist_to(&mut self, idx: usize, slot: Option<u8>) {
        let pedal = self.pedal_name();
        let old_idx = self.active_setlist;
        if self.di_pre_rec_route.is_some() {
            self.di_looper.stop();
            self.restore_di_route();
        }
        if old_idx != idx {
            self.stash_active_if_dirty();
            let old_drafts = std::mem::replace(&mut self.unsaved_drafts, vec![None; MAX_NUM_SLOTS]);
            if old_drafts.iter().any(|d| d.is_some()) {
                self.setlist_drafts.insert(old_idx, old_drafts);
            } else {
                self.setlist_drafts.remove(&old_idx);
            }
            self.unsaved_drafts = self
                .setlist_drafts
                .remove(&idx)
                .unwrap_or_else(|| vec![None; MAX_NUM_SLOTS]);
            self.scene_rx_parts.clear();
        }
        self.active_setlist = idx;
        self.fit_active_setlist_to_pedal();
        let target_len = self
            .setlists
            .get(idx)
            .map(|sl| sl.slots.len())
            .unwrap_or(LEGACY_NUM_SLOTS)
            .max(1);
        let max_slot = target_len.saturating_sub(1).min(u8::MAX as usize) as u8;
        if let Some(slot) = slot {
            self.active_slot = slot.min(max_slot);
            self.selected_slot = self.active_slot;
        } else {
            self.active_slot = self.active_slot.min(max_slot);
            self.selected_slot = self.selected_slot.min(max_slot);
        }
        self.follow_bank_for_slot(self.active_slot);
        self.undo = (0..MAX_NUM_SLOTS).map(|_| UndoHistory::default()).collect();
        self.undo_setlist = idx;
        self.clear_pending_slot_sends();
        self.draft_replayed_slot = None;
        self.pending_jump_scene = None;
        self.scenes_hydrated_slot = None;
        self.save_bank();

        let slot = self.clamp_slot(self.active_slot);
        let on_pedal = self.device.is_some() && self.pedal_setlist == PedalSetlist::Known(idx);
        if on_pedal {
            let base = self.pedal_stored[slot as usize]
                .clone()
                .unwrap_or_else(|| self.preset_snapshot(slot));
            if let Some(draft) = self.unsaved_drafts[slot as usize].clone() {
                self.set_from_snapshot(&draft);
            } else {
                self.set_from_snapshot(&base);
            }
            self.baseline = None;
            self.arm_readback_suppression(500);
            if let Some(dev) = self.device.as_mut() {
                let _ = dev.ping();
                let _ = dev.request_fx_state();
                let _ = dev.request_slot_state(slot);
            }
            self.status = Some(format!(
                "Switched to \"{}\" (active on pedal)",
                self.setlists[self.active_setlist].name
            ));
        } else {
            let base = self.preset_snapshot(slot);
            if let Some(draft) = self.unsaved_drafts[slot as usize].clone() {
                self.set_from_snapshot(&draft);
            } else {
                self.set_from_snapshot(&base);
            }
            self.baseline = Some(base);
            if self.device.is_some() {
                self.status = Some(format!(
                    "Browsing \"{}\" - click \"Push to Pedal\" to load onto {pedal}",
                    self.setlists[self.active_setlist].name
                ));
            }
        }
    }

    pub fn presets_mut(&mut self) -> &mut [TonexPreset] {
        &mut self.setlists[self.active_setlist].slots
    }

    pub fn current_preset(&self) -> &TonexPreset {
        let idx = self.clamp_setlist_slot(self.selected_slot) as usize;
        &self.presets()[idx]
    }

    /// The live IRs and captures = `slot`'s saved ones.
    fn sync_live_ir_from_preset(&mut self, slot: u8) {
        let idx = self.clamp_setlist_slot(slot) as usize;
        let (ir, names, long, ac200) = {
            let p = &self.presets()[idx];
            (
                [p.cab1_ir_path.clone(), p.cab2_ir_path.clone()],
                [p.cab1_ir_name.clone(), p.cab2_ir_name.clone()],
                p.cab1_ir_long,
                p.cab1_ac200_slot,
            )
        };
        self.live_cab_ir = ir;
        self.live_cab_ir_name = names;
        self.live_cab1_ir_long = long;
        self.live_cab1_ac200_slot = ac200;
        let p = &self.presets()[idx];
        self.live_nam = [p.nam_asset(0), p.nam_asset(1)];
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
            route_mode: self.di_pre_rec_route.unwrap_or(self.route_mode),
            chain_order: self.chain_order,
            block_lane: self.block_lane,
            split: self.split,
            cab_mics: self.cab_mics,
            cab_ir: self.live_cab_ir.clone(),
            cab_ir_name: self.live_cab_ir_name.clone(),
            cab1_ir_long: self.live_cab1_ir_long,
            cab1_ac200_slot: self.live_cab1_ac200_slot,
            nam: self.live_nam.clone(),
            eq_ext: self.eq_ext.clone(),
            fx_tone: self.fx_tone,
            mtap: self.mtap,
            dyneq: self.dyneq,
            nam_cal: self.nam_cal,
            eq_cut_ext: self.eq_cut_ext.clone(),
            tempo: self.tempo,
            knobs: self.knobs,
            knob_mode: self.knob_mode,
            fx: self.fx,
            type_mem: self.types.live.clone(),
            v16_extras: self.v16_extras,
            scenes: self.normalized_live_scenes(),
        }
    }

    fn snapshots_equal(&self, a: &SavedSnapshot, b: &SavedSnapshot) -> bool {
        let aligned_b;
        let b = if a.scenes.count_clamped() > 1
            && b.scenes.count_clamped() == a.scenes.count_clamped()
            && a.scenes.active_clamped() != b.scenes.active_clamped()
        {
            if let Some(sc) = b.scenes.scenes.get(a.scenes.active_clamped()) {
                let mut tmp = b.clone();
                scenes::apply_snap_to_saved(&mut tmp, sc);
                aligned_b = tmp;
                &aligned_b
            } else {
                b
            }
        } else {
            b
        };
        a.gain == b.gain
            && a.bass == b.bass
            && a.mid == b.mid
            && a.treble == b.treble
            && (self.vol_follow_knob || a.volume == b.volume)
            && a.color_idx == b.color_idx
            && tonex_out::norm(a.route_mode) == tonex_out::norm(b.route_mode)
            && a.chain_order == b.chain_order
            && a.block_lane == b.block_lane
            && a.split == b.split
            && a.cab_mics == b.cab_mics
            && a.cab_ir == b.cab_ir
            && (a.fx[FX_CAB1].model == 0).then_some((a.cab1_ir_long, a.cab1_ac200_slot))
                == (b.fx[FX_CAB1].model == 0).then_some((b.cab1_ir_long, b.cab1_ac200_slot))
            && a.nam[0].path == b.nam[0].path
            && a.nam[1].path == b.nam[1].path
            && a.eq_ext.same_sound(&b.eq_ext, &a.fx, &b.fx)
            && a.fx_tone.same_sound(&b.fx_tone)
            && a.mtap.semantically_eq(&b.mtap)
            && a.dyneq.same_sound(&b.dyneq, &a.fx, &b.fx)
            && a.nam_cal == b.nam_cal
            && a.eq_cut_ext.semantically_eq(&b.eq_cut_ext)
            && v16_extras_same_sound(&a.v16_extras, &b.v16_extras, &a.fx, &b.fx)
            && scenes::banks_same_sound(&a.scenes, &b.scenes, self.vol_follow_knob)
            && a.tempo == b.tempo
            && a.knobs == b.knobs
            && a.knob_mode == b.knob_mode
            && type_mem::effective_equal(a, b)
            && (0..FX_NUM_BLOCKS).all(|i| same_block(&a.fx[i], &b.fx[i], synced_in_both(&a.tempo, &b.tempo, i)))
    }

    /// Best known stored baseline for `slot` (active baseline -> pedal `0x63` -> PC saved preset).
    /// Always available, even while disconnected or before `0x63` arrives on a rapid slot switch.
    fn effective_baseline(&self, slot: u8) -> SavedSnapshot {
        if let Some(b) = self.baseline.as_ref().filter(|b| b.slot == slot) {
            return b.clone();
        }
        // The pedal's stored copy is the saved one only for the setlist it plays.
        if let Some(hw) = self
            .pedal_stored
            .get(slot as usize)
            .and_then(Option::as_ref)
            .filter(|_| !self.pedal_plays_another_setlist())
        {
            return hw.clone();
        }
        self.preset_snapshot(slot)
    }

    /// The pedal's answers may still be about what was there before the last change. Ends in
    /// `end_echo_time`, not by the clock.
    fn suppress_hw_readback(&self) -> bool {
        self.suppress_hw_readback_until.is_some()
    }

    /// Once everything that arrived is handled: when the PC stalled, an old answer may have been
    /// waiting among it for longer than the echo time.
    fn end_echo_time(&mut self) {
        let now = Instant::now();
        self.suppress_hw_readback_until.take_if(|until| now >= *until);
        self.status_values_edited_until.take_if(|until| now >= *until);
        self.v16_save_suppress_until.take_if(|(_, until)| now >= *until);
    }

    fn arm_readback_suppression(&mut self, ms: u64) {
        self.suppress_hw_readback_until = Some(Instant::now() + Duration::from_millis(ms));
    }

    fn arm_cpu_warn_suppress(&mut self, ms: u64) {
        self.cpu_warn_suppress_until = Some(Instant::now() + Duration::from_millis(ms));
        self.cpu_warn_streak = 0;
    }

    /// True during the brief grace window right after a preset switch so transient spikes do not
    /// flash the High DSP CPU banner or modal.
    pub fn cpu_warn_suppressed(&self) -> bool {
        self.cpu_warn_suppress_until
            .is_some_and(|until| Instant::now() < until)
    }

    /// The preset's values every status answer (PING reply) of the pedal repeats.
    fn status_values(&self) -> [u8; 7] {
        [self.gain, self.bass, self.mid, self.treble, self.volume, self.color_idx, self.route_mode]
    }

    /// Cancels any debounced Mic/EQ sends belonging to the outgoing slot so they can never fire on
    /// the newly selected slot.
    fn clear_pending_slot_sends(&mut self) {
        self.pending_mic_send = [None, None];
        self.pending_eq_send = None;
        self.pending_mtap_send = None;
        self.pending_dyneq_send = None;
    }

    /// True if the active ToneX One preset has unsaved edits compared to its stored baseline.
    /// Screenshot scenes: slot `slot` of the active setlist, loaded as saved (no drafts, no unsaved
    /// marks), whatever was live before.
    pub fn demo_load_slot(&mut self, slot: u8) {
        let slot = self.clamp_slot(slot);
        let base = self.preset_snapshot(slot);
        self.active_slot = slot;
        self.selected_slot = slot;
        self.set_from_snapshot(&base);
        self.baseline = Some(base);
        self.unsaved_drafts = vec![None; MAX_NUM_SLOTS];
        self.draft_replayed_slot = None;
    }

    /// Screenshot scenes: what's live now counts as saved, so a scene's settings show no unsaved marks.
    pub fn demo_mark_saved(&mut self) {
        self.baseline = Some(self.live_snapshot());
    }

    pub fn is_dirty(&self) -> bool {
        let Some(base) = &self.baseline else { return false };
        if base.slot != self.active_slot {
            return false;
        }
        !self.snapshots_equal(base, &self.live_snapshot())
    }

    /// Sync state of the active slot across Live DSP, Pedal Stored (`0x63`), and PC Saved (`tonex_presets.json`).
    pub fn slot_sync_state(&self) -> SlotSyncState {
        let slot = self.clamp_slot(self.active_slot);
        if self.is_connected() && !self.is_browsing_other_setlist() {
            if let Some(hw) = self.pedal_stored[slot as usize].as_ref() {
                if !self.snapshots_equal(hw, &self.preset_snapshot(slot)) {
                    return SlotSyncState::PedalDiffersFromPc;
                }
            }
        }
        if self.is_dirty() {
            SlotSyncState::UnsavedLiveEdits
        } else {
            SlotSyncState::InSync
        }
    }

    /// What differs from the saved preset, or `None` when nothing does (or the saved copy isn't known).
    pub fn unsaved_changes(&self) -> Option<UnsavedChanges> {
        let raw_base = self.baseline.as_ref().filter(|b| b.slot == self.active_slot)?;
        let cur = self.live_snapshot();
        if self.snapshots_equal(raw_base, &cur) {
            return None;
        }
        // Diff the active scene's settings against the SAME scene in the saved preset when present,
        // so switching to an unmodified saved Scene 2..4 never paints unrelated sliders red.
        let mut aligned_base;
        let base: &SavedSnapshot = {
            let act = cur.scenes.active_clamped();
            if act != raw_base.scenes.active_clamped() {
                if let Some(saved_sc) = raw_base.scenes.scenes.get(act) {
                    aligned_base = raw_base.clone();
                    scenes::apply_snap_to_saved(&mut aligned_base, saved_sc);
                    &aligned_base
                } else {
                    raw_base
                }
            } else {
                raw_base
            }
        };
        let mut c = UnsavedChanges::default();
        let pos = |order: &[u8; FX_NUM_BLOCKS], b: usize| order.iter().position(|&x| x as usize == b);
        for b in 0..FX_NUM_BLOCKS {
            if !same_block(&base.fx[b], &cur.fx[b], synced_in_both(&base.tempo, &cur.tempo, b)) {
                c.fx[b] = Some(base.fx[b]);
            }
            c.moved[b] = pos(&base.chain_order, b) != pos(&cur.chain_order, b)
                || (cur.split.enabled && base.block_lane[b] != cur.block_lane[b]);
        }
        c.volume = (!self.vol_follow_knob && base.volume != cur.volume).then_some(base.volume);
        c.color_idx = (base.color_idx != cur.color_idx).then_some(base.color_idx);
        c.route_mode = (tonex_out::norm(base.route_mode) != tonex_out::norm(cur.route_mode)).then_some(base.route_mode);
        c.split = (base.split != cur.split).then_some(base.split);
        c.cab_mics = [
            base.cab_mics[0] != cur.cab_mics[0] || base.cab_ir[0] != cur.cab_ir[0],
            base.cab_mics[1] != cur.cab_mics[1] || base.cab_ir[1] != cur.cab_ir[1],
        ];
        c.eq_ext = std::array::from_fn(|b| {
            let (ba, bb) = (base.eq_ext.for_block(b), cur.eq_ext.for_block(b));
            if b == FX_EQ {
                ba.to_bytes() != bb.to_bytes() || ba.low_cut_cc != bb.low_cut_cc || ba.high_cut_cc != bb.high_cut_cc
            } else {
                ba.to_bytes() != bb.to_bytes()
            }
        });
        c.fx_tone = (!base.fx_tone.same_sound(&cur.fx_tone)).then_some(base.fx_tone);
        c.mtap = std::array::from_fn(|b| base.mtap.for_block(b as u8) != cur.mtap.for_block(b as u8));
        c.dyneq = std::array::from_fn(|b| base.dyneq.for_block(b) != cur.dyneq.for_block(b));
        c.nam_cal = [
            base.nam_cal.units[0] != cur.nam_cal.units[0],
            base.nam_cal.units[1] != cur.nam_cal.units[1],
        ];
        c.eq_cut_ext = std::array::from_fn(|b| base.eq_cut_ext.get(b as u8) != cur.eq_cut_ext.get(b as u8));
        c.tempo = std::array::from_fn(|b| (base.tempo.get(b) != cur.tempo.get(b)).then_some(base.tempo.get(b)));
        c.synced = std::array::from_fn(|b| synced_in_both(&base.tempo, &cur.tempo, b));
        c.v16_extras = (!v16_extras_same_sound(&base.v16_extras, &cur.v16_extras, &base.fx, &cur.fx)).then_some(base.v16_extras);
        c.knobs = base.knobs != cur.knobs || base.knob_mode != cur.knob_mode;
        let v148 = self.supports_v148();
        c.types = type_mem::unsaved_types(base, &cur, |b| Self::block_settings_changed(base, &cur, &c, b, v148));
        Some(c)
    }

    /// Block `b`'s own settings differ from the saved preset (its knobs, tempo division, taps and
    /// the shared settings its effect uses), on / off, place and type left out.
    fn block_settings_changed(base: &SavedSnapshot, cur: &SavedSnapshot, c: &UnsavedChanges, b: usize, v148: bool) -> bool {
        let knobs = (0..4).any(|i| base.fx[b].p[i] != cur.fx[b].p[i] && !(c.synced[b] && i == 0));
        let eff = fx_effective_block(b, cur.fx[b].model);
        let fx_tone_changed = if eff == FX_DELAY {
            fx_tone_changes(eff, &base.fx_tone, &cur.fx_tone)
                .into_iter()
                .any(|name| name != "Kill Dry")
                || if v148 {
                    resolve_delay_kill_dry(&base.fx_tone, base.v16_extras.fx_ext_p[b][0])
                        != resolve_delay_kill_dry(&cur.fx_tone, cur.v16_extras.fx_ext_p[b][0])
                } else {
                    base.fx_tone.dly_kill_dry() != cur.fx_tone.dly_kill_dry()
                }
        } else if eff != FX_EQ || b == FX_EQ {
            !fx_tone_changes(eff, &base.fx_tone, &cur.fx_tone).is_empty()
        } else {
            false
        };
        let own = |s: &SavedSnapshot| own_plays(b, s.fx[b].model, s.v16_extras.fx_ext_p[b]);
        let from = usize::from(eff == FX_DELAY && !v148); // older firmware has no Kill Dry per Delay
        let ext_p_changed = own(base)[from..] != own(cur)[from..];
        let v16_blk = norm_fx_out_vol(base.v16_extras.fx_out_vol[b]) != norm_fx_out_vol(cur.v16_extras.fx_out_vol[b])
            || ext_p_changed;
        knobs
            || v16_blk
            || c.tempo[b].is_some()
            || c.mtap[b]
            || (b == FX_CAB1 && c.cab_mics[0])
            || (b == FX_CAB2 && c.cab_mics[1])
            || (b == FX_NAM1 && c.nam_cal[0])
            || (b == FX_NAM2 && c.nam_cal[1])
            || (eff == FX_EQ && c.eq_ext[b])
            || (eff == FX_EQ && b != FX_EQ && c.eq_cut_ext[b])
            || (eff == FX_DYNEQ && fx_sub_model(b, cur.fx[b].model) == pod_midi::tonex::FXEXT_DYNEQ && c.dyneq[b])
            || fx_tone_changed
    }

    pub fn is_slot_dirty(&self, slot: u8) -> bool {
        if self.active_slot == slot {
            self.is_dirty()
        } else {
            self.unsaved_drafts.get(slot as usize).is_some_and(Option::is_some)
        }
    }

    /// Stashes the active slot's unsaved edits in app memory before switching away or disconnecting
    /// so switching presets or unplugging the pedal never loses unsaved changes and never pollutes
    /// pedal slot RAM.
    fn stash_active_if_dirty(&mut self) {
        let slot = self.clamp_setlist_slot(self.active_slot);
        let idx = slot as usize;
        // Half-loaded: keep the draft as it is (none stays none). Comparing now would take a
        // stock preset the app never saved for an edit (#50, laxu on v1.5.11).
        if self.slot_still_loading(slot) {
            return;
        }
        let cur = self.live_snapshot();
        let base = self.effective_baseline(slot);
        if !self.snapshots_equal(&base, &cur) {
            self.unsaved_drafts[idx] = Some(cur);
        } else {
            self.unsaved_drafts[idx] = None;
        }
    }

    /// The pedal plays the live preset and the app doesn't have all of `slot` yet: its live state
    /// (`0x73`, which settles the slot) or its saved copy (`0x63`; before v1.3.6 the app's copy is
    /// the saved one). Until both are in, live and saved can't be compared.
    fn slot_still_loading(&self, slot: u8) -> bool {
        let idx = self.clamp_slot(slot) as usize;
        let from_pedal = (self.device.is_some() || self.fw_ver.is_some()) && !self.is_browsing_other_setlist();
        let saved_known = self.baseline.as_ref().is_some_and(|b| b.slot == slot)
            || self.pedal_stored[idx].is_some()
            || self.fw_ver.is_some_and(|v| v < (1, 3, 6));
        from_pedal && (self.draft_replayed_slot != Some(slot) || !saved_known)
    }

    fn snapshot_from_stored_with(
        &self,
        slot: u8,
        p: &TonexPreset,
        sp: &tonex::StoredPreset,
    ) -> SavedSnapshot {
        let eq_ext = eq_ext_set_from_fx_state(&sp.fx, &p.eq_ext);
        let knob_mode = p.knob_mode();
        let knobs = if knob_mode == KnobMode::Custom {
            let kept_ext = self
                .pedal_stored
                .get(slot as usize)
                .and_then(Option::as_ref)
                .map_or(p.knobs.ext_ctrl, |s| s.knobs.ext_ctrl);
            sp.fx.knobs.map(|raw| {
                let mut km = TonexKnobMap::from_wire(&raw);
                km.ext_ctrl = kept_ext;
                km
            }).unwrap_or(p.knobs)
        } else {
            p.knobs
        };
        let mut snap = SavedSnapshot {
            slot,
            gain: sp.fx.blocks[FX_NAM1].p[0],
            bass: sp.fx.blocks[FX_EQ].p[0],
            mid: sp.fx.blocks[FX_EQ].p[1],
            treble: sp.fx.blocks[FX_EQ].p[2],
            volume: sp.volume,
            color_idx: sp.color_idx,
            route_mode: sp.route_mode,
            chain_order: sp.fx.order,
            block_lane: sp.fx.lanes,
            split: sp.fx.split,
            cab_mics: sp.fx.cab_mics,
            cab_ir: [p.cab1_ir_path.clone(), p.cab2_ir_path.clone()],
            cab_ir_name: [p.cab1_ir_name.clone(), p.cab2_ir_name.clone()],
            cab1_ir_long: if tonex::PedalFw(self.fw_ver).ac200_ir() {
                sp.fx.cab1_ir_mode == 1
            } else {
                p.cab1_ir_long
            },
            cab1_ac200_slot: if (2..=7).contains(&sp.fx.cab1_ir_mode) {
                Some(sp.fx.cab1_ir_mode - 2)
            } else if tonex::PedalFw(self.fw_ver).ac200_ir() {
                None
            } else {
                p.cab1_ac200_slot
            },
            nam: [p.nam_asset(0), p.nam_asset(1)],
            eq_ext,
            fx_tone: sp.fx.fx_tone.unwrap_or(p.fx_tone),
            mtap: sp.fx.mtap.unwrap_or(p.mtap),
            dyneq: sp.fx.dyneq.unwrap_or(p.dyneq),
            nam_cal: sp.fx.nam_cal.unwrap_or(p.nam_cal),
            eq_cut_ext: sp.fx.eq_cut_ext.clone().unwrap_or_else(|| p.eq_cut_ext.clone()),
            tempo: sp.fx.tempo.map(|t| t.cfg).unwrap_or(p.tempo),
            knobs,
            knob_mode,
            fx: sp.fx.blocks,
            // The pedal's copy comes with SysEx 0x1B (asked for with the stored preset).
            type_mem: self
                .pedal_stored
                .get(slot as usize)
                .and_then(Option::as_ref)
                .map_or_else(|| p.type_mem.clone(), |s| s.type_mem.clone()),
            // Preserve already-received v1.6 extras / pedal_fs / scenes across a later 0x63 SlotState reply.
            v16_extras: self
                .pedal_stored
                .get(slot as usize)
                .and_then(Option::as_ref)
                .map_or(p.v16_extras, |s| s.v16_extras),
            scenes: self
                .pedal_stored
                .get(slot as usize)
                .and_then(Option::as_ref)
                .map_or_else(|| scenes::normalized_preset_scenes(p), |s| s.scenes.clone()),
        };
        if snap.scenes.active_clamped() > 0 {
            if let Some(active_sc) = snap.scenes.scenes.get(snap.scenes.active_clamped()).cloned() {
                scenes::apply_snap_to_saved(&mut snap, &active_sc);
            }
        }
        snap
    }

    /// The preset in slot `slot` as last saved (the app's copy, which the pedal is synced to).
    fn preset_snapshot(&self, slot: u8) -> SavedSnapshot {
        snapshot_of(&self.presets()[self.clamp_setlist_slot(slot) as usize], slot)
    }

    /// Unsaved edits now, per setlist, as whole presets (what `tonex_drafts.json` keeps). The
    /// active preset's live edits count once it's loaded (`stash_active_if_dirty`'s test).
    fn draft_file(&self) -> crate::drafts_store::DraftFile {
        use crate::drafts_store::{DraftFile, SetlistDrafts, SlotDraft};
        let active = self.clamp_setlist_slot(self.active_slot);
        let live = (!self.slot_still_loading(active))
            .then(|| self.live_snapshot())
            .filter(|cur| !self.snapshots_equal(&self.effective_baseline(active), cur));
        let mut sets: Vec<(usize, Vec<(u8, &SavedSnapshot)>)> = Vec::new();
        let mut cur: Vec<(u8, &SavedSnapshot)> = Vec::new();
        for (i, d) in self.unsaved_drafts.iter().enumerate() {
            if i as u8 == active {
                if let Some(l) = live.as_ref() {
                    cur.push((i as u8, l));
                }
            } else if let Some(d) = d {
                cur.push((i as u8, d));
            }
        }
        sets.push((self.active_setlist, cur));
        for (&sl, drafts) in &self.setlist_drafts {
            if sl != self.active_setlist {
                sets.push((sl, drafts.iter().enumerate().filter_map(|(i, d)| d.as_ref().map(|d| (i as u8, d))).collect()));
            }
        }
        sets.sort_by_key(|(sl, _)| *sl);
        let setlists = sets
            .into_iter()
            .filter_map(|(sl, slots)| {
                let saved = self.setlists.get(sl)?;
                let slots: Vec<SlotDraft> = slots
                    .into_iter()
                    .filter_map(|(slot, snap)| {
                        let mut preset = saved.slots.get(slot as usize)?.clone();
                        snapshot_into_preset(&mut preset, snap);
                        Some(SlotDraft { slot, preset })
                    })
                    .collect();
                (!slots.is_empty()).then_some(SetlistDrafts { setlist: sl, slots })
            })
            .collect();
        DraftFile { version: 1, setlists }
    }

    /// Takes the unsaved edits kept from the last session back in: the pedal gets them when it
    /// plays that preset (the draft replay re-sends captures and IRs too).
    fn restore_drafts(&mut self, file: crate::drafts_store::DraftFile) {
        for sl in file.setlists {
            let Some(saved) = self.setlists.get(sl.setlist) else { continue };
            let mut drafts: Vec<Option<SavedSnapshot>> = vec![None; MAX_NUM_SLOTS];
            for d in sl.slots {
                let Some(saved) = saved.slots.get(d.slot as usize).filter(|_| (d.slot as usize) < MAX_NUM_SLOTS) else {
                    continue;
                };
                let draft = snapshot_of(&d.preset, d.slot);
                // The app opens on the first preset, so only that one was ever kept by mistake.
                if d.slot == 0 && self.snapshots_equal(&draft, &start_up_state(saved, d.slot)) {
                    continue;
                }
                drafts[d.slot as usize] = Some(draft);
            }
            if drafts.iter().all(Option::is_none) {
                continue;
            }
            self.drafts_from_disk = true;
            if sl.setlist == self.active_setlist {
                self.unsaved_drafts = drafts;
            } else {
                self.setlist_drafts.insert(sl.setlist, drafts);
            }
        }
    }

    /// Writes the unsaved edits to disk when they changed (checked every 2 s; closing writes at once).
    fn keep_drafts(&mut self, now: bool) {
        if self.drafts_store.is_none() || (!now && self.drafts_checked.elapsed() < Duration::from_secs(2)) {
            return;
        }
        self.drafts_checked = Instant::now();
        let file = self.draft_file();
        if let Some(store) = self.drafts_store.as_mut() {
            if now {
                store.store_now(&file);
            } else {
                store.store(&file);
            }
        }
    }
}

/// What v1.5.14 to v1.6.0-rc.17 kept as an unsaved edit of `saved` when the app opened without a
/// pedal: the app's start-up settings around the preset's own captures and IRs. Nobody made it.
fn start_up_state(saved: &TonexPreset, slot: u8) -> SavedSnapshot {
    let own = snapshot_of(saved, slot);
    SavedSnapshot {
        nam: own.nam,
        cab_ir: own.cab_ir,
        cab_ir_name: own.cab_ir_name,
        cab1_ir_long: own.cab1_ir_long,
        cab1_ac200_slot: own.cab1_ac200_slot,
        ..snapshot_of(&TonexPreset::default(), slot)
    }
}

/// `p` as a snapshot of slot `slot` (its saved settings).
fn snapshot_of(p: &TonexPreset, slot: u8) -> SavedSnapshot {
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
        cab_ir: [p.cab1_ir_path.clone(), p.cab2_ir_path.clone()],
        cab_ir_name: [p.cab1_ir_name.clone(), p.cab2_ir_name.clone()],
        cab1_ir_long: p.cab1_ir_long,
        cab1_ac200_slot: p.cab1_ac200_slot,
        nam: [p.nam_asset(0), p.nam_asset(1)],
        eq_ext: p.eq_ext.clone(),
        fx_tone: p.fx_tone,
        mtap: p.mtap,
        dyneq: p.dyneq,
        nam_cal: p.nam_cal,
        eq_cut_ext: p.eq_cut_ext.clone(),
        tempo: p.tempo,
        knobs: p.knobs,
        knob_mode: p.knob_mode(),
        fx: p.fx,
        type_mem: p.type_mem.clone(),
        v16_extras: p.v16_extras,
        scenes: scenes::normalized_preset_scenes(p),
    }
}

impl TonexManager {

    /// Writes `snap` into the pedal's stored slot `slot` (RAM; not the active live DSP).
    fn write_snapshot_to_slot(&mut self, slot: u8, snap: &SavedSnapshot) {
        if self.pedal_lacks_slot(slot).is_some() {
            return;
        }
        let knobs = snap.knob_mode.resolve(snap.knobs, self.global_knobs).to_wire();
        let out_modes = self.pedal_fw().out_modes();
        let tempo_fw = self.pedal_fw().tempo();
        let eq_per_block = self.eq_per_block();
        let v16_fw = self.hw_supports_v16();
        if let Some(dev) = self.device.as_mut() {
            let _ = dev.write_slot_state(
                slot,
                snap.gain,
                snap.bass,
                snap.mid,
                snap.treble,
                snap.volume,
                snap.color_idx & 7,
                tonex_out::slot_wire(snap.route_mode, out_modes),
                &snap.chain_order,
                &snap.fx,
                &snap.block_lane,
                &snap.split,
                &snap.cab_mics,
            );
            Self::send_eq_ext_set_opt(dev, Some(slot), &snap.eq_ext, eq_per_block, &snap.chain_order, &snap.fx);
            let _ = dev.set_fx_tone_opt(Some(slot), &snap.fx_tone);
            let _ = dev.set_mtap_opt(Some(slot), &snap.mtap);
            if self.fw_ver.is_none_or(|v| v >= pod_midi::tonex::DYNEQ_FW) {
                let _ = dev.set_dyneq_set_opt(Some(slot), &snap.dyneq, self.fw_ver.is_none_or(|v| v >= pod_midi::tonex::DYNEQ_BLOCK_FW), &snap.chain_order, &snap.fx);
            }
            if self.fw_ver.is_none_or(|v| v >= pod_midi::tonex::NAM_CAL_FW) {
                let _ = dev.set_nam_cal_opt(Some(slot), &snap.nam_cal);
                for &e in &snap.eq_cut_ext.entries {
                    if !e.is_empty() {
                        let _ = dev.set_eq_block_cut_opt(Some(slot), e.blk, e.lo_cc, e.hi_cc, e.lo_slope, e.hi_slope);
                    }
                }
            }
            if tempo_fw {
                let _ = dev.set_tempo_sync_opt(Some(slot), &snap.tempo);
            }
            if v16_fw {
                let _ = dev.set_v16_preset_flags(Some(slot), snap.v16_extras.flags);
                let _ = dev.set_v16_looper_pos(Some(slot), snap.v16_extras.looper_pos);
                for b in 0..FX_NUM_BLOCKS {
                    let _ = dev.set_v16_fx_out_vol(Some(slot), b as u8, snap.v16_extras.fx_out_vol[b]);
                    if fx_is_assignable(b) {
                        let _ = dev.set_v16_fx_ext_p(Some(slot), b as u8, snap.v16_extras.fx_ext_p[b]);
                    }
                }
                if self.fw_ver.is_none_or(|v| v >= (1, 4, 4)) {
                    let _ = dev.set_v16_env_trig(Some(slot), &snap.v16_extras.env_trig);
                }
            }
            let _ = dev.set_knob_map_opt(Some(slot), &knobs);
            if self.fw_ver.is_some_and(|v| v.0 != 2 && v >= pod_midi::tonex::EXT_CTRL_FW) {
                let ext = snap.knob_mode.resolve(snap.knobs, self.global_knobs).ext_ctrl;
                let _ = dev.set_ext_ctrl(Some(slot), ext);
            }
            if self.fw_ver.is_some_and(|v| v.0 != 2 && v >= pod_midi::tonex::PEDAL_FS_FW) {
                let _ = dev.set_pedal_fs(Some(slot), &snap.v16_extras.pedal_fs);
            }
            if self.fw_ver.is_some_and(|v| v.0 != 2 && v >= pod_midi::tonex_scenes::SCENES_FW) {
                let _ = scenes::send_bank_to_device(dev, Some(slot), &snap.scenes);
            }
            let _ = dev.set_slot_draft(slot, false);
        }
        self.put_slot_type_mem(slot, &snap.type_mem);
        let idx = self.clamp_slot(slot) as usize;
        self.pedal_stored[idx] = Some(snap.clone());
    }

    /// Pushes a snapshot's live parameters + FX chain to ToneX One's active DSP WITHOUT saving
    /// to the hardware slot (`cmd 0x20`).
    fn apply_snapshot_live(&mut self, snap: &SavedSnapshot) {
        self.set_from_snapshot(snap);
        self.send_snapshot_live_diff(snap, None);
        self.arm_readback_suppression(500);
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
        self.eq_ext = snap.eq_ext.clone();
        self.fx_tone = snap.fx_tone;
        self.mtap = snap.mtap;
        self.dyneq = snap.dyneq;
        self.nam_cal = snap.nam_cal;
        self.eq_cut_ext = snap.eq_cut_ext.clone();
        self.v16_extras = snap.v16_extras;
        self.scenes = snap.scenes.clone();
        self.tempo = snap.tempo;
        self.knobs = snap.knobs;
        self.knob_mode = snap.knob_mode;
        self.fx = snap.fx;
        self.empty_blocks = [false; FX_NUM_BLOCKS];
        self.removed_blocks = [false; FX_NUM_BLOCKS];
        self.types.live = snap.type_mem.clone();
        self.live_cab_ir = snap.cab_ir.clone();
        self.live_cab_ir_name = snap.cab_ir_name.clone();
        self.live_cab1_ir_long = snap.cab1_ir_long;
        self.live_cab1_ac200_slot = snap.cab1_ac200_slot;
        self.live_nam = snap.nam.clone();
    }

    /// Plays `snap` on the pedal's live preset without saving it to the hardware slot.
    /// When `hw` is provided (from `0x73`), only differing FX order/enable/model/params are sent,
    /// avoiding a 90-message USB-MIDI burst while still updating every modified parameter cleanly.
    fn send_snapshot_live_diff(&mut self, snap: &SavedSnapshot, hw: Option<&TonexFxState>) {
        if self.is_browsing_other_setlist() {
            return;
        }
        let out_modes = self.pedal_fw().out_modes();
        let eq_per_block = self.eq_per_block();
        let mut fx = snap.fx;
        fx[FX_NAM1].p[0] = snap.gain;
        fx[FX_EQ].p[0] = snap.bass;
        fx[FX_EQ].p[1] = snap.mid;
        fx[FX_EQ].p[2] = snap.treble;
        // Send FX chain order/enable/model/params first so scalar CCs and per-block extensions
        // land on the exact final models cleanly.
        self.push_fx_chain_diff_to_device(snap.chain_order, fx, hw);
        if let Some(dev) = self.device.as_mut() {
            let _ = dev.set_param(CC_GAIN, snap.gain);
            let _ = dev.set_param(CC_BASS, snap.bass);
            let _ = dev.set_param(CC_MID, snap.mid);
            let _ = dev.set_param(CC_TREBLE, snap.treble);
            let _ = dev.set_param(CC_COLOR, snap.color_idx & 7);
            for (p, v) in tonex_out::live_params(snap.route_mode, out_modes) {
                let _ = dev.set_param(p, v);
            }
            if !self.vol_follow_knob {
                let _ = dev.set_param(CC_VOLUME, snap.volume);
            }
            if hw.is_none_or(|h| h.split != snap.split || h.lanes != snap.block_lane) {
                let _ = dev.set_split_cfg(&snap.split, &snap.block_lane);
            }
            if hw.is_none_or(|h| h.cab_mics[0] != snap.cab_mics[0]) {
                let _ = dev.set_cab_mic(0, &snap.cab_mics[0]);
            }
            if hw.is_none_or(|h| h.cab_mics[1] != snap.cab_mics[1]) {
                let _ = dev.set_cab_mic(1, &snap.cab_mics[1]);
            }
            if hw.is_none_or(|h| {
                h.eq_ext.is_none()
                    || !eq_ext_set_from_fx_state(h, &snap.eq_ext).same_sound(&snap.eq_ext, &h.blocks, &snap.fx)
            }) {
                Self::send_eq_ext_set(dev, 0x7F, &snap.eq_ext, eq_per_block, &snap.chain_order, &snap.fx);
            }
            if hw.is_none_or(|h| h.fx_tone != Some(snap.fx_tone)) {
                let _ = dev.set_fx_tone(0x7F, &snap.fx_tone);
            }
            if hw.is_none_or(|h| h.mtap != Some(snap.mtap)) {
                let _ = dev.set_mtap(0x7F, &snap.mtap);
            }
            if self.fw_ver.is_none_or(|v| v >= pod_midi::tonex::DYNEQ_FW)
                && hw.is_none_or(|h| h.dyneq.is_none_or(|d| !d.same_sound(&snap.dyneq, &h.blocks, &snap.fx)))
            {
                let _ = dev.set_dyneq_set(0x7F, &snap.dyneq, self.fw_ver.is_none_or(|v| v >= pod_midi::tonex::DYNEQ_BLOCK_FW), &snap.chain_order, &snap.fx);
            }
            if self.fw_ver.is_none_or(|v| v >= pod_midi::tonex::NAM_CAL_FW) {
                if hw.is_none_or(|h| h.nam_cal != Some(snap.nam_cal)) {
                    let _ = dev.set_nam_cal(0x7F, &snap.nam_cal);
                }
                if hw.is_none_or(|h| h.eq_cut_ext.as_ref() != Some(&snap.eq_cut_ext)) {
                    for b in 0..FX_NUM_BLOCKS {
                        if b == FX_EQ || !fx_is_assignable(b) {
                            continue;
                        }
                        let c = snap.eq_cut_ext.get(b as u8);
                        let hw_c = hw.and_then(|h| h.eq_cut_ext.as_ref()).map(|e| e.get(b as u8));
                        if hw_c != Some(c) {
                            let _ = dev.set_eq_block_cut(0x7F, b as u8, c.lo_cc, c.hi_cc, c.lo_slope, c.hi_slope);
                        }
                    }
                }
            }
            if self.fw_ver.is_none_or(|v| v >= (1, 4, 0)) {
                let _ = dev.set_v16_preset_flags(None, snap.v16_extras.flags);
                let _ = dev.set_v16_looper_pos(None, snap.v16_extras.looper_pos);
                for b in 0..FX_NUM_BLOCKS {
                    let _ = dev.set_v16_fx_out_vol(None, b as u8, snap.v16_extras.fx_out_vol[b]);
                    if fx_is_assignable(b) {
                        let _ = dev.set_v16_fx_ext_p(None, b as u8, snap.v16_extras.fx_ext_p[b]);
                    }
                }
                if self.fw_ver.is_none_or(|v| v >= (1, 4, 4)) {
                    let _ = dev.set_v16_env_trig(None, &snap.v16_extras.env_trig);
                }
            }
            let resolved_knobs = snap.knob_mode.resolve(snap.knobs, self.global_knobs);
            let knob_wire = resolved_knobs.to_wire();
            if hw.is_none_or(|h| h.knobs != Some(knob_wire)) {
                let _ = dev.set_knob_map(0x7F, &knob_wire);
            }
            if self.fw_ver.is_some_and(|v| v.0 != 2 && v >= pod_midi::tonex::EXT_CTRL_FW) {
                let _ = dev.set_ext_ctrl(None, resolved_knobs.ext_ctrl);
            }
            if self.fw_ver.is_some_and(|v| v.0 != 2 && v >= pod_midi::tonex::PEDAL_FS_FW) {
                let _ = dev.set_pedal_fs(None, &snap.v16_extras.pedal_fs);
            }
        }
        self.send_live_scenes_if_needed(snap);
        // Last: a Time / Rate the chain sent frees that block on the pedal, the divisions put it back.
        if self.pedal_fw().tempo() {
            let mut pushed_filter_fallback = false;
            if !self.pedal_fw().filter_tempo() {
                let sdram = self.sdram_delay_supported();
                for blk in 0..FX_NUM_BLOCKS {
                    if !matches!(
                        tempo::tempo_kind(blk, snap.fx[blk].model),
                        Some((tempo::TempoKind::Filter, _))
                    ) {
                        continue;
                    }
                    if let Some(p0) = tempo::block_p0(blk, snap.fx[blk].model, snap.tempo.get(blk), self.bpm, sdram) {
                        self.fx[blk].p[0] = p0;
                        if snap.fx[blk].p[0] != p0
                            || hw.is_none_or(|h| h.blocks[blk].p[0] != p0 || h.blocks[blk].model != snap.fx[blk].model)
                        {
                            if let Some(dev) = self.device.as_mut() {
                                let _ = dev.set_fx_param(blk as u8, 0, p0);
                                pushed_filter_fallback = true;
                            }
                        }
                    }
                }
            }
            if pushed_filter_fallback || hw.is_none_or(|h| h.tempo.map(|t| t.cfg) != Some(snap.tempo)) {
                if let Some(dev) = self.device.as_mut() {
                    let _ = dev.set_tempo_sync(0x7F, &snap.tempo);
                }
            }
        } else {
            self.apply_tempo(false);
        }
        self.put_live_type_mem(&snap.type_mem);
        if let Some(dev) = self.device.as_mut() {
            let _ = dev.flow_barrier();
        }
    }

    /// Toggles visibility of a workspace panel (`openrig_core::ui_prefs`), used by keyboard/MIDI bindings.
    pub fn toggle_panel(&self, key: &str) {
        let visible = openrig_core::widgets::panel_visible(&self.ctx, key);
        openrig_core::ui_prefs::set_panel_folded(&self.ctx, key, visible);
        self.ctx.request_repaint();
    }

    /// Effective Auto-Level Match setting for the currently selected preset.
    #[allow(dead_code)]
    pub fn preset_auto_level_nam(&self) -> bool {
        self.current_preset().auto_level_nam.unwrap_or(self.auto_level_nam)
    }

    pub fn looper_cmd(&mut self, op: u8, a: u8, b: u8) {
        if let Some(dev) = self.device.as_mut() {
            let _ = dev.looper_cmd(op, a, b);
        }
    }

    /// Firmware v1.3.40 taps and clears a given loop (or all of them, [`ALL_LOOPS`]) in one
    /// command; older firmware gets "select it" first, then the command on the selected loop.
    fn looper_has_loop_ops(&self) -> bool {
        self.fw_ver.is_some_and(|v| v >= (1, 3, 40))
    }

    /// Selects loop `i` and taps the stomp on it (a key, a MIDI button or the looper card). With
    /// [`ALL_LOOPS`]: stops every loop, or starts them all again.
    pub fn looper_tap(&mut self, i: u8) {
        let i = i.min(ALL_LOOPS);
        if self.looper_has_loop_ops() {
            self.looper_cmd(LOOPER_TAP, i, 0);
        } else if i == ALL_LOOPS {
            let playing = self.looper_loops.iter().any(|l| l.0 == 1 || l.0 == 2);
            self.looper_cmd(if playing { LOOPER_STOP_ALL } else { LOOPER_PRESS }, 0, 0);
        } else {
            self.looper_cmd(LOOPER_SELECT, i, 0);
            self.looper_cmd(LOOPER_PRESS, 0, 0);
        }
    }

    pub fn looper_stop(&mut self, i: u8) {
        let i = i.min(ALL_LOOPS);
        if i == ALL_LOOPS && !self.looper_has_loop_ops() {
            self.looper_cmd(LOOPER_STOP_ALL, 0, 0);
        } else {
            self.looper_cmd(LOOPER_STOP_ONE, i, 0);
        }
    }

    /// Each loop has its own Bass / Mid / Treble (Firmware v1.3.41+).
    pub fn looper_has_tone(&self) -> bool {
        self.connected_fw_from((1, 3, 41))
    }

    /// Extended Cycle indicator mode 4, the preset's colour on ALT (firmware v1.3.46+; offline: offered).
    pub fn ext_preset_alt_supported(&self) -> bool {
        self.fw_ver.is_none_or(|v| v >= tonex::EXT_PRESET_ALT_FW)
    }

    /// Looper reverse / half speed (firmware v1.3.46+).
    pub fn looper_has_modes(&self) -> bool {
        self.connected_fw_from(tonex::LOOP_MODES_FW)
    }

    /// Loop `i` (or all, [`ALL_LOOPS`]) plays backwards (`half` false) or at half speed (`half`
    /// true): `on` = Some(on / off), None = flip (all loops: on unless every loop has it). Shown at
    /// once; the pedal's next state report confirms it.
    pub fn looper_set_mode(&mut self, i: u8, half: bool, on: Option<bool>) {
        if !self.looper_has_modes() {
            return;
        }
        let i = i.min(ALL_LOOPS);
        let bit = if half { tonex::LOOP_MODE_HALF } else { tonex::LOOP_MODE_REVERSE };
        let on = on.unwrap_or_else(|| !tonex::loop_mode_on(&self.led_state(), i, bit).unwrap_or(false));
        let op = if half { tonex::LOOPER_HALF } else { tonex::LOOPER_REVERSE };
        self.looper_cmd(op, i, on as u8);
        let modes = self.looper_modes.get_or_insert([0; 3]);
        for (k, m) in modes.iter_mut().enumerate() {
            if i == ALL_LOOPS || k == i as usize {
                if on { *m |= bit } else { *m &= !bit }
            }
        }
    }

    /// Loop `i`'s (or every loop's, [`ALL_LOOPS`]) tone `band` 0..2 = Bass / Mid / Treble.
    pub fn looper_set_tone(&mut self, i: u8, band: u8, value: u8) {
        if band < 3 && self.looper_has_tone() {
            self.looper_cmd(LOOPER_TONE_BASS + band, i.min(ALL_LOOPS), value & 0x7F);
        }
    }

    pub fn looper_clear(&mut self, i: u8) {
        let i = i.min(ALL_LOOPS);
        if self.looper_has_loop_ops() {
            self.looper_cmd(LOOPER_CLEAR_LOOP, i, 0);
            return;
        }
        let back = self.looper_sel.min(2);
        let loops: Vec<u8> = if i == ALL_LOOPS { vec![0, 1, 2] } else { vec![i] };
        for l in loops {
            self.looper_cmd(LOOPER_SELECT, l, 0);
            self.looper_cmd(LOOPER_CLEAR_SELECTED, 0, 0);
        }
        if i == ALL_LOOPS {
            self.looper_cmd(LOOPER_SELECT, back, 0);
        }
    }

    /// Whether a capture or IR is still on its way to the pedal (the TONE3000 list's spinner).
    pub fn sending_to_pedal(&self) -> bool {
        self.device.as_ref().is_some_and(|d| d.is_sending())
    }

    /// The file a preset holds in NAM `unit` (or Cab `unit` when `ir`), as it was loaded: the
    /// live (maybe unsaved) one for the preset that's playing.
    pub fn file_in(&self, slot: usize, unit: u8, ir: bool) -> Option<&str> {
        if slot == self.active_slot as usize {
            let u = (unit & 1) as usize;
            return if ir { self.live_cab_ir[u].as_deref() } else { self.live_nam[u].path.as_deref() };
        }
        let p = self.presets().get(slot)?;
        match (ir, unit & 1) {
            (false, 0) => p.capture_path.as_deref(),
            (false, _) => p.nam2_capture_path.as_deref(),
            (true, 0) => p.cab1_ir_path.as_deref(),
            (true, _) => p.cab2_ir_path.as_deref(),
        }
    }

    /// True offline or when connected to OpenRig firmware v1.4.0+ (controls UI visibility).
    pub fn supports_v16(&self) -> bool {
        self.fw_ver.is_none_or(|v| v >= (1, 4, 0))
    }

    /// The pedal's UAC2 capture carries the dry guitar DI on input 3 (TONEX Pedal).
    pub fn has_usb_di(&self) -> bool {
        self.pedal_session.has_feature(pod_midi::tonex_proto::FEATURE_USB_DI)
    }

    /// True offline or when connected to firmware with the Harmonizer's second voice (v1.4.45+).
    pub fn supports_harmony2(&self) -> bool {
        self.pedal_fw().harmony2()
    }

    /// True offline or when connected to firmware with LFO Auto-Filter tempo sync (v1.4.45+).
    pub fn filter_tempo_supported(&self) -> bool {
        self.pedal_fw().filter_tempo()
    }

    /// True offline or when connected to firmware with separate global L/R analog output levels (v1.4.45+).
    pub fn supports_out_lr_levels(&self) -> bool {
        self.pedal_fw().out_lr_levels()
    }

    /// Enables or disables separate global Left/Right analog output levels without dirtying the active preset.
    #[allow(dead_code)]
    pub fn set_out_lr_split(&mut self, on: bool) {
        self.apply(TonexIntent::SetCc {
            cc: tonex_out::PARAM_OUT_LR_SPLIT,
            value: if on { 127 } else { 0 },
        });
    }

    /// Sets the global Left analog output level (`0..=127`, `96` = `0.0 dB`) without dirtying the active preset.
    #[allow(dead_code)]
    pub fn set_out_level_l(&mut self, cc: u8) {
        self.apply(TonexIntent::SetCc {
            cc: tonex_out::PARAM_OUT_LEVEL_L,
            value: cc.min(127),
        });
    }

    /// Sets the global Right analog output level (`0..=127`, `96` = `0.0 dB`) without dirtying the active preset.
    #[allow(dead_code)]
    pub fn set_out_level_r(&mut self, cc: u8) {
        self.apply(TonexIntent::SetCc {
            cc: tonex_out::PARAM_OUT_LEVEL_R,
            value: cc.min(127),
        });
    }

    /// True when connected to OpenRig firmware v1.4.0+, or to a pedal that hasn't said yet what it
    /// runs (gates hardware SysEx sends/jobs).
    pub fn hw_supports_v16(&self) -> bool {
        self.connected_fw_from((1, 4, 0))
    }

    /// Firmware protocol check only: true when connected to OpenRig firmware v1.4.32+ (reassignable
    /// EXT CONTROL SysEx `0x6B 0x0B`). Does NOT check board hardware; UI callers must gate on
    /// [`Self::has_ext_ctrl_jack`] as well.
    pub fn has_ext_ctrl_fw(&self) -> bool {
        self.fw_ver.is_some_and(|v| v.0 != 2 && v >= pod_midi::tonex::EXT_CTRL_FW)
    }

    /// True offline or when connected to OpenRig firmware v1.4.32+ (reassignable EXT CONTROL).
    /// Firmware-only check; UI callers must gate on [`Self::has_ext_ctrl_jack`].
    pub fn supports_ext_ctrl(&self) -> bool {
        self.fw_ver.is_none_or(|v| v.0 != 2 && v >= pod_midi::tonex::EXT_CTRL_FW)
    }

    /// Firmware protocol check only: true when connected to OpenRig firmware v1.4.39+ (per-preset
    /// Stomp Mode FS A/B/C SysEx `0x6B 0x0D`). UI callers must gate on [`Self::has_pedal_footswitches`].
    pub fn has_pedal_fs_fw(&self) -> bool {
        self.fw_ver.is_some_and(|v| v.0 != 2 && v >= pod_midi::tonex::PEDAL_FS_FW)
    }

    /// True offline or when connected to OpenRig firmware v1.4.39+ (per-preset Stomp Mode FS A/B/C).
    /// Firmware-only check; UI callers must gate on [`Self::has_pedal_footswitches`].
    pub fn supports_pedal_fs(&self) -> bool {
        self.fw_ver.is_none_or(|v| v.0 != 2 && v >= pod_midi::tonex::PEDAL_FS_FW)
    }

    /// True offline or when connected to OpenRig firmware v1.4.3+.
    pub fn supports_v143(&self) -> bool {
        self.fw_ver.is_none_or(|v| v >= (1, 4, 3))
    }

    /// True offline or when connected to OpenRig firmware v1.4.4+.
    pub fn supports_v144(&self) -> bool {
        self.fw_ver.is_none_or(|v| v >= (1, 4, 4))
    }

    /// True offline or when connected to OpenRig firmware v1.4.8+.
    pub fn supports_v148(&self) -> bool {
        self.fw_ver.is_none_or(|v| v >= (1, 4, 8))
    }

    /// True offline or when connected to OpenRig firmware v1.4.11+.
    pub fn supports_v1411(&self) -> bool {
        self.fw_ver.is_none_or(|v| v >= (1, 4, 11))
    }

    /// True offline or when connected to OpenRig firmware v1.4.15+.
    pub fn supports_v1415(&self) -> bool {
        self.fw_ver.is_none_or(|v| v >= V1415_FW)
    }

    /// True offline or once the connected pedal confirms `V16_SUB_FS_OPTS` (`0x09`) support.
    pub fn supports_fs_opts(&self) -> bool {
        self.fw_ver.is_none() || self.fs_opts_supported
    }

    /// True offline or when connected to OpenRig firmware v1.4.41+ (EXT CONTROL single/dual footswitches).
    pub fn supports_ext_fs(&self) -> bool {
        self.fw_ver.is_none_or(|v| v.0 != 2 && v >= pod_midi::tonex::EXT_FS_FW)
    }

    /// True while awaiting an initial `0x53 0x0A` reply after connecting.
    pub fn audio_mode_probing(&self) -> bool {
        self.audio_mode.is_none()
            && (self.audio_mode_probe_next.is_some()
                || (self.is_connected() && self.fw_ver.is_none()))
    }

    fn poll_audio_mode_probe(&mut self, now: Instant) {
        if let Some(next_at) = self.audio_mode_probe_next {
            if self.audio_mode.is_none() && now >= next_at {
                if self.audio_mode_probe_retries > 0 {
                    self.audio_mode_probe_retries -= 1;
                    self.audio_mode_probe_next = Some(now + Duration::from_secs(1));
                    if let Some(dev) = self.device.as_mut() {
                        let _ = dev.get_v16_audio_mode();
                    }
                } else {
                    self.audio_mode_probe_next = None;
                }
            }
        }
    }

    /// True while a live DSP audio mode switch is awaiting pedal acknowledgement.
    pub fn audio_mode_switching(&self) -> bool {
        self.audio_mode_switch_pending.is_some()
    }

    /// True when the Audio mode chips in Output can accept a switch right now.
    pub fn audio_mode_can_switch(&self) -> bool {
        self.audio_mode.is_some_and(|r| r.can_switch())
            && !self.audio_mode_switching()
            && self.board_confirmed != Some(false)
            && !self.job_has_pedal()
            && (self.device.is_some() || self.demo_connected)
    }

    /// True offline or when connected to OpenRig firmware with Stereo Expanders & Attack Doubler.
    pub fn supports_stereo_expanders(&self) -> bool {
        self.fw_ver.is_none_or(|v| v >= pod_midi::tonex::STEREO_EXPANDERS_FW)
    }

    /// True offline or when connected to OpenRig firmware with Ring Modulator (`FILTER/5`).
    pub fn supports_ring_mod(&self) -> bool {
        self.fw_ver.is_none_or(|v| v >= pod_midi::tonex::RING_MOD_FW)
    }

    /// Effective Delay Kill Dry state for block `blk` (per-block override on FW v1.4.8+, else global).
    pub fn delay_kill_dry_for(&self, blk: usize) -> bool {
        if !self.supports_v148() {
            return self.fx_tone.dly_kill_dry();
        }
        let p0 = self.v16_extras.fx_ext_p.get(blk).map_or(0, |p| p[0]);
        resolve_delay_kill_dry(&self.fx_tone, p0)
    }

    /// Effective Delay Kill Dry state from the first `FX_DELAY`-category block in `chain_order`.
    pub fn effective_delay_kill_dry(&self) -> bool {
        if !self.supports_v148() {
            return self.fx_tone.dly_kill_dry();
        }
        for &b in &self.chain_order {
            let b = usize::from(b);
            if b < FX_NUM_BLOCKS && fx_effective_block(b, self.fx[b].model) == FX_DELAY {
                return self.delay_kill_dry_for(b);
            }
        }
        self.fx_tone.dly_kill_dry()
    }

    /// The currently selected chain block id (or `FX_DRIVE` if no block is selected).
    pub fn selected_block_or_drive(&self) -> u8 {
        match self.selected_node {
            TonexSelection::Block(b) if b < FX_NUM_BLOCKS => b as u8,
            _ => FX_DRIVE as u8,
        }
    }

    /// True when the active slot's saved baseline stores raw `0` for `fx_out_vol[blk]`.
    pub fn baseline_v16_out_vol_is_zero(&self, blk: usize) -> bool {
        self.baseline
            .as_ref()
            .is_some_and(|b| b.slot == self.active_slot && b.v16_extras.fx_out_vol.get(blk) == Some(&0))
    }

    /// True when the active slot's saved baseline stores raw `0` for `fx_ext_p[blk][idx]`.
    pub fn baseline_v16_ext_p_is_zero(&self, blk: usize, idx: usize) -> bool {
        self.baseline.as_ref().is_some_and(|b| {
            b.slot == self.active_slot
                && b.v16_extras.fx_ext_p.get(blk).and_then(|r| r.get(idx)) == Some(&0)
        })
    }

    pub fn apply_v16_event(&mut self, event: TonexEvent) {
        let was_dirty = self.is_dirty();
        let suppress = self.suppress_hw_readback();
        let save_suppressed_for =
            |s: &Self, slot: u8| s.v16_save_suppress_until.is_some_and(|(saved, _)| saved == slot);
        let other = self.pedal_plays_another_setlist();
        let active_slot = self.active_slot;
        let active_idx = self.clamp_slot(active_slot) as usize;
        let has_draft = |s: &Self, idx: usize| s.unsaved_drafts.get(idx).is_some_and(Option::is_some);
        let allow_live = |s: &Self, slot: u8, idx: usize| {
            slot == active_slot
                && !suppress
                && !save_suppressed_for(s, slot)
                && !was_dirty
                && s.draft_replayed_slot != Some(slot)
                && !has_draft(s, idx)
        };
        let allow_bulk_live = |s: &Self, slot: u8, idx: usize| {
            slot == active_slot
                && !save_suppressed_for(s, slot)
                && !was_dirty
                && s.draft_replayed_slot != Some(slot)
                && !has_draft(s, idx)
        };
        let can_write_pc = |s: &Self, slot: u8, idx: usize, prev_stored: Option<TonexV16PresetExtras>| {
            let slot_differs_from_pc = prev_stored.is_some_and(|st| {
                s.setlists
                    .get(s.active_setlist)
                    .and_then(|sl| sl.slots.get(idx))
                    .is_some_and(|p| !v16_extras_same_sound(&st, &p.v16_extras, &p.fx, &p.fx))
            });
            if slot == active_slot {
                !has_draft(s, idx)
                    && !was_dirty
                    && !save_suppressed_for(s, slot)
                    && s.draft_replayed_slot != Some(slot)
                    && !slot_differs_from_pc
                    && s.slot_sync_state() != SlotSyncState::PedalDiffersFromPc
            } else {
                !has_draft(s, idx) && !slot_differs_from_pc
            }
        };
        let prev_stored_extras = |s: &Self, idx: usize| {
            s.pedal_stored.get(idx).and_then(Option::as_ref).map(|st| st.v16_extras)
        };
        match event {
            TonexEvent::V16PresetFlags { target, flags } => {
                if other {
                    return;
                }
                if let Some(slot) = target {
                    let idx = self.clamp_slot(slot) as usize;
                    if save_suppressed_for(self, slot) {
                        return;
                    }
                    let prev_stored = prev_stored_extras(self, idx);
                    let write_pc = can_write_pc(self, slot, idx, prev_stored);
                    let write_live = allow_live(self, slot, idx);
                    if let Some(stored) = self.pedal_stored.get_mut(idx).and_then(Option::as_mut) {
                        stored.v16_extras.flags = flags;
                    }
                    if write_pc {
                        if let Some(p) = self.setlists.get_mut(self.active_setlist).and_then(|sl| sl.slots.get_mut(idx)) {
                            p.v16_extras.flags = flags;
                        }
                    }
                    if write_live {
                        self.v16_extras.flags = flags;
                        if let Some(b) = self.baseline.as_mut().filter(|b| b.slot == slot) {
                            b.v16_extras.flags = flags;
                        }
                    }
                } else if allow_live(self, active_slot, active_idx) {
                    self.v16_extras.flags = flags;
                }
            }
            TonexEvent::V16FxOutVol { target, fx_out_vol } => {
                if other {
                    return;
                }
                if let Some(slot) = target {
                    let idx = self.clamp_slot(slot) as usize;
                    if save_suppressed_for(self, slot) {
                        return;
                    }
                    let prev_stored = prev_stored_extras(self, idx);
                    let write_pc = can_write_pc(self, slot, idx, prev_stored);
                    let write_live = allow_live(self, slot, idx);
                    if let Some(stored) = self.pedal_stored.get_mut(idx).and_then(Option::as_mut) {
                        stored.v16_extras.fx_out_vol = fx_out_vol;
                    }
                    if write_pc {
                        if let Some(p) = self.setlists.get_mut(self.active_setlist).and_then(|sl| sl.slots.get_mut(idx)) {
                            p.v16_extras.fx_out_vol = fx_out_vol;
                        }
                    }
                    if write_live {
                        self.v16_extras.fx_out_vol = fx_out_vol;
                        if let Some(b) = self.baseline.as_mut().filter(|b| b.slot == slot) {
                            b.v16_extras.fx_out_vol = fx_out_vol;
                        }
                    }
                } else if !suppress
                    && !save_suppressed_for(self, active_slot)
                    && self.draft_replayed_slot != Some(active_slot)
                    && !has_draft(self, active_idx)
                {
                    // Also with unsaved edits: a mapped controller sends one of these per move (FW v1.4.15).
                    self.v16_extras.fx_out_vol = fx_out_vol;
                }
            }
            TonexEvent::V16FxExtP { target, blk, params } => {
                if other {
                    return;
                }
                let b = blk as usize;
                if b < FX_NUM_BLOCKS {
                    if let Some(slot) = target {
                        let idx = self.clamp_slot(slot) as usize;
                        if save_suppressed_for(self, slot) {
                            return;
                        }
                        let prev_stored = prev_stored_extras(self, idx);
                        let write_pc = can_write_pc(self, slot, idx, prev_stored);
                        let write_live = allow_live(self, slot, idx);
                        if let Some(stored) = self.pedal_stored.get_mut(idx).and_then(Option::as_mut) {
                            stored.v16_extras.fx_ext_p[b] = params;
                        }
                        if write_pc {
                            if let Some(p) = self.setlists.get_mut(self.active_setlist).and_then(|sl| sl.slots.get_mut(idx)) {
                                p.v16_extras.fx_ext_p[b] = params;
                            }
                        }
                        if write_live {
                            self.v16_extras.fx_ext_p[b] = params;
                            if let Some(base) = self.baseline.as_mut().filter(|base| base.slot == slot) {
                                base.v16_extras.fx_ext_p[b] = params;
                            }
                        }
                    } else if !suppress && !save_suppressed_for(self, active_slot) {
                        self.v16_extras.fx_ext_p[b] = params;
                    }
                }
            }
            TonexEvent::V16LooperPos { target, pos } => {
                if other {
                    return;
                }
                if let Some(slot) = target {
                    let idx = self.clamp_slot(slot) as usize;
                    if save_suppressed_for(self, slot) {
                        return;
                    }
                    let prev_stored = prev_stored_extras(self, idx);
                    let write_pc = can_write_pc(self, slot, idx, prev_stored);
                    let write_live = allow_live(self, slot, idx);
                    if let Some(stored) = self.pedal_stored.get_mut(idx).and_then(Option::as_mut) {
                        stored.v16_extras.looper_pos = pos;
                    }
                    if write_pc {
                        if let Some(p) = self.setlists.get_mut(self.active_setlist).and_then(|sl| sl.slots.get_mut(idx)) {
                            p.v16_extras.looper_pos = pos;
                        }
                    }
                    if write_live {
                        self.v16_extras.looper_pos = pos;
                        if let Some(b) = self.baseline.as_mut().filter(|b| b.slot == slot) {
                            b.v16_extras.looper_pos = pos;
                        }
                    }
                } else if allow_live(self, active_slot, active_idx) {
                    self.v16_extras.looper_pos = pos;
                }
            }
            TonexEvent::V16FsModeCfg(cfg) => {
                self.fs_mode_cfg = cfg;
            }
            TonexEvent::V16FsHoldCfg(cfg) => {
                self.fs_hold_cfg = cfg;
            }
            TonexEvent::V16FsOptsCfg(cfg) => {
                self.fs_opts_cfg = cfg.sanitized();
                self.fs_opts_supported = true;
                self.fs_opts_probe_next = None;
                self.fs_opts_probe_retries = 0;
            }
            TonexEvent::V16AudioMode(report) => {
                self.audio_mode = Some(report);
                self.audio_mode_probe_next = None;
                self.audio_mode_probe_retries = 0;
                self.audio_mode_switch_pending = None;
                if report.saved == Some(3) {
                    self.error = Some(
                        "Switched audio mode, but couldn't save it to the pedal's flash. It will stay active until power-off.".into(),
                    );
                } else if self.error.as_deref().is_some_and(|e| e.contains("audio mode")) {
                    self.error = None;
                }
            }
            TonexEvent::V16BulkExtras { target, extras } => {
                if other {
                    return;
                }
                if let Some(slot) = target {
                    let idx = self.clamp_slot(slot) as usize;
                    if save_suppressed_for(self, slot) {
                        return;
                    }
                    let prev_stored = prev_stored_extras(self, idx);
                    let write_pc = can_write_pc(self, slot, idx, prev_stored);
                    let write_live = allow_bulk_live(self, slot, idx);
                    if let Some(stored) = self.pedal_stored.get_mut(idx).and_then(Option::as_mut) {
                        let kept = stored.v16_extras.pedal_fs;
                        stored.v16_extras = TonexV16PresetExtras { pedal_fs: kept, ..extras };
                    }
                    if write_pc {
                        if let Some(p) = self.setlists.get_mut(self.active_setlist).and_then(|sl| sl.slots.get_mut(idx)) {
                            let kept = p.v16_extras.pedal_fs;
                            p.v16_extras = TonexV16PresetExtras { pedal_fs: kept, ..extras };
                        }
                    }
                    if write_live {
                        let kept = self.v16_extras.pedal_fs;
                        self.v16_extras = TonexV16PresetExtras { pedal_fs: kept, ..extras };
                        if let Some(b) = self.baseline.as_mut().filter(|b| b.slot == slot) {
                            let kept_b = b.v16_extras.pedal_fs;
                            b.v16_extras = TonexV16PresetExtras { pedal_fs: kept_b, ..extras };
                        }
                    }
                } else if allow_live(self, active_slot, active_idx) {
                    let kept = self.v16_extras.pedal_fs;
                    self.v16_extras = TonexV16PresetExtras { pedal_fs: kept, ..extras };
                }
            }
            TonexEvent::V16EnvTrig { target, cfg } => {
                if other {
                    return;
                }
                if let Some(slot) = target {
                    let idx = self.clamp_slot(slot) as usize;
                    if save_suppressed_for(self, slot) {
                        return;
                    }
                    let prev_stored = prev_stored_extras(self, idx);
                    let write_pc = can_write_pc(self, slot, idx, prev_stored);
                    let write_live = allow_live(self, slot, idx);
                    if let Some(stored) = self.pedal_stored.get_mut(idx).and_then(Option::as_mut) {
                        stored.v16_extras.env_trig = cfg;
                    }
                    if write_pc {
                        if let Some(p) = self.setlists.get_mut(self.active_setlist).and_then(|sl| sl.slots.get_mut(idx)) {
                            p.v16_extras.env_trig = cfg;
                        }
                    }
                    if write_live {
                        self.v16_extras.env_trig = cfg;
                        if let Some(b) = self.baseline.as_mut().filter(|b| b.slot == slot) {
                            b.v16_extras.env_trig = cfg;
                        }
                    }
                } else if allow_live(self, active_slot, active_idx) {
                    self.v16_extras.env_trig = cfg;
                }
            }
            TonexEvent::V16ExtCtrl { target, ext_ctrl } => {
                if other {
                    return;
                }
                if let Some(slot) = target {
                    let idx = self.clamp_slot(slot) as usize;
                    if save_suppressed_for(self, slot) {
                        return;
                    }
                    let stored_is_global = self
                        .pedal_stored
                        .get(idx)
                        .and_then(Option::as_ref)
                        .is_some_and(|st| st.knob_mode == KnobMode::Global);
                    let pc_is_global = self
                        .setlists
                        .get(self.active_setlist)
                        .and_then(|sl| sl.slots.get(idx))
                        .is_some_and(|p| p.knob_mode() == KnobMode::Global);
                    let prev_stored_ec = self.pedal_stored.get(idx).and_then(Option::as_ref).map(|st| st.knobs.ext_ctrl);
                    let slot_ec_differs = prev_stored_ec.is_some_and(|st_ec| {
                        self.setlists
                            .get(self.active_setlist)
                            .and_then(|sl| sl.slots.get(idx))
                            .is_some_and(|p| p.knobs.ext_ctrl != st_ec)
                    });
                    let write_pc = !pc_is_global
                        && !has_draft(self, idx)
                        && !slot_ec_differs
                        && (slot != active_slot
                            || (!was_dirty
                                && self.slot_sync_state() != SlotSyncState::PedalDiffersFromPc));
                    let write_live = slot == active_slot
                        && self.knob_mode != KnobMode::Global
                        && !was_dirty
                        && !has_draft(self, idx);
                    if !stored_is_global {
                        if let Some(stored) = self.pedal_stored.get_mut(idx).and_then(Option::as_mut) {
                            stored.knobs.ext_ctrl = ext_ctrl;
                            if ext_ctrl.is_some() && stored.knob_mode == KnobMode::Factory {
                                stored.knob_mode = KnobMode::Custom;
                            }
                        }
                    }
                    if write_pc {
                        if let Some(p) = self.setlists.get_mut(self.active_setlist).and_then(|sl| sl.slots.get_mut(idx)) {
                            p.knobs.ext_ctrl = ext_ctrl;
                            if ext_ctrl.is_some() && p.knob_mode.is_none_or(|m| m == KnobMode::Factory) {
                                p.knob_mode = Some(KnobMode::Custom);
                            }
                        }
                    }
                    if write_live {
                        self.knobs.ext_ctrl = ext_ctrl;
                        if ext_ctrl.is_some() && self.knob_mode == KnobMode::Factory {
                            self.knob_mode = KnobMode::Custom;
                        }
                        if let Some(b) = self.baseline.as_mut().filter(|b| b.slot == slot && b.knob_mode != KnobMode::Global) {
                            b.knobs.ext_ctrl = ext_ctrl;
                            if ext_ctrl.is_some() && b.knob_mode == KnobMode::Factory {
                                b.knob_mode = KnobMode::Custom;
                            }
                        }
                    }
                } else if self.knob_mode != KnobMode::Global
                    && !save_suppressed_for(self, active_slot)
                    && !was_dirty
                    && !has_draft(self, active_idx)
                {
                    self.knobs.ext_ctrl = ext_ctrl;
                    if ext_ctrl.is_some() && self.knob_mode == KnobMode::Factory {
                        self.knob_mode = KnobMode::Custom;
                    }
                }
            }
            TonexEvent::V16PedalFs { target, cfg } => {
                if other {
                    return;
                }
                let clean = cfg.sanitized();
                if let Some(slot) = target {
                    let idx = self.clamp_slot(slot) as usize;
                    if save_suppressed_for(self, slot) {
                        return;
                    }
                    let prev_stored_pfs = self
                        .pedal_stored
                        .get(idx)
                        .and_then(Option::as_ref)
                        .map(|st| st.v16_extras.pedal_fs.sanitized());
                    let slot_pfs_differs = prev_stored_pfs.is_some_and(|st_pfs| {
                        self.setlists
                            .get(self.active_setlist)
                            .and_then(|sl| sl.slots.get(idx))
                            .is_some_and(|p| p.v16_extras.pedal_fs.sanitized() != st_pfs)
                    });
                    let write_pc = !has_draft(self, idx)
                        && !slot_pfs_differs
                        && (slot != active_slot
                            || (!was_dirty
                                && self.slot_sync_state() != SlotSyncState::PedalDiffersFromPc));
                    let write_live = slot == active_slot && !was_dirty && !has_draft(self, idx);
                    if let Some(stored) = self.pedal_stored.get_mut(idx).and_then(Option::as_mut) {
                        stored.v16_extras.pedal_fs = clean;
                    }
                    if write_pc {
                        if let Some(p) = self.setlists.get_mut(self.active_setlist).and_then(|sl| sl.slots.get_mut(idx)) {
                            p.v16_extras.pedal_fs = clean;
                        }
                    }
                    if write_live {
                        self.v16_extras.pedal_fs = clean;
                        if let Some(b) = self.baseline.as_mut().filter(|b| b.slot == slot) {
                            b.v16_extras.pedal_fs = clean;
                        }
                    }
                } else if !suppress
                    && !save_suppressed_for(self, active_slot)
                    && !was_dirty
                    && !has_draft(self, active_idx)
                {
                    self.v16_extras.pedal_fs = clean;
                }
            }
            TonexEvent::V16ScenesMeta { target, count, active, names } => {
                if other {
                    return;
                }
                let save_sup = target
                    .map(|s| save_suppressed_for(self, s))
                    .unwrap_or_else(|| save_suppressed_for(self, active_slot));
                let idx = target.map(|s| self.clamp_slot(s) as usize).unwrap_or(active_idx);
                let draft = has_draft(self, idx);
                self.on_scenes_meta(target, count, active, names, was_dirty, save_sup, draft, suppress);
            }
            TonexEvent::V16SceneSelected { active, count } => {
                let entering = self.baseline.as_ref().is_none_or(|b| b.slot != active_slot);
                if other || (suppress && !entering) {
                    return;
                }
                self.on_scene_selected(active, count);
            }
            TonexEvent::V16ScenePart { target, scene, part, count, active, data } => {
                if other {
                    return;
                }
                let save_sup = target
                    .map(|s| save_suppressed_for(self, s))
                    .unwrap_or_else(|| save_suppressed_for(self, active_slot));
                let idx = target.map(|s| self.clamp_slot(s) as usize).unwrap_or(active_idx);
                let draft = has_draft(self, idx);
                self.on_scene_part(target, scene, part, count, active, data, was_dirty, save_sup, draft);
            }
            TonexEvent::V16SceneSetAck { .. } => {}
            _ => {}
        }
    }

    /// True when the active preset or any stashed setlist draft has unsaved local edits.
    pub fn has_unsaved_changes(&self) -> bool {
        self.is_dirty()
            || self.unsaved_drafts.iter().any(Option::is_some)
            || self.setlist_drafts.values().any(|v| v.iter().any(Option::is_some))
    }

    /// True while a backup, flash op, pedal pull, or auto-push owns the device, or the device handle is absent.
    pub fn is_auto_push_busy(&self) -> bool {
        self.job_has_pedal() || self.pedal_pull.is_some() || self.device.is_none()
    }

    /// Snapshots `target_idx` (including unnamed IR-only presets) and executes the entire RAM push
    /// (file reads, paced MIDI uploads, bounded clone ACK waits) on a background worker thread.
    /// Skips cleanly without discarding edits or undo history if any unsaved drafts exist.
    pub fn push_setlist_to_ram_direct(&mut self, target_idx: usize) -> Result<(), &'static str> {
        if target_idx >= self.setlists.len() {
            return Err("Auto-push skipped: target setlist was not found.");
        }
        if self.has_unsaved_changes() || self.had_unsaved_before_reconnect {
            return Err("Auto-push skipped: unsaved edits in current preset.");
        }
        let snapshot = collect_auto_push_snapshot(&self.setlists[target_idx].slots);
        if self.device.is_none() {
            return Err("Auto-push skipped: pedal is not connected.");
        }
        // Snapshot capabilities and already_hw BEFORE self.device.take(): they are the
        // connected pedal's.
        let caps = self.build_auto_push_caps();
        let Some(dev) = self.device.take() else {
            return Err("Auto-push skipped: pedal is not connected.");
        };
        self.pedal_stored = vec![None; MAX_NUM_SLOTS];
        self.auto_push_job = Some(AutoPushJob::start(
            dev,
            target_idx,
            snapshot,
            caps,
            self.ctx.clone(),
        ));
        Ok(())
    }

    fn build_auto_push_caps(&self) -> AutoPushCaps {
        let max_slots = self.pedal_slot_count();
        let already_hw = (0..MAX_NUM_SLOTS)
            .map(|i| self.slot_is_loaded(i) || self.pedal_stored.get(i).is_some_and(Option::is_some))
            .collect();
        AutoPushCaps {
            max_slots,
            out_modes: self.pedal_fw().out_modes(),
            tempo_fw: self.pedal_fw().tempo(),
            eq_per_block: self.eq_per_block(),
            v16_fw: self.hw_supports_v16(),
            v144_fw: self.connected_fw_from((1, 4, 4)),
            ext_ctrl_fw: self.has_ext_ctrl_fw(),
            pedal_fs_fw: self.has_pedal_fs_fw(),
            scenes_fw: self.has_scenes_fw(),
            ac200_ir_fw: self.pedal_fw().ac200_ir(),
            dyneq_fw: self.fw_ver.is_none_or(|v| v >= pod_midi::tonex::DYNEQ_FW),
            dyneq_block_fw: self.fw_ver.is_none_or(|v| v >= pod_midi::tonex::DYNEQ_BLOCK_FW),
            nam_cal_fw: self.fw_ver.is_none_or(|v| v >= pod_midi::tonex::NAM_CAL_FW),
            global_knobs: self.global_knobs,
            valid_mask: self.valid_mask,
            already_hw,
        }
    }

    fn finish_auto_push_result(&mut self, res: AutoPushResult) {
        let pedal = self.pedal_name();
        for s in res.loaded_slots {
            self.set_slot_loaded(s as usize, true);
        }
        for (s, nm) in res.uploaded_names {
            self.pedal_session.on_capture_uploaded(s, &nm);
        }
        if let Some(err) = res.first_error.as_ref() {
            self.error = Some(err.clone());
        } else if res.rejected_high > 0 {
            self.error = Some(self.skipped_slots(res.rejected_high));
        }
        if res.pushed > 0 && res.first_error.is_none() {
            self.pedal_setlist = PedalSetlist::Known(res.setlist_idx);
        }
        // Only align active editor baseline and send readbacks if the user stayed on that setlist
        // and did not accumulate unsaved edits while the background push ran.
        if self.active_setlist == res.setlist_idx && !self.has_unsaved_changes() {
            let slot = self.clamp_slot(self.active_slot);
            let base = self.preset_snapshot(slot);
            self.set_from_snapshot(&base);
            self.baseline = Some(base);
            self.arm_readback_suppression(500);
            self.save_bank();
            if let Some(dev) = self.device.as_mut() {
                let _ = dev.select_slot(slot);
                let _ = dev.ping();
                let _ = dev.request_fx_state();
                let _ = dev.request_slot_state(slot);
            }
        }
        let persist_note = self.ram_persist_note();
        let sl_name = self
            .setlists
            .get(res.setlist_idx)
            .map(|s| s.name.as_str())
            .unwrap_or("Setlist");
        self.status = Some(format!(
            "Auto-pushed {} preset(s) from \"{sl_name}\" to {pedal}{persist_note}",
            res.pushed
        ));
    }

    fn pump_auto_push(&mut self) {
        let Some(job) = self.auto_push_job.as_ref() else {
            return;
        };
        match job.rx.try_recv() {
            Ok((dev, res)) => {
                self.auto_push_job = None;
                self.device = Some(dev);
                self.finish_auto_push_result(res);
            }
            Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                self.auto_push_job = None;
            }
            Err(std::sync::mpsc::TryRecvError::Empty) => {
                self.ctx.request_repaint_after(Duration::from_millis(20));
            }
        }
    }

    pub fn is_connected(&self) -> bool {
        self.device.is_some() || self.job_has_pedal() || self.demo_connected
    }

    /// True when the active pedal connection uses a Bluetooth LE MIDI transport (Beta).
    pub fn is_ble_transport(&self) -> bool {
        self.device.as_ref().is_some_and(TonexMidi::is_ble_transport)
    }

    /// True when a firmware or pedal transfer job owns `TonexMidi` and switching transports must wait.
    pub fn ble_switch_blocked(&self) -> bool {
        self.job_has_pedal() || self.fw_boot_active
    }

    /// True while USB-C is still running (or has not yet finished) its initial or post-reconnect
    /// probe, or waiting through a deliberate USB re-enumeration pause, so background BLE
    /// auto-attach yields to a plugged-in USB-C cable.
    pub fn usb_auto_connect_pending(&self) -> bool {
        self.ble_pedal_port.is_none()
            && (self.connect_probe.is_some()
                || !self.usb_probe_completed
                || self.probe_paused_until.is_some_and(|until| Instant::now() < until))
    }

    /// A backup, install, pull or push that runs in the background has the pedal now.
    fn job_has_pedal(&self) -> bool {
        self.backup_running() || self.flash_op_running() || self.pedal_pull_job.is_some() || self.auto_push_job.is_some()
    }

    /// The BLE-MIDI pedal link `(link_id, display_name)` currently selected, if any.
    pub fn ble_pedal_port(&self) -> Option<&(String, String)> {
        self.ble_pedal_port.as_ref()
    }

    /// Updates the live OS MIDI port key resolved from the selected BLE-MIDI `Link::id`.
    pub fn set_ble_pedal_resolved_key(&mut self, key: Option<String>) {
        if self.ble_pedal_live_key != key {
            self.ble_pedal_live_key = key;
        }
    }

    /// Updates whether the user-selected BLE-MIDI link is currently connected.
    /// Drops an active BLE session cleanly when the radio link goes away, without falling back
    /// to USB-C or spamming probe errors.
    pub fn set_ble_pedal_link_ready(&mut self, ready: bool) {
        if self.ble_pedal_port.is_none() || self.ble_link_ready == ready {
            return;
        }
        self.ble_link_ready = ready;
        if !ready {
            self.connect_probe = None;
            if self.device.as_ref().is_some_and(TonexMidi::is_ble_transport) {
                self.handle_disconnect();
                if let Some((_, name)) = &self.ble_pedal_port {
                    self.status = Some(format!("Bluetooth MIDI pedal {name} disconnected - waiting to reconnect..."));
                }
            }
        } else {
            self.last_probe = Instant::now() - Duration::from_secs(5);
            self.try_connect();
        }
    }

    /// Switches the pedal link between a BLE-MIDI link `(link_id, display_name)` and USB-C (`None`).
    pub fn set_ble_pedal_port(&mut self, port: Option<(String, String)>) {
        self.set_ble_pedal_port_with_key(port, None);
    }

    /// Switches the pedal link using an already-resolved live OS port key (avoiding a double-open race).
    pub fn set_ble_pedal_port_with_key(
        &mut self,
        port: Option<(String, String)>,
        live_key: Option<String>,
    ) {
        if self.ble_pedal_port == port {
            return;
        }
        if self.ble_switch_blocked() {
            self.status = Some(
                "Wait for the current firmware or pedal transfer to finish before switching transport."
                    .to_string(),
            );
            return;
        }
        self.ble_pedal_port = port;
        self.ble_pedal_live_key = live_key;
        self.ble_link_ready = self.ble_pedal_live_key.is_some();
        self.connect_probe = None;
        self.probe_stuck_reported = false;
        if self.device.is_some() {
            self.handle_disconnect();
        }
        self.status = Some(match &self.ble_pedal_port {
            Some((_, name)) => format!("Connecting to pedal over Bluetooth MIDI: {name}..."),
            None => "Switched pedal transport back to USB-C.".to_string(),
        });
        self.last_probe = Instant::now() - Duration::from_secs(5);
        self.try_connect();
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

    #[cfg(test)]
    pub(crate) fn capture_test_baseline(&mut self, slot: u8) {
        self.baseline = Some(self.preset_snapshot(slot));
    }

    #[cfg(test)]
    pub(crate) fn set_test_block_peak(&mut self, block: usize, peak: f32) {
        self.has_block_peaks = true;
        self.hw_block_peaks[block] = peak;
    }

    /// Live post-block output peak (linear 0..1) for chain block `blk`, when connected to FW
    /// v1.3.59+ that reports per-block meters in SysEx `0x42`. `None` hides the inline bar.
    pub fn block_peak(&self, blk: usize) -> Option<f32> {
        if self.is_connected() && self.has_block_peaks {
            self.hw_block_peaks.get(blk).copied()
        } else {
            None
        }
    }

    /// Tracks whether Step 1 (FastSDP RAM boot) is currently running so USB-MIDI connect probes
    /// stay paused until the newly booted firmware enumerates.
    pub fn set_fw_boot_active(&mut self, active: bool) {
        if self.fw_boot_active && !active {
            // Brief settle cushion after SDP jump before probing the fresh USB-MIDI device.
            self.probe_paused_until = Some(Instant::now() + Duration::from_millis(450));
            self.last_probe = Instant::now() - Duration::from_secs(5);
            self.usb_probe_completed = false;
        }
        self.fw_boot_active = active;
    }

    /// Starts a non-blocking background USB-MIDI connect probe (at most one in flight at a time) for
    /// this window's pedal ([`connect_own_pedal`]).
    pub fn try_connect(&mut self) {
        if self.device.is_some()
            || self.connect_probe.is_some()
            || self.fw_boot_active
            || self.backup_running()
            || self.flash_op_running()
            || self.pedal_pull_job.is_some()
            || self.auto_push_job.is_some()
            || self.probe_paused_until.is_some_and(|until| Instant::now() < until)
            || (self.ble_pedal_port.is_some() && (!self.ble_link_ready || self.ble_pedal_live_key.is_none()))
        {
            return;
        }
        self.last_probe = Instant::now();
        let (tx, rx) = std::sync::mpsc::channel();
        let waker = self.wake.waker(&self.ctx);
        let done_ctx = self.ctx.clone();
        let ble_port = self
            .ble_pedal_live_key
            .as_ref()
            .zip(self.ble_pedal_port.as_ref())
            .map(|(k, (_, name))| (k.clone(), name.clone()));
        if std::thread::Builder::new()
            .name("tonex-midi-probe".into())
            .spawn(move || {
                let res = connect_own_pedal(waker, &editor_name(), ble_port);
                let _ = tx.send(res);
                done_ctx.request_repaint();
            })
            .is_ok()
        {
            self.connect_probe = Some(rx);
        }
    }

    fn finish_connect(&mut self, mut dev: TonexMidi) {
        // Stash any in-app edits made while disconnected before syncing with the reconnected pedal.
        if self.had_connected_once || self.baseline.is_some() {
            self.stash_active_if_dirty();
        }
        let restore_slot = self.had_connected_once
            || (!self.drafts_from_disk && self.unsaved_drafts.iter().any(|d| d.is_some()));
        let target_slot = self.clamp_slot(self.active_slot);

        let _ = dev.set_param(CC_VOL_FOLLOW, if self.vol_follow_knob { 127 } else { 0 });
        let _ = dev.set_param(CC_HP_BOOST, self.hp_boost_cc);
        let _ = dev.set_param(CC_INPUT_TRIM, self.input_trim_cc);
        let mode_cc = match self.stomp_mode { 0 => 0, 1 => 45, 2 => 75, 3 => 100, _ => 127 };
        let _ = dev.set_param(CC_STOMP_MODE, mode_cc);
        let _ = dev.set_param(CC_AB_SLOT_A, self.ab_slot_a.min((MAX_NUM_SLOTS - 1) as u8));
        let _ = dev.set_param(CC_AB_SLOT_B, self.ab_slot_b.min((MAX_NUM_SLOTS - 1) as u8));
        let _ = dev.set_ext_stomp_cfg(self.ext_count, self.ext_led_mode, &self.ext_bank_colors, &self.ext_slots);
        let _ = dev.set_param(CC_TRAILS, if self.trails_enabled { 127 } else { 0 });
        let _ = dev.set_param(CC_TUNER_HOLD, if self.tuner_hold_enabled { 127 } else { 0 });
        let _ = dev.set_param(CC_STOMP_HOLD_ACT, if self.stomp_hold_action != 0 { 127 } else { 0 });
        let _ = dev.set_param(CC_TUNER_MUTE, if self.tuner_mute { 127 } else { 0 });
        let _ = dev.set_stomp_lock_mask(self.stomp_lock_mask);
        let _ = dev.set_param(CC_USB_REAMP, if self.audio.input_send_enabled { 127 } else { 0 });
        let _ = dev.looper_cmd(LOOPER_STATE, 0, 0);
        if restore_slot {
            // Replug while app was open (or user edited offline): select the slot open in the app
            // so `apply_fx_state` immediately replays any unsaved draft live without saving it.
            let _ = dev.select_slot(target_slot);
        }
        let _ = dev.request_fx_state();
        let _ = dev.request_slot_state(target_slot);
        let _ = dev.request_autosave_state();
        if openrig_core::ui_prefs::live_meters_paused(&self.ctx) {
            let _ = dev.subscribe(0);
            let _ = dev.request_spectrum(None);
        } else {
            let _ = dev.subscribe(pod_midi::tonex_proto::STREAMS_ALL);
        }
        self.device = Some(dev);
        self.clear_fw_status();
        self.had_connected_once = true;
        self.draft_replayed_slot = None;
        self.clear_pending_slot_sends();
        if restore_slot {
            self.arm_readback_suppression(600);
        } else {
            self.suppress_hw_readback_until = None;
        }
        self.autosave = None;
        self.autosave_reading = [0; 10];
        self.autosave_taken.clear();
        self.synced_after_connect = false;
        self.midi_map_synced = false;
        self.map_readback = None;
        self.connected_at = Instant::now();
        self.baseline = None;
        self.pending_jump_scene = None;
        self.scenes_hydrated_slot = None;
        // Preserve `self.unsaved_drafts` across unplug/replug for the lifetime of the open app!
        self.pedal_stored = vec![None; MAX_NUM_SLOTS];
        self.error = None;
        self.status = Some(connected_status(self.pedal_name()));
        self.last_ping = Instant::now();
        if self.audio.listen_enabled || self.audio.input_send_enabled {
            self.audio_bridge.update_config(self.audio.clone());
        }
    }

    /// Clears live meter peak readouts without altering preset state.
    pub fn clear_live_meters(&mut self) {
        self.hw_in_peak = 0.0;
        self.hw_out_peak = 0.0;
        self.hw_block_peaks = [0.0; FX_NUM_BLOCKS];
        self.has_block_peaks = false;
        self.looper_peaks = [0.0; 3];
        self.comp_meter = Default::default();
    }

    /// Pauses or resumes live meter, spectrum, and keepalive telemetry for DAW compatibility.
    pub fn set_live_meters_paused(&mut self, paused: bool) {
        openrig_core::ui_prefs::set_live_meters_paused(&self.ctx, paused);
        if paused {
            self.clear_live_meters();
            if let Some(dev) = self.device.as_mut() {
                let _ = dev.subscribe(0);
                let _ = dev.request_spectrum(None);
            }
            self.spectrum_asked = None;
            self.spectrum_of = None;
            self.spectrum_wanted.set(None);
        } else if let Some(dev) = self.device.as_mut() {
            let _ = dev.subscribe(pod_midi::tonex_proto::STREAMS_ALL);
            let _ = dev.ping();
            self.last_ping = Instant::now();
        }
        self.status = Some(if paused {
            "Live meters & spectrum paused (DAW mode - preset editing stays active).".into()
        } else {
            "Live meters & spectrum resumed.".into()
        });
    }

    fn poll_connect_probe(&mut self) {
        let Some(rx) = self.connect_probe.as_ref() else {
            return;
        };
        match rx.try_recv() {
            Ok(Ok((dev, events))) => {
                self.connect_probe = None;
                self.usb_probe_completed = true;
                self.probe_stuck_reported = false;
                self.finish_connect(dev);
                // What the pedal said while the probe checked it was this window's (its PING).
                self.replay_events.extend(events);
            }
            Ok(Err(_)) | Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                self.connect_probe = None;
                if self.ble_pedal_port.is_none() {
                    self.usb_probe_completed = true;
                }
                self.last_probe = Instant::now();
                self.hw_in_peak = 0.0;
                self.hw_out_peak = 0.0;
                self.hw_block_peaks = [0.0; FX_NUM_BLOCKS];
                self.has_block_peaks = false;
                self.comp_meter = Default::default();
            }
            Err(std::sync::mpsc::TryRecvError::Empty) => {
                // Opening the ports takes well under a second. A probe still waiting after 10 s
                // means a Windows MIDI call is hung; this process can't recover from that, so
                // say what helps instead of looking disconnected with no reason.
                if !self.probe_stuck_reported && self.last_probe.elapsed() >= Duration::from_secs(10) {
                    self.probe_stuck_reported = true;
                    self.error = Some(
                        "Windows' MIDI driver stopped answering, so OpenRig can't reach the pedal. Restart OpenRig (unplug and replug the pedal if that doesn't help)."
                            .into(),
                    );
                }
            }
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

    /// The pedal runs OpenRig from RAM (a Step 1 test) and can leave it for the firmware installed
    /// on it without a replug (Firmware v1.3.41+).
    pub fn can_run_installed(&self) -> bool {
        (self.device.is_some() || self.demo_connected)
            && !self.is_ble_transport()
            && self.fw_from_flash == Some(false)
            && self.fw_ver.is_some_and(|v| v >= (1, 3, 41))
    }

    /// What is installed on the pedal while OpenRig runs from RAM, for "back to ...".
    pub fn installed_fw_phrase(&self) -> &'static str {
        // The TONEX Pedal's test build: IK's firmware is in its flash. (The ToneX One's RAM-only
        // hardware check falls through: the app doesn't ask what is installed under it.)
        if self.ram_only_board() && self.board == Some(tonex::Board::ToneXPedal) {
            return "the stock TONEX Pedal firmware";
        }
        match self.fw_installed {
            Some(tonex::InstalledFirmware::Same) | Some(tonex::InstalledFirmware::Different) => "the installed OpenRig",
            Some(tonex::InstalledFirmware::NotInstalled) => "the stock ToneX firmware",
            _ => "the installed firmware",
        }
    }

    /// OpenRig is installed on the pedal (running from flash, or found there by a RAM test).
    pub fn openrig_installed(&self) -> bool {
        self.fw_from_flash == Some(true)
            || matches!(self.fw_installed, Some(tonex::InstalledFirmware::Same) | Some(tonex::InstalledFirmware::Different))
    }

    /// The connected pedal's firmware, for what its MIDI map can hold (`pod_midi::tonex::PedalFw`):
    /// before v1.3.46 OpenRig sets it with CC on channel 1 and it keeps its built-in CC chart and
    /// Program Change preset select; before v1.3.47 it can't run MMC commands.
    pub fn pedal_fw(&self) -> tonex::PedalFw {
        tonex::PedalFw(self.fw_ver)
    }

    pub fn fw_version_label(&self) -> Option<String> {
        self.fw_ver.map(|(maj, min, pat)| {
            if maj == 2 && pat == 0 {
                format!("v{maj}.{min}")
            } else if self.board_build > 0 {
                format!("v{maj}.{min}.{pat}-pedal.{}", self.board_build)
            } else {
                format!("v{maj}.{min}.{pat}")
            }
        })
    }

    /// The connected pedal runs a RAM-only build (a TONEX Pedal test build before board build 6):
    /// install, restore, auto-save and every flash save are off, whatever its version says.
    pub fn ram_only_board(&self) -> bool {
        self.board.is_some_and(|b| !b.can_install(self.board_build))
    }

    /// The firmware this app carries for the connected pedal (the ToneX One's before it answered);
    /// `None` for a pedal it carries none for.
    pub fn bundled_fw(&self) -> Option<&'static crate::sdp::FirmwareImage> {
        crate::sdp::bundled_image(self.board.unwrap_or_default())
    }

    /// The running build against this app's build for the same pedal: version, then the board's own
    /// test build. `None` when not connected or the app carries nothing for this pedal.
    fn fw_vs_bundled(&self) -> Option<std::cmp::Ordering> {
        let img = self.bundled_fw()?;
        Some((self.fw_ver?, self.board_build).cmp(&(img.ver, img.board_build)))
    }

    /// The pedal runs older OpenRig firmware than the one bundled with this app.
    pub fn fw_update_available(&self) -> bool {
        match self.fw_ver {
            Some((2, _, _)) => !self.ram_only_board(), // legacy v2.x numbering (before the 1.2.x line)
            Some(_) => self.fw_vs_bundled() == Some(std::cmp::Ordering::Less),
            None => false,
        }
    }

    /// The pedal runs newer OpenRig firmware than the one bundled with this app (installed by a newer
    /// OpenRig, or a developer build): nothing to update from here.
    pub fn fw_newer_than_bundled(&self) -> bool {
        matches!(self.fw_ver, Some(v) if v.0 == 1) && self.fw_vs_bundled() == Some(std::cmp::Ordering::Greater)
    }

    /// The connected pedal said it runs another firmware than this app carries, and not a newer one.
    pub fn needs_other_firmware(&self) -> bool {
        self.is_connected() && self.fw_ver.is_some() && !self.is_fw_current() && !self.fw_newer_than_bundled()
    }

    pub fn is_fw_current(&self) -> bool {
        self.fw_vs_bundled() == Some(std::cmp::Ordering::Equal)
    }

    /// Why nothing that writes the pedal's flash may start: the RAM-only TONEX Pedal build.
    fn ram_only_refusal(&self) -> Option<String> {
        self.ram_only_board().then(|| {
            format!(
                "The {} runs OpenRig from RAM only: nothing is ever installed on it or restored to it.",
                self.board.unwrap_or_default().usb_name()
            )
        })
    }

    /// Where an edit lives while OpenRig runs from RAM, for status lines.
    fn ram_persist_note(&self) -> &'static str {
        if self.ram_only_board() && self.board == Some(tonex::Board::ToneXPedal) {
            " (RAM only - the ToneX Pedal test build keeps it until power-off)"
        } else if self.ram_only_board() && self.board == Some(tonex::Board::ToneXOnePlus) {
            " (RAM only - the ToneX One+ build keeps it until power-off)"
        } else if self.ram_only_board() {
            " (RAM only - the hardware check build keeps it until power-off)"
        } else {
            " (RAM only - install firmware in Step 3 to keep across power-off)"
        }
    }

    pub fn supports_flash_backup(&self) -> bool {
        if self.ram_only_board() {
            // Its own firmware, from the build that reads flash (read-only) on.
            return self.board.is_some_and(|b| b.can_back_up(self.board_build));
        }
        match self.fw_ver {
            Some(v) if v == crate::sdp::BUNDLED_FW_VER => true,
            Some((2, min, _)) if min >= 3 => true, // legacy v2.3 / v2.4
            Some((1, min, pat)) if (min, pat) >= (2, 3) => true,
            Some((maj, _, _)) if maj >= 3 => true,
            _ => false,
        }
    }

    pub fn start_stock_backup(&mut self) -> Result<(), String> {
        if self.is_ble_transport() {
            return Err("Stock firmware backup requires a direct USB-C connection.".into());
        }
        let pedal = self.pedal_name();
        let Some(label) = self.fw_version_label() else {
            return Err(self.firmware_not_heard().unwrap_or("OpenRig Firmware is not connected. Run Step 1 first.").into());
        };
        let board = self.board.unwrap_or_default();
        let Some(image) = self.bundled_fw() else {
            return Err(format!("This app carries no firmware for the {}.", board.usb_name()));
        };
        if !self.supports_flash_backup() {
            return Err(format!(
                "Pedal is running {label}. Click Step 1 ('Reload {} in RAM') first.",
                image.version
            ));
        }
        let Some(dev) = self.device.take() else {
            return Err(format!("{pedal} MIDI device is busy or not connected."));
        };
        let job = crate::flash_backup::StockBackupJob::start(dev, board, image, self.fw_ver, self.ctx.clone());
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
        if self.is_ble_transport() {
            let msg = "Installing firmware requires a direct USB-C connection.".to_string();
            self.flash_op_job = Some(crate::flash_ops::FlashOpJob::failed(kind, msg.clone()));
            return Err(msg);
        }
        if let Some(msg) = self.ram_only_refusal() {
            self.flash_op_job = Some(crate::flash_ops::FlashOpJob::failed(kind, msg.clone()));
            return Err(msg);
        }
        if self.fw_ver.is_none() {
            let msg = self.firmware_not_heard().unwrap_or("OpenRig Firmware is not connected. Run Step 1 first.").to_string();
            self.flash_op_job = Some(crate::flash_ops::FlashOpJob::failed(kind, msg.clone()));
            return Err(msg);
        }
        let board = self.board.unwrap_or_default();
        let Some(image) = self.bundled_fw().filter(|_| self.is_fw_current()) else {
            let msg = match self.bundled_fw() {
                Some(img) => format!("Click Step 1 ('Load {} in RAM') first.", img.version),
                None => format!("This app carries no firmware for the {}.", board.usb_name()),
            };
            self.flash_op_job = Some(crate::flash_ops::FlashOpJob::failed(kind, msg.clone()));
            return Err(msg);
        };
        if self.backup_running() || self.flash_op_running() {
            let msg = "Another flash operation is already running.".to_string();
            return Err(msg);
        }
        if self.device.as_ref().is_some_and(TonexMidi::is_stalled) {
            self.handle_disconnect();
            let msg = "USB MIDI connection was interrupted before writing flash (nothing on the pedal was modified). Replug USB-C or reopen OpenRig and try again.".to_string();
            self.flash_op_job = Some(crate::flash_ops::FlashOpJob::failed(kind, msg.clone()));
            return Err(msg);
        }
        let Some(dev) = self.device.take() else {
            let msg = format!("{} MIDI device is busy or not connected.", board.usb_name());
            self.flash_op_job = Some(crate::flash_ops::FlashOpJob::failed(kind, msg.clone()));
            return Err(msg);
        };
        self.create_auto_backup("pre-fw-install");
        self.flash_op_job = Some(crate::flash_ops::FlashOpJob::start(kind, dev, board, image, self.ctx.clone()));
        Ok(())
    }

    pub fn start_restore_stock(&mut self, bin_path: PathBuf) -> Result<(), String> {
        let kind = crate::flash_ops::FlashOpKind::RestoreStock(bin_path);
        if self.is_ble_transport() {
            let msg = "Restoring stock firmware requires a direct USB-C connection.".to_string();
            self.flash_op_job = Some(crate::flash_ops::FlashOpJob::failed(kind, msg.clone()));
            return Err(msg);
        }
        if let Some(msg) = self.ram_only_refusal() {
            self.flash_op_job = Some(crate::flash_ops::FlashOpJob::failed(kind, msg.clone()));
            return Err(msg);
        }
        if self.fw_ver.is_none() {
            let msg = self.firmware_not_heard().unwrap_or("OpenRig Firmware is not connected. Run Step 1 first.").to_string();
            self.flash_op_job = Some(crate::flash_ops::FlashOpJob::failed(kind, msg.clone()));
            return Err(msg);
        }
        let board = self.board.unwrap_or_default();
        let Some(image) = self.bundled_fw().filter(|_| self.is_fw_current()) else {
            let msg = match self.bundled_fw() {
                Some(img) => format!("Click Step 1 ('Load {} in RAM') first.", img.version),
                None => format!("This app carries no firmware for the {}.", board.usb_name()),
            };
            self.flash_op_job = Some(crate::flash_ops::FlashOpJob::failed(kind, msg.clone()));
            return Err(msg);
        };
        if self.backup_running() || self.flash_op_running() {
            let msg = "Another flash operation is already running.".to_string();
            return Err(msg);
        }
        if self.device.as_ref().is_some_and(TonexMidi::is_stalled) {
            self.handle_disconnect();
            let msg = "USB MIDI connection was interrupted before writing flash (nothing on the pedal was modified). Replug USB-C or reopen OpenRig and try again.".to_string();
            self.flash_op_job = Some(crate::flash_ops::FlashOpJob::failed(kind, msg.clone()));
            return Err(msg);
        }
        let Some(dev) = self.device.take() else {
            let msg = format!("{} MIDI device is busy or not connected.", board.usb_name());
            self.flash_op_job = Some(crate::flash_ops::FlashOpJob::failed(kind, msg.clone()));
            return Err(msg);
        };
        self.create_auto_backup("pre-fw-restore");
        self.flash_op_job = Some(crate::flash_ops::FlashOpJob::start(kind, dev, board, image, self.ctx.clone()));
        Ok(())
    }

    /// Builds a complete `FullBackup` bundle payload covering all setlists, FX favorites, and
    /// hardware settings. When `include_live_edits` is true, merges active slot live tweaks in.
    pub fn build_full_backup_payload(
        &self,
        include_live_edits: bool,
    ) -> crate::tonex_bundle::BundlePayload {
        let mut setlists = self.setlists.clone();
        if include_live_edits {
            let a = self.active_slot as usize;
            if let Some(p) = setlists
                .get_mut(self.active_setlist)
                .and_then(|sl| sl.slots.get_mut(a))
            {
                snapshot_into_preset(p, &self.live_snapshot());
            }
        }
        crate::tonex_bundle::BundlePayload::FullBackup {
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
            stomp_hold_action: self.stomp_hold_action,
            stomp_lock_mask: self.stomp_lock_mask,
            global_knobs: self.global_knobs,
        }
    }

    /// The pedal's answer to "keep the presets you were sent": 0 = they are in its flash, 1 = it runs
    /// from RAM and keeps them until it is switched off, 2 = its flash didn't take them.
    fn presets_stored(&mut self, answer: u8) {
        let pedal = self.board.unwrap_or_default().usb_name();
        let settle = |status: &mut Option<String>, note: &str| {
            if let Some(s) = status {
                *s = s.replace(STORING_NOTE, note);
            }
        };
        match answer {
            0 => settle(&mut self.status, STORED_NOTE),
            1 => self.status = Some(format!("Pushed to {pedal}{}", self.ram_persist_note())),
            2 => {
                settle(&mut self.status, "");
                self.error = Some(format!("{pedal} could not write presets to flash (kept in RAM until power-off)."));
            }
            _ => {}
        }
    }

    /// Creates an automatic pre-update full backup of all setlists and settings under
    /// `<data_dir>/backups/auto/`. Skips automatically in tests/demo mode or when unchanged.
    pub fn create_auto_backup(&mut self, reason: &str) {
        // Core keeps what it copied and tries again next time; say so rather than stay quiet.
        if let Err(e) = self.back_up_now(reason) {
            self.status = Some(format!("The automatic backup didn't finish: {e}"));
        }
    }

    /// A copy of all setlists and settings among the auto-backups. `Err` when there is none.
    fn back_up_now(&mut self, reason: &str) -> Result<(), String> {
        if cfg!(test) || crate::demo_scenes::active_scene().is_some() {
            return Ok(());
        }
        let payload = self.build_full_backup_payload(false);
        let made = crate::auto_backup::create_snapshot(&pod_store::data_dir(), env!("CARGO_PKG_VERSION"), reason, Some(payload));
        if let Some(name) = made.map_err(|e| e.to_string())?.as_deref().and_then(Path::file_name) {
            self.status = Some(format!("Auto-backed up setlists & settings ({})", name.to_string_lossy()));
        }
        Ok(())
    }

    /// Non-blocking variant of [`Self::create_auto_backup`] that runs disk snapshot I/O on a
    /// background thread so callers (including auto RAM boot) never stall the egui UI thread.
    pub fn create_auto_backup_async(&mut self, reason: &str) {
        if cfg!(test) || crate::demo_scenes::active_scene().is_some() {
            return;
        }
        let payload = self.build_full_backup_payload(false);
        let data_dir = pod_store::data_dir();
        let reason = reason.to_string();
        let ctx = self.ctx.clone();
        std::thread::spawn(move || {
            let _ = crate::auto_backup::create_snapshot(
                &data_dir,
                env!("CARGO_PKG_VERSION"),
                &reason,
                Some(payload),
            );
            ctx.request_repaint();
        });
    }

    pub fn cancel_flash_op(&mut self) {
        if let Some(job) = self.flash_op_job.as_ref() {
            job.cancel();
        }
    }

    pub fn pump(&mut self) {
        let pedal = self.pedal_name();
        self.wake.follow_focus(&self.ctx);
        if crate::demo_scenes::active_scene().is_some() {
            return;
        }
        if let Some(err) = self.bank_writer.take_error() {
            self.error = Some(err);
        }
        self.keep_drafts(false);
        self.pump_auto_push();
        // Only the opened audio stream knows whether the host exposes input 3.
        if self.di_looper.take_auto_finished_rec() {
            self.finish_di_record_routing(true);
        }
        let di = self.di_looper.snapshot();
        if matches!(di.mode, crate::di_looper::LooperMode::Armed | crate::di_looper::LooperMode::Recording) {
            if let Some(input) = di.input {
                self.route_di_input(input);
            }
        }
        if di.mode != crate::di_looper::LooperMode::Idle {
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
                    if let Some(dev) = self.live_device() {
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
            if let Some((block, cfg)) = self.pending_eq_send.take() {
                if self.send_eq_ext_edit(block, &cfg).is_err() {
                    self.handle_disconnect();
                    return;
                }
            }
        }
        if self.pending_mtap_send.is_some() && self.last_mtap_tx.elapsed() >= Duration::from_millis(16) {
            self.last_mtap_tx = Instant::now();
            if let Some(cfg) = self.pending_mtap_send.take() {
                if let Some(dev) = self.live_device() {
                    if dev.set_mtap(0x7F, &cfg).is_err() {
                        self.handle_disconnect();
                        return;
                    }
                }
            }
        }
        if self.pending_dyneq_send.is_some() && self.last_dyneq_tx.elapsed() >= Duration::from_millis(16) {
            self.last_dyneq_tx = Instant::now();
            if let Some((block, cfg)) = self.pending_dyneq_send.take() {
                if self.send_dyneq_edit(block, &cfg).is_err() {
                    self.handle_disconnect();
                    return;
                }
            }
        }
        if self.pending_eq_send.is_some() || self.pending_mtap_send.is_some() || self.pending_dyneq_send.is_some() {
            self.ctx.request_repaint_after(Duration::from_millis(16));
        }

        // Reclaim TonexMidi cleanly as soon as the fast background backup thread finishes!
        if let Some(job) = self.backup_job.as_mut() {
            if let Some(dev) = job.try_reclaim_device() {
                self.device = Some(dev);
                self.last_ping = Instant::now();
                self.retry_pedal_names();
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
                    self.retry_pedal_names();
                } else {
                    // Pedal cold-rebooted after verified install/restore; wait ~2s for USB re-enumeration
                    self.device = None;
                    self.clear_fw_status();
                    self.unsaved_drafts = vec![None; MAX_NUM_SLOTS];
                    self.setlist_drafts.clear();
                    self.undo = (0..MAX_NUM_SLOTS).map(|_| UndoHistory::default()).collect();
                    self.push_setlist_prompt = None;
                    self.clear_live_meters();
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

        // Reclaim TonexMidi as soon as the background pedal pull worker completes.
        if let Some(job) = self.pedal_pull_job.as_ref() {
            match job.poll() {
                PullPoll::Running => {
                    let done = job.completed();
                    let total = job.total;
                    if total > 1 {
                        self.status = Some(format!(
                            "Importing presets from {pedal} ({done} / {total})..."
                        ));
                    }
                    self.ctx.request_repaint_after(Duration::from_millis(40));
                    return;
                }
                PullPoll::Done(done) => {
                    let (dev, data) = *done;
                    self.pedal_pull_job = None;
                    self.device = Some(dev);
                    self.last_ping = Instant::now();
                    let link_lost = data.failure == Some(PullFailure::LinkLost);
                    self.apply_pulled_bank_data(data);
                    if link_lost {
                        // The device came back from the worker but its link is gone: reconnect
                        // the usual way (the failure message stays up).
                        let err = self.error.take();
                        self.handle_disconnect();
                        self.error = err;
                        return;
                    }
                }
                PullPoll::Died => {
                    // The device was dropped with the worker (off the UI thread): reconnect.
                    self.pedal_pull_job = None;
                    self.pedal_pull = None;
                    self.handle_disconnect();
                    self.status = None;
                    self.error = Some(PullFailure::WorkerDied.message());
                    return;
                }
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
        if std::mem::take(&mut self.usb_switch_close) {
            // The pedal leaves the bus 1.5 s after it answered and is back ~1.5 s later: close
            // now while it is there, and try again once it is back (then every 2 s as usual).
            self.handle_disconnect();
            self.probe_paused_until = Some(Instant::now() + Duration::from_millis(3500));
            self.last_probe = Instant::now() + Duration::from_millis(1500);
            self.usb_probe_completed = false;
            return;
        }
        if self.usb_switch.is_some_and(|(_, t)| t.elapsed() >= Duration::from_secs(3)) {
            self.usb_switch = None; // no answer: the pedal didn't take it
        }
        let meters_paused = openrig_core::ui_prefs::live_meters_paused(&self.ctx);
        if (!meters_paused || self.firmware_asking()) && self.last_ping.elapsed() >= Duration::from_millis(1500) {
            self.last_ping = Instant::now();
            if let Some(dev) = self.device.as_mut() {
                if dev.ping().is_err() {
                    self.handle_disconnect();
                    return;
                }
            }
        }
        self.pump_spectrum(Instant::now());
        self.poll_type_switch(Instant::now());
        // Events a pedal pull held for us come first, in the order they arrived.
        let mut events = std::mem::take(&mut self.replay_events);
        if let Some(dev) = self.device.as_ref() {
            while let Some(ev) = dev.poll() {
                events.push(ev);
            }
        }
        self.handle_arrived(events);
        self.stop_waiting_for_firmware();
        if let Some(next_at) = self.fs_opts_probe_next {
            if !self.fs_opts_supported && self.fs_opts_probe_retries > 0 && Instant::now() >= next_at {
                self.fs_opts_probe_retries -= 1;
                self.fs_opts_probe_next = (self.fs_opts_probe_retries > 0)
                    .then(|| Instant::now() + Duration::from_secs(1));
                if let Some(dev) = self.device.as_mut() {
                    let _ = dev.get_v16_fs_opts_cfg();
                }
            }
        }
        if self.audio_mode_switch_pending.is_some_and(|t| t.elapsed() >= Duration::from_secs(3)) {
            self.audio_mode_switch_pending = None;
            self.error = Some(
                "Didn't receive confirmation after changing audio mode - re-checking the pedal.".into(),
            );
            if let Some(dev) = self.device.as_mut() {
                let _ = dev.get_v16_audio_mode();
            }
        }
        self.poll_audio_mode_probe(Instant::now());
        if let Some((retry_start, count)) = self.presets_page_discovery.poll_timeout(Instant::now()) {
            if let Some(dev) = self.device.as_mut() {
                let _ = dev.request_presets_page(retry_start, count);
            }
        }
    }

    /// What the pedal sent since the last frame, in the order it came.
    fn handle_arrived(&mut self, events: Vec<TonexEvent>) {
        for ev in events {
            match ev {
                TonexEvent::Telemetry(t) => self.apply_telemetry(t),
                TonexEvent::InstalledFirmware(i) => self.fw_installed = Some(i),
                TonexEvent::SdramStatus { .. } | TonexEvent::ColdPing { .. } => {}
                TonexEvent::HwReport(_) | TonexEvent::LedOrder { .. } => {
                    self.hw.on_event(&ev, self.device.as_mut(), self.chip_uid);
                }
                TonexEvent::LooperState { selected, mem_pct, restart, loops, tone, modes } => {
                    self.looper_sel = selected;
                    self.looper_mem = mem_pct;
                    self.looper_restart = restart;
                    self.looper_loops = loops;
                    self.looper_tone = tone;
                    self.looper_modes = modes;
                }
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
                TonexEvent::BoardCheck { confirmed } => {
                    self.board_confirmed = Some(confirmed);
                    if !confirmed {
                        let pedal = self.board.unwrap_or_default().usb_name();
                        self.error = Some(format!(
                            "This firmware is for the {pedal}, and this pedal isn't one: its audio chip didn't answer. \
                             It stays silent and writes nothing. Unplug the pedal (or use Back to the installed \
                             firmware), then pick the right pedal in loader mode."
                        ));
                    }
                }
                TonexEvent::FlushPersistAck { status } => self.presets_stored(status),
                TonexEvent::SlotAssetInfo { .. } | TonexEvent::SlotAssetChunk { .. } => {}
                TonexEvent::Meters {
                    in_db7,
                    out_db7,
                    comp,
                    looper,
                    block_peaks,
                    out_lim_gr_half_db,
                    dyneq_gain_half_db,
                    dyneq_block_half_db,
                    env_trig_cc,
                    comp_wide,
                } => {
                    self.env_trig_meter_cc = if !self.bypass && self.v16_extras.env_trig.enabled() {
                        env_trig_cc
                    } else {
                        0
                    };
                    for (idx, (m, &[g, i, o])) in self.comp_meter.iter_mut().zip(comp.iter()).enumerate() {
                        let sample = match comp_wide {
                            Some(cw) => pod_midi::tonex_comp::CompMeter::from_wire_wide(g, cw[idx][0], cw[idx][1]),
                            None => pod_midi::tonex_comp::CompMeter::from_wire(g, i, o),
                        };
                        m.follow(&sample);
                    }
                    let db7_to_lin = |v: u8| -> f32 {
                        if v == 0 { 0.0 } else { 10.0_f32.powf((v as f32 * 0.5 - 63.5) / 20.0) }
                    };
                    self.hw_in_peak = db7_to_lin(in_db7).max(self.hw_in_peak * 0.72);
                    self.hw_out_peak = db7_to_lin(out_db7).max(self.hw_out_peak * 0.72);
                    for (p, &v) in self.looper_peaks.iter_mut().zip(looper.iter()) {
                        *p = db7_to_lin(v).max(*p * 0.72);
                    }
                    if let Some(bp) = block_peaks {
                        self.has_block_peaks = true;
                        for (p, &v) in self.hw_block_peaks.iter_mut().zip(bp.iter()) {
                            *p = db7_to_lin(v).max(*p * 0.72);
                        }
                    }
                    let gr_db = out_lim_gr_half_db as f32 * 0.5;
                    self.out_lim_gr_db = if self.out_lim_en {
                        gr_db.max(self.out_lim_gr_db * 0.76)
                    } else {
                        0.0
                    };
                    if self.out_lim_gr_db < 0.05 {
                        self.out_lim_gr_db = 0.0;
                    }
                    // Firmware v1.3.73+ meters every block; before, the first enabled Dynamic EQ block.
                    let per_block = dyneq_block_half_db.or_else(|| {
                        dyneq_gain_half_db.map(|dq| {
                            let mut per = [[64u8; DYNEQ_BANDS]; FX_NUM_BLOCKS];
                            let fx = &self.fx;
                            if let Some(b) = (0..FX_NUM_BLOCKS).find(|&b| fx[b].enabled && fx_is_dyneq(fx, b)) {
                                per[b] = dq;
                            }
                            per
                        })
                    });
                    if let Some(per) = per_block {
                        for (dst_b, raw_b) in self.dyneq_band_db.iter_mut().zip(per.iter()) {
                            for (dst, &raw) in dst_b.iter_mut().zip(raw_b.iter()) {
                                let target = (raw as i32 - 64) as f32 * 0.5;
                                *dst = if target.abs() >= dst.abs() { target } else { target * 0.4 + *dst * 0.6 };
                                if dst.abs() < 0.05 {
                                    *dst = 0.0;
                                }
                            }
                        }
                    }
                }
                TonexEvent::DynEqState { target, block, cfg } => {
                    if target.is_none() && !self.suppress_hw_readback() {
                        match block {
                            Some(b) => self.dyneq.set_block(b as usize, cfg),
                            None => self.dyneq.set_all(cfg),
                        }
                    }
                }
                TonexEvent::NamCalState { target, cfg } => {
                    if target.is_none() && !self.suppress_hw_readback() {
                        self.nam_cal = cfg;
                    }
                }
                TonexEvent::EqCutBlkState { target, ext } => {
                    if target.is_none() && !self.suppress_hw_readback() {
                        self.eq_cut_ext = ext;
                    }
                }
                TonexEvent::V16PresetFlags { target, flags } => {
                    self.apply_v16_event(TonexEvent::V16PresetFlags { target, flags });
                }
                TonexEvent::V16FxOutVol { target, fx_out_vol } => {
                    self.apply_v16_event(TonexEvent::V16FxOutVol { target, fx_out_vol });
                }
                TonexEvent::V16FxExtP { target, blk, params } => {
                    self.apply_v16_event(TonexEvent::V16FxExtP { target, blk, params });
                }
                TonexEvent::V16LooperPos { target, pos } => {
                    self.apply_v16_event(TonexEvent::V16LooperPos { target, pos });
                }
                TonexEvent::V16FsModeCfg(cfg) => {
                    self.apply_v16_event(TonexEvent::V16FsModeCfg(cfg));
                }
                TonexEvent::V16FsHoldCfg(cfg) => {
                    self.apply_v16_event(TonexEvent::V16FsHoldCfg(cfg));
                }
                TonexEvent::V16FsOptsCfg(cfg) => {
                    self.apply_v16_event(TonexEvent::V16FsOptsCfg(cfg));
                }
                TonexEvent::V16AudioMode(report) => {
                    self.apply_v16_event(TonexEvent::V16AudioMode(report));
                }
                TonexEvent::V16BulkExtras { target, extras } => {
                    self.apply_v16_event(TonexEvent::V16BulkExtras { target, extras });
                }
                TonexEvent::V16EnvTrig { target, cfg } => {
                    self.apply_v16_event(TonexEvent::V16EnvTrig { target, cfg });
                }
                TonexEvent::V16ExtCtrl { target, ext_ctrl } => {
                    self.apply_v16_event(TonexEvent::V16ExtCtrl { target, ext_ctrl });
                }
                TonexEvent::V16PedalFs { target, cfg } => {
                    self.apply_v16_event(TonexEvent::V16PedalFs { target, cfg });
                }
                TonexEvent::V16ScenesMeta { target, count, active, names } => {
                    self.apply_v16_event(TonexEvent::V16ScenesMeta { target, count, active, names });
                }
                TonexEvent::V16SceneSelected { active, count } => {
                    self.apply_v16_event(TonexEvent::V16SceneSelected { active, count });
                }
                TonexEvent::V16ScenePart { target, scene, part, count, active, data } => {
                    self.apply_v16_event(TonexEvent::V16ScenePart { target, scene, part, count, active, data });
                }
                TonexEvent::V16SceneSetAck { target, scene, part, ok } => {
                    self.apply_v16_event(TonexEvent::V16SceneSetAck { target, scene, part, ok });
                }
                TonexEvent::V16Ac200Slot { ac_slot, present, name } => {
                    if let Some(dst) = self.ac200_slots.get_mut(ac_slot as usize) {
                        *dst = present.then_some(if name.is_empty() {
                            format!("Acoustic IR {}", ac_slot + 1)
                        } else {
                            name
                        });
                    }
                }
                TonexEvent::V16Ac200Ack { op, ac_slot, ok, saved } => {
                    if !ok {
                        self.error = Some(format!(
                            "200 ms Acoustic IR slot {} operation (op {op}) failed on pedal",
                            ac_slot + 1
                        ));
                        // Re-sync hardware truth so optimistic UI state never diverges on failure.
                        if (op == 0x03 || op == 0x04) && (ac_slot as usize) < tonex::CAB_AC200_SLOTS {
                            if op == 0x03 && self.live_cab1_ac200_slot == Some(ac_slot) {
                                self.live_cab1_ac200_slot = None;
                            }
                            if let Some(dev) = self.device.as_mut() {
                                let _ = dev.get_ac200_slot(ac_slot);
                                let _ = dev.request_fx_state();
                            }
                        }
                    } else if op == 0x03 {
                        let note = match saved {
                            Some(true) => " (saved to flash)",
                            Some(false) => " (RAM test boot: kept until reboot)",
                            None => "",
                        };
                        self.status = Some(format!("Loaded 200 ms Acoustic IR into Slot {}{note}", ac_slot + 1));
                    } else if op == 0x04 {
                        self.status = Some(format!("Cleared 200 ms Acoustic IR Slot {}", ac_slot + 1));
                    }
                }
                TonexEvent::V16Ac200AssignAck { slot, ac_slot, ok } => {
                    if !ok {
                        self.error = Some(format!(
                            "Failed to assign 200 ms Acoustic IR {:?} on slot {}",
                            ac_slot.map(|s| s + 1),
                            slot + 1
                        ));
                        if slot == self.active_slot {
                            if ac_slot.is_some() && self.live_cab1_ac200_slot == ac_slot {
                                self.live_cab1_ac200_slot = None;
                            }
                            if let Some(dev) = self.device.as_mut() {
                                let _ = dev.request_fx_state();
                            }
                        }
                    }
                }
                TonexEvent::Tuner { active, note, cents, locked } => {
                    self.tuner_active = active;
                    self.tuner_note = note;
                    self.tuner_cents = cents;
                    self.tuner_locked = locked;
                }
                TonexEvent::Param { id: cc, value } => {
                    if Self::is_preset_cc(cc) && (self.suppress_hw_readback() || self.is_browsing_other_setlist()) {
                        continue;
                    }
                    self.apply_cc_local(cc, value);
                    if cc == CC_STOMP_MODE {
                        self.save_bank();
                    }
                }
                TonexEvent::SlotSelected(slot) => {
                    if self.is_browsing_other_setlist() {
                        continue;
                    }
                    let s = self.clamp_slot(slot);
                    if s != self.active_slot {
                        if self.di_pre_rec_route.is_some() {
                            // Pedal already switched away: stop SplitRight recording and drop the old slot's route
                            // without pushing it onto the new slot.
                            self.di_looper.stop();
                            self.di_pre_rec_route = None;
                        }
                        self.stash_active_if_dirty();
                        self.clear_pending_slot_sends();
                        self.active_slot = s;
                        self.selected_slot = s;
                        self.follow_bank_for_slot(s);
                        self.baseline = None;
                        self.draft_replayed_slot = None;
                        self.pending_jump_scene = None;
                        self.scenes_hydrated_slot = None;
                        self.arm_readback_suppression(500);
                        self.arm_cpu_warn_suppress(1500);
                    } else if self.fs_opts_cfg.active_action == pod_midi::tonex::FS_ACTIVE_RELOAD {
                        // "Active Preset Switch: Reload Saved" gave the saved preset back on purpose: the
                        // edits go here too. Any other repeat of the active slot leaves them alone.
                        self.unsaved_drafts[s as usize] = None;
                        self.clear_pending_slot_sends();
                        self.baseline = None;
                        self.draft_replayed_slot = None;
                        self.pending_jump_scene = None;
                        self.scenes_hydrated_slot = None;
                        self.arm_readback_suppression(500);
                        self.arm_cpu_warn_suppress(1500);
                    }
                    if let Some(dev) = self.device.as_mut() {
                        let _ = dev.ping();
                        let _ = dev.request_fx_state();
                        let _ = dev.request_slot_state(s);
                        if self.fw_ver.is_none_or(|v| v >= (1, 4, 0)) {
                            let _ = dev.get_v16_bulk_extras(Some(s));
                        }
                        if self.fw_ver.is_some_and(|v| v.0 != 2 && v >= pod_midi::tonex::EXT_CTRL_FW) {
                            let _ = dev.get_ext_ctrl(Some(s));
                        }
                        if self.fw_ver.is_some_and(|v| v.0 != 2 && v >= pod_midi::tonex::PEDAL_FS_FW) {
                            let _ = dev.get_pedal_fs(Some(s));
                        }
                        if self.fw_ver.is_some_and(|v| v.0 != 2 && v >= pod_midi::tonex_scenes::SCENES_FW) {
                            let _ = dev.get_scenes_meta(Some(s));
                        }
                    }
                }
                TonexEvent::UploadCommitAck { slot, ok } => {
                    if ok {
                        let s = self.clamp_slot(slot);
                        self.set_slot_loaded(s as usize, true);
                        if s == self.active_slot {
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
                TonexEvent::SaveAck { slot, ok } => self.apply_save_ack(slot, ok),
                TonexEvent::CloneAck { slot, ok } => {
                    if ok {
                        let s = self.clamp_slot(slot);
                        self.set_slot_loaded(s as usize, true);
                    } else {
                        self.error = Some(format!(
                            "ToneX rejected cloning into slot {} (preset pool may be full)",
                            slot as usize + 1
                        ));
                    }
                }
                TonexEvent::ClearAck { slot, status } => {
                    let n = (slot as usize) + 1;
                    match status {
                        0 => {
                            self.set_slot_loaded(slot as usize, false);
                        }
                        2 => {
                            self.set_slot_loaded(slot as usize, false);
                            self.status = Some(format!(
                                "Cleared slot {n} on the pedal until it's powered off: the firmware is running from RAM (Step 1), which never writes the pedal"
                            ))
                        }
                        3 => self.error = Some(format!("Slot {n} is empty now, but saving that on the pedal failed: try Clear Preset again")),
                        _ => self.error = Some(format!("The pedal kept slot {n}: slot 1 and the only preset can't be cleared")),
                    }
                }
                TonexEvent::HelloReply(hello) => {
                    if hello.has(pod_midi::tonex_proto::FEATURE_SLOTS_150)
                        || (hello.slots as usize) >= MAX_NUM_SLOTS
                    {
                        self.pedal_total_slots = MAX_NUM_SLOTS;
                        self.ensure_active_setlist_len(MAX_NUM_SLOTS);
                    }
                    if self.pedal_session.on_hello(hello) {
                        if self.pedal_total_slots >= MAX_NUM_SLOTS {
                            if let Some((start, count)) = self
                                .presets_page_discovery
                                .start(self.pedal_total_slots, Instant::now())
                            {
                                if let Some(dev) = self.device.as_mut() {
                                    let _ = dev.request_presets_page(start, count);
                                }
                            }
                        } else if let Some(dev) = self.device.as_mut() {
                            let _ = dev.request_presets();
                        }
                    }
                }
                TonexEvent::Presets { slots, .. } => self.pedal_session.on_presets(&slots),
                TonexEvent::PresetsPage { active_slot, total_slots, start_slot, slots } => {
                    let total = (total_slots as usize).clamp(LEGACY_NUM_SLOTS, MAX_NUM_SLOTS);
                    self.pedal_total_slots = total;
                    self.ensure_active_setlist_len(total);
                    let start = start_slot as usize;
                    self.pedal_session.on_presets_page(start, &slots);
                    for (i, entry) in slots.iter().enumerate() {
                        let s = start + i;
                        if s < MAX_NUM_SLOTS {
                            self.slot_filled_150[s] = entry.filled;
                            if !entry.name.is_empty() && !self.pedal_plays_another_setlist() {
                                if let Some(sl) = self.setlists.get_mut(self.active_setlist) {
                                    if let Some(p) = sl.slots.get_mut(s) {
                                        if p.name.is_empty() {
                                            p.name = entry.name.clone();
                                        }
                                    }
                                }
                            }
                        }
                    }
                    if !self.is_browsing_other_setlist() && (active_slot as usize) < total {
                        self.active_slot = active_slot;
                    }
                    if let Some((next_start, count)) = self
                        .presets_page_discovery
                        .on_page(start, slots.len(), total, Instant::now())
                    {
                        if let Some(dev) = self.device.as_mut() {
                            let _ = dev.request_presets_page(next_start, count);
                        }
                    }
                }
                TonexEvent::Spectrum { block, input, output } => {
                    if self.spectrum_asked.is_some_and(|(b, _)| b == block) {
                        for k in 0..tonex::SPECTRUM_BANDS {
                            self.spectrum.input[k] = tonex::spectrum_byte_to_db(input[k]);
                            self.spectrum.output[k] = tonex::spectrum_byte_to_db(output[k]);
                        }
                        self.spectrum_of = Some(block);
                        self.spectrum_seq += 1;
                        self.ctx.request_repaint_after(Duration::from_millis(1));
                    }
                }
                TonexEvent::TypeSwitched { block, model, status } => self.on_type_switched(block, model, status),
                TonexEvent::TypeMem { slot, part, more, records } => self.on_type_mem(slot, part, more, records),
                TonexEvent::TypeMemAck { ok: false, .. } => {
                    self.error = Some("The pedal refused part of a preset's per-type settings (firmware too old?)".into());
                }
                TonexEvent::TypeMemAck { .. } => {}
                TonexEvent::UsbAudio(r) => {
                    if self.usb_switch.is_some_and(|(m, _)| m == r.mode) {
                        self.usb_switch = None;
                        self.usb_switch_close = true;
                    }
                    self.usb_audio = Some(r);
                }
                TonexEvent::PresetNameAck { slot, status } => {
                    if let Some(e) = self.pedal_session.on_name_ack(slot, status) {
                        self.error = Some(e);
                    }
                }
                TonexEvent::PedalError { cmd, code } => {
                    if cmd == pod_midi::tonex::SYSEX_V16_CMD {
                        if code == pod_midi::tonex::PedalErrorCode::UnknownCommand {
                            self.fs_opts_probe_next = None;
                            self.fs_opts_probe_retries = 0;
                            self.audio_mode_probe_next = None;
                            self.audio_mode_probe_retries = 0;
                        } else if code == pod_midi::tonex::PedalErrorCode::TooShort
                            && self.fs_opts_supported
                            && self.audio_mode.is_none()
                        {
                            self.audio_mode_probe_next = None;
                            self.audio_mode_probe_retries = 0;
                        }
                        if self.audio_mode_switch_pending.take().is_some() {
                            self.error = Some(match code {
                                pod_midi::tonex::PedalErrorCode::Busy => {
                                    "The pedal is busy - try switching audio mode again once the current operation finishes.".into()
                                }
                                pod_midi::tonex::PedalErrorCode::NotAllowed => {
                                    "The pedal refused the audio mode switch (not in editor session). Please try again.".into()
                                }
                                _ => "The pedal rejected the audio mode change.".into(),
                            });
                        }
                    }
                    let refusal = self.pedal_session.on_error(cmd, code);
                    if let Some(line) = refusal.log {
                        eprintln!("{line}");
                    }
                    if let Some(e) = refusal.user_error {
                        self.error = Some(e);
                    }
                }
                // Controller-facing state: the app keeps its own (FX_STATE, slot reads).
                TonexEvent::Params { first, values, ab_hi_bits } => self.apply_params_report(first, &values, ab_hi_bits),
                TonexEvent::Blocks { .. } | TonexEvent::Block(_) => {}
                _ => {}
            }
        }
        self.end_echo_time();
    }

    /// Forgets what the app knew about the pedal's firmware and its protocol session: the USB
    /// session ended or a new one starts.
    fn clear_fw_status(&mut self) {
        self.pedal_session.reset();
        self.hw.reset();
        self.fw_ver = None;
        self.fw_from_flash = None;
        self.board = None;
        self.di_looper.set_board(None);
        self.board_build = 0;
        self.board_variant = 0;
        self.chip_uid = None;
        self.temp_c = None;
        self.board_confirmed = None;
        self.fw_installed = None;
        self.fw_installed_asked = false;
        self.fs_opts_supported = false;
        self.fs_opts_cfg = TonexFsOptsCfg::default();
        self.fs_opts_probe_next = None;
        self.fs_opts_probe_retries = 0;
        self.audio_mode = None;
        self.audio_mode_probe_next = None;
        self.audio_mode_probe_retries = 0;
        self.audio_mode_switch_pending = None;
        self.usb_audio = None;
        self.pedal_total_slots = LEGACY_NUM_SLOTS;
        self.slot_filled_150.fill(false);
        self.env_trig_meter_cc = 0;
        self.knob_pickup = false;
        self.input_pad = false;
        self.out_bal_mono = false;
        self.out_lr_split = false;
        self.out_level_l_cc = tonex_out::OUT_LR_UNITY_CC;
        self.out_level_r_cc = tonex_out::OUT_LR_UNITY_CC;
        self.ac200_slots = Default::default();
        self.waits_for_fw = None;
        self.presets_page_discovery.reset();
    }

    fn apply_telemetry(&mut self, t: TonexTelemetry) {
        let first_heard = self.fw_ver.is_none();
        let next_ver = Some((t.fw_major, t.fw_minor, t.fw_patch));
        let boot_changed = self.fw_ver != next_ver
            || self.fw_from_flash != t.booted_from_flash
            || self.board != Some(t.board)
            || self.board_build != t.board_build;
        self.fw_ver = next_ver;
        self.fw_from_flash = t.booted_from_flash;
        // The connect line named the pedal before its first PING said which one it is.
        if self.status.as_deref() == Some(connected_status(self.pedal_name()).as_str()) {
            self.status = Some(connected_status(t.board.usb_name()));
        }
        if self.board != Some(t.board) {
            self.board = Some(t.board);
            self.di_looper.set_board(self.board);
        }
        self.last_board = Some(t.board);
        self.board_build = t.board_build;
        self.board_variant = t.board_variant;
        self.chip_uid = t.chip_uid;
        if boot_changed {
            self.hw.reset();
            self.fs_opts_supported = false;
            self.fs_opts_cfg = TonexFsOptsCfg::default();
            self.fs_opts_probe_next = None;
            self.fs_opts_probe_retries = 0;
            self.audio_mode = None;
            self.audio_mode_probe_next = None;
            self.audio_mode_probe_retries = 0;
            self.audio_mode_switch_pending = None;
            if !tonex::PedalFw(next_ver).ac200_ir() {
                self.ac200_slots = Default::default();
            }
        }
        if let Some(dev) = self.device.as_mut() {
            dev.set_firmware(next_ver); // SysEx parameters from v1.3.46, CC before
            self.hw.on_connected(dev, t.board, tonex::PedalFw(next_ver).hw_check(t.board_build));
            if boot_changed && tonex::PedalFw(next_ver).out_modes() {
                let _ = dev.request_params(); // the Global output values live on the pedal
            }
            if boot_changed && next_ver.is_some_and(|v| v >= (1, 4, 0)) {
                let _ = dev.get_v16_fs_mode_cfg();
                let _ = dev.get_v16_fs_hold_cfg();
                let _ = dev.get_v16_fs_opts_cfg();
                self.fs_opts_probe_retries = 2;
                self.fs_opts_probe_next = Some(Instant::now() + Duration::from_secs(1));
                let _ = dev.get_v16_audio_mode();
                self.audio_mode_probe_retries = 2;
                self.audio_mode_probe_next = Some(Instant::now() + Duration::from_secs(1));
                let _ = dev.get_v16_bulk_extras(None);
                if next_ver.is_some_and(|v| v.0 != 2 && v >= pod_midi::tonex::EXT_CTRL_FW) {
                    let _ = dev.get_ext_ctrl(None);
                }
                if next_ver.is_some_and(|v| v.0 != 2 && v >= pod_midi::tonex::PEDAL_FS_FW) {
                    let active_s = t.active_slot.min((MAX_NUM_SLOTS - 1) as u8);
                    let _ = dev.get_pedal_fs(Some(active_s));
                    let _ = dev.get_pedal_fs(None);
                }
                if self.synced_after_connect
                    && next_ver.is_some_and(|v| v.0 != 2 && v >= pod_midi::tonex_scenes::SCENES_FW)
                {
                    let active_s = t.active_slot.min((MAX_NUM_SLOTS - 1) as u8);
                    let _ = dev.get_scenes_meta(Some(active_s));
                }
                if tonex::PedalFw(next_ver).ac200_ir() {
                    for s in 0..tonex::CAB_AC200_SLOTS as u8 {
                        let _ = dev.get_ac200_slot(s);
                    }
                }
            }
            if boot_changed && !dev.is_ble_transport() && tonex::PedalFw(next_ver).usb_audio_modes() {
                let _ = dev.request_usb_audio();
            }
            if boot_changed && next_ver >= Some(tonex::BOARD_CHECK_FW) {
                let _ = dev.request_board_check();
            }
        }
        if boot_changed {
            self.fw_installed = None;
            self.fw_installed_asked = false;
            self.board_confirmed = None;
        }
        match t.booted_from_flash {
            Some(true) => self.fw_installed = Some(tonex::InstalledFirmware::Same),
            // Loaded into RAM (e.g. a Step 1 test): ask the pedal what's in flash, once. A RAM-only
            // board has IK's firmware in flash and never reads it.
            Some(false)
                if !self.fw_installed_asked
                    && t.board.can_install(t.board_build)
                    && (t.fw_major, t.fw_minor, t.fw_patch) >= (1, 2, 14) =>
            {
                self.fw_installed_asked = true;
                if let Some(dev) = self.device.as_mut() {
                    let _ = dev.request_installed_match();
                }
            }
            _ => {}
        }
        self.save_midi_map_if_due();

        // Once per connection: resolve the pedal's setlist BEFORE expanding any setlist so
        // `infer_pedal_setlist` is never polluted by synthetic empty slots and an unrelated
        // setlist is never mutated/persisted when reconnect jumps to the pedal's own setlist.
        // Never overwrite ToneX One RAM automatically on connect (#21); the user clicks
        // "Push to Pedal" whenever they explicitly want to send a PC setlist to hardware.
        let mut initial_connect_sync = false;
        let mut jumped_setlist_on_connect = false;
        if !self.synced_after_connect {
            self.synced_after_connect = true;
            initial_connect_sync = true;
            // Unsaved edits stay (kept from the last session, or from before an unplug / power
            // cycle): the pedal gets them again when it plays that preset (v1.5.14). The undo
            // history starts over.
            self.had_unsaved_before_reconnect = self.has_unsaved_changes();
            self.undo = (0..MAX_NUM_SLOTS).map(|_| UndoHistory::default()).collect();
            self.push_setlist_prompt = None;
            // A replaced setlist isn't looked for: its new presets could match the old ones the
            // pedal plays, and taking them for the same would let edits go live without a Push.
            let known_on_pedal = match self.pedal_setlist {
                PedalSetlist::Known(i) if i < self.setlists.len() => Some(i),
                PedalSetlist::Replaced => None,
                PedalSetlist::Unknown | PedalSetlist::Known(_) => self.infer_pedal_setlist(&t),
            };
            if let Some(p_idx) = known_on_pedal {
                self.pedal_setlist = PedalSetlist::Known(p_idx);
                if p_idx != self.active_setlist {
                    self.active_setlist = p_idx;
                    self.fit_active_setlist_to_pedal();
                    let p_slot = self.clamp_slot(t.active_slot);
                    self.pull_prompt = None; // it asked about the setlist shown before
                    self.active_slot = p_slot;
                    self.selected_slot = p_slot;
                    self.follow_bank_for_slot(p_slot);
                    self.baseline = None;
                    self.draft_replayed_slot = None;
                    self.pending_jump_scene = None;
                    self.scenes_hydrated_slot = None;
                    self.save_bank();
                    jumped_setlist_on_connect = true;
                }
            }
        }
        self.fit_active_setlist_to_pedal();

        let new_slot = self.clamp_slot(t.active_slot);
        let suppressed = self.suppress_hw_readback();
        let browsing_other = self.is_browsing_other_setlist();
        let mut slot_requested = false;
        if !browsing_other && new_slot != self.active_slot && !suppressed {
            if self.di_pre_rec_route.is_some() {
                self.di_looper.stop();
                self.di_pre_rec_route = None;
            }
            self.stash_active_if_dirty();
            self.clear_pending_slot_sends();
            self.active_slot = new_slot;
            self.selected_slot = new_slot;
            self.follow_bank_for_slot(new_slot);
            self.baseline = None;
            self.draft_replayed_slot = None;
            self.pending_jump_scene = None;
            self.scenes_hydrated_slot = None;
            self.arm_readback_suppression(500);
            self.arm_cpu_warn_suppress(1500);
            if let Some(dev) = self.device.as_mut() {
                let _ = dev.request_fx_state();
                let _ = dev.request_slot_state(new_slot);
                if self.fw_ver.is_some_and(|v| v.0 != 2 && v >= pod_midi::tonex::PEDAL_FS_FW) {
                    let _ = dev.get_pedal_fs(Some(new_slot));
                }
                if self.fw_ver.is_some_and(|v| v.0 != 2 && v >= pod_midi::tonex_scenes::SCENES_FW) {
                    let _ = dev.get_scenes_meta(Some(new_slot));
                }
            }
            slot_requested = true;
        }
        self.cpu_pct = t.cpu_pct;
        self.temp_c = t.temp_c;
        let cpu_suppressed = self.cpu_warn_suppressed();
        if cpu_suppressed {
            self.cpu_warn_streak = 0;
        } else if t.cpu_pct >= 90 {
            self.cpu_warn_streak = self.cpu_warn_streak.saturating_add(1);
            if self.cpu_warn_streak >= 2 && self.cpu_warn_armed {
                self.cpu_warn_popup = true;
                self.cpu_warn_armed = false;
            }
        } else {
            self.cpu_warn_streak = 0;
            if t.cpu_pct < 85 {
                self.cpu_warn_armed = true;
            }
        }
        self.valid_mask = t.valid_mask;
        self.bypass = t.bypass;
        if self.bypass {
            self.env_trig_meter_cc = 0;
        }
        // Skip overwriting live preset scalars while browsing another setlist or while a draft
        // replay / slot switch is in flight so an older `ping()` telemetry packet can never
        // clobber Gain/EQ/Volume/Route/Color!
        let has_unreplayed_draft = self.draft_replayed_slot != Some(self.active_slot)
            && self.unsaved_drafts[self.active_slot as usize].is_some();
        let just_edited = self.status_values_edited_until.is_some();
        if !browsing_other && !suppressed && !just_edited && !has_unreplayed_draft && new_slot == self.active_slot {
            self.gain = t.gain;
            self.bass = t.bass;
            self.mid = t.mid;
            self.treble = t.treble;
            self.volume = t.volume;
            if !self.pedal_fw().out_modes() {
                self.route_mode = t.route_mode; // v1.3.51+ reports only the old view: the app keeps its own
            }
            self.color_idx = t.color_idx;
            self.fx[FX_NAM1].p[0] = t.gain;
            self.fx[FX_EQ].p[0] = t.bass;
            self.fx[FX_EQ].p[1] = t.mid;
            self.fx[FX_EQ].p[2] = t.treble;
        }

        if initial_connect_sync {
            if !slot_requested {
                if let Some(dev) = self.device.as_mut() {
                    if jumped_setlist_on_connect {
                        let _ = dev.request_fx_state();
                    }
                    let _ = dev.request_slot_state(new_slot);
                    if self.fw_ver.is_some_and(|v| v.0 != 2 && v >= pod_midi::tonex::PEDAL_FS_FW) {
                        let _ = dev.get_pedal_fs(Some(new_slot));
                    }
                    if self.fw_ver.is_some_and(|v| v.0 != 2 && v >= pod_midi::tonex_scenes::SCENES_FW) {
                        let _ = dev.get_scenes_meta(Some(new_slot));
                    }
                }
            }
            if jumped_setlist_on_connect {
                let name = &self.setlists[self.active_setlist].name;
                self.status = Some(format!("Connected - loaded live pedal state (\"{name}\")"));
            }
            if t.booted_from_flash == Some(false) && self.status.is_none() {
                self.status = Some(if !t.board.can_install(t.board_build) {
                    format!(
                        "Connected to the {} (RAM test build {}) - changes last until it powers off",
                        t.board.usb_name(),
                        self.fw_version_label().unwrap_or_default()
                    )
                } else {
                    "Connected (RAM boot) - live pedal state read; use \"Push to Pedal\" to upload setlist".into()
                });
            }
        }
        if first_heard {
            self.firmware_heard();
        }
    }

    /// The pedal's auto-save setting. Presets it saved on its own (auto-save, or a controller's
    /// Save button) while OpenRig wasn't connected are read back and taken in.
    fn on_autosave_state(&mut self, a: tonex::AutosaveState) {
        self.autosave = Some(a);
        // The shown setlist isn't the one the pedal plays (its setlist was replaced here): a preset
        // it saved belongs to that one, not to this. Left unread and unacknowledged, so nothing
        // of it lands in the wrong setlist.
        if self.pedal_plays_another_setlist() {
            return;
        }
        let page = a.page as usize;
        if page >= 10 {
            return;
        }
        let total = self.slot_count();
        let num_pages = total.div_ceil(LEGACY_NUM_SLOTS).min(10);
        if a.saved_mask != 0 {
            let base = page.saturating_mul(LEGACY_NUM_SLOTS);
            let new = a.saved_mask & !self.autosave_reading[page];
            if new != 0 {
                self.autosave_reading[page] |= new;
                if let Some(dev) = self.device.as_mut() {
                    for off in (0..LEGACY_NUM_SLOTS).filter(|o| new & (1 << o) != 0) {
                        let s = base + off;
                        if s < total {
                            let _ = dev.request_slot_state(s as u8);
                        } else {
                            // Slot past bank length: clear pending bit so we never stall.
                            self.autosave_reading[page] &= !(1u16 << off);
                        }
                    }
                }
            }
        }
        // On FW >= 1.4.0, step through autosave pages 0..num_pages sequentially.
        if self.autosave_reading[page] == 0 {
            self.advance_autosave_page(page, num_pages);
        }
    }

    fn advance_autosave_page(&mut self, page: usize, num_pages: usize) {
        if self.fw_ver.is_some_and(|v| v >= pod_midi::tonex_proto::SLOTS_150_FW)
            && page + 1 < num_pages
        {
            if let Some(dev) = self.device.as_mut() {
                let _ = dev.request_autosave_state_page((page + 1) as u8);
            }
        }
    }

    /// A preset as stored on the pedal (`0x25` -> `0x63`): always updates `pedal_stored[slot]`
    /// (and sets the active slot's true saved `baseline`, never poisoned by volatile live RAM).
    /// When requested by [`Self::on_autosave_state`], also takes the saved preset into PC storage.
    fn on_stored_preset(&mut self, slot: u8, stored: Option<&tonex::StoredPreset>) {
        let idx = slot as usize;
        let page = idx / LEGACY_NUM_SLOTS;
        let bit = 1u16 << (idx % LEGACY_NUM_SLOTS);
        let is_autosave_read = page < 10 && (self.autosave_reading[page] & bit) != 0;
        let in_setlist = idx < self.presets().len();
        let snap = if in_setlist {
            stored.map(|sp| self.snapshot_from_stored_with(slot, &self.presets()[idx], sp))
        } else {
            None
        };
        if let Some(dst) = self.pedal_stored.get_mut(idx) {
            *dst = snap.clone();
        }
        if stored.is_some() && in_setlist {
            // Its per-type memory: the app's copy takes it too when this read takes the preset in.
            self.request_slot_type_mem(slot, is_autosave_read);
        }
        if in_setlist && slot == self.active_slot && !self.pedal_plays_another_setlist() {
            if let Some(s) = snap {
                // First stored-preset readback on a freshly entered clean slot (#50): align live
                // scalars that `0x73` doesn't carry (and that v1.3.51+ `ping()` skips for
                // `route_mode` or while readback suppression is armed) before locking `baseline`.
                if self.baseline.as_ref().is_none_or(|b| b.slot != slot)
                    && self.unsaved_drafts.get(idx).is_none_or(Option::is_none)
                {
                    self.color_idx = s.color_idx;
                    self.volume = s.volume;
                    self.route_mode = s.route_mode;
                    self.scenes = s.scenes.clone();
                    if let Some((_, jscene)) = self.pending_jump_scene.filter(|&(js, _)| js == slot) {
                        let want = (jscene as usize).min(self.scenes.count_clamped().saturating_sub(1));
                        self.scenes.active = want as u8;
                        if let Some(sc) = self.scenes.scenes.get(want).cloned() {
                            self.apply_scene_snap_to_live(&sc);
                        }
                    }
                }
                self.baseline = Some(s);
                self.stash_active_if_dirty(); // the draft, measured against the true saved copy
            }
        }
        if !is_autosave_read {
            return;
        }
        self.autosave_reading[page] &= !bit;
        if let Some(sp) = stored {
            if in_setlist {
                let new_snap = self.snapshot_from_stored_with(slot, &self.presets()[idx], sp);
                self.apply_snapshot_to_preset(slot, &new_snap);
                if let Some(d) = self.unsaved_drafts.get_mut(idx) {
                    *d = None;
                }
                self.autosave_taken.push(slot);
            }
        }
        if self.autosave_reading[page] == 0 {
            if !self.autosave_taken.is_empty() {
                match self.save_bank_now() {
                    Ok(()) => {
                        let mut ack_masks = [0u16; 10];
                        for &s in &self.autosave_taken {
                            let p = (s as usize) / LEGACY_NUM_SLOTS;
                            let b = 1u16 << ((s as usize) % LEGACY_NUM_SLOTS);
                            if p < ack_masks.len() {
                                ack_masks[p] |= b;
                            }
                        }
                        if let Some(dev) = self.device.as_mut() {
                            for (p, &mask) in ack_masks.iter().enumerate() {
                                if mask != 0 {
                                    let _ = dev.autosave_taken_page(mask, p as u8);
                                }
                            }
                        }
                        let names: Vec<String> = self
                            .autosave_taken
                            .iter()
                            .map(|&s| {
                                let name = self.presets().get(s as usize).map(|p| p.name.trim()).unwrap_or("");
                                if name.is_empty() { format!("slot {}", s + 1) } else { format!("{} {}", s + 1, name) }
                            })
                            .collect();
                        let n = names.len();
                        self.status = Some(format!(
                            "Took in {} saved on the pedal: {}",
                            if n == 1 { "1 preset".to_string() } else { format!("{n} presets") },
                            names.join(", ")
                        ));
                    }
                    Err(e) => {
                        self.bank_writer.record_error(e.clone());
                        self.error = Some(format!("Could not save imported pedal preset(s): {e}"));
                    }
                }
                self.autosave_taken.clear();
            }
            // Advance even when a readback returned empty/NAK (that slot's bit stays
            // unacknowledged for retry while later pages are not starved).
            let num_pages = self.slot_count().div_ceil(LEGACY_NUM_SLOTS).min(10);
            self.advance_autosave_page(page, num_pages);
        }
    }

    /// Progress `(completed, total)` while a bulk "Import all from pedal" transfer is running.
    pub fn pedal_pull_progress(&self) -> Option<(u8, u8)> {
        self.pedal_pull_job.as_ref().map(|job| (job.completed(), job.total))
    }

    /// Returns `Some(preset_count)` when this is a brand-new install (no saved bank yet) connected
    /// to a pedal that holds stored presets, so the UI can offer a one-click import banner.
    pub fn show_fresh_pull_prompt(&self) -> Option<usize> {
        if !self.is_connected()
            || !self.is_fresh_bank
            || self.fresh_prompt_dismissed
            || self.pedal_pull.is_some()
            || self.pedal_setlist.is_known()
        {
            return None;
        }
        let count = self
            .pedal_session
            .filled_count()
            .max(self.valid_mask.count_ones() as usize);
        (count > 0).then_some(count)
    }

    /// Once a bulk pull finishes (and the pedal's MIDI table readback has completed), returns all
    /// onboard MIDI mappings stored on the pedal so `app.rs` can take them into the app's map.
    pub fn take_pulled_pedal_midi(&mut self) -> Option<Vec<pod_midi::map::Mapping>> {
        if !self.pending_pull_midi {
            return None;
        }
        let rb = self.map_readback.as_ref()?;
        if !rb.done {
            return None;
        }
        self.pending_pull_midi = false;
        let all: Vec<_> = rb.all.iter().filter_map(tonex::pedal_entry_mapping).collect();
        if all.is_empty() {
            None
        } else {
            Some(all)
        }
    }

    fn unique_pedal_setlist_name(&self) -> String {
        let pedal = self.pedal_name();
        let base = format!("From {pedal}");
        if !self.setlists.iter().any(|s| s.name.eq_ignore_ascii_case(&base)) {
            return base;
        }
        for n in 2..=99 {
            let cand = format!("{base} ({n})");
            if !self.setlists.iter().any(|s| s.name.eq_ignore_ascii_case(&cand)) {
                return cand;
            }
        }
        format!("{base} ({})", self.setlists.len() + 1)
    }

    /// Why an import from the pedal can't start right now, if it can't.
    fn pull_blocked(&self) -> Option<&'static str> {
        if self.pedal_pull.is_some() || self.pedal_pull_job.is_some() {
            Some("An import from the pedal is already running.")
        } else if self.backup_running() || self.flash_op_running() {
            Some("Wait until the firmware backup or install has finished, then import from the pedal.")
        } else if self.device.is_none() {
            Some("Connect the pedal to import its presets.")
        } else {
            None
        }
    }

    /// Where "Import all" lands: the active setlist (`overwrite_current`), the untouched first-run
    /// setlist, or a new "From ToneX One" setlist.
    fn pull_all_dest(&self, overwrite_current: bool) -> PullDest {
        if overwrite_current {
            PullDest::Overwrite(self.active_setlist.min(self.setlists.len().saturating_sub(1)))
        } else if self.is_fresh_bank && self.setlists.len() == 1 {
            PullDest::FreshBank
        } else {
            PullDest::NewSetlist
        }
    }

    /// Hands the device to a [`PedalPullJob`] for slots `start..end`. Nothing in the setlists
    /// changes until every slot has been read ([`Self::apply_pulled_bank_data`]).
    fn start_pedal_pull(&mut self, dest: PullDest, start: u8, end: u8, status: String) {
        if let Some(why) = self.pull_blocked() {
            self.error = Some(why.into());
            return;
        }
        if self.device.as_ref().is_some_and(TonexMidi::is_stalled) {
            self.handle_disconnect();
            self.error = Some(PullFailure::LinkLost.message());
            return;
        }
        let Some(dev) = self.device.take() else {
            return;
        };
        self.pedal_pull = Some(PedalPullState { dest, pulled_presets: 0, pulled_captures: 0, pulled_irs: 0 });
        self.pedal_pull_job = Some(PedalPullJob::start(dev, start, end, self.supports_asset_readback(), self.hw_supports_v16(), self.has_ext_ctrl_fw(), self.has_pedal_fs_fw(), self.has_scenes_fw(), self.ctx.clone()));
        self.status = Some(status);
    }

    /// Starts importing all 16 stored presets (plus names, per-type memory, and onboard MIDI
    /// mappings) from the connected ToneX One into either the active setlist (`overwrite_current`)
    /// or a new `"From ToneX One"` setlist.
    fn start_pull_all_from_pedal(&mut self, overwrite_current: bool) {
        let pedal = self.pedal_name();
        let dest = self.pull_all_dest(overwrite_current);
        let total = self.pedal_slot_count();
        self.start_pedal_pull(dest, 0, total as u8, format!("Importing presets from {pedal} (0 / {total})..."));
    }

    /// Starts pulling a single preset slot (including compiled NAM captures & IRs on FW v1.3.60+)
    /// from the connected ToneX One into the active setlist's `slot` (#45).
    fn start_pull_single_slot(&mut self, slot: u8) {
        let pedal = self.pedal_name();
        let slot = self.clamp_slot(slot);
        self.start_pedal_pull(PullDest::Slot(slot), slot, slot + 1, format!("Pulling slot {} from {pedal}...", slot + 1));
    }

    /// Makes room for a pull that read every slot and returns the setlist it lands in. A target
    /// that changed meanwhile (setlist deleted, first-run bank no longer fresh) gets a new setlist.
    fn prepare_pull_target(&mut self, dest: PullDest) -> usize {
        let pedal = self.pedal_name();
        let clear = |sl: &mut TonexSetlist| sl.slots.iter_mut().for_each(|p| *p = TonexPreset::default());
        match dest {
            PullDest::Slot(_) => self.active_setlist.min(self.setlists.len().saturating_sub(1)),
            PullDest::Overwrite(i) if i < self.setlists.len() => {
                clear(&mut self.setlists[i]);
                i
            }
            PullDest::FreshBank if self.setlists.len() == 1 => {
                self.setlists[0].name = format!("{pedal}");
                clear(&mut self.setlists[0]);
                0
            }
            _ => {
                let name = self.unique_pedal_setlist_name();
                self.setlists.push(TonexSetlist::empty(name));
                self.setlists.len() - 1
            }
        }
    }

    fn apply_pulled_slot_stored(
        &mut self,
        target: usize,
        slot: u8,
        stored: Option<&tonex::StoredPreset>,
    ) {
        let idx = slot as usize;
        if idx >= MAX_NUM_SLOTS {
            return;
        }
        if let Some(sl) = self.setlists.get_mut(target) {
            if idx >= sl.slots.len() {
                sl.ensure_slot_count(idx + 1);
            }
        }
        if let Some(sp) = stored {
            let Some(dest_preset) = self.setlists.get(target).and_then(|sl| sl.slots.get(idx)) else {
                return;
            };
            let mut snap = self.snapshot_from_stored_with(slot, dest_preset, sp);
            let pulled_knobs = sp
                .fx
                .knobs
                .map(|raw| TonexKnobMap::from_wire(&raw))
                .unwrap_or_default();
            snap.knobs = pulled_knobs;
            snap.knob_mode = if pulled_knobs == TonexKnobMap::default() {
                KnobMode::Factory
            } else {
                KnobMode::Custom
            };
            snap.cab_ir = [None, None];
            snap.cab_ir_name = [String::new(), String::new()];
            snap.nam = Default::default();
            snap.v16_extras = TonexV16PresetExtras::default();
            snap.scenes = pod_midi::tonex_scenes::TonexSceneBank::default();
            if let Some(sl) = self.setlists.get_mut(target) {
                if let Some(p) = sl.slots.get_mut(idx) {
                    *p = TonexPreset::default();
                }
            }
            let prev_active = self.active_setlist;
            self.active_setlist = target;
            self.apply_snapshot_to_preset(slot, &snap);
            if let Some(p) = self
                .setlists
                .get_mut(target)
                .and_then(|sl| sl.slots.get_mut(idx))
            {
                p.name = self
                    .pedal_session
                    .name(slot)
                    .map(str::to_string)
                    .unwrap_or_else(|| format!("Preset {}", slot + 1));
                p.capture_path = None;
                p.nam1_name.clear();
                p.nam2_capture_path = None;
                p.nam2_name.clear();
            }
            self.active_setlist = prev_active;
            self.pedal_stored[idx] = Some(snap);
            self.request_slot_type_mem(slot, true);
            if let Some(p) = self.pedal_pull.as_mut() {
                p.pulled_presets = p.pulled_presets.saturating_add(1);
            }
        } else {
            self.pedal_stored[idx] = None;
            if let Some(p) = self.setlists.get_mut(target).and_then(|sl| sl.slots.get_mut(idx)) {
                *p = TonexPreset::default();
            }
        }
    }

    /// Applies a finished pull: all of it when every slot was read, nothing when it stopped early.
    fn apply_pulled_bank_data(&mut self, data: PulledBankData) {
        let PulledBankData { presets, slots, failure, passthrough } = data;
        self.replay_events.extend(passthrough);
        let Some(dest) = self.pedal_pull.as_ref().map(|p| p.dest) else {
            return;
        };
        if let Some(f) = failure {
            self.pedal_pull = None;
            self.status = None;
            self.error = Some(f.message());
            return;
        }
        if let Some(entries) = presets {
            self.pedal_session.on_presets(&entries);
        }
        let target = self.prepare_pull_target(dest);
        let min_slots = self.slot_count();
        let dst_len = if let Some(sl) = self.setlists.get_mut(target) {
            let need = slots.iter().map(|s| s.slot as usize + 1).max().unwrap_or(LEGACY_NUM_SLOTS);
            sl.ensure_slot_count(need.max(min_slots));
            sl.slots.len()
        } else {
            return;
        };
        let mut pulled_masks = [0u16; 10];
        for slot_data in slots {
            let idx = slot_data.slot as usize;
            if idx >= dst_len {
                continue;
            }
            let slot = slot_data.slot;
            let page = idx / LEGACY_NUM_SLOTS;
            if page < pulled_masks.len() {
                pulled_masks[page] |= 1u16 << (idx % LEGACY_NUM_SLOTS);
            }
            self.apply_pulled_slot_stored(target, slot, slot_data.stored.as_ref());
            if slot_data.stored.is_some() {
                if let Some(mut extras) = slot_data.v16_extras {
                    if let Some(pfs) = slot_data.pedal_fs {
                        extras.pedal_fs = pfs.sanitized();
                    }
                    if let Some(p) = self
                        .setlists
                        .get_mut(target)
                        .and_then(|sl| sl.slots.get_mut(idx))
                    {
                        p.v16_extras = extras;
                    }
                    if let Some(snap) = self.pedal_stored.get_mut(idx).and_then(|s| s.as_mut()) {
                        snap.v16_extras = extras;
                    }
                    if target == self.active_setlist && slot == self.active_slot {
                        self.v16_extras = extras;
                    }
                } else if let Some(pfs) = slot_data.pedal_fs {
                    let clean = pfs.sanitized();
                    if let Some(p) = self
                        .setlists
                        .get_mut(target)
                        .and_then(|sl| sl.slots.get_mut(idx))
                    {
                        p.v16_extras.pedal_fs = clean;
                    }
                    if let Some(snap) = self.pedal_stored.get_mut(idx).and_then(|s| s.as_mut()) {
                        snap.v16_extras.pedal_fs = clean;
                    }
                    if target == self.active_setlist && slot == self.active_slot {
                        self.v16_extras.pedal_fs = clean;
                    }
                }
                if let Some(sb) = slot_data.scenes {
                    let act = sb.active_clamped();
                    let active_snap = sb.scenes.get(act).cloned();
                    if let Some(p) = self
                        .setlists
                        .get_mut(target)
                        .and_then(|sl| sl.slots.get_mut(idx))
                    {
                        p.scenes = sb.clone();
                        if let Some(ref sc) = active_snap {
                            if act > 0 {
                                scenes::apply_snap_to_preset(p, sc);
                            }
                        }
                    }
                    if let Some(snap) = self.pedal_stored.get_mut(idx).and_then(|s| s.as_mut()) {
                        snap.scenes = sb.clone();
                        if let Some(ref sc) = active_snap {
                            if act > 0 {
                                scenes::apply_snap_to_saved(snap, sc);
                            }
                        }
                    }
                    if target == self.active_setlist && slot == self.active_slot {
                        self.scenes = sb;
                        if let Some(ref sc) = active_snap {
                            if act > 0 {
                                self.apply_scene_snap_to_live(sc);
                            }
                        }
                    }
                }
                if let Some(ext_ctrl) = slot_data.ext_ctrl {
                    if let Some(p) = self
                        .setlists
                        .get_mut(target)
                        .and_then(|sl| sl.slots.get_mut(idx))
                    {
                        p.knobs.ext_ctrl = ext_ctrl;
                        if ext_ctrl.is_some() && p.knob_mode.is_none_or(|m| m == KnobMode::Factory) {
                            p.knob_mode = Some(KnobMode::Custom);
                        }
                    }
                    if let Some(snap) = self.pedal_stored.get_mut(idx).and_then(|s| s.as_mut()) {
                        snap.knobs.ext_ctrl = ext_ctrl;
                        if ext_ctrl.is_some() && snap.knob_mode == KnobMode::Factory {
                            snap.knob_mode = KnobMode::Custom;
                        }
                    }
                    if target == self.active_setlist && slot == self.active_slot {
                        self.knobs.ext_ctrl = ext_ctrl;
                        if ext_ctrl.is_some() && self.knob_mode == KnobMode::Factory {
                            self.knob_mode = KnobMode::Custom;
                        }
                    }
                }
                if let Some(assets) = slot_data.assets_meta {
                    if let Some(p) = self
                        .setlists
                        .get_mut(target)
                        .and_then(|sl| sl.slots.get_mut(idx))
                    {
                        if assets[0].present && !assets[0].name.is_empty() {
                            p.nam1_name = assets[0].name.clone();
                        }
                        if assets[1].present && !assets[1].name.is_empty() {
                            p.nam2_name = assets[1].name.clone();
                        }
                        if assets[2].present {
                            if !assets[2].name.is_empty() {
                                p.cab1_ir_name = assets[2].name.clone();
                            }
                            p.cab1_ir_long = assets[2].long_ir;
                            p.cab1_ac200_slot = assets[2].ac200_slot;
                        }
                        if assets[3].present && !assets[3].name.is_empty() {
                            p.cab2_ir_name = assets[3].name.clone();
                        }
                    }
                    if assets[2].ac200_slot.is_some() {
                        if let Some(snap) = self.pedal_stored.get_mut(idx).and_then(|s| s.as_mut()) {
                            snap.cab1_ac200_slot = assets[2].ac200_slot;
                            snap.cab1_ir_long = false;
                            if !assets[2].name.is_empty() {
                                snap.cab_ir_name[0] = assets[2].name.clone();
                            }
                        }
                    }
                }
                for (item, bytes) in slot_data.downloaded {
                    self.save_pulled_asset(target, slot, &item, &bytes);
                }
            }
        }
        self.finish_pedal_pull(target);
        // A pedal auto-save read whose answer the pull used: ask again so it completes as usual.
        if let Some(dev) = self.device.as_mut() {
            for page in 0..pulled_masks.len() {
                let pending = self.autosave_reading[page] & pulled_masks[page];
                if pending != 0 {
                    let base = page * LEGACY_NUM_SLOTS;
                    for off in 0..LEGACY_NUM_SLOTS {
                        if pending & (1u16 << off) != 0 {
                            let s = base + off;
                            if s < MAX_NUM_SLOTS {
                                let _ = dev.request_slot_state(s as u8);
                            }
                        }
                    }
                }
            }
        }
    }

    fn supports_asset_readback(&self) -> bool {
        self.fw_ver.is_some_and(|v| v >= (1, 3, 60))
    }

    fn supports_flush_persist(&self) -> bool {
        self.connected_fw_from((1, 3, 60))
    }

    fn save_pulled_asset(&mut self, target: usize, slot: u8, item: &AssetPullItem, bytes: &[u8]) {
        let dir = pod_store::data_dir().join("imported");
        let _ = std::fs::create_dir_all(&dir);
        let raw_stem = if item.name.trim().is_empty() {
            match item.kind {
                0 => format!("Slot{}_NAM1", slot + 1),
                1 => format!("Slot{}_NAM2", slot + 1),
                2 => format!("Slot{}_Cab1_IR", slot + 1),
                _ => format!("Slot{}_Cab2_IR", slot + 1),
            }
        } else {
            item.name.trim().to_string()
        };
        let safe_stem = openrig_core::store::safe_file_name(&raw_stem);
        let safe_stem = if safe_stem.is_empty() { format!("asset_s{}", slot + 1) } else { safe_stem };

        let (file_bytes, ext, is_capture) = if item.kind == 0 || item.kind == 1 {
            if bytes.len() < tonex::A2LITE_WEIGHT_COUNT * 4 {
                return;
            }
            let mut weights = Vec::with_capacity(tonex::A2LITE_WEIGHT_COUNT);
            for chunk in bytes[..tonex::A2LITE_WEIGHT_COUNT * 4].chunks_exact(4) {
                weights.push(f32::from_le_bytes([chunk[0], chunk[1], chunk[2], chunk[3]]));
            }
            let Ok(namb) = tonex::encode_a2lite_namb(&weights, 48_000.0, None) else {
                return;
            };
            (namb, "namb", true)
        } else {
            if bytes.len() < 2 {
                return;
            }
            let mut pcm = Vec::with_capacity(bytes.len() / 2);
            for chunk in bytes.chunks_exact(2) {
                pcm.push(i16::from_le_bytes([chunk[0], chunk[1]]));
            }
            (tonex::encode_ir_wav_f32(&pcm, item.scale), "wav", false)
        };

        let sha = tonex::sha256_hex(&tonex::sha256_bytes(&file_bytes));
        let path = dir.join(format!("{safe_stem}_{}.{ext}", &sha[..8]));
        if !path.exists() {
            let _ = std::fs::write(&path, &file_bytes);
        }
        let path_str = path.to_string_lossy().to_string();
        let idx = slot as usize;
        if idx >= MAX_NUM_SLOTS {
            return;
        }
        if let Some(sl) = self.setlists.get_mut(target) {
            if idx >= sl.slots.len() {
                sl.ensure_slot_count(idx + 1);
            }
        }
        if let Some(p) = self.setlists.get_mut(target).and_then(|sl| sl.slots.get_mut(idx)) {
            match item.kind {
                0 => {
                    p.capture_path = Some(path_str.clone());
                    p.nam1_name = raw_stem.clone();
                }
                1 => {
                    p.nam2_capture_path = Some(path_str.clone());
                    p.nam2_name = raw_stem.clone();
                }
                2 => {
                    p.cab1_ir_path = Some(path_str.clone());
                    p.cab1_ir_name = raw_stem.clone();
                    p.cab1_ir_long = item.long_ir;
                }
                _ => {
                    p.cab2_ir_path = Some(path_str.clone());
                    p.cab2_ir_name = raw_stem.clone();
                }
            }
        }
        if let Some(snap) = self.pedal_stored[idx].as_mut() {
            match item.kind {
                0 | 1 => {
                    let n = &mut snap.nam[item.kind as usize];
                    n.path = Some(path_str);
                    n.name = raw_stem;
                }
                2 => {
                    snap.cab_ir[0] = Some(path_str);
                    snap.cab_ir_name[0] = raw_stem;
                    snap.cab1_ir_long = item.long_ir;
                }
                3 => {
                    snap.cab_ir[1] = Some(path_str);
                    snap.cab_ir_name[1] = raw_stem;
                }
                _ => {}
            }
        }
        if let Some(pull) = self.pedal_pull.as_mut() {
            if is_capture {
                pull.pulled_captures = pull.pulled_captures.saturating_add(1);
            } else {
                pull.pulled_irs = pull.pulled_irs.saturating_add(1);
            }
        }
    }

    fn finish_pedal_pull(&mut self, target: usize) {
        let pedal = self.pedal_name();
        let Some(pull) = self.pedal_pull.take() else {
            return;
        };
        self.is_fresh_bank = false;
        self.fresh_prompt_dismissed = true;
        if let PullDest::Slot(slot) = pull.dest {
            let idx = self.clamp_slot(slot) as usize;
            self.unsaved_drafts[idx] = None;
            if slot == self.active_slot {
                if let Some(snap) = self.pedal_stored[idx].clone() {
                    self.set_from_snapshot(&snap);
                    self.sync_live_ir_from_preset(slot);
                    self.baseline = Some(snap);
                } else {
                    self.baseline = Some(self.preset_snapshot(slot));
                }
            }
            self.save_bank();
            let assets_note = if pull.pulled_captures > 0 || pull.pulled_irs > 0 {
                format!(
                    " ({} capture{}, {} IR{})",
                    pull.pulled_captures,
                    if pull.pulled_captures == 1 { "" } else { "s" },
                    pull.pulled_irs,
                    if pull.pulled_irs == 1 { "" } else { "s" },
                )
            } else {
                String::new()
            };
            self.status = Some(format!("Pulled slot {}{assets_note} from {pedal}", slot + 1));
            return;
        }
        self.active_setlist = target;
        self.pedal_setlist = PedalSetlist::Known(target);
        self.unsaved_drafts = vec![None; MAX_NUM_SLOTS];
        let active = self.clamp_slot(self.active_slot) as usize;
        if let Some(snap) = self.pedal_stored[active].clone() {
            self.set_from_snapshot(&snap);
            self.sync_live_ir_from_preset(self.active_slot);
            self.baseline = Some(snap);
        } else {
            self.baseline = Some(self.preset_snapshot(self.active_slot));
        }
        self.pending_pull_midi = true;
        self.save_bank();
        let n = pull.pulled_presets;
        let sl_name = self
            .setlists
            .get(target)
            .map(|s| s.name.as_str())
            .unwrap_or(pedal);
        let assets_note = if pull.pulled_captures > 0 || pull.pulled_irs > 0 {
            format!(
                " ({} capture{}, {} IR{})",
                pull.pulled_captures,
                if pull.pulled_captures == 1 { "" } else { "s" },
                pull.pulled_irs,
                if pull.pulled_irs == 1 { "" } else { "s" },
            )
        } else {
            String::new()
        };
        let suffix = if matches!(pull.dest, PullDest::Overwrite(_) | PullDest::FreshBank) {
            ""
        } else {
            " (existing setlists kept untouched)"
        };
        self.status = Some(format!(
            "Imported {}{assets_note} from {pedal} into \"{sl_name}\"{suffix}",
            if n == 1 { "1 preset".to_string() } else { format!("{n} presets") }
        ));
    }

    fn apply_snapshot_to_preset(&mut self, slot: u8, snap: &SavedSnapshot) {
        let idx = self.clamp_setlist_slot(slot) as usize;
        if let Some(p) = self.presets_mut().get_mut(idx) {
            snapshot_into_preset(p, snap);
        }
    }

    /// `slot`'s preset with what plays now: the saved one, plus the live (unsaved) edits when
    /// it's the active preset. What Duplicate and the exports take.
    fn live_preset(&self, slot: u8) -> TonexPreset {
        let mut p = self.presets()[self.clamp_slot(slot) as usize].clone();
        if slot == self.active_slot {
            snapshot_into_preset(&mut p, &self.live_snapshot());
        }
        p
    }

    fn apply_fx_state(&mut self, st: TonexFxState) {
        if self.is_browsing_other_setlist() {
            return;
        }
        let slot = self.clamp_slot(st.slot);
        let slot_changed = self.active_slot != slot;
        // If we are in the middle of switching slots or reconnecting to a specific slot, ignore a
        // stale `0x73` packet from the previous slot so it can't yank us back or overwrite edits.
        if slot_changed && self.suppress_hw_readback() {
            return;
        }
        if slot_changed {
            if self.di_pre_rec_route.is_some() {
                self.di_looper.stop();
                self.di_pre_rec_route = None;
            }
            self.stash_active_if_dirty();
            self.clear_pending_slot_sends();
            self.draft_replayed_slot = None;
            self.pending_jump_scene = None;
            self.scenes_hydrated_slot = None;
        }
        self.active_slot = slot;
        self.selected_slot = slot;
        self.nam1_ready = st.nam1_ready;
        self.nam2_ready = st.nam2_ready;
        self.cab1_ir_ready = st.cab1_ir_ready;
        self.cab2_ir_ready = st.cab2_ir_ready;

        let entering_slot = slot_changed || self.draft_replayed_slot != Some(slot);
        if entering_slot {
            if let Some(draft) = self.unsaved_drafts[slot as usize].clone() {
                // Keep `unsaved_drafts[slot]` intact (never `.take()`-destroy it!) so rapid slot
                // switches, duplicate `0x73` packets, or unplug/replug can never lose it.
                self.set_from_snapshot(&draft);
                // After a restart, or a power cycle, the pedal plays the saved captures and IRs: the
                // edit's own go out again.
                let saved_p = self.preset_snapshot(slot);
                let loaded = self.change_captures(&saved_p, &mut draft.clone()).loaded;
                self.send_snapshot_live_diff(&draft, (!loaded).then_some(&st));
                if let Some(dev) = self.device.as_mut() {
                    let _ = dev.set_slot_draft(slot, true);
                }
                let saved_cab1_long = saved_p.cab1_ir_long || saved_p.cab1_ac200_slot.is_some();
                let draft_cab1_long = draft.cab1_ir_long || draft.cab1_ac200_slot.is_some();
                let shortened_cab1 = saved_cab1_long && !draft_cab1_long;
                if draft.cab1_ac200_slot != saved_p.cab1_ac200_slot {
                    if let Some(ac) = draft.cab1_ac200_slot {
                        if let Some(dev) = self.device.as_mut() {
                            let _ = dev.assign_ac200_to_slot(slot, Some(ac), true);
                        }
                    } else if let Some(path) = draft.cab_ir[0].as_deref() {
                        if Path::new(path).exists() {
                            let _ = self.upload_ir_file_with_len(slot, 0, path, draft.cab1_ir_long, true);
                        }
                    } else if let Some(dev) = self.device.as_mut() {
                        let _ = dev.clear_ir_unit(slot, 0);
                    }
                }
                for u in 0..2u8 {
                    if u == 0 && (draft.cab1_ac200_slot.is_some() || draft.cab1_ac200_slot != saved_p.cab1_ac200_slot) {
                        continue;
                    }
                    let len_changed = (u == 0 && draft.cab1_ir_long != saved_p.cab1_ir_long)
                        || (u == 1 && shortened_cab1);
                    if draft.cab_ir[u as usize] != saved_p.cab_ir[u as usize] || len_changed {
                        if let Some(path) = draft.cab_ir[u as usize].as_deref() {
                            if Path::new(path).exists() {
                                let _ = self.upload_ir_file_with_len(slot, u, path, draft.cab1_ir_long, true);
                            }
                        }
                    }
                }
                self.draft_replayed_slot = Some(slot);
                self.arm_readback_suppression(750);
            } else {
                self.apply_fx_state_fields(slot, &st, true);
                self.request_live_type_mem(slot);
                self.draft_replayed_slot = Some(slot);
                // No draft replay in flight on this slot: allow its incoming `ping()` scalars immediately.
                self.suppress_hw_readback_until = None;
            }
        } else if !self.suppress_hw_readback() || self.type_switch_waiting() {
            // Already settled on this slot & outside replay suppression (or the pedal's answer to a
            // type switch): accept real hardware edits
            // (e.g. physical pedal knob turns or external MIDI controller changes) and keep them stashed.
            self.apply_fx_state_fields(slot, &st, false);
            self.stash_active_if_dirty();
        }

        // Baseline is ALWAYS the true stored preset (`0x63` on FW v1.3.6+), NEVER volatile live RAM!
        if entering_slot || self.baseline.as_ref().is_none_or(|b| b.slot != slot) {
            if let Some(stored) = self.pedal_stored[slot as usize].clone() {
                self.baseline = Some(stored);
            } else if self.fw_ver.is_some_and(|v| v < (1, 3, 6)) {
                self.baseline = Some(self.preset_snapshot(slot));
            }
        }
        self.on_fx_state_for_type_switch();
    }

    #[cfg(test)]
    fn known_state_for_test(&self) -> TonexFxState {
        let cur = self.live_snapshot();
        Self::fx_state_from_snapshot(&cur, cur.knobs)
    }

    fn fx_state_from_snapshot(cur: &SavedSnapshot, knobs: TonexKnobMap) -> TonexFxState {
        let eq_fx = cur.eq_ext.for_block(FX_EQ);
        let mut eq_ext_blocks = [None; FX_NUM_BLOCKS];
        for (&b, cfg) in &cur.eq_ext.blocks {
            if b < FX_NUM_BLOCKS {
                eq_ext_blocks[b] = Some(cfg.to_bytes());
            }
        }
        TonexFxState {
            slot: cur.slot,
            nam1_ready: false,
            nam2_ready: false,
            cab1_ir_ready: false,
            cab2_ir_ready: false,
            cab1_ir_mode: if let Some(ac) = cur.cab1_ac200_slot {
                2 + (ac & 7)
            } else if cur.cab1_ir_long {
                1
            } else {
                0
            },
            order: cur.chain_order,
            lanes: cur.block_lane,
            split: cur.split,
            cab_mics: cur.cab_mics,
            eq_ext: Some(cur.eq_ext.preset.to_bytes()),
            eq_ext_blocks,
            knobs: Some(knobs.to_wire()),
            eq_cuts: Some([eq_fx.low_cut_cc, eq_fx.high_cut_cc]),
            fx_tone: Some(cur.fx_tone),
            mtap: Some(cur.mtap),
            tempo: None,
            dyneq: Some(cur.dyneq),
            nam_cal: Some(cur.nam_cal),
            eq_cut_ext: Some(cur.eq_cut_ext.clone()),
            blocks: cur.fx,
        }
    }

    fn apply_fx_state_fields(&mut self, slot: u8, st: &TonexFxState, entering_slot: bool) {
        // The saved captures and IRs only when the pedal enters the preset: later reports of the
        // same preset keep what's loaded (a replayed draft's own included).
        if entering_slot {
            self.sync_live_ir_from_preset(slot);
        }
        if (2..=7).contains(&st.cab1_ir_mode) {
            self.live_cab1_ac200_slot = Some(st.cab1_ir_mode - 2);
            self.live_cab1_ir_long = false;
        } else if st.cab1_ir_mode == 1 {
            self.live_cab1_ac200_slot = None;
            self.live_cab1_ir_long = true;
        } else if tonex::PedalFw(self.fw_ver).ac200_ir() && (entering_slot || st.blocks[FX_CAB1].model == 0) {
            self.live_cab1_ac200_slot = None;
            self.live_cab1_ir_long = false;
        }
        self.chain_order = st.order;
        self.block_lane = st.lanes;
        self.split = st.split;
        self.cab_mics = st.cab_mics;
        let preset_eq = &self.presets()[slot as usize].eq_ext;
        let preset_tone = self.presets()[slot as usize].fx_tone;
        let preset_mtap = self.presets()[slot as usize].mtap;
        let preset_dyneq = self.presets()[slot as usize].dyneq;
        let preset_nam_cal = self.presets()[slot as usize].nam_cal;
        let preset_eq_cut_ext = self.presets()[slot as usize].eq_cut_ext.clone();
        let preset_tempo = self.presets()[slot as usize].tempo;
        self.eq_ext = eq_ext_set_from_fx_state(st, preset_eq);
        self.fx_tone = st.fx_tone.unwrap_or(preset_tone);
        self.mtap = st.mtap.unwrap_or(preset_mtap);
        self.dyneq = st.dyneq.unwrap_or(preset_dyneq);
        self.nam_cal = st.nam_cal.unwrap_or(preset_nam_cal);
        self.eq_cut_ext = st.eq_cut_ext.clone().unwrap_or(preset_eq_cut_ext);
        match st.tempo {
            Some(t) => {
                self.tempo = t.cfg;
                self.bpm = t.bpm(); // the pedal keeps the tempo (FW v1.3.52+)
            }
            None => self.tempo = preset_tempo,
        }
        if entering_slot || self.baseline.as_ref().is_none_or(|b| b.slot != slot) {
            let (mode, knobs, color_idx, volume, route_mode, v16_extras, slot_scenes) =
                if let Some(stored) = self.pedal_stored[slot as usize].as_ref() {
                    (
                        stored.knob_mode,
                        stored.knobs,
                        stored.color_idx,
                        stored.volume,
                        stored.route_mode,
                        stored.v16_extras,
                        stored.scenes.clone(),
                    )
                } else {
                    let p = &self.presets()[slot as usize];
                    (
                        p.knob_mode(),
                        p.knobs,
                        p.color_idx,
                        p.volume,
                        p.route_mode,
                        p.v16_extras,
                        scenes::normalized_preset_scenes(p),
                    )
                };
            self.knob_mode = mode;
            self.knobs = knobs;
            self.color_idx = color_idx;
            self.volume = volume;
            self.route_mode = route_mode;
            self.v16_extras = v16_extras;
            self.scenes = slot_scenes;
        }
        if self.knob_mode == KnobMode::Custom {
            if let Some(raw) = st.knobs {
                let prev_ext = self.knobs.ext_ctrl;
                self.knobs = TonexKnobMap::from_wire(&raw);
                self.knobs.ext_ctrl = prev_ext;
            }
        }
        if !entering_slot {
            for i in 0..FX_NUM_BLOCKS {
                if fx_effective_block(i, self.fx[i].model) != fx_effective_block(i, st.blocks[i].model) {
                    self.v16_extras.fx_ext_p[i] = [0; 4];
                    self.reset_fx_out_vol_on_category_change(i);
                }
            }
        }
        self.fx = st.blocks;
        self.gain = st.blocks[FX_NAM1].p[0];
        self.bass = st.blocks[FX_EQ].p[0];
        self.mid = st.blocks[FX_EQ].p[1];
        self.treble = st.blocks[FX_EQ].p[2];
    }



    /// Makes the pedal's live preset play `self.route_mode`'s output modes (never the Global values).
    fn push_route_live(&mut self) {
        let out_modes = self.pedal_fw().out_modes();
        if let Some(dev) = self.device.as_mut() {
            for (p, v) in tonex_out::live_params(self.route_mode, out_modes) {
                let _ = dev.set_param(p, v);
            }
        }
    }

    /// The pedal's internal test riff as the guitar (live only).
    fn set_test_riff(&mut self, on: bool) {
        if self.test_riff != on {
            self.test_riff = on;
            if let Some(dev) = self.device.as_mut() {
                let _ = dev.set_param(CC_ROUTE, if on { 127 } else { 0 });
            }
        }
    }

    /// PARAMS (0x77): the Global output values and the playback mix (v1.3.51+). The live preset's
    /// own output byte stays the app's (it came with the preset).
    fn apply_params_report(&mut self, first: u8, values: &[u8], ab_hi_bits: u8) {
        let get = |id: u8| id.checked_sub(first).and_then(|i| values.get(i as usize)).copied();
        let hw_max = self.slot_count().saturating_sub(1).min(u8::MAX as usize) as u8;
        if let Some(a_lo) = get(CC_AB_SLOT_A) {
            let a = (a_lo & 0x7F) | ((ab_hi_bits & 0x01) << 7);
            self.ab_slot_a = a.min(hw_max);
        }
        if let Some(b_lo) = get(CC_AB_SLOT_B) {
            let b = (b_lo & 0x7F) | (((ab_hi_bits >> 1) & 0x01) << 7);
            self.ab_slot_b = b.min(hw_max);
        }
        let (Some(usb), Some(hp), Some(usb_own), Some(hp_own), Some(mix)) = (
            get(tonex_out::PARAM_OUT_USB),
            get(tonex_out::PARAM_OUT_HP),
            get(tonex_out::PARAM_OUT_USB_OWN),
            get(tonex_out::PARAM_OUT_HP_OWN),
            get(tonex_out::PARAM_HP_MIX),
        ) else {
            return;
        };
        if usb_own < 64 {
            self.out_usb_g = OutMode::from_u8(usb);
        }
        if hp_own < 64 {
            self.out_hp_g = OutMode::from_u8(hp);
        }
        self.hp_mix_usb = mix >= 64;
        if let Some(en) = get(tonex_out::PARAM_OUT_LIM_EN) {
            self.out_lim_en = en >= 64;
        }
        if let Some(ceil) = get(tonex_out::PARAM_OUT_LIM_CEIL) {
            self.out_lim_ceil_cc = ceil.min(127);
        }
        if let Some(r) = get(CC_ROUTE) {
            self.test_riff = r >= 96;
        }
        if let Some(l) = get(tonex::CC_PEDAL_LOCK) {
            self.pedal_lock = tonex::PedalLock::from_value(l);
        }
        if let Some(p) = get(tonex::CC_KNOB_PICKUP) {
            self.knob_pickup = p >= 64;
        }
        if let Some(p) = get(tonex::CC_INPUT_PAD) {
            self.input_pad = p >= 64;
        }
        if let Some(p) = get(tonex_out::PARAM_OUT_PHASE) {
            let active = self.clamp_slot(self.active_slot) as usize;
            if !self.is_browsing_other_setlist()
                && !self.suppress_hw_readback()
                && self.unsaved_drafts.get(active).is_none_or(Option::is_none)
            {
                self.v16_extras.set_out_phase_inv(p >= 64);
            }
        }
        self.out_bal_mono = get(tonex_out::PARAM_OUT_BAL_MONO).is_some_and(|bm| bm >= 64);
        self.out_lr_split = get(tonex_out::PARAM_OUT_LR_SPLIT).is_some_and(|v| v >= 64);
        self.out_level_l_cc = get(tonex_out::PARAM_OUT_LEVEL_L)
            .map_or(tonex_out::OUT_LR_UNITY_CC, |v| v.min(127));
        self.out_level_r_cc = get(tonex_out::PARAM_OUT_LEVEL_R)
            .map_or(tonex_out::OUT_LR_UNITY_CC, |v| v.min(127));
    }

    /// What an output plays for the live preset.
    pub fn out_mode(&self, out: Output) -> OutMode {
        let g = match out {
            Output::Usb => self.out_usb_g,
            Output::Headphones => self.out_hp_g,
        };
        tonex_out::effective(self.route_mode, out, g)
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
            CC_BYPASS => {
                self.bypass = value >= 64;
                if self.bypass {
                    self.env_trig_meter_cc = 0;
                }
            }
            CC_ROUTE => {
                // As the pedal does: >= 96 test riff on; below, riff off, else (already off) the
                // old one-route-for-both value, by the Global / Per preset rule.
                let was = self.test_riff;
                self.test_riff = value >= 96;
                if !self.test_riff && !was {
                    let legacy = u8::from(value >= 32);
                    self.route_mode = if self.pedal_fw().out_modes() {
                        tonex_out::set_legacy(self.route_mode, legacy, &mut self.out_usb_g, &mut self.out_hp_g)
                    } else {
                        legacy
                    };
                }
            }
            tonex_out::PARAM_OUT_USB => self.route_mode = tonex_out::set_mode(self.route_mode, Output::Usb, OutMode::from_u8(value), &mut self.out_usb_g),
            tonex_out::PARAM_OUT_HP => self.route_mode = tonex_out::set_mode(self.route_mode, Output::Headphones, OutMode::from_u8(value), &mut self.out_hp_g),
            tonex_out::PARAM_OUT_USB_OWN => self.route_mode = tonex_out::set_own(self.route_mode, Output::Usb, value >= 64, self.out_usb_g),
            tonex_out::PARAM_OUT_HP_OWN => self.route_mode = tonex_out::set_own(self.route_mode, Output::Headphones, value >= 64, self.out_hp_g),
            tonex_out::PARAM_HP_MIX => self.hp_mix_usb = value >= 64,
            tonex_out::PARAM_OUT_LIM_EN => {
                self.out_lim_en = value >= 64;
                if !self.out_lim_en {
                    self.out_lim_gr_db = 0.0;
                }
            }
            tonex_out::PARAM_OUT_LIM_CEIL => self.out_lim_ceil_cc = value.min(127),
            tonex_out::PARAM_OUT_PHASE => self.v16_extras.set_out_phase_inv(value >= 64),
            tonex_out::PARAM_OUT_BAL_MONO => self.out_bal_mono = value >= 64,
            tonex_out::PARAM_OUT_LR_SPLIT => self.out_lr_split = value >= 64,
            tonex_out::PARAM_OUT_LEVEL_L => self.out_level_l_cc = value.min(127),
            tonex_out::PARAM_OUT_LEVEL_R => self.out_level_r_cc = value.min(127),
            CC_COLOR => self.color_idx = value & 7,
            CC_VOL_FOLLOW => self.vol_follow_knob = value >= 64,
            CC_HP_BOOST => self.hp_boost_cc = value.min(127),
            CC_INPUT_TRIM => self.input_trim_cc = value.min(127),
            CC_STOMP_MODE => {
                self.stomp_mode = if value < 30 {
                    0
                } else if value < 60 {
                    1
                } else if value < 88 {
                    2
                } else if value < 114 {
                    3
                } else {
                    4
                };
            }
            CC_AB_SLOT_A => self.ab_slot_a = self.clamp_hw_slot(value),
            CC_AB_SLOT_B => self.ab_slot_b = self.clamp_hw_slot(value),
            CC_TRAILS => self.trails_enabled = value >= 64,
            CC_TUNER => {
                self.tuner_active = value >= 64;
                if !self.tuner_active {
                    self.tuner_locked = false;
                }
            }
            CC_TUNER_HOLD => self.tuner_hold_enabled = value >= 64,
            CC_STOMP_HOLD_ACT => self.stomp_hold_action = if value >= 64 { 1 } else { 0 },
            CC_PB_FOCUS => {
                if (value as usize) < FX_NUM_BLOCKS {
                    self.pb_focus = value;
                    if self.stomp_mode == 4 {
                        self.selected_node = TonexSelection::Block(value as usize);
                        self.scroll_to_node = true;
                    }
                }
            }
            CC_TUNER_MUTE => self.tuner_mute = value >= 64,
            tonex::CC_PEDAL_LOCK => self.pedal_lock = tonex::PedalLock::from_value(value),
            tonex::CC_KNOB_PICKUP => self.knob_pickup = value >= 64,
            tonex::CC_INPUT_PAD => self.input_pad = value >= 64,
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
            freeze: self.freeze_active,
            delay_kill_dry: self.fx_tone.dly_kill_dry(),
            loops_on: self.looper_loops.map(|(state, ..)| state == 1 || state == 2),
            loops_audio: self.looper_loops.map(|(state, ..)| state != 0),
            loop_modes: self.looper_modes.unwrap_or_default(),
            autosave: self.autosave.is_some_and(|a| a.enabled),
            knob_lock: self.pedal_lock.is_on(),
            out_phase_inv: self.v16_extras.out_phase_inv(),
            active_scene: self.active_scene() as u8,
            fx_models: std::array::from_fn(|i| self.fx[i].model),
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
            self.map_readback = Some(MapReadback {
                next: 0,
                count: None,
                learned: Vec::new(),
                all: Vec::new(),
                asked: Instant::now(),
                done: false,
            });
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

    /// The pedal's MIDI table, read back on this connection, holds nothing (a fresh firmware install,
    /// or never synced): the app's mappings can go there without replacing any. `false` while
    /// reading, when the pedal didn't answer, and on firmware older than v1.3.0.
    pub fn pedal_map_empty(&self) -> bool {
        self.map_readback.as_ref().is_some_and(|rb| rb.done && rb.count == Some(0))
    }

    fn on_pedal_map_entry(&mut self, index: u16, count: u16, entry: Option<tonex::PedalMapEntry>) {
        let Some(rb) = self.map_readback.as_mut().filter(|rb| !rb.done && rb.next == index) else { return };
        rb.count = Some(count);
        if let Some(e) = entry {
            if e.learned_on_pedal() {
                rb.learned.push(e);
            }
            rb.all.push(e);
        }
        rb.next = index.saturating_add(1);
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
        let pedal = self.pedal_name();
        let lights = self.fw_ver >= Some((1, 3, 0));
        if let Some(dev) = self.device.as_mut() {
            if let Ok(n) = dev.sync_midi_map(map, lights, lit) {
                self.midi_map_synced = true;
                self.midi_map_save_pending = true;
                if n > 0 {
                    self.status = Some(format!("Synced {n} MIDI mapping(s) to {pedal} onboard memory"));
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

    /// The toggle that turns `sw` to `on`, or `None` when it already is (or its state is unknown).
    fn switch_flip(&self, sw: pod_midi::router::Switch, on: bool) -> Option<TonexAction> {
        use pod_midi::router::Switch;
        let (now, flip) = match sw {
            Switch::Bypass => (!self.bypass, TonexAction::ToggleBypass), // on = the rig plays, as its light shows
            Switch::Tuner => (self.tuner_active, TonexAction::ToggleTuner),
            Switch::Trails => (self.trails_enabled, TonexAction::ToggleTrails),
            Switch::Block(b) => (self.fx.get(b)?.enabled, TonexAction::ToggleBlock(b)),
            Switch::Split => (self.split.enabled, TonexAction::ToggleSplit),
            Switch::DelayKillDry => (self.effective_delay_kill_dry(), TonexAction::ToggleDelayKillDry),
            Switch::Autosave => (self.autosave?.enabled, TonexAction::ToggleAutosave),
            Switch::KnobLock => (self.pedal_lock.is_on(), TonexAction::ToggleKnobLock),
            Switch::OutPhase => (self.v16_extras.out_phase_inv(), TonexAction::ToggleOutPhase),
            Switch::LoopReverse(i) => (
                tonex::loop_mode_on(&self.led_state(), i, tonex::LOOP_MODE_REVERSE)?,
                TonexAction::ToggleLooperReverse(i),
            ),
            Switch::LoopHalf(i) => {
                (tonex::loop_mode_on(&self.led_state(), i, tonex::LOOP_MODE_HALF)?, TonexAction::ToggleLooperHalf(i))
            }
        };
        (now != on).then_some(flip)
    }

    /// What a mapped MIDI control or key does (see [`pod_midi::router::press_action`]).
    pub fn apply_midi_action(&mut self, action: TonexAction) {
        match action {
            TonexAction::SetSwitch(sw, on) => {
                // A latching switch says on or off: only act when that is not already so.
                if let Some(flip) = self.switch_flip(sw, on) {
                    self.apply_midi_action(flip);
                }
            }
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
                    let before = (self.undo_nesting == 0)
                        .then(|| (self.live_snapshot(), self.undo_globals(), self.flow_slot_masks()));
                    let on = !self.fx[block].enabled;
                    self.set_fx_enable(block, on);
                    // Undoable like the same switch in the app (it skips apply() for the dialog).
                    if let Some((snap, globals, flow_before)) = before {
                        self.forget_undo_of_other_setlist();
                        let title = block_category_title(fx_effective_block(block, self.fx[block].model));
                        self.record_undo(
                            snap,
                            globals,
                            flow_before,
                            format!("{title} {}", if on { "on" } else { "off" }),
                            None,
                        );
                    }
                }
            }
            TonexAction::SaveSlot => self.apply(TonexIntent::SaveSlot(self.active_slot)),
            TonexAction::SetStompMode(mode) => {
                let v = match mode { 0 => 0, 1 => 45, 2 => 75, 3 => 100, _ => 127 };
                self.apply(TonexIntent::SetCc { cc: CC_STOMP_MODE, value: v });
            }
            TonexAction::AbCompare => self.apply(TonexIntent::ToggleAbCompare),
            TonexAction::TapTempo => self.apply(TonexIntent::TapTempo),
            TonexAction::BeatOne => self.apply(TonexIntent::BeatOne),
            // On/off stays; an edit like any type switch (the pedal's own mapping does the same).
            TonexAction::SetBlockType { block, model } => self.apply(TonexIntent::SetFxModel { block, model }),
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
            TonexAction::FreezeTrigger(pressed) => {
                self.apply(TonexIntent::SetFreezeTrigger(pressed));
            }
            TonexAction::ToggleDelayKillDry => {
                let new_state = !self.effective_delay_kill_dry();
                let mut tone = self.fx_tone;
                tone.set_dly_kill_dry(new_state);
                self.apply(TonexIntent::SetFxTone(tone));
                if self.supports_v148() {
                    for b in 0..FX_NUM_BLOCKS {
                        if fx_effective_block(b, self.fx[b].model) == FX_DELAY
                            && self.v16_extras.fx_ext_p[b][0] != tonex::DLY_KILL_DRY_INHERIT
                        {
                            let mut params = self.v16_extras.fx_ext_p[b];
                            params[0] = tonex::DLY_KILL_DRY_INHERIT;
                            self.apply(TonexIntent::SetV16FxExtP { block: b, params });
                        }
                    }
                }
            }
            TonexAction::ToggleDiRec => self.apply(TonexIntent::DiLoopToggleRecord),
            TonexAction::ToggleDiPlay => self.apply(TonexIntent::DiLoopTogglePlay),
            TonexAction::TogglePanel(panel) => self.toggle_panel(&panel),
            TonexAction::SetCc { cc, value } => self.apply(TonexIntent::SetCc { cc, value }),
            TonexAction::SetFxParam { block, pidx, value } => {
                self.apply(TonexIntent::SetFxParam { block, pidx, value })
            }
            TonexAction::SetFxExtra { block, idx, value } => self.set_fx_extra(block, idx, value),
            TonexAction::LooperTap(i) => self.looper_tap(i),
            TonexAction::LooperStop(i) => self.looper_stop(i),
            TonexAction::LooperClear(i) => self.looper_clear(i),
            TonexAction::SetLooperLevel { index, value } => self.looper_cmd(LOOPER_LEVEL, index.min(ALL_LOOPS), value & 0x7F),
            TonexAction::SetLooperTone { index, band, value } => self.looper_set_tone(index, band, value),
            TonexAction::ToggleLooperReverse(i) => self.looper_set_mode(i, false, None),
            TonexAction::ToggleLooperHalf(i) => self.looper_set_mode(i, true, None),
            TonexAction::ToggleAutosave => {
                // Known once the pedal has told its setting (Firmware v1.3.6+); firmware tested in
                // RAM can't auto-save (the button is greyed out then, too).
                if let Some(a) = self.autosave.filter(|a| a.writable) {
                    self.apply(TonexIntent::SetAutosave(!a.enabled));
                }
            }
            TonexAction::ToggleKnobLock => {
                if self.pedal_fw().pedal_lock() {
                    let value = self.pedal_lock.flipped().value();
                    self.apply(TonexIntent::SetCc { cc: tonex::CC_PEDAL_LOCK, value });
                }
            }
            TonexAction::ToggleOutPhase => {
                if self.pedal_fw().out_phase() {
                    let value = if self.v16_extras.out_phase_inv() { 0 } else { 127 };
                    self.apply(TonexIntent::SetCc { cc: tonex_out::PARAM_OUT_PHASE, value });
                }
            }
            TonexAction::SelectScene(idx) => {
                self.apply(TonexIntent::SelectScene(idx));
            }
            TonexAction::SelectSlotScene { slot, scene } => {
                self.apply(TonexIntent::SelectSlotScene { slot, scene });
            }
            TonexAction::StepScene { forward } => {
                self.apply(TonexIntent::StepScene { forward });
            }
            // Which slot is previous / next depends on the footswitch mode, as Stage view steps:
            // the app turns it into a `SelectSlot` (`app.rs` `run_control_action`).
            TonexAction::StepPreset { .. }
            | TonexAction::StepBank { .. }
            | TonexAction::SelectBank { .. } => {}
        }
    }

    /// Which block currently owns the shared Freeze / Hold trigger (CC 33).
    pub fn trigger_owner(&self) -> TriggerOwner {
        let mut has_latch_freeze = false;
        let mut has_feedback = false;
        for (i, b) in self.fx.iter().enumerate() {
            if !b.enabled {
                continue;
            }
            match fx_effective_block(i, b.model) {
                FX_FREEZE => match fx_sub_model(i, b.model) {
                    1 => return TriggerOwner::MomentaryFreeze,
                    0 => has_latch_freeze = true,
                    pod_midi::tonex::FXFRZ_GRABBER if self.v16_extras.fx_ext_p[i][0] == 2 => {
                        has_latch_freeze = true
                    }
                    _ => {}
                },
                FX_FEEDBACK => has_feedback = true,
                _ => {}
            }
        }
        if has_latch_freeze {
            TriggerOwner::LatchFreeze
        } else if has_feedback {
            TriggerOwner::FeedbackerHold
        } else {
            TriggerOwner::None
        }
    }

    /// True when the shared Freeze / Hold trigger (CC 33) is held down and released instead of
    /// tapped (Momentary Freeze, or Feedbacker with no Latch Freeze beside it).
    pub fn freeze_trigger_holds(&self) -> bool {
        self.trigger_owner().holds()
    }

    /// True when the rig is configured for the one-click FOH L (Cab 1) / Stage Amp R (No Cab) split.
    pub fn is_foh_amp_split(&self) -> bool {
        // From v1.3.51 the output rows are separate from the split, so only the split counts.
        (self.pedal_fw().out_modes() || tonex_out::legacy_route(self.route_mode) == 0)
            && self.split.enabled
            && self.split.split_type == 0
            && self.split.pan_a == 0
            && self.split.pan_b == 127
            && self.block_lane[FX_CAB1] == pod_midi::tonex::LANE_A
            && self.fx[FX_CAB1].enabled
            && !self.fx[FX_CAB2].enabled
    }

    /// True when the connected pedal (or bundled offline firmware) runs SDRAM 2000 ms Delay (FW v1.3.28+).
    pub fn sdram_delay_supported(&self) -> bool {
        self.fw_ver.is_none_or(|v| v >= (1, 3, 28))
    }

    /// Shimmer Plate (reverb type 7) and its interval (FW v1.3.71+).
    pub fn shimmer_plate_supported(&self) -> bool {
        self.fw_ver.is_none_or(|v| v >= pod_midi::tonex::SHIMMER_PLATE_FW)
    }

    /// Twin Echo (delay type 8) and its settings (FW v1.4.16+).
    pub fn twin_echo_supported(&self) -> bool {
        self.fw_ver.is_none_or(|v| v >= pod_midi::tonex::TWIN_ECHO_FW)
    }

    /// Soft Gate (gate sub-model 4, #190; FW v1.4.34+).
    pub fn soft_gate_supported(&self) -> bool {
        self.fw_ver.is_none_or(|v| v.0 != 2 && v >= pod_midi::tonex::SOFT_GATE_FW)
    }

    /// 4-Tap per-tap settings (FW v1.3.46+).
    pub fn mtap_supported(&self) -> bool {
        self.fw_ver.is_none_or(|v| v >= (1, 3, 46))
    }

    /// Every Multi-Band EQ block has its own settings (firmware v1.3.77+, #92); before, they all
    /// play one.
    pub fn eq_per_block(&self) -> bool {
        self.pedal_fw().eq_per_block()
    }

    /// Block `block` plays `cfg`; firmware before v1.3.77 plays it on every Multi-Band EQ block.
    fn set_eq_ext_local(&mut self, block: usize, cfg: MultiBandEqCfg) {
        if self.eq_per_block() {
            self.eq_ext.set_block(block, cfg);
        } else {
            self.eq_ext.set_all(cfg);
        }
    }

    /// Sends block `block`'s Multi-Band EQ settings to the live preset (all blocks' before v1.3.77).
    fn send_eq_ext_edit(&mut self, block: usize, cfg: &MultiBandEqCfg) -> anyhow::Result<()> {
        let per_block = self.eq_per_block();
        match self.live_device() {
            Some(dev) => dev.set_eq_ext_block(
                0x7F,
                per_block.then_some(block),
                &cfg.to_bytes(),
                [cfg.low_cut_cc, cfg.high_cut_cc],
            ),
            None => Ok(()),
        }
    }

    fn send_eq_ext_set_opt(
        dev: &mut tonex::TonexMidi,
        slot: Option<u8>,
        set: &TonexEqExtSet,
        per_block: bool,
        order: &[u8; FX_NUM_BLOCKS],
        fx: &[TonexFxBlock; FX_NUM_BLOCKS],
    ) {
        if !per_block {
            let shared = set.shared(order, fx);
            let _ = dev.set_eq_ext_block_opt(slot, None, &shared.to_bytes(), [shared.low_cut_cc, shared.high_cut_cc]);
            return;
        }
        let _ = dev.set_eq_ext_block_opt(slot, None, &set.preset.to_bytes(), [set.preset.low_cut_cc, set.preset.high_cut_cc]);
        for (&b, cfg) in &set.blocks {
            let _ = dev.set_eq_ext_block_opt(slot, Some(b), &cfg.to_bytes(), [cfg.low_cut_cc, cfg.high_cut_cc]);
        }
    }

    fn send_eq_ext_set(
        dev: &mut tonex::TonexMidi,
        slot_or_live: u8,
        set: &TonexEqExtSet,
        per_block: bool,
        order: &[u8; FX_NUM_BLOCKS],
        fx: &[TonexFxBlock; FX_NUM_BLOCKS],
    ) {
        Self::send_eq_ext_set_opt(dev, (slot_or_live != 0x7F).then_some(slot_or_live), set, per_block, order, fx);
    }

    /// 4-Band Dynamic EQ (FW v1.3.61+, #33).
    /// Every Dynamic EQ block has its own settings (firmware v1.3.73+, #79, or no pedal); before,
    /// they all play one.
    pub fn dyneq_per_block(&self) -> bool {
        self.fw_ver.is_none_or(|v| v >= pod_midi::tonex::DYNEQ_BLOCK_FW)
    }

    /// Block `block` plays `cfg`; firmware before v1.3.73 plays it on every Dynamic EQ block.
    fn set_dyneq_local(&mut self, block: usize, cfg: TonexDynEqCfg) {
        if self.dyneq_per_block() {
            self.dyneq.set_block(block, cfg);
        } else {
            self.dyneq.set_all(cfg);
        }
    }

    /// Sends block `block`'s Dynamic EQ settings to the live preset (all blocks' before v1.3.73).
    fn send_dyneq_edit(&mut self, block: usize, cfg: &TonexDynEqCfg) -> anyhow::Result<()> {
        if !self.dyneq_supported() {
            return Ok(());
        }
        let per_block = self.dyneq_per_block();
        match self.live_device() {
            Some(dev) if per_block => dev.set_dyneq_block(0x7F, block as u8, cfg),
            Some(dev) => dev.set_dyneq(0x7F, cfg),
            None => Ok(()),
        }
    }

    pub fn dyneq_supported(&self) -> bool {
        self.fw_ver.is_none_or(|v| v >= pod_midi::tonex::DYNEQ_FW)
    }

    /// Separated per-block NAM metadata calibration & per-slot EQ HP/LP cuts (FW v1.3.62+).
    /// The connected pedal's analog reference levels for NAM Input / Output Cal (the ToneX One's
    /// while none is connected).
    /// The connected pedal's name ("ToneX One", "ToneX Pedal"), the same as its USB name; the
    /// ToneX One until a pedal has said which one it is.
    pub fn pedal_name(&self) -> &'static str {
        self.board.map_or(tonex::Board::ToneXOne.usb_name(), tonex::Board::usb_name)
    }

    /// Slots read as a TONEX Pedal's banks of three (01A, 01B, 01C…): the pedal connected, or the
    /// last one that was, is a TONEX Pedal.
    pub fn pedal_banks(&self) -> bool {
        matches!(self.board.or(self.last_board), Some(tonex::Board::ToneXPedal))
    }

    /// True when the active hardware (connected pedal, or last-connected pedal while offline) is
    /// the full-size 3-footswitch TONEX Pedal (FS A/B/C + rear EXT CONTROL jack).
    /// False for ToneX One, TONEX ONE+, and fresh offline installs.
    pub fn is_tonex_pedal(&self) -> bool {
        self.pedal_banks()
    }

    /// True when the active hardware physically has the 3-footswitch array (`FS A / B / C`).
    pub fn has_pedal_footswitches(&self) -> bool {
        self.is_tonex_pedal()
    }

    /// True when the active hardware physically has the rear `EXT CONTROL` jack.
    pub fn has_ext_ctrl_jack(&self) -> bool {
        self.is_tonex_pedal()
    }

    /// The connected firmware has the hardware check (report + LED colour order, #25).
    pub fn hw_check_supported(&self) -> bool {
        tonex::PedalFw(self.fw_ver).hw_check(self.board_build)
    }

    pub fn level_ref(&self) -> tonex::LevelRef {
        self.board.unwrap_or(tonex::Board::ToneXOne).level_ref()
    }

    pub fn nam_cal_supported(&self) -> bool {
        self.fw_ver.is_none_or(|v| v >= pod_midi::tonex::NAM_CAL_FW)
    }

    /// Independent HP/LP cut settings for EQ block `blk` (`FX_EQ` uses primary `eq_ext`/`fx_tone`,
    /// any additional EQ block uses `eq_cut_ext`).
    pub fn eq_cut_for_block(&self, blk: usize) -> TonexEqBlockCut {
        if blk == FX_EQ {
            let eq = self.eq_ext.for_block(FX_EQ);
            TonexEqBlockCut {
                blk: blk as u8,
                lo_cc: eq.low_cut_cc,
                hi_cc: eq.high_cut_cc,
                lo_slope: self.fx_tone.eq_lo_slope(),
                hi_slope: self.fx_tone.eq_hi_slope(),
            }
        } else {
            self.eq_cut_ext.get(blk as u8)
        }
    }

    /// Cached `.nam`/`.namb` metadata `(loudness_db, input_level_dbu, output_level_dbu)` for NAM 1 (`0`) or NAM 2 (`1`).
    pub fn nam_unit_meta(&self, unit: usize) -> (Option<f32>, Option<f32>, Option<f32>) {
        let n = self.nam_in(self.selected_slot as usize, unit as u8);
        (n.loudness_db, n.input_dbu, n.output_dbu)
    }

    /// A tap sets each Delay left on Free to one beat (`tonex_tempo::tap_free_p0`). From FW v1.3.52
    /// the pedal does it on its own tap; older firmware gets the Time from here.
    fn tap_free_delays(&mut self) {
        let fw_tempo = self.pedal_fw().tempo();
        let sdram = self.sdram_delay_supported();
        for blk in 0..FX_NUM_BLOCKS {
            let Some(p0) = tempo::tap_free_p0(blk, self.fx[blk].model, self.tempo.get(blk), self.bpm, sdram) else {
                continue;
            };
            if self.fx[blk].p[0] == p0 {
                continue;
            }
            self.fx[blk].p[0] = p0;
            if !fw_tempo {
                if let Some(dev) = self.device.as_mut() {
                    let _ = dev.set_fx_param(blk as u8, 0, p0);
                }
            }
        }
    }

    /// Puts the synced blocks on the beat in the editor at once. From FW v1.3.52 the pedal does the
    /// same from its own tempo (`push_cfg` sends it the live divisions); older firmware gets each
    /// block's Time / Rate from the app, as before.
    pub(crate) fn apply_tempo(&mut self, push_cfg: bool) {
        let fw_tempo = self.pedal_fw().tempo();
        let fw_filter_tempo = self.pedal_fw().filter_tempo();
        let sdram = self.sdram_delay_supported();
        let mut moved = Vec::new();
        for blk in 0..FX_NUM_BLOCKS {
            if let Some(p0) = tempo::block_p0(blk, self.fx[blk].model, self.tempo.get(blk), self.bpm, sdram) {
                if self.fx[blk].p[0] != p0 {
                    self.fx[blk].p[0] = p0;
                    moved.push((blk as u8, p0));
                }
            }
        }
        let tempo = self.tempo.clone();
        let fx = self.fx;
        if let Some(dev) = self.live_device() {
            if fw_tempo {
                let mut pushed_filter = false;
                if !fw_filter_tempo {
                    for (b, p0) in moved {
                        if matches!(
                            tempo::tempo_kind(b as usize, fx[b as usize].model),
                            Some((tempo::TempoKind::Filter, _))
                        ) {
                            let _ = dev.set_fx_param(b, 0, p0);
                            pushed_filter = true;
                        }
                    }
                }
                if push_cfg || pushed_filter {
                    let _ = dev.set_tempo_sync(0x7F, &tempo);
                }
            } else {
                for (b, p0) in moved {
                    let _ = dev.set_fx_param(b, 0, p0);
                }
            }
        }
    }

    fn push_fx_chain_diff_to_device(
        &mut self,
        order: [u8; FX_NUM_BLOCKS],
        blocks: [TonexFxBlock; FX_NUM_BLOCKS],
        hw: Option<&TonexFxState>,
    ) {
        if let Some(dev) = self.device.as_mut() {
            if hw.is_none_or(|h| h.order != order) {
                let _ = dev.set_fx_order(&order);
            }
            for (blk, fb) in blocks.iter().enumerate() {
                let h = hw.map(|x| x.blocks[blk]);
                if h.is_none_or(|hb| hb.enabled != fb.enabled) {
                    let _ = dev.set_fx_enable(blk as u8, fb.enabled);
                }
                if h.is_none_or(|hb| hb.model != fb.model) {
                    let _ = dev.set_fx_model(blk as u8, fb.model);
                }
                for (pidx, &val) in fb.p.iter().enumerate() {
                    if h.is_none_or(|hb| hb.p[pidx] != val || hb.model != fb.model) {
                        let _ = dev.set_fx_param(blk as u8, pidx as u8, val);
                    }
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
        let len = self.slot_count().min(self.presets().len());
        (0..len)
            .filter(|&i| if i as u8 == self.active_slot { self.knob_mode == KnobMode::Global } else { self.presets()[i].knob_mode() == KnobMode::Global })
            .count()
    }

    fn send_live_knobs(&mut self) {
        let eff = self.effective_knobs();
        let wire = eff.to_wire();
        let send_ec = self.has_ext_ctrl_fw();
        if let Some(dev) = self.device.as_mut() {
            if dev.set_knob_map(0x7F, &wire).is_err() {
                self.handle_disconnect();
                return;
            }
            if send_ec && dev.set_ext_ctrl(None, eff.ext_ctrl).is_err() {
                self.handle_disconnect();
            }
        }
    }

    /// Sends the Global map to every preset on the pedal that uses it (and live, if the active one does).
    fn push_global_knobs(&mut self) {
        let wire = self.global_knobs.to_wire();
        let ec = self.global_knobs.ext_ctrl;
        let send_ec = self.has_ext_ctrl_fw();
        let len = self.pedal_slot_count().min(self.presets().len());
        let slots: Vec<u8> = (0..len as u8)
            .filter(|&i| i != self.active_slot && self.slot_is_loaded(i as usize))
            .filter(|&i| self.presets()[i as usize].knob_mode() == KnobMode::Global)
            .collect();
        let live = self.knob_mode == KnobMode::Global;
        if let Some(dev) = self.device.as_mut() {
            for i in slots {
                let _ = dev.set_knob_map_opt(Some(i), &wire);
                if send_ec {
                    let _ = dev.set_ext_ctrl(Some(i), ec);
                }
            }
            if live {
                if dev.set_knob_map_opt(None, &wire).is_err() {
                    self.handle_disconnect();
                    return;
                }
                if send_ec && dev.set_ext_ctrl(None, ec).is_err() {
                    self.handle_disconnect();
                }
            }
        }
    }

    fn push_preset_to_hw(&mut self, slot: u8, silent: bool) -> bool {
        if let Some(why) = self.pedal_lacks_slot(slot) {
            self.error = Some(format!("Cannot push slot {}: {why}", slot as usize + 1));
            return false;
        }
        if self.device.is_none() {
            return false;
        }
        let Some(p) = self.presets().get(slot as usize).cloned() else {
            self.error = Some(format!("Cannot push slot {}: out of range for active setlist", slot as usize + 1));
            return false;
        };
        let global_knobs = self.global_knobs;
        let load = if silent { CaptureLoad::Stored } else { CaptureLoad::Picked };
        let mut have_capture = false;
        if let Some(path) = &p.capture_path {
            if Path::new(path).exists() && self.upload_file_unit_ex(slot, 0, path, load) {
                have_capture = true;
            }
        }
        let already_hw = self.slot_is_loaded(slot as usize)
            || self.pedal_stored.get(slot as usize).is_some_and(Option::is_some);
        if !have_capture
            && !already_hw
            && p.nam1_name.is_empty()
            && !p.name.trim().is_empty()
            && (self.valid_mask & 1u16) != 0
        {
            if let Err(e) = self.clone_on_pedal(0, slot) {
                self.error = Some(e);
                return false;
            }
        }
        // An empty slot (no capture, no name) is still written and selected so the signal flow
        // shows that slot instead of leaving the previous preset sounding.
        if let Some(path2) = &p.nam2_capture_path {
            if Path::new(path2).exists() {
                let _ = self.upload_file_unit_ex(slot, 1, path2, load);
            }
        }
        if let Some(ac) = p.cab1_ac200_slot {
            if self.pedal_fw().ac200_ir() {
                if let Some(dev) = self.device.as_mut() {
                    let _ = dev.assign_ac200_to_slot(slot, Some(ac), silent);
                }
            }
        } else if let Some(ir1) = &p.cab1_ir_path {
            if Path::new(ir1).exists() {
                let _ = self.upload_ir_file_ex(slot, 0, ir1, silent);
            }
        }
        if !p.cab1_ir_long && p.cab1_ac200_slot.is_none() {
            if let Some(ir2) = &p.cab2_ir_path {
                if Path::new(ir2).exists() {
                    let _ = self.upload_ir_file_ex(slot, 1, ir2, silent);
                }
            }
        }
        let out_modes = self.pedal_fw().out_modes();
        let tempo_fw = self.pedal_fw().tempo();
        let eq_per_block = self.eq_per_block();
        let v16_fw = self.hw_supports_v16();
        if let Some(dev) = self.device.as_mut() {
            let _ = dev.write_slot_state(
                slot,
                p.gain,
                p.bass,
                p.mid,
                p.treble,
                p.volume,
                p.color_idx & 7,
                tonex_out::slot_wire(p.route_mode, out_modes),
                &p.chain_order,
                &p.fx,
                &p.block_lane,
                &p.split,
                &p.cab_mics,
            );
            Self::send_eq_ext_set_opt(dev, Some(slot), &p.eq_ext, eq_per_block, &p.chain_order, &p.fx);
            let _ = dev.set_fx_tone_opt(Some(slot), &p.fx_tone);
            let _ = dev.set_mtap_opt(Some(slot), &p.mtap);
            if self.fw_ver.is_none_or(|v| v >= pod_midi::tonex::DYNEQ_FW) {
                let _ = dev.set_dyneq_set_opt(Some(slot), &p.dyneq, self.fw_ver.is_none_or(|v| v >= pod_midi::tonex::DYNEQ_BLOCK_FW), &p.chain_order, &p.fx);
            }
            if self.fw_ver.is_none_or(|v| v >= pod_midi::tonex::NAM_CAL_FW) {
                let _ = dev.set_nam_cal_opt(Some(slot), &p.nam_cal);
                for &e in &p.eq_cut_ext.entries {
                    if !e.is_empty() {
                        let _ = dev.set_eq_block_cut_opt(Some(slot), e.blk, e.lo_cc, e.hi_cc, e.lo_slope, e.hi_slope);
                    }
                }
            }
            if tempo_fw {
                let _ = dev.set_tempo_sync_opt(Some(slot), &p.tempo);
            }
            if v16_fw {
                let _ = dev.set_v16_preset_flags(Some(slot), p.v16_extras.flags);
                let _ = dev.set_v16_looper_pos(Some(slot), p.v16_extras.looper_pos);
                for b in 0..FX_NUM_BLOCKS {
                    let _ = dev.set_v16_fx_out_vol(Some(slot), b as u8, p.v16_extras.fx_out_vol[b]);
                    if fx_is_assignable(b) {
                        let _ = dev.set_v16_fx_ext_p(Some(slot), b as u8, p.v16_extras.fx_ext_p[b]);
                    }
                }
            }
            let resolved_knobs = p.knob_mode().resolve(p.knobs, global_knobs);
            let _ = dev.set_knob_map_opt(Some(slot), &resolved_knobs.to_wire());
            if self.fw_ver.is_some_and(|v| v.0 != 2 && v >= pod_midi::tonex::EXT_CTRL_FW) {
                let _ = dev.set_ext_ctrl(Some(slot), resolved_knobs.ext_ctrl);
            }
            if self.fw_ver.is_some_and(|v| v.0 != 2 && v >= pod_midi::tonex::PEDAL_FS_FW) {
                let _ = dev.set_pedal_fs(Some(slot), &p.v16_extras.pedal_fs);
            }
            if self.fw_ver.is_some_and(|v| v.0 != 2 && v >= pod_midi::tonex_scenes::SCENES_FW) {
                let bank = scenes::normalized_preset_scenes(&p);
                let _ = scenes::send_bank_to_device(dev, Some(slot), &bank);
            }
            let _ = dev.set_slot_draft(slot, false); // the saved preset

        }
        self.put_slot_type_mem(slot, &p.type_mem);
        if let Some(dev) = self.device.as_mut() {
            // A setlist push writes up to MAX_NUM_SLOTS slots back to back: let the pedal take this one in first.
            let _ = dev.flow_barrier();
        }
        let idx = self.clamp_slot(slot) as usize;
        let snap = self.preset_snapshot(slot);
        self.pedal_stored[idx] = Some(snap);
        self.set_slot_loaded(slot as usize, true);
        self.sync_pedal_name(slot);
        true
    }

    /// Writes preset `slot`'s display name to the pedal (PRESET_SET_NAME) when it differs from the
    /// one stored there, so controllers show what the app shows. Firmware without stored names,
    /// an empty name and an unchanged one send nothing.
    fn sync_pedal_name(&mut self, slot: u8) {
        let slot = self.clamp_slot(slot);
        if self.pedal_lacks_slot(slot).is_some() {
            return;
        }
        let Some(name) = self.presets().get(slot as usize).map(|p| p.name.clone()) else {
            return;
        };
        let Some(dev) = self.device.as_mut() else {
            return;
        };
        if let Some(pedal_name) = self.pedal_session.name_to_write(slot, &name) {
            let _ = dev.set_preset_name(slot, &pedal_name);
        }
    }

    /// A firmware install or backup job gave the connection back: name writes it may have kept
    /// from their answer (or that the pedal refused as busy) go out again, for the setlist the
    /// pedal holds.
    fn retry_pedal_names(&mut self) {
        self.pedal_session.on_flash_job_done();
        let slots = self.pedal_session.take_retries();
        if self.is_active_setlist_on_pedal() {
            for slot in slots {
                self.sync_pedal_name(slot);
            }
        }
    }

    /// Copies pedal slot `src` into `dst` (preset, capture and its stored name) and waits up to
    /// 400 ms (Rule 5 bounded wait) for `CloneAck` (`0x61`) so callers never overwrite or delete on
    /// a failed clone.
    fn clone_on_pedal(&mut self, src: u8, dst: u8) -> Result<(), String> {
        if let Some(why) = self.pedal_lacks_slot(src.max(dst)) {
            return Err(format!("Can't copy slot {} to slot {} on the pedal: {why}", src + 1, dst + 1));
        }
        let Some(dev) = self.device.as_mut() else {
            return Err("No ToneX pedal connected".into());
        };
        if let Err(e) = dev.clone_slot(src, dst) {
            return Err(format!("Failed to send clone command ({} -> {}): {e}", src + 1, dst + 1));
        }
        self.pedal_session.forget_name(dst);
        let deadline = Instant::now() + Duration::from_millis(400);
        let mut ack: Option<bool> = None;
        while Instant::now() < deadline {
            match dev.poll_timeout(Duration::from_millis(10)) {
                Some(TonexEvent::CloneAck { slot, ok }) if slot == dst => {
                    ack = Some(ok);
                    break;
                }
                Some(ev) => keep_passthrough(&mut self.replay_events, ev),
                None => {}
            }
        }
        match ack {
            Some(true) => {
                self.set_slot_loaded(dst as usize, true);
                Ok(())
            }
            Some(false) => Err(format!(
                "ToneX rejected cloning slot {} to slot {} (preset pool may be full)",
                src + 1,
                dst + 1
            )),
            None => Err(format!(
                "Timed out waiting for clone acknowledgement (slot {} -> {})",
                src + 1,
                dst + 1
            )),
        }
    }

    /// Sends `clear_slot(slot)` (`0x5B`) and waits up to 400 ms (Rule 5 bounded wait) for
    /// `ClearAck`. Marks the slot unloaded only on status `0` or `2` (cleared).
    fn clear_scratch_on_pedal(&mut self, slot: u8) -> Result<(), String> {
        let Some(dev) = self.device.as_mut() else {
            return Err("No ToneX pedal connected".into());
        };
        if let Err(e) = dev.clear_slot(slot) {
            return Err(format!("Failed to clear scratch slot {}: {e}", slot as usize + 1));
        }
        let deadline = Instant::now() + Duration::from_millis(400);
        let mut ack: Option<u8> = None;
        while Instant::now() < deadline {
            match dev.poll_timeout(Duration::from_millis(10)) {
                Some(TonexEvent::ClearAck { slot: s, status }) if s == slot => {
                    ack = Some(status);
                    break;
                }
                Some(ev) => keep_passthrough(&mut self.replay_events, ev),
                None => {}
            }
        }
        let n = slot as usize + 1;
        match ack {
            Some(0) => {
                self.set_slot_loaded(slot as usize, false);
                Ok(())
            }
            Some(2) => {
                self.set_slot_loaded(slot as usize, false);
                self.status = Some(format!(
                    "Cleared slot {n} on the pedal until it's powered off: the firmware is running from RAM (Step 1), which never writes the pedal"
                ));
                Ok(())
            }
            Some(3) => Err(format!(
                "Swap finished, but saving the cleared scratch slot {n} on the pedal failed"
            )),
            Some(_) => Err(format!(
                "Swap finished, but the pedal kept scratch slot {n}"
            )),
            None => Err(format!(
                "Swap finished, but timed out waiting to clear scratch slot {n}"
            )),
        }
    }

    /// "Clear Preset…" is offered for every slot but slot 1 (the app copies slot 1 into slots it
    /// fills without a capture, so the pedal keeps it) that holds something: in the app, or on
    /// the pedal when this setlist is the one loaded there.
    pub fn can_clear_slot(&self, slot: u8) -> bool {
        let slot = self.clamp_slot(slot);
        if slot == 0 {
            return false;
        }
        let on_pedal = self.is_active_setlist_on_pedal() && self.slot_is_loaded(slot as usize);
        on_pedal || self.presets().get(slot as usize).is_some_and(preset_holds_something)
    }

    /// Why clicking `slot` does nothing, when it holds nothing to play: no name, capture or IR in the
    /// app and no unsaved edits (never filled, or cleared). Only for a slot the pedal doesn't hold.
    fn empty_slot_note(&self, slot: u8) -> Option<String> {
        let idx = self.clamp_slot(slot) as usize;
        let empty = self.presets().get(idx).is_none_or(|p| !preset_holds_something(p))
            && self.unsaved_drafts.get(idx).is_none_or(Option::is_none);
        empty.then(|| format!("Slot {} is empty. To fill it, right-click it > Save Current Rig Here.", idx + 1))
    }

    /// Empties `slot` of the active setlist (GitHub #26): an empty preset in the app (no name, no
    /// capture or IR, default blocks), so a push skips it, and with firmware v1.3.49+ an empty
    /// slot on the pedal too, which the footswitch skips. The preset playing is left first.
    fn clear_slot(&mut self, slot: u8) {
        if !self.can_clear_slot(slot) {
            return;
        }
        let idx = slot as usize;
        let on_pedal = self.is_active_setlist_on_pedal();
        if let Some(why) = self.pedal_lacks_slot(slot).filter(|_| on_pedal) {
            self.error = Some(format!("Cannot clear slot {}: {why}", slot as usize + 1));
            return;
        }
        if slot == self.active_slot {
            let total = self.slot_count().min(self.presets().len()) as u8;
            let next = (1..total)
                .map(|step| ((slot as usize + step as usize) % total as usize) as u8)
                .find(|&s| {
                    if on_pedal {
                        self.slot_is_loaded(s as usize)
                    } else {
                        s == 0 || preset_holds_something(&self.presets()[s as usize])
                    }
                })
                .unwrap_or(0);
            self.apply(TonexIntent::SelectSlot(next));
        }
        let title = {
            let n = self.presets()[idx].name.trim();
            if n.is_empty() { format!("Slot {}", slot + 1) } else { format!("\"{n}\"") }
        };
        self.unsaved_drafts[idx] = None;
        let mut fresh = TonexPreset::default();
        if self.supports_v16() {
            fresh.v16_extras = TonexV16PresetExtras::new_preset_default();
        }
        self.setlists[self.active_setlist].slots[idx] = fresh;
        self.save_bank();
        let fw = self.pedal_fw();
        if on_pedal && fw.clears_slots() {
            if let Some(dev) = self.device.as_mut() {
                let _ = dev.clear_slot(slot);
            }
            self.pedal_stored[idx] = None;
            self.set_slot_loaded(slot as usize, false);
            self.status = Some(format!("Cleared {title}: slot {} is empty, the footswitch skips it", slot + 1));
        } else if on_pedal {
            self.status = Some(format!(
                "Cleared {title} in OpenRig. The pedal's firmware is older than v1.3.49, so slot {} stays on the pedal until you put another preset there; update the firmware to clear it there too",
                slot + 1
            ));
        } else {
            self.status = Some(format!("Cleared {title}: slot {} is empty", slot + 1));
        }
    }

    /// Runs `intent`, keeping the active preset's undo history in step with it.
    pub fn apply(&mut self, intent: TonexIntent) {
        let Some(intent) = self.wait_for_firmware(intent) else { return };
        // An intent handler that runs another intent is still one step: only the outer one records.
        if self.undo_nesting > 0 {
            return self.apply_intent(intent);
        }
        self.forget_undo_of_other_setlist();
        let kind = self.undo_kind(&intent);
        let before = matches!(kind, UndoKind::Record { .. } | UndoKind::Capture { .. })
            .then(|| (self.live_snapshot(), self.undo_globals(), self.flow_slot_masks()));
        let capture_before = match &kind {
            UndoKind::Capture { slot, unit, .. } => {
                self.presets().get(*slot as usize).map(|p| (self.nam_in(*slot as usize, *unit), p.notes.clone()))
            }
            _ => None,
        };
        let fingerprint = match kind {
            UndoKind::ForgetIfChanged(slot) => Some(self.undo_fingerprint(slot)),
            _ => None,
        };
        let status_values = self.status_values();
        self.undo_nesting += 1;
        self.apply_intent(intent);
        self.undo_nesting -= 1;
        if self.status_values() != status_values {
            self.status_values_edited_until = Some(Instant::now() + Duration::from_millis(350));
        }
        self.forget_undo_of_other_setlist();
        match kind {
            UndoKind::Record { label, merge_key } => {
                if let Some((snap, globals, flow_before)) = before {
                    self.record_undo(snap, globals, flow_before, label, merge_key);
                }
            }
            UndoKind::Capture { slot, unit, label } => {
                if let (Some((snap, globals, flow_before)), Some((asset, notes))) = (before, capture_before) {
                    self.record_capture_undo(slot, unit, snap, globals, flow_before, asset, notes, label);
                }
            }
            UndoKind::ForgetSlot(slot) => {
                let idx = self.clamp_slot(slot) as usize;
                self.undo[idx] = UndoHistory::default();
            }
            UndoKind::ForgetAll => self.undo = (0..MAX_NUM_SLOTS).map(|_| UndoHistory::default()).collect(),
            UndoKind::ForgetIfChanged(slot) => {
                if fingerprint.as_ref() != Some(&self.undo_fingerprint(slot)) {
                    match slot {
                        Some(slot) => self.forget_undo(slot),
                        None => self.undo = (0..MAX_NUM_SLOTS).map(|_| UndoHistory::default()).collect(),
                    }
                }
            }
            UndoKind::Keep => {}
        }
    }

    /// Drops `slot`'s undo history (its preset was replaced, or a capture / IR loaded into it).
    pub fn forget_undo(&mut self, slot: u8) {
        let idx = self.clamp_slot(slot) as usize;
        self.undo[idx] = UndoHistory::default();
    }

    /// The history is for one setlist's presets; the pedal (on connect) or an import can make
    /// another setlist active without going through `switch_setlist`.
    fn forget_undo_of_other_setlist(&mut self) {
        if self.undo_setlist != self.active_setlist {
            self.undo = (0..MAX_NUM_SLOTS).map(|_| UndoHistory::default()).collect();
            self.undo_setlist = self.active_setlist;
        }
    }

    /// What a [`UndoKind::ForgetIfChanged`] intent could change: `slot`'s preset (or every
    /// setlist) and the live state.
    fn undo_fingerprint(&self, slot: Option<u8>) -> String {
        let presets = match slot {
            Some(slot) => serde_json::to_string(&self.presets().get(slot as usize)),
            None => serde_json::to_string(&self.setlists),
        };
        format!("{}|{}|{:?}", self.active_setlist, presets.unwrap_or_default(), self.live_snapshot())
    }

    /// The live state belongs to the active slot: not while a slot switch still waits for the
    /// pedal's readback (the live values are still the old slot's then).
    fn undo_ready(&self) -> bool {
        self.device.is_none() || self.draft_replayed_slot == Some(self.active_slot)
    }

    fn undo_kind(&self, intent: &TonexIntent) -> UndoKind {
        let block_title = |block: usize| {
            let model = self.fx.get(block).map_or(0, |b| b.model);
            block_category_title(fx_effective_block(block, model))
        };
        let record = |label: String, merge_key: Option<String>| UndoKind::Record { label, merge_key };
        match intent {
            TonexIntent::SetCc { cc, .. }
                if matches!(
                    *cc,
                    tonex_out::PARAM_OUT_BAL_MONO
                        | tonex_out::PARAM_OUT_LR_SPLIT
                        | tonex_out::PARAM_OUT_LEVEL_L
                        | tonex_out::PARAM_OUT_LEVEL_R
                ) =>
            {
                UndoKind::Keep
            }
            TonexIntent::SetCc { cc, .. } => {
                let name = match *cc {
                    CC_GAIN => "Gain",
                    CC_BASS => "Bass",
                    CC_MID => "Mid",
                    CC_TREBLE => "Treble",
                    CC_VOLUME => "Volume",
                    CC_ROUTE => "Routing",
                    tonex_out::PARAM_OUT_USB | tonex_out::PARAM_OUT_USB_OWN => "USB output",
                    tonex_out::PARAM_OUT_HP | tonex_out::PARAM_OUT_HP_OWN => "Headphones output",
                    CC_COLOR => "Colour",
                    CC_INPUT_TRIM => "Input Trim",
                    CC_HP_BOOST => "HP Boost",
                    CC_VOL_FOLLOW => "Volume follows knob",
                    tonex_out::PARAM_OUT_PHASE => "Output phase",
                    _ => "Setting",
                };
                record(name.into(), Some(format!("cc{cc}")))
            }
            TonexIntent::SetFxEnable { block, enabled } => {
                record(format!("{} {}", block_title(*block), if *enabled { "on" } else { "off" }), None)
            }
            // The pedal switches (FW v1.3.55+): the step is recorded once it answers ([`type_mem`]).
            TonexIntent::SetFxModel { .. } | TonexIntent::SetBlockCategory { .. }
                if self.pedal_types() =>
            {
                UndoKind::Keep
            }
            TonexIntent::SwapFlowBlock {
                block,
                target_cat_block,
            } if self.pedal_types()
                && *block < FX_NUM_BLOCKS
                && !matches!(*target_cat_block, FX_NAM1 | FX_NAM2 | FX_CAB1 | FX_CAB2)
                && fx_slot_can_run(*target_cat_block)
                && self.flow_fx_slot(*block, *target_cat_block).is_some_and(|slot| {
                    let (sub, _) = self.default_sub_and_params_for_category(slot, *target_cat_block);
                    fx_effective_block(slot, self.fx[slot].model) != *target_cat_block
                        && self.fx_limit_reason(slot, *target_cat_block, sub).is_none()
                }) =>
            {
                UndoKind::Keep
            }
            TonexIntent::SetFxModel { block, .. } => record(format!("{} type", block_title(*block)), None),
            TonexIntent::SetFxParam { block, pidx, .. } => {
                record(format!("{} setting", block_title(*block)), Some(format!("p{block}.{pidx}")))
            }
            TonexIntent::ApplyFxPreset { block, .. } => record(format!("{} preset", block_title(*block)), None),
            TonexIntent::SetBlockCategory { block, .. } => {
                record(format!("{} effect type", block_title(*block)), None)
            }
            TonexIntent::AddEmptyFlowBlock { .. } => record("Add block".into(), None),
            TonexIntent::AddFlowBlock {
                target_cat_block, ..
            } => record(
                format!("Add {}", block_category_title(*target_cat_block)),
                None,
            ),
            TonexIntent::RemoveFlowBlock(block) => {
                if self.empty_blocks.get(*block).copied().unwrap_or(false) {
                    record("Delete Empty Block".into(), None)
                } else {
                    record(format!("Delete {}", block_title(*block)), None)
                }
            }
            TonexIntent::SwapFlowBlock { block, .. } => {
                record(format!("{} type", block_title(*block)), None)
            }
            TonexIntent::MoveFxBlockTo { .. }
            | TonexIntent::SetBlockLane { .. }
            | TonexIntent::MoveBlockToLane { .. } => record("Signal chain order".into(), None),
            TonexIntent::SetSplitCfg(_) => record("Split / merge".into(), Some("split".into())),
            TonexIntent::ApplyFohAmpSplit | TonexIntent::SetOutputStereoWet => record("Output routing".into(), None),
            TonexIntent::SetCabMic { unit, .. } => record(format!("Cab {} mics", unit + 1), Some(format!("mic{unit}"))),
            TonexIntent::SetEqExt { block, .. } => record("EQ".into(), Some(format!("eq:{block}"))),
            TonexIntent::SetFxTone(_) => record("Delay / Reverb tone".into(), Some("tone".into())),
            TonexIntent::SetMtap(_) => record("4-Tap delay".into(), Some("mtap".into())),
            TonexIntent::SetDynEq { .. } => record("Dynamic EQ".into(), Some("dyneq".into())),
            TonexIntent::SetNamCalUnit { unit, .. } => record(format!("NAM {} calibration", unit + 1), None),
            TonexIntent::SetEqBlockCut { blk, .. } => record("EQ cuts".into(), Some(format!("eqcut:{blk}"))),
            TonexIntent::SetV16PresetFlags(_) => record("DSP v1.6 flags".into(), Some("v16flags".into())),
            TonexIntent::SetV16FxOutVol { block, .. } => record("Block output level".into(), Some(format!("v16vol:{block}"))),
            TonexIntent::SetV16FxExtP { block, .. } => record("Block extra param".into(), Some(format!("v16ext:{block}"))),
            TonexIntent::SetV16LooperPos(_) => record("Looper position".into(), Some("v16lp".into())),
            TonexIntent::SetV16EnvTrig(_) => record("Level Trigger".into(), Some("v16et".into())),
            TonexIntent::SetV16FsModeCfg(_) | TonexIntent::SetV16FsHoldCfg(_) | TonexIntent::SetV16FsOptsCfg(_) | TonexIntent::SetDspAudioMode(_) | TonexIntent::BeatOne => UndoKind::Keep,
            TonexIntent::SetKnob { .. } | TonexIntent::SetExtCtrlKnob { .. } | TonexIntent::SetKnobMode(_) => record("Knob assignment".into(), None),
            TonexIntent::SetPedalFs(_) => record("Stomp switches".into(), Some("pedalfs".into())),
            TonexIntent::ApplyExtFsToAllPresets => UndoKind::ForgetAll,
            TonexIntent::SelectScene(_) | TonexIntent::StepScene { .. } => record("Switch scene".into(), None),
            TonexIntent::SelectSlotScene { .. } | TonexIntent::SetStartupScene { .. } => UndoKind::Keep,
            TonexIntent::AddScene { .. } => record("Add scene".into(), None),
            TonexIntent::DeleteScene(_) => record("Delete scene".into(), None),
            TonexIntent::RenameScene { .. } => record("Rename scene".into(), None),
            TonexIntent::TapTempo | TonexIntent::SetBpm(_) | TonexIntent::SetTempoSync { .. } => {
                record("Tempo".into(), Some("tempo".into()))
            }
            TonexIntent::DelayCapAnswer(_) => record("Delay time".into(), None),
            TonexIntent::RevertSlot(slot) | TonexIntent::SaveRigHere(slot) if *slot != self.active_slot => UndoKind::ForgetSlot(*slot),
            TonexIntent::RevertSlot(_) => record("Reset to saved".into(), None),
            TonexIntent::UploadCaptureFile { slot, nam_unit, path } => UndoKind::Capture {
                slot: *slot,
                unit: nam_unit & 1,
                label: capture_undo_label(path),
            },
            TonexIntent::LoadCaptureWithCredit { slot, nam_unit, path, .. } => UndoKind::Capture {
                slot: *slot,
                unit: nam_unit & 1,
                label: capture_undo_label(path),
            },
            TonexIntent::FilePicked(PickedFile::Capture { slot, nam_unit, path }) => UndoKind::Capture {
                slot: *slot,
                unit: nam_unit & 1,
                label: capture_undo_label(&path.to_string_lossy()),
            },
            TonexIntent::ClearNam2(slot) => UndoKind::Capture { slot: *slot, unit: 1, label: "Clear NAM 2".into() },
            TonexIntent::LoadIrFile { slot, .. }
            | TonexIntent::ClearIr { slot, .. }
            | TonexIntent::PullSlotFromPedal(slot)
            | TonexIntent::PushSlotToPedal(slot)
            | TonexIntent::ClearSlot(slot) => UndoKind::ForgetSlot(*slot),
            TonexIntent::DuplicateSlot { dst_setlist, dst_slot, .. } if *dst_setlist == self.active_setlist => {
                UndoKind::ForgetSlot(*dst_slot)
            }
            // Swap in other NAM Levels / a whole other tone that the history doesn't track.
            // The first press only takes Reference B; the swaps change the tone.
            TonexIntent::ToggleAbCompare if self.ab_compare.is_none() => UndoKind::Keep,
            TonexIntent::ToggleAbCompare => UndoKind::ForgetSlot(self.active_slot),
            // A pasted effect is one step, like a recalled favourite (its extras are in the snapshot).
            TonexIntent::PasteFxBlock(block) if !matches!(*block, FX_NAM1 | FX_NAM2 | FX_CAB1 | FX_CAB2) => {
                record(format!("Paste {}", block_title(*block)), None)
            }
            TonexIntent::PasteFxBlockAfter { .. } => match self.copied_fx.as_ref() {
                Some(c) if matches!(c.src_block, FX_NAM1 | FX_NAM2 | FX_CAB1 | FX_CAB2) => {
                    UndoKind::ForgetIfChanged(Some(self.selected_slot))
                }
                Some(c) => record(format!("Paste {} After", c.label), None),
                None => UndoKind::Keep,
            },
            TonexIntent::DuplicateFxBlock(block) if !matches!(*block, FX_NAM1 | FX_NAM2 | FX_CAB1 | FX_CAB2) => {
                record(format!("Duplicate {}", block_title(*block)), None)
            }
            // A pasted/duplicated NAM or Cab block brings its capture or IR file, which the history can't put back.
            TonexIntent::PasteFxBlock(_) | TonexIntent::DuplicateFxBlock(_) => {
                UndoKind::ForgetIfChanged(Some(self.selected_slot))
            }
            TonexIntent::SetAutoLevelNam(_) => UndoKind::ForgetSlot(self.selected_slot),
            TonexIntent::IrPromptAnswer(IrPromptChoice::Cancel) => UndoKind::Keep,
            TonexIntent::IrPromptAnswer(_) => match &self.ir_prompt {
                Some(IrPrompt::LongIr { slot, .. } | IrPrompt::MemoryFull { slot, .. }) => UndoKind::ForgetIfChanged(Some(*slot)),
                None => UndoKind::Keep,
            },
            // The dialogs only ask (`PickCaptureFile`…: nothing changes); the file picked changes things.
            TonexIntent::FilePicked(
                PickedFile::Ir { slot, .. }
                | PickedFile::ImportPreset { slot, .. }
                | PickedFile::Ac200Ir { assign_to_slot: Some(slot), .. },
            ) => UndoKind::ForgetIfChanged(Some(*slot)),
            TonexIntent::AssignAc200Ir { slot, .. } => UndoKind::ForgetIfChanged(Some(*slot)),
            TonexIntent::FilePicked(PickedFile::ImportSetlist(_) | PickedFile::ImportFullBackup(_)) | TonexIntent::RestoreBackup => {
                UndoKind::ForgetIfChanged(None)
            }
            TonexIntent::SwapSlots { .. }
            | TonexIntent::SwapWithSetlist { .. }
            | TonexIntent::PushAllSaved
            | TonexIntent::PullAllFromPedal
            | TonexIntent::PullAllFromPedalOverwrite
            | TonexIntent::AskPullAllFromPedal
            | TonexIntent::AskPullSlotFromPedal(_)
            | TonexIntent::CancelPullPrompt
            | TonexIntent::LoadArtistSetlist => UndoKind::ForgetAll,
            _ => UndoKind::Keep,
        }
    }

    fn flow_slot_masks(&self) -> FlowSlotMasks {
        FlowSlotMasks {
            empty: self.empty_blocks,
            removed: self.removed_blocks,
        }
    }

    /// Adds `before` as an undo step if the intent changed the active preset (and stayed on it).
    fn record_undo(
        &mut self,
        before: SavedSnapshot,
        globals: UndoGlobals,
        flow_before: FlowSlotMasks,
        label: String,
        merge_key: Option<String>,
    ) {
        let after = self.live_snapshot();
        let globals_now = self.undo_globals();
        let flow_now = self.flow_slot_masks();
        if !self.undo_ready()
            || after.slot != before.slot
            || (after == before && globals_now == globals && flow_now == flow_before)
        {
            return;
        }
        let h_idx = self.clamp_slot(before.slot) as usize;
        let h = &mut self.undo[h_idx];
        if before.cab_ir != after.cab_ir
            || before.cab1_ir_long != after.cab1_ir_long
            || before.cab1_ac200_slot != after.cab1_ac200_slot
        {
            // A custom IR went on or off the pedal: earlier steps can't put the old one back.
            *h = UndoHistory::default();
            return;
        }
        let now = Instant::now();
        if let (Some(key), Some(top), true) = (merge_key.as_ref(), h.past.last_mut(), h.mergeable) {
            let window = if key == "tempo" { UNDO_TEMPO_MERGE_WINDOW } else { UNDO_MERGE_WINDOW };
            if top.merge_key.as_ref() == Some(key) && now.duration_since(top.at) < window {
                top.at = now;
                // Only what this edit changed: a knob turned on the pedal meanwhile stays out.
                top.after = patch_snapshot(&top.after, &before, &after);
                top.g_after = patch_globals(top.g_after, globals, globals_now);
                for b in 0..FX_NUM_BLOCKS {
                    if flow_before.empty[b] != flow_now.empty[b] {
                        top.flow_after.empty[b] = flow_now.empty[b];
                    }
                    if flow_before.removed[b] != flow_now.removed[b] {
                        top.flow_after.removed[b] = flow_now.removed[b];
                    }
                }
                if top.before == top.after
                    && top.g_before == top.g_after
                    && top.flow_before == top.flow_after
                {
                    // Dragged back to where it started: nothing to undo, and what could be redone comes back.
                    if let Some(top) = h.past.pop() {
                        h.future = top.dropped_future;
                    }
                }
                return;
            }
        }
        // Only a step that can still merge (the newest, with a merge key) can end up a no-op.
        if let Some(prev) = h.past.last_mut() {
            prev.dropped_future = Vec::new();
        }
        let dropped_future = if merge_key.is_some() { std::mem::take(&mut h.future) } else { Vec::new() };
        h.future.clear();
        h.past.push(UndoStep {
            before,
            after,
            g_before: globals,
            g_after: globals_now,
            flow_before,
            flow_after: flow_now,
            label,
            merge_key,
            at: now,
            dropped_future,
            capture: None,
        });
        h.mergeable = true;
        if h.past.len() > UNDO_MAX_STEPS {
            h.past.remove(0);
        }
    }

    /// After a capture load (or Clear NAM 2) on `slot`: one undo step that can load the previous
    /// capture back, or, when it can't (no file on this computer, or the load went to another
    /// preset than the one being edited), the slot's earlier steps go as before.
    fn record_capture_undo(
        &mut self,
        slot: u8,
        unit: u8,
        before: SavedSnapshot,
        globals: UndoGlobals,
        flow_before: FlowSlotMasks,
        asset_before: NamAsset,
        notes_before: String,
        label: String,
    ) {
        let slot = self.clamp_slot(slot);
        let Some((asset_after, notes_after)) = self.presets().get(slot as usize).map(|p| (self.nam_in(slot as usize, unit), p.notes.clone()))
        else {
            return;
        };
        if asset_after == asset_before {
            // Cancelled, or the file couldn't be read: nothing changed.
            return;
        }
        let after = self.live_snapshot();
        let same_preset = self.undo_ready() && slot == self.active_slot && before.slot == slot && after.slot == slot;
        if !same_preset || !asset_before.restorable(unit) {
            self.forget_undo(slot);
            if same_preset {
                let note = "Undo can't go back past this load: the previous capture isn't a file on this computer";
                self.status = Some(match self.status.take() {
                    Some(s) => format!("{s} - {note}"),
                    None => note.into(),
                });
            }
            return;
        }
        let g_after = self.undo_globals();
        let flow_after = self.flow_slot_masks();
        let h = &mut self.undo[slot as usize];
        if let Some(prev) = h.past.last_mut() {
            prev.dropped_future = Vec::new();
        }
        h.future.clear();
        h.past.push(UndoStep {
            before,
            after,
            g_before: globals,
            g_after,
            flow_before,
            flow_after,
            label,
            merge_key: None,
            at: Instant::now(),
            dropped_future: Vec::new(),
            capture: Some(CaptureSwap { unit, before: asset_before, after: asset_after, notes_before, notes_after }),
        });
        h.mergeable = true;
        if h.past.len() > UNDO_MAX_STEPS {
            h.past.remove(0);
        }
    }

    /// The capture NAM `unit` plays in `slot`: the live (maybe unsaved) one for the preset that's
    /// playing, the saved one for the others.
    pub fn nam_in(&self, slot: usize, unit: u8) -> NamAsset {
        if slot == self.active_slot as usize {
            return self.live_nam[(unit & 1) as usize].clone();
        }
        self.presets().get(slot.min(self.slot_count().saturating_sub(1))).map(|p| p.nam_asset(unit)).unwrap_or_default()
    }

    /// Where a capture loaded into `slot` goes: the live copy for the preset that's playing (an
    /// unsaved edit), the saved preset for the others.
    /// Keeps the levels read from a capture's file with it (live copy or saved preset, like
    /// [`Self::nam_in`]); `None` leaves a value as it is.
    fn cache_nam_levels(&mut self, slot: usize, unit: u8, lufs: Option<f32>, in_dbu: Option<f32>, out_dbu: Option<f32>) {
        let fill = |n: &mut NamAsset| {
            n.loudness_db = lufs.or(n.loudness_db);
            n.input_dbu = in_dbu.or(n.input_dbu);
            n.output_dbu = out_dbu.or(n.output_dbu);
        };
        if slot == self.active_slot as usize {
            fill(&mut self.live_nam[(unit & 1) as usize]);
        } else if let Some(p) = self.presets_mut().get_mut(slot.min(MAX_NUM_SLOTS - 1)) {
            let mut n = p.nam_asset(unit);
            fill(&mut n);
            p.set_nam_asset(unit, &n);
        }
    }

    fn put_nam(&mut self, slot: u8, unit: u8, asset: NamAsset) {
        if slot == self.active_slot {
            self.live_nam[(unit & 1) as usize] = asset;
        } else {
            let idx = self.clamp_slot(slot) as usize;
            if let Some(p) = self.presets_mut().get_mut(idx) {
                p.set_nam_asset(unit, &asset);
                self.save_bank();
            }
        }
    }

    fn undo_globals(&self) -> UndoGlobals {
        UndoGlobals {
            volume: self.volume,
            vol_follow_knob: self.vol_follow_knob,
            hp_boost_cc: self.hp_boost_cc,
            input_trim_cc: self.input_trim_cc,
            bpm: self.bpm,
            global_knobs: self.global_knobs,
        }
    }

    /// What Undo would take back on the active preset (for the button's hover text).
    pub fn undo_label(&self) -> Option<&str> {
        if !self.undo_ready() || self.undo_setlist != self.active_setlist {
            return None;
        }
        self.undo[self.clamp_slot(self.active_slot) as usize].past.last().map(|s| s.label.as_str())
    }

    /// What Redo would put back on the active preset.
    pub fn redo_label(&self) -> Option<&str> {
        if !self.undo_ready() || self.undo_setlist != self.active_setlist {
            return None;
        }
        self.undo[self.clamp_slot(self.active_slot) as usize].future.last().map(|s| s.label.as_str())
    }

    /// Undo (`back`) or redo one step on the active preset: shows it and sends the pedal only what
    /// differs from what is playing now.
    fn step_history(&mut self, back: bool) {
        if !self.undo_ready() {
            return;
        }
        let slot = self.clamp_slot(self.active_slot) as usize;
        let h = &mut self.undo[slot];
        let Some(step) = (if back { h.past.pop() } else { h.future.pop() }) else {
            return;
        };
        let cur = self.live_snapshot();
        if step.before.slot != cur.slot
            || step.before.cab_ir != cur.cab_ir
            || step.before.cab1_ir_long != cur.cab1_ir_long
            || step.before.cab1_ac200_slot != cur.cab1_ac200_slot
        {
            self.undo[slot] = UndoHistory::default();
            self.status = Some("Undo history cleared: this preset's cab IR changed since".into());
            return;
        }
        if let Some(c) = &step.capture {
            let asset = if back { &c.before } else { &c.after };
            if !asset.restorable(c.unit) {
                self.undo[slot] = UndoHistory::default();
                let what = asset.path.as_deref().map(capture_undo_label).unwrap_or_else(|| "the capture".into());
                self.status = Some(format!("Undo history cleared: {what} is no longer on this computer"));
                return;
            }
        }
        let (from, to, g_from, g_to, flow_from, flow_to) = if back {
            (
                &step.after,
                &step.before,
                step.g_after,
                step.g_before,
                step.flow_after,
                step.flow_before,
            )
        } else {
            (
                &step.before,
                &step.after,
                step.g_before,
                step.g_after,
                step.flow_before,
                step.flow_after,
            )
        };
        let mut target = patch_snapshot(&cur, from, to);
        let globals = self.undo_globals();
        let g = patch_globals(globals, g_from, g_to);
        let mut target_flow = self.flow_slot_masks();
        for b in 0..FX_NUM_BLOCKS {
            if flow_from.empty[b] != flow_to.empty[b] {
                target_flow.empty[b] = flow_to.empty[b];
            }
            if flow_from.removed[b] != flow_to.removed[b] {
                target_flow.removed[b] = flow_to.removed[b];
            }
        }
        let label = step.label.clone();
        let moved = UndoStep { dropped_future: Vec::new(), ..step.clone() };
        self.undo[slot].mergeable = false;
        if back {
            self.undo[slot].future.push(moved);
        } else {
            self.undo[slot].past.push(moved);
        }
        // Debounced Mic / EQ sends not out yet: the pedal may not have `cur`, so send everything.
        let reloaded = step.capture.is_some();
        if let Some(c) = &step.capture {
            let asset = if back { c.before.clone() } else { c.after.clone() };
            let notes = if back { &c.notes_before } else { &c.notes_after };
            let idx = self.clamp_slot(cur.slot) as usize;
            if let Some(p) = self.presets_mut().get_mut(idx) {
                p.notes = notes.clone();
            }
            target.nam[c.unit as usize] = asset;
            self.change_captures(&cur, &mut target);
        }
        // A capture loaded again resets that NAM block on the pedal: send everything after it.
        let pending = reloaded
            || self.pending_mic_send.iter().any(Option::is_some)
            || self.pending_eq_send.is_some()
            || self.pending_mtap_send.is_some()
            || self.pending_dyneq_send.is_some();
        self.clear_pending_slot_sends();
        let known = (!pending).then(|| {
            let mut st = Self::fx_state_from_snapshot(&cur, cur.knob_mode.resolve(cur.knobs, self.global_knobs));
            st.tempo = Some(tempo::TonexTempoState { cfg: cur.tempo, bpm_x10: tempo::bpm_x10(self.bpm) });
            st
        });
        self.set_from_snapshot(&target);
        self.empty_blocks = target_flow.empty;
        self.removed_blocks = target_flow.removed;
        let restored = (0..FX_NUM_BLOCKS).find(|&b| {
            (!flow_to.removed[b] && flow_from.removed[b])
                || (flow_to.empty[b] && !flow_from.empty[b])
                || (to.fx[b].enabled && !from.fx[b].enabled)
        });
        if let Some(b) = restored {
            self.selected_node = TonexSelection::Block(b);
        }
        self.send_snapshot_live_diff(&target, known.as_ref());
        // Input / Output settings the step changed, through SetCc, which also keeps them in the bank.
        if g.vol_follow_knob != globals.vol_follow_knob {
            self.apply_intent(TonexIntent::SetCc { cc: CC_VOL_FOLLOW, value: if g.vol_follow_knob { 127 } else { 0 } });
        }
        if g.volume != globals.volume {
            self.apply_intent(TonexIntent::SetCc { cc: CC_VOLUME, value: g.volume });
        }
        if g.hp_boost_cc != globals.hp_boost_cc {
            self.apply_intent(TonexIntent::SetCc { cc: CC_HP_BOOST, value: g.hp_boost_cc });
        }
        if g.input_trim_cc != globals.input_trim_cc {
            self.apply_intent(TonexIntent::SetCc { cc: CC_INPUT_TRIM, value: g.input_trim_cc });
        }
        // The Delay / Mod times came back with the preset; the tempo they were set from comes with them.
        if g.bpm != self.bpm {
            self.bpm = g.bpm;
            if self.pedal_fw().tempo() {
                if let Some(dev) = self.device.as_mut() {
                    let _ = dev.set_bpm(g.bpm);
                }
            }
        }
        if g.global_knobs != globals.global_knobs {
            self.global_knobs = g.global_knobs;
            self.push_global_knobs();
        }
        self.arm_readback_suppression(500);
        self.status = Some(format!("{}: {}", if back { "Undo" } else { "Redo" }, label));
    }

    fn apply_intent(&mut self, intent: TonexIntent) {
        let pedal = self.pedal_name();
        match intent {
            TonexIntent::Undo => self.step_history(true),
            TonexIntent::Redo => self.step_history(false),
            TonexIntent::Reconnect => self.try_connect(),
            TonexIntent::SetBlePedalPort(port) => self.set_ble_pedal_port(port),
            TonexIntent::SelectSlot(slot) => {
                let slot = self.clamp_slot(slot);
                let loaded_hw = self.slot_is_loaded(slot as usize);
                if !loaded_hw && self.device.is_some() && !self.is_browsing_other_setlist() {
                    if let Err(reading) = self.slots_read(&[slot]) {
                        self.status = Some(reading);
                        return;
                    }
                    if let Some(note) = self.empty_slot_note(slot) {
                        // Nothing to play, as on the pedal (its footswitch skips the slot): writing the
                        // default preset there would fill it again (GitHub #26).
                        self.status = Some(note);
                        return;
                    }
                }
                self.selected_slot = slot;
                if slot == self.active_slot && (loaded_hw || self.device.is_none() || self.is_browsing_other_setlist()) {
                    // Already on this slot - don't reload and wipe any unsaved live edits,
                    // but still keep the sidebar bank aligned with the active slot.
                    self.follow_bank_for_slot(slot);
                    return;
                }
                if slot != self.active_slot {
                    if self.di_pre_rec_route.is_some() {
                        self.di_looper.stop();
                        self.restore_di_route();
                    }
                    self.stash_active_if_dirty();
                    self.clear_pending_slot_sends();
                    self.pending_save_restore = None;
                }
                self.pending_jump_scene = None;
                self.scenes_hydrated_slot = None;
                if self.device.is_none() || self.is_browsing_other_setlist() {
                    // Offline or browsing a non-pedal setlist: preserve & restore in-app unsaved drafts
                    // without sending slot-change MIDI to the pedal!
                    self.active_slot = slot;
                    self.follow_bank_for_slot(slot);
                    self.draft_replayed_slot = None;
                    let base = self.preset_snapshot(slot);
                    if let Some(draft) = self.unsaved_drafts[slot as usize].clone() {
                        self.set_from_snapshot(&draft);
                    } else {
                        self.set_from_snapshot(&base);
                    }
                    self.baseline = Some(base);
                    return;
                }
                if loaded_hw {
                    if let Some(draft) = self.unsaved_drafts[slot as usize].clone() {
                        // Show the stashed draft immediately so the UI never flickers to saved
                        // values while waiting for the pedal's 0x73 reply and live replay.
                        self.set_from_snapshot(&draft);
                    }
                    if let Some(dev) = self.device.as_mut() {
                        if let Err(e) = dev.select_slot(slot) {
                            self.error = Some(format!("MIDI error: {e}"));
                        } else {
                            let _ = dev.request_fx_state();
                            let _ = dev.ping();
                            let _ = dev.request_slot_state(slot);
                            if self.fw_ver.is_some_and(|v| v.0 != 2 && v >= pod_midi::tonex::EXT_CTRL_FW) {
                                let _ = dev.get_ext_ctrl(Some(slot));
                            }
                            if self.fw_ver.is_some_and(|v| v.0 != 2 && v >= pod_midi::tonex::PEDAL_FS_FW) {
                                let _ = dev.get_pedal_fs(Some(slot));
                            }
                            if self.fw_ver.is_some_and(|v| v.0 != 2 && v >= pod_midi::tonex_scenes::SCENES_FW) {
                                let _ = dev.get_scenes_meta(Some(slot));
                            }
                            self.active_slot = slot;
                            self.follow_bank_for_slot(slot);
                            self.baseline = None;
                            self.draft_replayed_slot = None;
                            self.arm_readback_suppression(500);
                            self.arm_cpu_warn_suppress(1500);
                            self.error = None;
                        }
                    }
                } else if self.device.is_some() {
                    // Slot exists in the PC Setlist (or was duplicated) but isn't in RAM yet:
                    // push it silently and then activate it cleanly!
                    if self.push_preset_to_hw(slot, true) {
                        let has_sc = self.has_scenes_fw();
                        if let Some(dev) = self.device.as_mut() {
                            let _ = dev.select_slot(slot);
                            let _ = dev.request_fx_state();
                            let _ = dev.ping();
                            let _ = dev.request_slot_state(slot);
                            if has_sc {
                                let _ = dev.get_scenes_meta(Some(slot));
                            }
                        }
                        self.active_slot = slot;
                        self.follow_bank_for_slot(slot);
                        self.baseline = None;
                        self.draft_replayed_slot = None;
                        self.arm_readback_suppression(500);
                        self.arm_cpu_warn_suppress(1500);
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
                self.setlists.push(TonexSetlist::empty(format!("Setlist {n}")));
                let new_idx = self.setlists.len() - 1;
                self.switch_setlist(new_idx);
            }
            TonexIntent::RenameSetlist { idx, name } => {
                if let Some(sl) = self.setlists.get_mut(idx) {
                    sl.name = name;
                    self.save_bank();
                }
            }
            TonexIntent::RenameBank { bank, name } => {
                let total = self.slot_count().min(self.presets().len());
                let nb = num_banks_for_slots(total);
                if bank < nb {
                    if let Some(sl) = self.setlists.get_mut(self.active_setlist) {
                        let trimmed = name.trim().to_string();
                        if sl.bank_names.len() <= bank && !trimmed.is_empty() {
                            sl.bank_names.resize(bank + 1, String::new());
                        }
                        if bank < sl.bank_names.len() {
                            sl.bank_names[bank] = trimmed;
                        }
                        while sl.bank_names.last().is_some_and(|s| s.trim().is_empty()) {
                            sl.bank_names.pop();
                        }
                        self.save_bank();
                    }
                }
            }
            TonexIntent::StepBank { forward } => {
                let total = self.slot_count().min(self.presets().len());
                let nb = num_banks_for_slots(total);
                if nb > 0 {
                    let cur = self.preset_bank.min(nb - 1);
                    self.preset_bank = if forward {
                        (cur + 1) % nb
                    } else if cur == 0 {
                        nb - 1
                    } else {
                        cur - 1
                    };
                }
                self.preset_search.clear();
            }
            TonexIntent::SelectBank(bank) => {
                let total = self.slot_count().min(self.presets().len());
                let nb = num_banks_for_slots(total);
                self.preset_bank = bank.min(nb.saturating_sub(1));
                self.preset_search.clear();
            }
            TonexIntent::DeleteSetlist(idx) => {
                if self.setlists.len() > 1 && idx < self.setlists.len() {
                    let was_active = idx == self.active_setlist;
                    self.setlists.remove(idx);
                    self.pedal_setlist = self.pedal_setlist.adjust_after_delete(idx);
                    self.push_setlist_prompt = None;
                    let old_map = std::mem::take(&mut self.setlist_drafts);
                    for (k, v) in old_map {
                        if k < idx {
                            self.setlist_drafts.insert(k, v);
                        } else if k > idx {
                            self.setlist_drafts.insert(k - 1, v);
                        }
                    }
                    if was_active {
                        self.unsaved_drafts = vec![None; MAX_NUM_SLOTS];
                        let next = idx.min(self.setlists.len() - 1);
                        self.active_setlist = next;
                        self.switch_setlist(next);
                    } else {
                        // Keep the same setlist active, whose index moves down when one before it goes.
                        if idx < self.active_setlist {
                            self.active_setlist -= 1;
                            if self.undo_setlist == self.active_setlist + 1 {
                                // Same setlist, new index: its undo history stays.
                                self.undo_setlist = self.active_setlist;
                            }
                        }
                        self.save_bank();
                    }
                }
            }
            TonexIntent::SetCc { cc, value } => {
                if (cc == tonex::CC_KNOB_PICKUP && !self.has_knob_pickup())
                    || (cc == tonex::CC_INPUT_PAD && !self.has_input_pad())
                    || (cc == tonex_out::PARAM_OUT_BAL_MONO && !self.pedal_fw().out_bal_mono())
                    || (matches!(
                        cc,
                        tonex_out::PARAM_OUT_LR_SPLIT
                            | tonex_out::PARAM_OUT_LEVEL_L
                            | tonex_out::PARAM_OUT_LEVEL_R
                    ) && !self.supports_out_lr_levels())
                {
                    return;
                }
                self.apply_cc_local(cc, value);
                if matches!(cc, CC_VOL_FOLLOW | CC_HP_BOOST | CC_INPUT_TRIM | CC_STOMP_MODE | CC_AB_SLOT_A | CC_AB_SLOT_B | CC_TRAILS | CC_TUNER_HOLD | CC_STOMP_HOLD_ACT | CC_TUNER_MUTE) {
                    self.save_bank();
                }
                let dev = if Self::is_preset_cc(cc) {
                    self.live_device()
                } else {
                    self.device.as_mut()
                };
                if let Some(dev) = dev {
                    if let Err(e) = dev.set_param(cc, value) {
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
                    // The pedal holds the active setlist only; another setlist's names go out
                    // when it is pushed.
                    if self.is_active_setlist_on_pedal() {
                        self.sync_pedal_name(slot);
                    }
                }
            }
            TonexIntent::SetSlotNotes { setlist, slot, notes } => {
                if let Some(p) = self.setlists.get_mut(setlist).and_then(|sl| sl.slots.get_mut(slot as usize)) {
                    if p.notes != notes {
                        p.notes = notes;
                        self.save_bank();
                    }
                }
            }
            TonexIntent::SaveSlot(slot) => {
                let slot = self.clamp_setlist_slot(slot);
                let idx = slot as usize;
                if slot == self.active_slot && self.di_pre_rec_route.is_some() {
                    self.di_looper.stop();
                    self.restore_di_route();
                }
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
                let live_snap = snap.clone();
                let preserve_startup = !self.is_connected()
                    || self.is_browsing_other_setlist()
                    || self.has_scenes_slot_jump_fw();
                let mut snap = snap;
                let startup = self
                    .startup_scene_of(slot)
                    .min(snap.scenes.count_clamped().saturating_sub(1)) as u8;
                if preserve_startup && snap.scenes.active_clamped() as u8 != startup {
                    snap.scenes.active = startup;
                    if let Some(sc) = snap.scenes.scenes.get(startup as usize).cloned() {
                        scenes::apply_snap_to_saved(&mut snap, &sc);
                    }
                }
                self.apply_snapshot_to_preset(slot, &snap);
                if slot == self.active_slot {
                    let (ir, names, long, ac200) = (
                        self.live_cab_ir.clone(),
                        self.live_cab_ir_name.clone(),
                        self.live_cab1_ir_long,
                        self.live_cab1_ac200_slot,
                    );
                    if let Some(p) = self.presets_mut().get_mut(idx) {
                        p.cab1_ir_path = ir[0].clone();
                        p.cab1_ir_name = names[0].clone();
                        p.cab2_ir_path = ir[1].clone();
                        p.cab2_ir_name = names[1].clone();
                        p.cab1_ir_long = long;
                        p.cab1_ac200_slot = ac200;
                    }
                }
                self.save_bank();
                if self.is_browsing_other_setlist() {
                    if slot == self.active_slot {
                        self.pending_jump_scene = None;
                        self.baseline = Some(snap);
                    }
                    self.status = Some(format!(
                        "Saved slot {} in \"{}\" (click Push to Pedal to send to {pedal})",
                        slot + 1,
                        self.setlists[self.active_setlist].name
                    ));
                    return;
                }
                if let Some(why) = self.pedal_lacks_slot(slot) {
                    if slot == self.active_slot {
                        self.pending_jump_scene = None;
                        self.baseline = Some(snap);
                    }
                    self.status = Some(format!("Saved slot {} on PC only: {why}", slot + 1));
                    return;
                }
                let eq_per_block = self.eq_per_block();
                let need_startup_sync = self.has_scenes_slot_jump_fw()
                    && self
                        .pedal_stored
                        .get(idx)
                        .and_then(Option::as_ref)
                        .map(|p| p.scenes.active_clamped() as u8)
                        != Some(startup);
                let mut sent_flash_save = false;
                if let Some(dev) = self.device.as_mut() {
                    if slot == self.active_slot {
                        Self::send_eq_ext_set(
                            dev,
                            0x7F,
                            &live_snap.eq_ext,
                            eq_per_block,
                            &live_snap.chain_order,
                            &live_snap.fx,
                        );
                        let _ = dev.set_fx_tone(0x7F, &live_snap.fx_tone);
                        let _ = dev.set_mtap(0x7F, &live_snap.mtap);
                        if self.fw_ver.is_none_or(|v| v >= pod_midi::tonex::DYNEQ_FW) {
                            let _ = dev.set_dyneq_set(
                                0x7F,
                                &live_snap.dyneq,
                                self.fw_ver.is_none_or(|v| v >= pod_midi::tonex::DYNEQ_BLOCK_FW),
                                &live_snap.chain_order,
                                &live_snap.fx,
                            );
                        }
                        if self.fw_ver.is_none_or(|v| v >= (1, 4, 0)) {
                            let _ = dev.set_v16_preset_flags(None, live_snap.v16_extras.flags);
                            let _ = dev.set_v16_looper_pos(None, live_snap.v16_extras.looper_pos);
                            for b in 0..FX_NUM_BLOCKS {
                                let _ = dev.set_v16_fx_out_vol(None, b as u8, live_snap.v16_extras.fx_out_vol[b]);
                                if fx_is_assignable(b) {
                                    let _ = dev.set_v16_fx_ext_p(None, b as u8, live_snap.v16_extras.fx_ext_p[b]);
                                }
                            }
                            if self.fw_ver.is_none_or(|v| v >= (1, 4, 4)) {
                                let _ = dev.set_v16_env_trig(None, &live_snap.v16_extras.env_trig);
                            }
                        }
                        let resolved_knobs = live_snap.knob_mode.resolve(live_snap.knobs, self.global_knobs);
                        let _ = dev.set_knob_map(0x7F, &resolved_knobs.to_wire());
                        if self.fw_ver.is_some_and(|v| v.0 != 2 && v >= pod_midi::tonex::EXT_CTRL_FW) {
                            let _ = dev.set_ext_ctrl(None, resolved_knobs.ext_ctrl);
                        }
                        if self.fw_ver.is_some_and(|v| v.0 != 2 && v >= pod_midi::tonex::PEDAL_FS_FW) {
                            let _ = dev.set_pedal_fs(None, &live_snap.v16_extras.pedal_fs);
                        }
                        if self.fw_ver.is_some_and(|v| v.0 != 2 && v >= pod_midi::tonex_scenes::SCENES_FW) {
                            let _ = scenes::send_bank_to_device(dev, None, &live_snap.scenes);
                        }
                        let _ = dev.save_slot_params(slot);
                        if need_startup_sync {
                            let _ = dev.set_startup_scene(slot, startup);
                            let _ = dev.flush_persist();
                        }
                        sent_flash_save = true;
                    }
                }
                if slot == self.active_slot {
                    self.clear_pending_slot_sends();
                    self.pending_jump_scene = None;
                    if sent_flash_save {
                        self.arm_readback_suppression(500);
                        self.v16_save_suppress_until = Some((slot, Instant::now() + Duration::from_millis(500)));
                        self.pending_save_restore = Some((
                            slot,
                            self.baseline.clone(),
                            self.pedal_stored[idx].clone(),
                        ));
                    }
                    self.pedal_stored[idx] = Some(snap.clone());
                    self.baseline = Some(snap);
                } else {
                    self.write_snapshot_to_slot(slot, &snap);
                }
                self.sync_pedal_name(slot);
                self.status = Some(format!("Saved preset & FX chain to slot {}", slot + 1));
            }
            TonexIntent::AskSaveRigHere(slot) => self.ask_save_rig_here(slot),
            TonexIntent::CancelSaveRigHere => self.save_here_prompt = None,
            TonexIntent::SaveRigHere(slot) => self.save_rig_here(slot),
            TonexIntent::RestoreBackup => self.restore_backup(),
            TonexIntent::CancelRestoreBackup => self.restore_prompt = None,
            TonexIntent::AskPullSlotFromPedal(slot) => {
                if self.is_connected() {
                    self.pull_prompt = Some(PullPrompt::Slot(self.clamp_slot(slot)));
                } else {
                    self.error = Some(format!("Connect {pedal} to pull a preset from the pedal."));
                }
            }
            TonexIntent::AskPullAllFromPedal => {
                if !self.is_connected() {
                    self.error = Some(format!("Connect {pedal} to import presets from the pedal."));
                } else if self.is_fresh_bank && self.setlists.len() == 1 {
                    self.start_pull_all_from_pedal(false);
                } else {
                    self.pull_prompt = Some(PullPrompt::Setlist);
                }
            }
            TonexIntent::CancelPullPrompt => {
                self.pull_prompt = None;
            }
            TonexIntent::PullSlotFromPedal(slot) => {
                self.pull_prompt = None;
                if let Some(why) = self.pedal_lacks_slot(slot) {
                    self.error = Some(format!("Can't pull slot {} from the pedal: {why}", slot as usize + 1));
                    return;
                }
                let slot = self.clamp_slot(slot);
                if self.is_connected() && (self.supports_asset_readback() || self.pedal_stored.get(slot as usize).is_none_or(Option::is_none)) {
                    self.start_pull_single_slot(slot);
                } else {
                    let idx = slot as usize;
                    let snap = self.pedal_stored.get(idx)
                        .and_then(Clone::clone)
                        .unwrap_or_else(|| self.live_snapshot());
                    self.apply_snapshot_to_preset(slot, &snap);
                    self.is_fresh_bank = false;
                    self.save_bank();
                    self.status = Some(format!("Saved {pedal} slot {} preset to PC", slot + 1));
                }
            }
            TonexIntent::PullAllFromPedal => {
                self.pull_prompt = None;
                if self.is_connected() {
                    self.start_pull_all_from_pedal(false);
                } else {
                    self.error = Some(format!("Connect {pedal} to import presets from the pedal."));
                }
            }
            TonexIntent::PullAllFromPedalOverwrite => {
                self.pull_prompt = None;
                if self.is_connected() {
                    self.start_pull_all_from_pedal(true);
                } else {
                    self.error = Some(format!("Connect {pedal} to import presets from the pedal."));
                }
            }
            TonexIntent::DismissFreshPedalPrompt => {
                self.fresh_prompt_dismissed = true;
            }
            TonexIntent::PushSlotToPedal(slot) => {
                if let Some(why) = self.pedal_lacks_slot(slot) {
                    self.error = Some(format!("Cannot push slot {}: {why}", slot as usize + 1));
                    return;
                }
                if (slot as usize) >= self.presets().len() {
                    self.error = Some(format!(
                        "Cannot push slot {}: out of range for active setlist",
                        slot as usize + 1
                    ));
                    return;
                }
                let idx = slot as usize;
                let prev_draft = self.unsaved_drafts.get_mut(idx).and_then(Option::take);
                if self.push_preset_to_hw(slot, false) {
                    if slot == self.active_slot {
                        self.sync_live_ir_from_preset(slot);
                        let saved = self.preset_snapshot(slot);
                        self.set_from_snapshot(&saved);
                        self.pedal_stored[idx] = Some(saved.clone());
                        self.baseline = Some(saved);
                    }
                    let flush_persist = self.supports_flush_persist();
                    if let Some(dev) = self.device.as_mut() {
                        if flush_persist {
                            let _ = dev.flush_persist();
                        }
                        if slot == self.active_slot {
                            let _ = dev.select_slot(slot);
                        }
                        let _ = dev.ping();
                        let _ = dev.request_fx_state();
                        let _ = dev.request_slot_state(slot);
                    }
                    let persist_note = match self.fw_from_flash {
                        Some(false) => self.ram_persist_note(),
                        Some(true) if flush_persist => STORING_NOTE,
                        _ => "",
                    };
                    self.status = Some(format!(
                        "Loaded PC preset onto {pedal} slot {}{persist_note}",
                        slot + 1
                    ));
                } else if let Some(slot_draft) = self.unsaved_drafts.get_mut(idx) {
                    *slot_draft = prev_draft;
                }
            }
            TonexIntent::SetUsbAudioMode(mode) => self.set_usb_audio_mode(mode),
            TonexIntent::RequestHwReport => {
                if let Some(dev) = self.device.as_mut() {
                    let _ = dev.request_hw_report();
                }
            }
            TonexIntent::SetLedOrder { orders, save } => {
                if let Some(dev) = self.device.as_mut() {
                    let _ = dev.set_led_order(orders, save);
                }
            }
            TonexIntent::LedOverride(color) => {
                if let Some(dev) = self.device.as_mut() {
                    // Held for 60 s at most, so a check left open gives the LEDs back by itself.
                    let _ = dev.set_led_override(color, 6000);
                }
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
                let slot = self.clamp_setlist_slot(slot);
                let idx = slot as usize;
                let prev_draft = self.unsaved_drafts[idx].take();
                if slot == self.active_slot {
                    self.pending_jump_scene = None;
                    self.scenes_hydrated_slot = None;
                }
                if slot != self.active_slot {
                    if self.live_device().is_some() {
                        let mut base = self.effective_baseline(slot);
                        let saved = self.preset_snapshot(slot);
                        (base.nam, base.cab_ir, base.cab_ir_name, base.cab1_ir_long, base.cab1_ac200_slot) =
                            (saved.nam, saved.cab_ir, saved.cab_ir_name, saved.cab1_ir_long, saved.cab1_ac200_slot);
                        let mut kept = false;
                        if let Some(ref draft) = prev_draft {
                            for unit in 0..2u8 {
                                let u = unit as usize;
                                if draft.nam[u].path != base.nam[u].path {
                                    let restored = base.nam[u].restorable(unit)
                                        && match base.nam[u].path.clone() {
                                            Some(path) => self.upload_file_unit_ex(slot, unit, &path, CaptureLoad::Stored),
                                            None => {
                                                if self.pedal_lacks_slot(slot).is_none() {
                                                    if let Some(dev) = self.device.as_mut() {
                                                        let _ = dev.clear_nam2(slot);
                                                    }
                                                }
                                                true
                                            }
                                        };
                                    if !restored {
                                        // Keep the capture that remains on the pedal along with its level calibration.
                                        base.nam[u] = draft.nam[u].clone();
                                        base.nam_cal.units[u] = draft.nam_cal.units[u];
                                        kept = true;
                                    }
                                }
                            }
                            let draft_cab1_long = draft.cab1_ir_long || draft.cab1_ac200_slot.is_some();
                            let base_cab1_long = base.cab1_ir_long || base.cab1_ac200_slot.is_some();
                            let shortened_cab1 = draft_cab1_long && !base_cab1_long;
                            if draft.cab1_ac200_slot != base.cab1_ac200_slot {
                                if let Some(ac) = base.cab1_ac200_slot {
                                    if !self.refuses_load(slot) {
                                        if let Some(dev) = self.device.as_mut() {
                                            let _ = dev.assign_ac200_to_slot(slot, Some(ac), true);
                                        }
                                    }
                                } else if let Some(path) = base.cab_ir[0].as_deref() {
                                    if Path::new(path).exists() {
                                        let _ = self.upload_ir_file_with_len(slot, 0, path, base.cab1_ir_long, true);
                                    }
                                } else if !self.refuses_load(slot) {
                                    if let Some(dev) = self.device.as_mut() {
                                        let _ = dev.clear_ir_unit(slot, 0);
                                    }
                                }
                            }
                            for u in 0..2u8 {
                                if u == 0 && (base.cab1_ac200_slot.is_some() || draft.cab1_ac200_slot != base.cab1_ac200_slot) {
                                    continue;
                                }
                                let len_changed = (u == 0 && draft.cab1_ir_long != base.cab1_ir_long)
                                    || (u == 1 && shortened_cab1);
                                if draft.cab_ir[u as usize] != base.cab_ir[u as usize] || len_changed {
                                    if let Some(path) = base.cab_ir[u as usize].as_deref() {
                                        if Path::new(path).exists() {
                                            let _ = self.upload_ir_file_with_len(slot, u, path, base.cab1_ir_long, true);
                                        }
                                    } else if !self.refuses_load(slot) && !(u == 1 && base_cab1_long) {
                                        // Never clear unit 1 when Cab 1 holds a restored 2048-sample or 200 ms long IR (unit 1 reserves its tail).
                                        if let Some(dev) = self.device.as_mut() {
                                            let _ = dev.clear_ir_unit(slot, u);
                                        }
                                    }
                                }
                            }
                        }
                        // Always restore the inactive slot's RAM, per-type memory, and clear its draft flag on the pedal.
                        self.write_snapshot_to_slot(slot, &base);
                        if kept {
                            self.status = Some(format!(
                                "Discarded unsaved changes on slot {} ({CAPTURE_KEPT_NOTE})",
                                slot + 1
                            ));
                        } else {
                            self.status = Some(format!("Discarded unsaved changes on slot {}", slot + 1));
                        }
                    } else {
                        self.status = Some(format!("Discarded unsaved changes on slot {}", slot + 1));
                    }
                } else if let Some(mut base) = self.baseline.clone().filter(|b| b.slot == slot) {
                    let saved = self.preset_snapshot(slot);
                    (base.nam, base.cab_ir, base.cab_ir_name, base.cab1_ir_long, base.cab1_ac200_slot) =
                        (saved.nam, saved.cab_ir, saved.cab_ir_name, saved.cab1_ir_long, saved.cab1_ac200_slot);
                    if self.live_device().is_none() {
                        self.set_from_snapshot(&base);
                        self.status = Some(format!("Reset unsaved changes on slot {}", slot + 1));
                        return;
                    }
                    let prev_ir = self.live_cab_ir.clone();
                    let prev_ac200 = self.live_cab1_ac200_slot;
                    let prev_long = self.live_cab1_ir_long;
                    let cur = self.live_snapshot();
                    let kept = self.play_snapshot(&cur, base.clone());
                    let base_cab1_long = base.cab1_ir_long || base.cab1_ac200_slot.is_some();
                    if prev_ac200 != base.cab1_ac200_slot {
                        if let Some(ac) = base.cab1_ac200_slot {
                            if !self.refuses_load(slot) {
                                if let Some(dev) = self.device.as_mut() {
                                    let _ = dev.assign_ac200_to_slot(slot, Some(ac), true);
                                }
                            }
                        } else if let Some(path) = base.cab_ir[0].as_deref() {
                            if Path::new(path).exists() {
                                let _ = self.upload_ir_file_with_len(slot, 0, path, base.cab1_ir_long, true);
                            }
                        } else if !self.refuses_load(slot) {
                            if let Some(dev) = self.device.as_mut() {
                                let _ = dev.clear_ir_unit(slot, 0);
                            }
                        }
                    }
                    // If custom IRs were swapped without saving, restore the saved IRs on the pedal too.
                    for u in 0..2u8 {
                        if u == 0 && (base.cab1_ac200_slot.is_some() || prev_ac200 != base.cab1_ac200_slot) {
                            continue;
                        }
                        let len_changed = (u == 0 && prev_long != base.cab1_ir_long)
                            || (u == 1 && (prev_long || prev_ac200.is_some()) && !base_cab1_long);
                        if prev_ir[u as usize] != base.cab_ir[u as usize] || len_changed {
                            if let Some(path) = base.cab_ir[u as usize].as_deref() {
                                if Path::new(path).exists() {
                                    let _ = self.upload_ir_file_with_len(slot, u, path, base.cab1_ir_long, true);
                                }
                            } else if !self.refuses_load(slot) && !(u == 1 && base_cab1_long) {
                                if let Some(dev) = self.device.as_mut() {
                                    let _ = dev.clear_ir_unit(slot, u);
                                }
                            }
                        }
                    }
                    if kept {
                        self.status = Some(format!("Reset unsaved changes on slot {} ({CAPTURE_KEPT_NOTE})", slot + 1));
                    } else {
                        // Loading a capture or an IR can have changed the pedal's saved copy too (older
                        // firmware switches the block on there): all of it goes back, and it's no draft now.
                        self.write_snapshot_to_slot(slot, &base);
                        self.status = Some(format!("Reset unsaved changes on slot {}", slot + 1));
                    }
                } else if self.device.is_some() {
                    let has_sc = self.has_scenes_fw();
                    if let Some(dev) = self.device.as_mut() {
                        let _ = dev.select_slot(slot);
                        let _ = dev.ping();
                        let _ = dev.request_fx_state();
                        let _ = dev.request_slot_state(slot);
                        if has_sc {
                            let _ = dev.get_scenes_meta(Some(slot));
                        }
                    }
                    self.arm_cpu_warn_suppress(1500);
                    self.baseline = None;
                    self.status = Some(format!("Reloaded slot {} from {pedal}", slot + 1));
                }
            }
            TonexIntent::AskClearSlot(slot) => {
                let s = self.clamp_slot(slot);
                if self.can_clear_slot(s) {
                    self.clear_prompt = Some(s);
                }
            }
            TonexIntent::CancelClearSlot => self.clear_prompt = None,
            TonexIntent::ClearSlot(slot) => {
                self.clear_prompt = None;
                let s = self.clamp_slot(slot);
                self.clear_slot(s);
            }
            TonexIntent::OpenDuplicateModal(src_slot) => {
                let s = self.clamp_slot(src_slot);
                let base_name = self.presets()[s as usize].name.clone();
                let name = if base_name.trim().is_empty() {
                    format!("Slot {} Copy", s + 1)
                } else {
                    format!("{base_name} (Copy)")
                };
                self.dup_modal = Some(DuplicateDraft {
                    src_slot: s,
                    to: openrig_core::rig::DuplicateTo { name, set_list: self.active_setlist, filter: String::new() },
                });
            }
            TonexIntent::DuplicateSlot { src_slot, dst_setlist, dst_slot, name } => {
                let src = self.clamp_slot(src_slot);
                if dst_setlist >= self.setlists.len() {
                    return;
                }
                let dst_len = self.setlists[dst_setlist].slots.len();
                if (dst_slot as usize) >= dst_len {
                    self.error = Some(format!(
                        "Destination slot {} is out of range for \"{}\" ({} slots)",
                        dst_slot as usize + 1,
                        self.setlists[dst_setlist].name,
                        dst_len
                    ));
                    return;
                }
                let dst = dst_slot;
                // The source preset as it plays (live edits too when it's the active one).
                let mut cloned = self.live_preset(src);
                let trimmed = name.trim();
                if !trimmed.is_empty() {
                    cloned.name = trimmed.chars().take(24).collect();
                }
                if dst_setlist == self.active_setlist {
                    match self.copy_preset_to_slot(src, dst, cloned.clone()) {
                        // The copy plays; the source keeps its unsaved edits as a draft.
                        Ok(copy_slot::Copied::OnPedal) => self.apply(TonexIntent::SelectSlot(dst)),
                        Ok(copy_slot::Copied::InApp) => {}
                        Err(e) => {
                            self.error = Some(e);
                            return;
                        }
                    }
                } else {
                    self.setlists[dst_setlist].slots[dst as usize] = cloned.clone();
                    self.save_bank();
                }
                let dst_sl_name = self.setlists[dst_setlist].name.clone();
                self.status = Some(format!(
                    "Duplicated \"{}\" -> {} Slot {}",
                    cloned.name,
                    dst_sl_name,
                    dst + 1
                ));
            }
            TonexIntent::OpenSwapModal(src_slot) => {
                let with = openrig_core::rig::SlotSearch { set_list: self.active_setlist, filter: String::new() };
                self.swap_modal = Some(SwapDraft { src_slot: self.clamp_slot(src_slot), with });
            }
            TonexIntent::SwapSlots { .. } | TonexIntent::SwapWithSetlist { .. } if self.swap_blocked().is_some() => {
                self.error = self.swap_blocked().map(Into::into);
            }
            TonexIntent::SwapSlots { a, b } => self.swap_slots(a, b),
            TonexIntent::SwapWithSetlist { slot, setlist, with } => {
                if let Err(why) = self.swap_with_setlist(slot, setlist, with) {
                    self.error = Some(why);
                }
            }
            TonexIntent::SetExtStompCfg { count, led_mode, bank_colors, slots } => {
                self.ext_count = count.clamp(2, NUM_SLOTS as u8);
                self.ext_led_mode = led_mode.min(tonex::EXT_LED_MODE_MAX);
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
                let last_dir = self.nam_history.last_dir.clone();
                crate::file_requests::open("Load NAM capture", "NAM A2 Capture", &["nam", "namb"])
                    .start_dir(last_dir)
                    .keep_copy()
                    .then(move |path| Intent::Tonex(TonexIntent::FilePicked(PickedFile::Capture { slot, nam_unit, path })));
            }
            TonexIntent::UploadCaptureFile { slot, nam_unit, path } => {
                self.upload_file_unit(slot, nam_unit, &path);
            }
            TonexIntent::LoadCaptureWithCredit { slot, nam_unit, path, credit } => {
                self.upload_file_unit(slot, nam_unit, &path);
                let idx = self.clamp_slot(slot) as usize;
                let credit = credit.trim();
                let took = self.nam_in(idx, nam_unit).path.as_deref() == Some(path.as_str());
                if took && !credit.is_empty() {
                    if let Some(p) = self.presets_mut().get_mut(idx) {
                        if !p.notes.contains(credit) {
                            if !p.notes.trim().is_empty() {
                                p.notes.push('\n');
                            }
                            p.notes.push_str(credit);
                        }
                    }
                    self.save_bank();
                }
            }
            TonexIntent::LoadIrFile { slot, cab_unit, path } => {
                self.request_ir_load(slot, cab_unit, path);
            }
            TonexIntent::ClearNam2(slot) => {
                if self.refuses_load(slot) {
                    return;
                }
                // On the preset that's playing an unsaved edit, like a capture load.
                self.put_nam(slot, 1, NamAsset::default());
                self.nam2_ready = false;
                self.fx[FX_NAM2].enabled = false;
                if let Some(dev) = self.live_device() {
                    let _ = dev.clear_nam2(slot);
                }
                self.status = Some(format!("Cleared NAM 2 on slot {}", slot + 1));
            }
            TonexIntent::PickIrFile { slot, cab_unit } => {
                let last_dir = self.ir_history.last_dir.clone();
                crate::file_requests::open("Load IR", "Cabinet Impulse Response (.wav)", &["wav", "WAV"])
                    .start_dir(last_dir)
                    .keep_copy()
                    .then(move |path| Intent::Tonex(TonexIntent::FilePicked(PickedFile::Ir { slot, cab_unit, path })));
            }
            TonexIntent::PickAc200IrFile { ac_slot, assign_to_slot } => {
                let last_dir = self.ir_history.last_dir.clone();
                crate::file_requests::open(
                    "Load 200 ms Acoustic IR",
                    "Acoustic Impulse Response (.wav)",
                    &["wav", "WAV"],
                )
                .start_dir(last_dir)
                .keep_copy()
                .then(move |path| {
                    Intent::Tonex(TonexIntent::FilePicked(PickedFile::Ac200Ir {
                        ac_slot,
                        assign_to_slot,
                        path,
                    }))
                });
            }
            TonexIntent::ClearAc200IrSlot { ac_slot } => {
                let ac = (ac_slot as usize).min(tonex::CAB_AC200_SLOTS - 1) as u8;
                self.ac200_slots[ac as usize] = None;
                if self.live_cab1_ac200_slot == Some(ac) {
                    self.live_cab1_ac200_slot = None;
                    self.live_cab_ir_name[0].clear();
                    self.cab1_ir_ready = false;
                    if self.fx[FX_CAB1].model == 0 {
                        self.fx[FX_CAB1].model = 1;
                    }
                }
                for sl in &mut self.setlists {
                    for p in &mut sl.slots {
                        if p.cab1_ac200_slot == Some(ac) {
                            p.cab1_ac200_slot = None;
                            p.cab1_ir_name.clear();
                            if p.fx[FX_CAB1].model == 0 {
                                p.fx[FX_CAB1].model = 1;
                            }
                        }
                    }
                }
                let clear_snap = |snap: &mut SavedSnapshot| {
                    if snap.cab1_ac200_slot == Some(ac) {
                        snap.cab1_ac200_slot = None;
                        snap.cab_ir_name[0].clear();
                        if snap.fx[FX_CAB1].model == 0 {
                            snap.fx[FX_CAB1].model = 1;
                        }
                    }
                };
                if let Some(b) = self.baseline.as_mut() {
                    clear_snap(b);
                }
                for stored in self.pedal_stored.iter_mut().flatten() {
                    clear_snap(stored);
                }
                for draft in self.unsaved_drafts.iter_mut().flatten() {
                    clear_snap(draft);
                }
                self.save_bank();
                if let Some(dev) = self.device.as_mut() {
                    if let Err(e) = dev.clear_ac200_slot(ac) {
                        self.error = Some(format!("Clear Acoustic IR slot {} failed: {e}", ac + 1));
                    }
                } else {
                    self.status = Some(format!("Cleared 200 ms Acoustic IR Slot {} (offline)", ac + 1));
                }
            }
            TonexIntent::AssignAc200Ir { slot, ac_slot } => {
                let _ = self.assign_ac200_ir(slot, ac_slot);
            }
            TonexIntent::IrPromptAnswer(choice) => self.answer_ir_prompt(choice),
            TonexIntent::ClearIr { slot, cab_unit } => {
                let slot = self.clamp_slot(slot);
                if self.refuses_load(slot) {
                    return;
                }
                let unit = cab_unit & 1;
                let blk = if unit == 0 { FX_CAB1 } else { FX_CAB2 };
                let def_model = if unit == 0 { 1 } else { 2 };
                if slot == self.active_slot {
                    self.live_cab_ir[unit as usize] = None;
                    self.live_cab_ir_name[unit as usize].clear();
                    if unit == 0 {
                        self.cab1_ir_ready = false;
                        self.live_cab1_ir_long = false;
                        self.live_cab1_ac200_slot = None;
                    } else {
                        self.cab2_ir_ready = false;
                    }
                    if self.fx[blk].model == 0 {
                        self.fx[blk].model = def_model;
                    }
                } else {
                    if let Some(p) = self.presets_mut().get_mut(slot as usize) {
                        if unit == 0 {
                            p.cab1_ir_path = None;
                            p.cab1_ir_name.clear();
                            p.cab1_ir_long = false;
                            p.cab1_ac200_slot = None;
                        } else {
                            p.cab2_ir_path = None;
                            p.cab2_ir_name.clear();
                        }
                        if p.fx[blk].model == 0 {
                            p.fx[blk].model = def_model;
                        }
                    }
                    self.save_bank();
                }
                if let Some(dev) = self.device.as_mut() {
                    let _ = dev.clear_ir_unit(slot, unit);
                }
                self.status = Some(format!("Cleared custom .wav IR on CAB {}", unit + 1));
            }
            TonexIntent::SetAutoLevelNam(on) => {
                self.auto_level_nam = on;
                let slot = self.selected_slot as usize;
                // Resolve loudness metadata for NAM 1 & NAM 2 (reading from disk once if older preset lacked cache).
                let (l1, l2) = {
                    let (n1, n2) = (self.nam_in(slot, 0), self.nam_in(slot, 1));
                    let load_lufs = |cached: Option<f32>, path: &Option<String>| -> Option<f32> {
                        cached.or_else(|| {
                            path.as_deref()
                                .filter(|s| Path::new(s).exists())
                                .and_then(|s| tonex::extract_a2lite_with_meta(Path::new(s)).ok())
                                .and_then(|e| e.loudness_db)
                        })
                    };
                    (load_lufs(n1.loudness_db, &n1.path), load_lufs(n2.loudness_db, &n2.path))
                };
                self.presets_mut()[slot].auto_level_nam = Some(on);
                self.cache_nam_levels(slot, 0, l1, None, None);
                self.cache_nam_levels(slot, 1, l2, None, None);
                // Live-toggle NAM 1 and NAM 2 Block Level between matched dB and 0.0 dB (CC 64)
                // without overwriting saved slot state until the user explicitly saves.
                let mut adjusted = Vec::new();
                for (blk, label, lufs) in [(FX_NAM1, "NAM 1", l1), (FX_NAM2, "NAM 2", l2)] {
                    if self.fx[blk].model == 0 {
                        if let Some(lufs) = lufs {
                            let target_cc = if on {
                                tonex::nam_level_cc_for_db((-18.0 - lufs).clamp(-9.0, 9.0)).0
                            } else {
                                64
                            };
                            if self.fx[blk].p[1] != target_cc {
                                self.fx[blk].p[1] = target_cc;
                                if let Some(dev) = self.device.as_mut() {
                                    let _ = dev.set_fx_param(blk as u8, 1, target_cc);
                                }
                                adjusted.push(label);
                            }
                        }
                    }
                }
                self.save_bank();
                if !adjusted.is_empty() {
                    let state = if on { "matched dB" } else { "0.0 dB" };
                    self.status = Some(format!("Auto-Level Match ({}): set {} to {state}", if on { "ON" } else { "OFF" }, adjusted.join(" & ")));
                }
            }
            TonexIntent::ApplyFohAmpSplit => {
                // Parallel Y-Split: Left = FOH with Cab 1, Right = Stage Amp with no Cab.
                // Keep Amp & pre/post FX before the split so both outputs hear the same tone & FX,
                // put Cab 1 on Path A (Hard Left), and turn Cab 2 off so Path B (Hard Right) is raw amp.
                let mut sp = self.split;
                sp.enabled = true;
                sp.split_type = 0; // Y-Split
                sp.level_a = 96;
                sp.level_b = 96;
                sp.pan_a = 0;      // Hard Left -> FOH (with Cab)
                sp.pan_b = 127;    // Hard Right -> Stage Amp (no Cab)
                sp.blend_cc = 64;  // Full A + Full B
                sp.flags &= !1;
                self.split = sp;
                for blk in 0..FX_NUM_BLOCKS {
                    self.block_lane[blk] = match blk {
                        FX_CAB1 => pod_midi::tonex::LANE_A,
                        FX_CAB2 => pod_midi::tonex::LANE_B,
                        _ => pod_midi::tonex::LANE_PRE,
                    };
                }
                self.fx[FX_CAB1].enabled = true;
                self.fx[FX_CAB2].enabled = false;
                // Stereo so L = FOH (Cab) and R = Stage Amp (No Cab); from v1.3.51 the output rows
                // set that themselves.
                if !self.pedal_fw().out_modes() {
                    self.route_mode = 0;
                    self.push_route_live();
                }
                if let Some(dev) = self.device.as_mut() {
                    let _ = dev.set_fx_enable(FX_CAB1 as u8, true);
                    let _ = dev.set_fx_enable(FX_CAB2 as u8, false);
                    let _ = dev.set_split_cfg(&self.split, &self.block_lane);
                }
                self.status = Some("Routing set: Left = FOH (Cab 1 ON) · Right = Stage Amp (No Cab)".into());
            }
            TonexIntent::SetOutputStereoWet => {
                let was_foh = self.is_foh_amp_split();
                if !self.pedal_fw().out_modes() {
                    self.route_mode = 0;
                    self.push_route_live();
                }
                if was_foh {
                    self.split.enabled = false;
                    self.split.pan_a = 64;
                    self.split.pan_b = 64;
                    self.block_lane = default_block_lanes();
                }
                if let Some(dev) = self.device.as_mut() {
                    if was_foh {
                        let _ = dev.set_split_cfg(&self.split, &self.block_lane);
                    }
                }
            }
            TonexIntent::SetFreezeTrigger(pressed) => {
                if self.freeze_trigger_holds() {
                    self.freeze_active = pressed;
                    if let Some(dev) = self.device.as_mut() {
                        let _ = dev.set_param(CC_FREEZE, if pressed { 127 } else { 0 });
                    }
                } else if pressed {
                    // Latch mode: firmware toggles on rising edge (>= 64). Use `pulse_cc` (paced
                    // 0 -> 127 -> 0) so AsyncMidiOut never coalesces away the falling/rising edge
                    // and g_trig_pressed returns to 0 cleanly.
                    self.freeze_active = !self.freeze_active;
                    if let Some(dev) = self.device.as_mut() {
                        let _ = dev.pulse_param(CC_FREEZE);
                    }
                }
            }
            TonexIntent::ToggleStompLock(blk) => {
                if blk < FX_NUM_BLOCKS {
                    self.stomp_lock_mask ^= 1u16 << blk;
                    self.save_bank();
                    if let Some(dev) = self.device.as_mut() {
                        let _ = dev.set_stomp_lock_mask(self.stomp_lock_mask);
                    }
                    let locked = (self.stomp_lock_mask & (1u16 << blk)) != 0;
                    let eff = fx_effective_block(blk, self.fx[blk].model);
                    let name = block_category_title(eff);
                    self.status = Some(if locked {
                        format!("Stomp Lock ON: {name} keeps its ON/OFF state across preset switches")
                    } else {
                        format!("Stomp Lock OFF: {name} follows each preset's saved state")
                    });
                }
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
                    if let Some(dev) = self.live_device() {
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
            TonexIntent::SetExtCtrlKnob { target } => {
                if self.knob_mode == KnobMode::Factory {
                    self.knob_mode = KnobMode::Custom;
                    self.knobs = TonexKnobMap::default();
                }
                let map = if self.knob_mode == KnobMode::Global { &mut self.global_knobs } else { &mut self.knobs };
                match target {
                    Some(t) => map.assign_ext_ctrl(t),
                    None => map.clear_ext_ctrl(),
                }
                if self.knob_mode == KnobMode::Global {
                    self.save_bank();
                    self.push_global_knobs();
                } else {
                    self.send_live_knobs();
                }
            }
            TonexIntent::SetKnobMode(mode) => {
                self.knob_mode = mode;
                self.send_live_knobs();
            }
            TonexIntent::SetPedalFs(cfg) => {
                let clean = cfg.sanitized();
                self.v16_extras.pedal_fs = clean;
                if self.has_pedal_fs_fw() {
                    self.arm_readback_suppression(350);
                    if let Some(dev) = self.live_device() {
                        if dev.set_pedal_fs(None, &clean).is_err() {
                            self.handle_disconnect();
                        }
                    }
                }
            }
            TonexIntent::ApplyExtFsToAllPresets => {
                self.apply_ext_fs_to_all_presets();
            }
            TonexIntent::SelectScene(idx) => {
                self.select_scene_action(idx);
            }
            TonexIntent::SelectSlotScene { slot, scene } => {
                self.select_slot_scene_action(slot, scene);
            }
            TonexIntent::SetStartupScene { slot, scene } => {
                self.set_startup_scene_action(slot, scene);
            }
            TonexIntent::StepScene { forward } => {
                self.step_scene_action(forward);
            }
            TonexIntent::AddScene { copy_from } => {
                self.add_scene_action(copy_from);
            }
            TonexIntent::DeleteScene(idx) => {
                self.delete_scene_action(idx);
            }
            TonexIntent::RenameScene { idx, name } => {
                self.rename_scene_action(idx, &name);
            }
            TonexIntent::SetEqExt { block, cfg } => {
                self.set_eq_ext_local(block, cfg);
                let other = self.pending_eq_send.filter(|&(b, _)| b != block);
                if self.last_eq_tx.elapsed() >= Duration::from_millis(16) || other.is_some() {
                    self.last_eq_tx = Instant::now();
                    self.pending_eq_send = None;
                    let sent = other.map_or(Ok(()), |(b, c)| self.send_eq_ext_edit(b, &c)).and_then(|()| self.send_eq_ext_edit(block, &cfg));
                    if sent.is_err() {
                        self.handle_disconnect();
                    }
                } else {
                    self.pending_eq_send = Some((block, cfg));
                }
            }
            TonexIntent::SetMtap(cfg) => {
                self.mtap = cfg;
                if self.last_mtap_tx.elapsed() >= Duration::from_millis(16) {
                    self.last_mtap_tx = Instant::now();
                    self.pending_mtap_send = None;
                    if let Some(dev) = self.live_device() {
                        if dev.set_mtap(0x7F, &cfg).is_err() {
                            self.handle_disconnect();
                        }
                    }
                } else {
                    self.pending_mtap_send = Some(cfg);
                }
            }
            TonexIntent::SetDynEq { block, cfg } => {
                self.set_dyneq_local(block, cfg);
                // An edit still waiting for another block goes first: the throttle keeps one.
                let other = self.pending_dyneq_send.filter(|&(b, _)| b != block);
                if self.last_dyneq_tx.elapsed() >= Duration::from_millis(16) || other.is_some() {
                    self.last_dyneq_tx = Instant::now();
                    self.pending_dyneq_send = None;
                    let sent = other.map_or(Ok(()), |(b, c)| self.send_dyneq_edit(b, &c)).and_then(|()| self.send_dyneq_edit(block, &cfg));
                    if sent.is_err() {
                        self.handle_disconnect();
                    }
                } else {
                    self.pending_dyneq_send = Some((block, cfg));
                }
            }
            TonexIntent::SetV16PresetFlags(flags) => {
                self.v16_extras.flags = flags;
                if self.hw_supports_v16() {
                    self.arm_readback_suppression(350);
                    if let Some(dev) = self.live_device() {
                        if dev.set_v16_preset_flags(None, flags).is_err() {
                            self.handle_disconnect();
                        }
                    }
                }
            }
            TonexIntent::SetV16FxOutVol { block, vol } => {
                if block < FX_NUM_BLOCKS {
                    let v = vol.min(127);
                    self.v16_extras.fx_out_vol[block] = v;
                    if self.hw_supports_v16() {
                        self.arm_readback_suppression(350);
                        if let Some(dev) = self.live_device() {
                            if dev.set_v16_fx_out_vol(None, block as u8, v).is_err() {
                                self.handle_disconnect();
                            }
                        }
                    }
                }
            }
            TonexIntent::SetV16FxExtP { block, params } => {
                if block < FX_NUM_BLOCKS {
                    let clean = params.map(|x| x.min(127));
                    self.v16_extras.fx_ext_p[block] = clean;
                    if self.hw_supports_v16() {
                        self.arm_readback_suppression(350);
                        if let Some(dev) = self.live_device() {
                            if dev.set_v16_fx_ext_p(None, block as u8, clean).is_err() {
                                self.handle_disconnect();
                            }
                        }
                    }
                }
            }
            TonexIntent::SetV16LooperPos(pos) => {
                let p_val = pos & 1;
                self.v16_extras.looper_pos = p_val;
                if self.hw_supports_v16() {
                    self.arm_readback_suppression(350);
                    if let Some(dev) = self.live_device() {
                        if dev.set_v16_looper_pos(None, p_val).is_err() {
                            self.handle_disconnect();
                        }
                    }
                }
            }
            TonexIntent::SetV16EnvTrig(mut cfg) => {
                cfg.sanitize();
                self.v16_extras.env_trig = cfg;
                if self.connected_fw_from((1, 4, 4)) {
                    self.arm_readback_suppression(350);
                    if let Some(dev) = self.live_device() {
                        if dev.set_v16_env_trig(None, &cfg).is_err() {
                            self.handle_disconnect();
                        }
                    }
                }
            }
            TonexIntent::SetV16FsModeCfg(cfg) => {
                let clean = TonexFsModeCfg { mask: (cfg.mask & 0x1F).max(1), order: cfg.order };
                self.fs_mode_cfg = clean;
                if self.hw_supports_v16() {
                    if let Some(dev) = self.live_device() {
                        if dev.set_v16_fs_mode_cfg(&clean).is_err() {
                            self.handle_disconnect();
                        }
                    }
                }
            }
            TonexIntent::SetV16FsHoldCfg(cfg) => {
                let clean = TonexFsHoldCfg { action: cfg.action.min(7), arg0: cfg.arg0 & 0x7F };
                self.fs_hold_cfg = clean;
                if self.hw_supports_v16() {
                    if let Some(dev) = self.live_device() {
                        if dev.set_v16_fs_hold_cfg(&clean).is_err() {
                            self.handle_disconnect();
                        }
                    }
                }
            }
            TonexIntent::SetV16FsOptsCfg(cfg) => {
                let clean = cfg.sanitized();
                self.fs_opts_cfg = clean;
                if self.hw_supports_v16() && self.fs_opts_supported {
                    if let Some(dev) = self.device.as_mut() {
                        if dev.set_v16_fs_opts_cfg(&clean).is_err() {
                            self.handle_disconnect();
                        }
                    }
                }
            }
            TonexIntent::SetDspAudioMode(mode) => {
                if !self.audio_mode_can_switch() {
                    return;
                }
                if let Some(cur) = self.audio_mode {
                    if cur.mode == mode || !cur.supports(mode) {
                        return;
                    }
                }
                if self.demo_connected && self.device.is_none() {
                    self.audio_mode = Some(match mode {
                        tonex::DspAudioMode::LowLatency => tonex::DspAudioModeReport {
                            mode,
                            block_size: 12,
                            codec_osr: 4,
                            tx_target_frames: 48,
                            supported_mask: 0x03,
                            saved: Some(0),
                        },
                        tonex::DspAudioMode::HighHeadroom => tonex::DspAudioModeReport {
                            mode,
                            block_size: 48,
                            codec_osr: 1,
                            tx_target_frames: 144,
                            supported_mask: 0x03,
                            saved: Some(0),
                        },
                    });
                    return;
                }
                if self.audio_mode.is_some() {
                    if let Some(dev) = self.device.as_mut() {
                        self.audio_mode_switch_pending = Some(Instant::now());
                        if dev.set_v16_audio_mode(mode, true).is_err() {
                            self.audio_mode_switch_pending = None;
                            self.handle_disconnect();
                        }
                    }
                }
            }
            TonexIntent::SetNamCalUnit { unit, in_cal_on, out_mode } => {
                let u = unit.min(1);
                let slot = self.selected_slot as usize;
                let (lufs, in_dbu, out_dbu) = {
                    let n = self.nam_in(slot, u as u8);
                    let (cl, ci, co, path) = (n.loudness_db, n.input_dbu, n.output_dbu, n.path.as_deref());
                    if (cl.is_none() || ci.is_none() || co.is_none())
                        && path.is_some_and(|s| Path::new(s).exists())
                    {
                        if let Some(e) = path.and_then(|s| tonex::extract_a2lite_with_meta(Path::new(s)).ok()) {
                            (cl.or(e.loudness_db), ci.or(e.input_level_dbu), co.or(e.output_level_dbu))
                        } else {
                            (cl, ci, co)
                        }
                    } else {
                        (cl, ci, co)
                    }
                };
                self.cache_nam_levels(slot, u as u8, lufs, in_dbu, out_dbu);
                let in_db10 = if in_cal_on {
                    in_dbu.map(|d| tonex::nam_in_cal_db10(self.level_ref(), d)).unwrap_or(0)
                } else {
                    0
                };
                let out_db10 = match out_mode {
                    TonexNamOutMode::Raw => 0,
                    TonexNamOutMode::Normalized => lufs.map(tonex::nam_out_norm_db10).unwrap_or(0),
                    TonexNamOutMode::Calibrated => out_dbu.map(|d| tonex::nam_out_cal_db10(self.level_ref(), d)).unwrap_or(0),
                };
                self.nam_cal.units[u] = pod_midi::tonex::TonexNamCalUnit {
                    in_cal_on,
                    out_mode,
                    in_db10,
                    out_db10,
                };
                let cal = self.nam_cal;
                if self.nam_cal_supported() {
                    if let Some(dev) = self.live_device() {
                        if dev.set_nam_cal(0x7F, &cal).is_err() {
                            self.handle_disconnect();
                        }
                    }
                }
            }
            TonexIntent::SetEqBlockCut { blk, lo_cc, hi_cc, lo_slope, hi_slope } => {
                if blk == FX_EQ {
                    let mut next_eq = self.eq_ext.for_block(FX_EQ);
                    next_eq.low_cut_cc = lo_cc & 0x7F;
                    next_eq.high_cut_cc = hi_cc & 0x7F;
                    let mut next_tone = self.fx_tone;
                    next_tone.set_eq_lo_slope(lo_slope & 3);
                    next_tone.set_eq_hi_slope(hi_slope & 3);
                    if next_tone != self.fx_tone {
                        self.fx_tone = next_tone;
                        if let Some(dev) = self.live_device() {
                            let _ = dev.set_fx_tone(0x7F, &next_tone);
                        }
                    }
                    if next_eq != self.eq_ext.for_block(FX_EQ) {
                        self.set_eq_ext_local(FX_EQ, next_eq);
                        let _ = self.send_eq_ext_edit(FX_EQ, &next_eq);
                    }
                } else if blk < FX_NUM_BLOCKS && fx_is_assignable(blk) {
                    let cut = TonexEqBlockCut {
                        blk: blk as u8,
                        lo_cc: lo_cc & 0x7F,
                        hi_cc: hi_cc & 0x7F,
                        lo_slope: lo_slope & 3,
                        hi_slope: hi_slope & 3,
                    };
                    self.eq_cut_ext.set(cut);
                    if self.nam_cal_supported() {
                        if let Some(dev) = self.live_device() {
                            if dev.set_eq_block_cut(0x7F, cut.blk, cut.lo_cc, cut.hi_cc, cut.lo_slope, cut.hi_slope).is_err() {
                                self.handle_disconnect();
                            }
                        }
                    }
                }
            }
            TonexIntent::SetFxTone(cfg) => {
                self.fx_tone = cfg;
                if let Some(dev) = self.live_device() {
                    if dev.set_fx_tone(0x7F, &cfg).is_err() {
                        self.handle_disconnect();
                    }
                }
            }
            TonexIntent::SetBlockLane { block, lane } => {
                if block < FX_NUM_BLOCKS {
                    self.block_lane[block] = lane & 3;
                    let (sp, lanes) = (self.split, self.block_lane);
                    if let Some(dev) = self.live_device() {
                        let _ = dev.set_split_cfg(&sp, &lanes);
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
                                if let Some(dev) = self.live_device() {
                                    let _ = dev.set_fx_order(&ord);
                                }
                            }
                        }
                    }
                    let (sp, lanes) = (self.split, self.block_lane);
                    if let Some(dev) = self.live_device() {
                        let _ = dev.set_split_cfg(&sp, &lanes);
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
            TonexIntent::FocusCard(node) => {
                if let TonexSelection::Block(blk) = node {
                    if blk >= FX_NUM_BLOCKS {
                        return;
                    }
                }
                self.selected_node = node;
            }
            TonexIntent::SetFxEnable { block, enabled } if block == FX_CAB2 && enabled && self.cab1_long(self.active_slot) => {
                let _ = enabled;
                self.ir_prompt = Some(IrPrompt::MemoryFull { slot: self.active_slot, then: Cab2Action::Enable });
            }
            TonexIntent::SetFxEnable { block, enabled } => {
                if block < FX_NUM_BLOCKS {
                    if enabled && !self.fx[block].enabled {
                        if self.prompt_delay_enable(block) {
                            return;
                        }
                    }
                    self.set_fx_enable(block, enabled);
                }
            }
            TonexIntent::DelayCapAnswer(go) => self.answer_delay_cap(go),
            TonexIntent::SetFxModel { block, model } if block < FX_NUM_BLOCKS && self.pedal_types() => {
                let m = model & 0x7F;
                let eff_blk = fx_effective_block(block, m);
                let sub = fx_sub_model(block, m);
                let needs_stereo_fw = (eff_blk == FX_MOD && sub >= pod_midi::tonex::FXMOD_MODERN_STEREO)
                    || (eff_blk == FX_DYNEQ && sub == pod_midi::tonex::FXEXT_DOUBLER);
                if needs_stereo_fw && !self.supports_stereo_expanders() {
                    self.status = Some("Needs pedal firmware v1.4.18 or newer (Firmware window).".into());
                    return;
                }
                if eff_blk == FX_FILTER && sub == pod_midi::tonex::FXFLT_RINGMOD && !self.supports_ring_mod() {
                    self.status = Some("Needs pedal firmware v1.4.22 or newer (Firmware window).".into());
                    return;
                }
                if eff_blk == FX_GATE && sub == pod_midi::tonex::FXGATE_SOFT && !self.soft_gate_supported() {
                    self.status = Some("Needs pedal firmware v1.4.34 or newer (Firmware window).".into());
                    return;
                }
                let label = format!("{} type", block_category_title(fx_effective_block(block, self.fx[block].model)));
                self.switch_type_on_pedal(block, model, false, label);
            }
            TonexIntent::SetFxModel { block, model } => {
                if block < FX_NUM_BLOCKS {
                    let m = model & 0x7F;
                    let eff_blk = fx_effective_block(block, m);
                    let sub = fx_sub_model(block, m);
                    let needs_stereo_fw = (eff_blk == FX_MOD && sub >= pod_midi::tonex::FXMOD_MODERN_STEREO)
                        || (eff_blk == FX_DYNEQ && sub == pod_midi::tonex::FXEXT_DOUBLER);
                    if needs_stereo_fw && !self.supports_stereo_expanders() {
                        self.status = Some("Needs pedal firmware v1.4.18 or newer (Firmware window).".into());
                        return;
                    }
                    if eff_blk == FX_FILTER && sub == pod_midi::tonex::FXFLT_RINGMOD && !self.supports_ring_mod() {
                        self.status = Some("Needs pedal firmware v1.4.22 or newer (Firmware window).".into());
                        return;
                    }
                    if eff_blk == FX_GATE && sub == pod_midi::tonex::FXGATE_SOFT && !self.soft_gate_supported() {
                        self.status = Some("Needs pedal firmware v1.4.34 or newer (Firmware window).".into());
                        return;
                    }
                    if fx_is_assignable(block) {
                        if let Some(why) = self.fx_limit_reason(block, fx_effective_block(block, m), fx_sub_model(block, m)) {
                            self.limit_prompt = Some(why);
                            return;
                        }
                    }
                    let was_holds = self.freeze_trigger_holds();
                    let prev_m = self.fx[block].model;
                    self.fx[block].model = m;
                    self.clear_v16_extras_on_category_change(block, prev_m, m);
                    self.empty_blocks[block] = false;
                    // Switching an Audio Freeze block to Momentary (sub-model 1) releases any latched drone,
                    // and switching away from Momentary/Feedbacker Hold sends CC 33 = 0 cleanly.
                    let to_mom = fx_effective_block(block, m) == FX_FREEZE && fx_sub_model(block, m) == 1;
                    self.release_freeze_if_transitioned(was_holds, to_mom);
                    // Another circuit of the same type (Boost / Fuzz: RC Booster vs Fuzz Face; Pitch: Pitch
                    // Glide vs the rest): its knobs mean other things, so its defaults come in.
                    let eff = fx_effective_block(block, m);
                    let prev_eff = fx_effective_block(block, prev_m);
                    if self.tempo.get(block) != TempoSubdiv::Free
                        && pod_midi::tonex_tempo::tempo_kind(block, m).is_none()
                    {
                        self.tempo.set(block, TempoSubdiv::Free);
                    }
                    let switch_defaults = if fx_is_assignable(block) {
                        if prev_eff == eff {
                            pod_midi::tonex::circuit_switch_defaults(
                                eff,
                                fx_sub_model(block, prev_m),
                                fx_sub_model(block, m),
                            )
                        } else {
                            pod_midi::tonex::fx_block_to_cat(eff).and_then(|cat| {
                                let key = pod_midi::tonex::fx_type_byte(cat, fx_sub_model(block, m));
                                pod_midi::tonex_models::type_default_params(block, key)
                            })
                        }
                    } else {
                        None
                    };
                    if let Some(d) = switch_defaults {
                        self.fx[block].p = d;
                        if let Some(dev) = self.device.as_mut() {
                            let _ = dev.set_fx_model(block as u8, m);
                            for (pidx, &v) in d.iter().enumerate() {
                                let _ = dev.set_fx_param(block as u8, pidx as u8, v);
                            }
                        }
                    }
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
                        let cur_eq = self.eq_ext.for_block(block);
                        let next_eq = if sub == 4 && cur_eq == MultiBandEqCfg::default_10band() {
                            Some(MultiBandEqCfg::default_3band_parametric())
                        } else if (sub == 5 || sub == 6) && cur_eq == MultiBandEqCfg::default_3band_parametric() {
                            Some(MultiBandEqCfg::default_10band())
                        } else {
                            None
                        };
                        if let Some(cfg) = next_eq {
                            self.set_eq_ext_local(block, cfg);
                            let _ = self.send_eq_ext_edit(block, &cfg);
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
                    if let Some(dev) = self.live_device() {
                        let _ = dev.set_fx_model(block as u8, m);
                    }
                }
            }
            TonexIntent::SetFxParam { block, pidx, value } => {
                if block < FX_NUM_BLOCKS && pidx < 4 {
                    let v = value.min(127);
                    self.fx[block].p[pidx] = v;
                    if pidx == 0 {
                        self.tempo.set(block, TempoSubdiv::Free); // Time / Rate set by hand: off the beat (as the pedal does)
                    }
                    if block == FX_NAM1 && pidx == 0 { self.gain = v; }
                    if block == FX_EQ && pidx == 0 { self.bass = v; }
                    if block == FX_EQ && pidx == 1 { self.mid = v; }
                    if block == FX_EQ && pidx == 2 { self.treble = v; }
                    if let Some(dev) = self.live_device() {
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
                        if let Some(dev) = self.live_device() {
                            let _ = dev.set_fx_order(&ord);
                        }
                    }
                }
            }
            TonexIntent::ApplyFxPreset { block, model, p, extras } => {
                if block < FX_NUM_BLOCKS {
                    let eff_blk = fx_effective_block(block, self.fx[block].model);
                    let needs_stereo_fw = (eff_blk == FX_MOD && model >= pod_midi::tonex::FXMOD_MODERN_STEREO)
                        || (eff_blk == FX_DYNEQ && model == pod_midi::tonex::FXEXT_DOUBLER);
                    if needs_stereo_fw && !self.supports_stereo_expanders() {
                        self.status = Some("Needs pedal firmware v1.4.18 or newer (Firmware window).".into());
                        return;
                    }
                    if eff_blk == FX_FILTER && model == pod_midi::tonex::FXFLT_RINGMOD && !self.supports_ring_mod() {
                        self.status = Some("Needs pedal firmware v1.4.22 or newer (Firmware window).".into());
                        return;
                    }
                    if eff_blk == FX_GATE && model == pod_midi::tonex::FXGATE_SOFT && !self.soft_gate_supported() {
                        self.status = Some("Needs pedal firmware v1.4.34 or newer (Firmware window).".into());
                        return;
                    }
                    if fx_is_assignable(block) {
                        if let Some(why) = self.fx_limit_reason(block, eff_blk, model) {
                            self.limit_prompt = Some(why);
                            return;
                        }
                    }
                    let encoded = fx_encode_model(block, eff_blk, model);
                    self.fx[block].enabled = true;
                    self.empty_blocks[block] = false;
                    let prev_m = self.fx[block].model;
                    self.fx[block].model = encoded;
                    self.clear_v16_extras_on_category_change(block, prev_m, encoded);
                    if self.tempo.get(block) != TempoSubdiv::Free
                        && pod_midi::tonex_tempo::tempo_kind(block, encoded).is_none()
                    {
                        self.tempo.set(block, TempoSubdiv::Free);
                    }
                    self.fx[block].p = p;
                    if block == FX_NAM1 { self.gain = p[0]; }
                    if block == FX_EQ && eff_blk == FX_EQ {
                        self.bass = p[0];
                        self.mid = p[1];
                        self.treble = p[2];
                    }
                    if let Some(dev) = self.live_device() {
                        let _ = dev.set_fx_enable(block as u8, true);
                        let _ = dev.set_fx_model(block as u8, encoded);
                        for (pidx, &val) in p.iter().enumerate() {
                            let _ = dev.set_fx_param(block as u8, pidx as u8, val & 0x7F);
                        }
                    }
                    if let Some(x) = extras {
                        self.apply_block_extras(block, &x);
                    }
                }
            }
            TonexIntent::SaveFxFavorite { block, name } => {
                if block < FX_NUM_BLOCKS {
                    let fb = self.fx[block];
                    let eff_blk = fx_effective_block(block, fb.model);
                    let sub_m = fx_sub_model(block, fb.model);
                    let extras = self.block_extras(block);
                    self.fx_favorites.add(eff_blk, name.clone(), sub_m, fb.p, Some(extras));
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
                    let next = std::mem::replace(&mut ab.other, cur.clone());
                    ab.listening_b = !ab.listening_b;
                    let kept = self.play_snapshot(&cur, next);
                    let side = if ab.listening_b { "A/B Compare: listening to Reference B" } else { "A/B Compare: listening to Live A" };
                    self.status = Some(if kept {
                        format!("{side} ({CAPTURE_KEPT_NOTE})")
                    } else {
                        side.to_string()
                    });
                    self.ab_compare = Some(ab);
                } else {
                    self.ab_compare = Some(AbCompareState { other: cur, listening_b: false });
                    self.status = Some("Captured Reference B — tweak rig and click A/B to compare!".into());
                }
            }
            TonexIntent::ClearAbCompare => {
                self.ab_compare = None;
                self.status = Some("Exited A/B compare (kept current tone)".into());
            }
            TonexIntent::TapTempo => {
                // From FW v1.3.52 the pedal counts the tap (and a controller on the pedal taps it
                // without the app); the app counts too, so the BPM shows at once.
                if self.pedal_fw().tempo() {
                    if let Some(dev) = self.device.as_mut() {
                        let _ = dev.tap_tempo();
                    }
                }
                if let Some(bpm) = self.tap.tap(self.tap_epoch.elapsed().as_millis() as u64) {
                    self.bpm = bpm;
                    self.apply_tempo(false);
                    self.tap_free_delays();
                    self.status = Some(format!("Tap Tempo: {:.0} BPM", self.bpm));
                }
            }
            TonexIntent::BeatOne => {
                let has_it = self.has_beat_clock();
                if let Some(dev) = self.device.as_mut().filter(|_| has_it) {
                    match dev.beat_one() {
                        Ok(()) => self.status = Some("Beat 1 synced".into()),
                        Err(e) => self.error = Some(format!("MIDI error: {e}")),
                    }
                } else if self.device.is_some() {
                    self.status = Some("Beat 1 needs firmware v1.4.7 or newer on the pedal".into());
                } else {
                    self.status = Some("Beat 1 requires a connected pedal on firmware v1.4.7+".into());
                }
            }
            TonexIntent::SetBpm(bpm) => {
                self.bpm = tempo::clamp_bpm(bpm);
                if self.pedal_fw().tempo() {
                    if let Some(dev) = self.device.as_mut() {
                        let _ = dev.set_bpm(self.bpm);
                    }
                }
                self.apply_tempo(false);
            }
            TonexIntent::SetTempoSync { block, subdiv } => {
                if block < FX_NUM_BLOCKS {
                    self.tempo.set(block, subdiv);
                    self.apply_tempo(true);
                }
            }
            TonexIntent::PushAllSaved => {
                if self.is_connected() {
                    if let Some(p_idx) = self.pedal_setlist.known().filter(|&p| p != self.active_setlist) {
                        if !self.setlist_dirty_slots(p_idx).is_empty() {
                            self.push_setlist_prompt = Some(PushSetlistPrompt {
                                target_setlist: self.active_setlist,
                                pedal_setlist: p_idx,
                            });
                            return;
                        }
                    }
                }
                self.push_active_setlist_to_pedal();
            }
            TonexIntent::ConfirmPushSetlist { save_pedal_drafts } => {
                if let Some(prompt) = self.push_setlist_prompt.take() {
                    if let Some(drafts) = self.setlist_drafts.remove(&prompt.pedal_setlist) {
                        if save_pedal_drafts && prompt.pedal_setlist < self.setlists.len() {
                            let prev_active = self.active_setlist;
                            self.active_setlist = prompt.pedal_setlist;
                            for (i, d) in drafts.into_iter().enumerate() {
                                if let Some(snap) = d {
                                    self.apply_snapshot_to_preset(i as u8, &snap);
                                }
                            }
                            self.active_setlist = prev_active;
                            self.save_bank();
                        }
                    }
                    if prompt.target_setlist < self.setlists.len() && self.active_setlist != prompt.target_setlist {
                        self.switch_setlist(prompt.target_setlist);
                    }
                    self.push_active_setlist_to_pedal();
                }
            }
            TonexIntent::CancelPushSetlist => {
                self.push_setlist_prompt = None;
            }
            TonexIntent::RebootToSdp => {
                if self.is_ble_transport() {
                    self.status = Some("Rebooting to SDP mode requires a direct USB-C connection.".to_string());
                    return;
                }
                if let Some(dev) = self.device.take() {
                    dev.reboot_to_sdp_and_close();
                }
                self.probe_paused_until = Some(Instant::now() + Duration::from_millis(2500));
                self.last_probe = Instant::now();
                self.usb_probe_completed = false;
                self.clear_fw_status();
                self.status = Some(format!("Rebooted {pedal} into SDP mode"));
            }
            TonexIntent::RunInstalledFirmware => {
                if self.is_ble_transport() {
                    self.status = Some("Restarting into installed firmware requires a direct USB-C connection.".to_string());
                    return;
                }
                if !self.can_run_installed() {
                    return;
                }
                let what = self.installed_fw_phrase();
                if let Some(dev) = self.device.take() {
                    dev.reboot_to_installed_and_close();
                }
                self.probe_paused_until = Some(Instant::now() + Duration::from_millis(2500));
                self.last_probe = Instant::now();
                self.usb_probe_completed = false;
                self.clear_fw_status();
                self.status = Some(format!("Restarting {pedal} with {what}"));
            }
            TonexIntent::SetAudioConfig(new_cfg) => {
                let send_changed = self.audio.input_send_enabled != new_cfg.input_send_enabled;
                let send_on = new_cfg.input_send_enabled;
                self.audio = new_cfg;
                self.audio_bridge.update_config(self.audio.clone());
                if send_changed {
                    if let Some(dev) = self.device.as_mut() {
                        let _ = dev.set_param(CC_USB_REAMP, if send_on { 127 } else { 0 });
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
                    let was_test_riff = self.test_riff;
                    self.set_test_riff(false);
                    if was_test_riff {
                        self.push_route_live();
                    }
                    // Capture the live guitar, never the previous loop.
                    if let Some(dev) = self.device.as_mut() {
                        let _ = dev.set_param(CC_USB_REAMP, 0);
                    }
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
                            self.set_test_riff(false);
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
                        self.set_test_riff(false);
                        self.finish_di_record_routing(true);
                    }
                    self.status = Some(format!("Looping DI riff \"{name}\" -> {pedal}"));
                }
                Err(e) => self.error = Some(format!("Could not load DI riff: {e}")),
            },
            TonexIntent::DiLoopImportWav => {
                crate::file_requests::open("Load DI riff", "Dry Guitar DI Riff (.wav)", &["wav", "WAV"])
                    .then(|path| Intent::Tonex(TonexIntent::DiLoopLoadPath(path)));
            }
            TonexIntent::DiLoopDeleteSaved(path) => {
                self.di_looper.delete_saved(&path);
            }
            TonexIntent::ExportPreset(slot) => {
                let s = self.clamp_slot(slot) as usize;
                let preset = self.preset_for_export(slot);
                let def_name = if preset.name.trim().is_empty() {
                    format!("Slot_{:02}.txpreset", s + 1)
                } else {
                    format!("{}.txpreset", preset.name.trim())
                };
                crate::file_requests::save("Export preset", def_name, "ToneX One Preset Bundle", &["txpreset", "json"])
                    .then(move |path| Intent::Tonex(TonexIntent::FilePicked(PickedFile::ExportPreset { slot, path })));
            }
            TonexIntent::ImportPreset(slot) => {
                crate::file_requests::open("Import preset", "ToneX One Preset Bundle", &["txpreset", "json"])
                    .then(move |path| Intent::Tonex(TonexIntent::FilePicked(PickedFile::ImportPreset { slot, path })));
            }
            TonexIntent::ExportSetlist => {
                let sl = self.setlist_for_export();
                let def_name = format!("{}.txsetlist", sl.name.trim());
                crate::file_requests::save("Export setlist", def_name, "ToneX One Setlist Bundle", &["txsetlist", "json"])
                    .then(|path| Intent::Tonex(TonexIntent::FilePicked(PickedFile::ExportSetlist(path))));
            }
            TonexIntent::ImportSetlist => {
                crate::file_requests::open("Import setlist", "ToneX One Setlist Bundle", &["txsetlist", "json"])
                    .then(|path| Intent::Tonex(TonexIntent::FilePicked(PickedFile::ImportSetlist(path))));
            }
            TonexIntent::ExportFullBackup => {
                crate::file_requests::save("Export backup", "ToneX-One-Full-Backup.txbackup", "ToneX One Complete Backup", &["txbackup", "json"])
                    .then(|path| Intent::Tonex(TonexIntent::FilePicked(PickedFile::ExportFullBackup(path))));
            }
            TonexIntent::FilePicked(picked) => self.file_picked(picked),
            TonexIntent::OpenAutoBackupsFolder => {
                match crate::auto_backup::open_folder(&pod_store::data_dir()) {
                    Ok(dir) => {
                        self.error = None;
                        self.status = Some(format!("Opened auto-backups folder: {}", dir.display()));
                    }
                    Err(e) => self.error = Some(format!("Could not open auto-backups folder: {e}")),
                }
            }
            TonexIntent::ImportFullBackup => {
                let auto_dir = crate::auto_backup::auto_backup_root(&pod_store::data_dir());
                crate::file_requests::open("Import backup", "ToneX One Complete Backup", &["txbackup", "json"])
                    .start_dir(Some(auto_dir))
                    .then(|path| Intent::Tonex(TonexIntent::FilePicked(PickedFile::ImportFullBackup(path))));
            }
            TonexIntent::LoadArtistSetlist => {
                let fresh = crate::tonex_artists::showcase_setlist();
                let target_idx = if let Some(existing) = self
                    .setlists
                    .iter()
                    .position(|s| s.name.eq_ignore_ascii_case(crate::tonex_artists::SHOWCASE_SETLIST_NAME))
                {
                    self.setlists[existing] = fresh;
                    if self.pedal_setlist == PedalSetlist::Known(existing) {
                        self.pedal_setlist = PedalSetlist::Replaced;
                    }
                    existing
                } else {
                    self.setlists.push(fresh);
                    self.setlists.len() - 1
                };
                self.setlist_drafts.remove(&target_idx);
                if self.active_setlist == target_idx {
                    self.unsaved_drafts = vec![None; MAX_NUM_SLOTS];
                    self.baseline = None;
                }
                self.switch_setlist_to(target_idx, Some(0));
                if self.device.is_some() {
                    self.apply(TonexIntent::PushAllSaved);
                }
                if self.push_setlist_prompt.is_none() {
                    self.error = None;
                    self.status = Some("Loaded 16-slot \"Showcase\" preset setlist!".into());
                }
            }
            TonexIntent::CopyFxBlock(block) => {
                if let Some(copied) = self.snapshot_copied_block(block) {
                    let label = copied.label.clone();
                    self.copied_fx = Some(copied);
                    self.status = Some(format!(
                        "Copied {label} - right-click any block to paste (overwrite or insert after)"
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
                if self.apply_copied_block_to_slot(&copied, dst_block) {
                    self.status = Some(format!("Pasted {}", copied.label));
                }
            }
            TonexIntent::PasteFxBlockAfter { after_block } => {
                let Some(copied) = self.copied_fx.clone() else {
                    return;
                };
                let Some(dst) = self.find_free_slot_for_copied(&copied, Some(after_block)) else {
                    self.status = Some(format!(
                        "No free slot to paste {} - remove a block or use Paste (Overwrite).",
                        copied.label
                    ));
                    return;
                };
                if self.apply_copied_block_to_slot(&copied, dst) {
                    self.place_block_after(dst, after_block);
                    self.selected_node = TonexSelection::Block(dst);
                    self.scroll_to_node = true;
                    let anchor_lbl = block_category_title(fx_effective_block(
                        after_block,
                        self.fx[after_block].model,
                    ));
                    self.status = Some(format!("Pasted {} after {anchor_lbl}", copied.label));
                }
            }
            TonexIntent::DuplicateFxBlock(block) => {
                let Some(copied) = self.snapshot_copied_block(block) else {
                    return;
                };
                let Some(dst) = self.find_free_slot_for_copied(&copied, Some(block)) else {
                    self.status = Some(format!(
                        "No free slot to duplicate {} - remove a block first.",
                        copied.label
                    ));
                    return;
                };
                if self.apply_copied_block_to_slot(&copied, dst) {
                    self.place_block_after(dst, block);
                    self.selected_node = TonexSelection::Block(dst);
                    self.scroll_to_node = true;
                    self.status = Some(format!("Duplicated {}", copied.label));
                }
            }
            TonexIntent::SetBlockCategory {
                block,
                target_cat_block,
            } => self.set_block_category(block, target_cat_block, false),
            TonexIntent::AddEmptyFlowBlock { after_block } => self.add_empty_flow_block(after_block),
            TonexIntent::AddFlowBlock {
                target_cat_block,
                after_block,
            } => self.add_flow_block(target_cat_block, after_block),
            TonexIntent::RemoveFlowBlock(block) => self.remove_flow_block(block),
            TonexIntent::SwapFlowBlock {
                block,
                target_cat_block,
            } => self.swap_flow_block(block, target_cat_block),
        }
    }

    fn release_freeze_if_transitioned(&mut self, was_holds: bool, force_release: bool) {
        if self.freeze_active && (force_release || (was_holds && !self.freeze_trigger_holds())) {
            self.freeze_active = false;
            if let Some(dev) = self.device.as_mut() {
                let _ = dev.set_param(CC_FREEZE, 0);
            }
        }
    }

    fn set_fx_enable(&mut self, block: usize, enabled: bool) {
        let was_holds = self.freeze_trigger_holds();
        self.fx[block].enabled = enabled;
        self.empty_blocks[block] = false;
        if enabled {
            self.removed_blocks[block] = false;
        }
        if let Some(dev) = self.live_device() {
            let _ = dev.set_fx_enable(block as u8, enabled);
        }
        self.release_freeze_if_transitioned(was_holds, false);
    }

    /// Exact serialized destination fingerprint covering saved slots, unsaved drafts, and dirty
    /// live edits for `range` (`Some((first, n))` for a bank install, `None` for whole setlist).
    pub fn starter_pack_dest_fingerprint(
        &self,
        setlist_idx: usize,
        range: Option<(usize, usize)>,
    ) -> Option<Vec<u8>> {
        let sl = self.setlists.get(setlist_idx)?;
        let (first, count) = range.unwrap_or((0, MAX_NUM_SLOTS));
        let end = first.saturating_add(count).min(MAX_NUM_SLOTS);
        let is_active_sl = setlist_idx == self.active_setlist;
        let active_dirty = is_active_sl && self.is_dirty();
        let active_live = active_dirty.then(|| self.live_snapshot());
        let mut entries = Vec::with_capacity(end.saturating_sub(first));
        for s in first..end {
            let saved = sl.slots.get(s);
            let draft = if is_active_sl {
                self.unsaved_drafts.get(s).and_then(Option::as_ref)
            } else {
                self.setlist_drafts
                    .get(&setlist_idx)
                    .and_then(|d| d.get(s))
                    .and_then(Option::as_ref)
            };
            let live = if is_active_sl && s == self.active_slot as usize {
                active_live.as_ref()
            } else {
                None
            };
            entries.push((saved, draft, live));
        }
        serde_json::to_vec(&entries).ok()
    }

    /// The setlist a starter-pack install would replace now (the one of its name), as it is: the
    /// install keeps it to find it again at the end ([`Self::commit_starter_pack`]).
    pub fn starter_pack_target(&self) -> Option<crate::starter_pack::Target> {
        let name = crate::starter_pack::SETLIST_NAME;
        let index = self.setlists.iter().position(|s| s.name.eq_ignore_ascii_case(name))?;
        let dest_snapshot = self.starter_pack_dest_fingerprint(index, None);
        Some(crate::starter_pack::Target {
            index,
            before: self.setlists[index].clone(),
            first: None,
            occupied_slots: Vec::new(),
            dest_snapshot,
        })
    }

    /// Slots a starter-pack install can go into in the open setlist: the pedal's count on
    /// firmware with 150 slots, else none (16-slot firmware takes the pack as a setlist).
    pub fn starter_pack_slot_room(&self) -> usize {
        let legacy = self.fw_ver.is_some_and(|v| v < pod_midi::tonex_proto::SLOTS_150_FW);
        if legacy || self.slot_count() < MAX_NUM_SLOTS {
            0
        } else {
            MAX_NUM_SLOTS
        }
    }

    /// The open setlist as a starter-pack install into its slots from bank `bank` would find it
    /// at the end ([`Self::commit_starter_pack`]).
    pub fn starter_pack_slots_target(&self, bank: usize, n: usize) -> Option<crate::starter_pack::Target> {
        let sl = self.setlists.get(self.active_setlist)?;
        let first = bank * crate::starter_pack::BANK_SLOTS;
        let occupied_slots = (0..MAX_NUM_SLOTS)
            .filter(|&s| self.starter_pack_slot_occupied(self.active_setlist, s))
            .collect();
        let dest_snapshot = self.starter_pack_dest_fingerprint(self.active_setlist, Some((first, n)));
        Some(crate::starter_pack::Target {
            index: self.active_setlist,
            before: sl.clone(),
            first: Some(first),
            occupied_slots,
            dest_snapshot,
        })
    }

    /// True when `slot` in `setlist_idx` holds a saved preset, an unsaved draft, or unsaved live
    /// edits on the active slot.
    pub fn starter_pack_slot_occupied(&self, setlist_idx: usize, slot: usize) -> bool {
        if self
            .setlists
            .get(setlist_idx)
            .and_then(|sl| sl.slots.get(slot))
            .is_some_and(preset_holds_something)
        {
            return true;
        }
        if setlist_idx == self.active_setlist {
            if self.unsaved_drafts.get(slot).is_some_and(Option::is_some) {
                return true;
            }
            if slot == self.active_slot as usize && self.is_dirty() {
                return true;
            }
        } else if self
            .setlist_drafts
            .get(&setlist_idx)
            .and_then(|d| d.get(slot))
            .is_some_and(Option::is_some)
        {
            return true;
        }
        false
    }

    /// How many slots in `first..first + n` of `setlist_idx` are occupied (saved, draft, or live).
    pub fn starter_pack_used_in(&self, setlist_idx: usize, first: usize, n: usize) -> usize {
        (first..first.saturating_add(n))
            .filter(|&slot| self.starter_pack_slot_occupied(setlist_idx, slot))
            .count()
    }

    /// First bank whose `n` slots are completely free (saved, drafts, and live edits included).
    pub fn starter_pack_free_bank(&self, setlist_idx: usize, n: usize, total: usize) -> Option<usize> {
        crate::starter_pack::start_banks(n, total)
            .find(|&b| self.starter_pack_used_in(setlist_idx, b * crate::starter_pack::BANK_SLOTS, n) == 0)
    }

    /// The starter pack's setlist, selected and open on its first preset. With a target it replaces
    /// that setlist, found by its contents as they were when the download started; when it has
    /// changed or gone meanwhile (an edit, a rename, a delete), the pack comes as a new setlist
    /// beside it instead, so nothing the user did is overwritten. Nothing goes to the pedal: Push
    /// to Pedal sends it, as any setlist. Returns the setlist's name.
    pub fn commit_starter_pack(&mut self, mut setlist: TonexSetlist, target: Option<&crate::starter_pack::Target>) -> String {
        let same = |a: &TonexSetlist, b: &TonexSetlist| serde_json::to_value(a).ok() == serde_json::to_value(b).ok();
        let found = target.and_then(|t| {
            if self.setlists.get(t.index).is_some_and(|s| same(s, &t.before)) {
                Some(t.index)
            } else {
                self.setlists.iter().position(|s| same(s, &t.before))
            }
        });
        let first = target.and_then(|t| t.first);
        let idx = match (found, first) {
            (Some(i), Some(first)) => {
                // Revalidate exact destination snapshot (saved + drafts + live edits) before touching any slot.
                let n = setlist.slots.len();
                let was_empty = target.is_some_and(|t| !t.replaces(n));
                let cur_fp = self.starter_pack_dest_fingerprint(i, Some((first, n)));
                let fp_changed = target
                    .and_then(|t| t.dest_snapshot.as_ref())
                    .is_some_and(|orig| cur_fp.as_ref() != Some(orig));
                if fp_changed || (was_empty && self.starter_pack_used_in(i, first, n) > 0) {
                    // Target slots changed (saved, draft, or live) since confirm: preserve them and
                    // create a new "Starter pack" setlist instead.
                    setlist.ensure_slot_count(LEGACY_NUM_SLOTS);
                    setlist.name = self.unique_setlist_name(&setlist.name);
                    self.setlists.push(setlist);
                    self.setlists.len() - 1
                } else {
                    // Into slots of a setlist: only those slots change (and their unsaved edits go).
                    if i == self.active_setlist {
                        // The slot shown keeps its edits only in the live state: stash them first, as
                        // a setlist switch would, so a slot outside the range keeps them.
                        self.stash_active_if_dirty();
                        for d in self.unsaved_drafts.iter_mut().skip(first).take(n) {
                            *d = None;
                        }
                    }
                    if let Some(d) = self.setlist_drafts.get_mut(&i) {
                        for d in d.iter_mut().skip(first).take(n) {
                            *d = None;
                        }
                    }
                    if self.pedal_setlist == PedalSetlist::Known(i) {
                        // The pedal doesn't have these presets yet: browse until Push to Pedal.
                        self.pedal_setlist = PedalSetlist::Replaced;
                    }
                    let dst = &mut self.setlists[i];
                    dst.ensure_slot_count(first + n);
                    for (k, p) in setlist.slots.into_iter().enumerate() {
                        if let Some(slot) = dst.slots.get_mut(first + k) {
                            *slot = p;
                        }
                    }
                    let name = dst.name.clone();
                    self.switch_setlist_to(i, Some(first.min(u8::MAX as usize) as u8));
                    self.error = None;
                    return name;
                }
            }
            (Some(i), None) => {
                let cur_fp = self.starter_pack_dest_fingerprint(i, None);
                let fp_changed = target
                    .and_then(|t| t.dest_snapshot.as_ref())
                    .is_some_and(|orig| cur_fp.as_ref() != Some(orig));
                if fp_changed {
                    setlist.ensure_slot_count(LEGACY_NUM_SLOTS);
                    setlist.name = self.unique_setlist_name(&setlist.name);
                    self.setlists.push(setlist);
                    self.setlists.len() - 1
                } else {
                    if i == self.active_setlist {
                        // Its unsaved edits belong to the presets being replaced.
                        self.unsaved_drafts = vec![None; MAX_NUM_SLOTS];
                    }
                    self.setlist_drafts.remove(&i);
                    if self.pedal_setlist == PedalSetlist::Known(i) {
                        // The pedal still plays the replaced presets, which no setlist holds now:
                        // every setlist is browsed until Push to Pedal (no live writes).
                        self.pedal_setlist = PedalSetlist::Replaced;
                    }
                    setlist.name = self.setlists[i].name.clone();
                    self.setlists[i] = setlist;
                    i
                }
            }
            (None, _) => {
                setlist.ensure_slot_count(LEGACY_NUM_SLOTS);
                setlist.name = self.unique_setlist_name(&setlist.name);
                self.setlists.push(setlist);
                self.setlists.len() - 1
            }
        };
        let name = self.setlists[idx].name.clone();
        // The outgoing setlist's edits are stashed under its own slot first; then the pack opens
        // on its first preset, so Push to Pedal starts there too. On the same setlist this
        // reloads the slot shown from the new presets.
        self.switch_setlist_to(idx, Some(0));
        self.error = None;
        name
    }

    /// The app opens on the shown slot: its draft, else its saved copy, against the saved copy. A
    /// pedal that connects takes over from here ([`Self::finish_connect`]). Without this the live
    /// state stays the start-up defaults, which read as unsaved edits: they were kept for the next
    /// start and played on the pedal.
    fn show_shown_slot(&mut self) {
        let max_slot = self
            .setlists
            .get(self.active_setlist)
            .map(|sl| sl.slots.len())
            .unwrap_or_else(|| self.slot_count())
            .saturating_sub(1)
            .min(u8::MAX as usize) as u8;
        let slot = self.active_slot.min(max_slot);
        let base = self.preset_snapshot(slot);
        match self.unsaved_drafts[slot as usize].clone() {
            Some(draft) => self.set_from_snapshot(&draft),
            None => self.set_from_snapshot(&base),
        }
        self.baseline = Some(base);
    }

    /// Waits for the bank write queued, if any (closing).
    pub fn flush_bank(&self) {
        self.bank_writer.flush();
    }

    /// `base`, or `base (2)`, `base (3)`… : a setlist name not in use.
    fn unique_setlist_name(&self, base: &str) -> String {
        let free = |n: &str| !self.setlists.iter().any(|s| s.name.eq_ignore_ascii_case(n));
        if free(base) {
            return base.to_string();
        }
        (2..).map(|n| format!("{base} ({n})")).find(|c| free(c)).unwrap_or_else(|| base.to_string())
    }

    fn push_active_setlist_to_pedal(&mut self) {
        let pedal = self.pedal_name();
        let presets = self.presets().to_vec();
        let mut pushed = 0usize;
        let mut rejected_high = 0usize;
        self.pedal_stored = vec![None; MAX_NUM_SLOTS];
        for (i, p) in presets.iter().enumerate() {
            let has_content =
                p.capture_path.is_some() || p.nam2_capture_path.is_some() || !p.name.trim().is_empty();
            if !has_content {
                continue;
            }
            if self.pedal_lacks_slot(i as u8).is_some() {
                rejected_high += 1;
                continue;
            }
            if self.push_preset_to_hw(i as u8, true) {
                pushed += 1;
            }
        }
        if rejected_high > 0 {
            self.error = Some(self.skipped_slots(rejected_high));
        }
        self.unsaved_drafts = vec![None; MAX_NUM_SLOTS];
        self.setlist_drafts.remove(&self.active_setlist);
        self.undo = (0..MAX_NUM_SLOTS).map(|_| UndoHistory::default()).collect();
        self.draft_replayed_slot = None;
        let slot = self.clamp_slot(self.active_slot);
        let base = self.preset_snapshot(slot);
        self.set_from_snapshot(&base);
        self.baseline = Some(base);
        self.arm_readback_suppression(500);
        if self.device.is_some() {
            self.pedal_setlist = PedalSetlist::Known(self.active_setlist);
            self.save_bank();
        }
        let flush_persist = self.supports_flush_persist();
        if let Some(dev) = self.device.as_mut() {
            if pushed > 0 && flush_persist {
                let _ = dev.flush_persist();
            }
            let _ = dev.select_slot(slot);
            let _ = dev.ping();
            let _ = dev.request_fx_state();
            let _ = dev.request_slot_state(slot);
        }
        let persist_note = match self.fw_from_flash {
            Some(false) => self.ram_persist_note(),
            Some(true) if pushed > 0 && flush_persist => STORING_NOTE,
            _ => "",
        };
        self.status = Some(format!(
            "Pushed {pushed} preset(s) from \"{}\" to {pedal}{persist_note}",
            self.setlists[self.active_setlist].name
        ));
    }

    fn place_block_first(&mut self, block: usize) {
        if block >= FX_NUM_BLOCKS {
            return;
        }
        if self.split.enabled {
            let lane = pod_midi::tonex::LANE_PRE;
            if self.block_lane[block] != lane {
                self.block_lane[block] = lane;
                let (sp, lanes) = (self.split, self.block_lane);
                if let Some(dev) = self.live_device() {
                    let _ = dev.set_split_cfg(&sp, &lanes);
                }
            }
        }
        let Some(from_pos) = self.chain_order.iter().position(|&b| b as usize == block) else {
            return;
        };
        if from_pos != 0 {
            let mut v = self.chain_order.to_vec();
            let item = v.remove(from_pos);
            v.insert(0, item);
            for (i, b) in v.into_iter().enumerate() {
                self.chain_order[i] = b;
            }
            let ord = self.chain_order;
            if let Some(dev) = self.live_device() {
                let _ = dev.set_fx_order(&ord);
            }
        }
    }

    fn place_block_after(&mut self, block: usize, anchor: usize) {
        if block == anchor || block >= FX_NUM_BLOCKS || anchor >= FX_NUM_BLOCKS {
            return;
        }
        if self.split.enabled {
            let lane = self.block_lane[anchor];
            if self.block_lane[block] != lane {
                self.block_lane[block] = lane;
                let (sp, lanes) = (self.split, self.block_lane);
                if let Some(dev) = self.live_device() {
                    let _ = dev.set_split_cfg(&sp, &lanes);
                }
            }
        }
        let Some(from_pos) = self.chain_order.iter().position(|&b| b as usize == block) else {
            return;
        };
        let mut v = self.chain_order.to_vec();
        let item = v.remove(from_pos);
        let Some(anchor_pos) = v.iter().position(|&b| b as usize == anchor) else {
            return;
        };
        v.insert((anchor_pos + 1).min(v.len()), item);
        for (i, b) in v.into_iter().enumerate() {
            self.chain_order[i] = b;
        }
        let ord = self.chain_order;
        if let Some(dev) = self.live_device() {
            let _ = dev.set_fx_order(&ord);
        }
    }

    fn swap_chain_slots(&mut self, a: usize, b: usize) {
        if a == b || a >= FX_NUM_BLOCKS || b >= FX_NUM_BLOCKS {
            return;
        }
        if let (Some(ia), Some(ib)) = (
            self.chain_order.iter().position(|&x| x as usize == a),
            self.chain_order.iter().position(|&x| x as usize == b),
        ) {
            self.chain_order.swap(ia, ib);
            let ord = self.chain_order;
            if let Some(dev) = self.live_device() {
                let _ = dev.set_fx_order(&ord);
            }
        }
        if self.block_lane[a] != self.block_lane[b] {
            self.block_lane.swap(a, b);
            let (sp, lanes) = (self.split, self.block_lane);
            if let Some(dev) = self.live_device() {
                let _ = dev.set_split_cfg(&sp, &lanes);
            }
        }
    }

    fn snapshot_copied_block(&self, block: usize) -> Option<CopiedFxBlock> {
        if block >= FX_NUM_BLOCKS || self.empty_blocks[block] {
            return None;
        }
        let fb = self.fx[block];
        let eff_block = fx_effective_block(block, fb.model);
        let (capture_path, capture_name, meta_note, nam_asset, nam_cal_unit) = match block {
            FX_NAM1 => {
                let n = self.nam_in(self.selected_slot as usize, 0);
                let nm = n
                    .path
                    .as_deref()
                    .and_then(|p| Path::new(p).file_stem().and_then(|s| s.to_str()))
                    .unwrap_or("Factory A2-Lite")
                    .to_string();
                (n.path.clone(), nm, n.meta_note.clone(), Some(n), Some(self.nam_cal.units[0]))
            }
            FX_NAM2 => {
                let n = self.nam_in(self.selected_slot as usize, 1);
                (n.path.clone(), n.name.clone(), n.meta_note.clone(), Some(n), Some(self.nam_cal.units[1]))
            }
            _ => (None, String::new(), String::new(), None, None),
        };
        let (ir_path, ir_name, cab1_ir_long, cab1_ac200_slot) = match block {
            // The IR playing, like the mics (the saved one may differ until Save).
            FX_CAB1 => (
                self.live_cab_ir[0].clone(),
                self.live_cab_ir_name[0].clone(),
                self.live_cab1_ir_long,
                self.live_cab1_ac200_slot,
            ),
            FX_CAB2 => (self.live_cab_ir[1].clone(), self.live_cab_ir_name[1].clone(), false, None),
            _ => (None, String::new(), false, None),
        };
        let label = block_category_title(eff_block).to_string();
        Some(CopiedFxBlock {
            src_block: block,
            eff_block,
            label,
            fx: fb,
            extras: self.block_extras(block),
            capture_path,
            capture_name,
            meta_note,
            nam_asset,
            nam_cal_unit,
            ir_path,
            ir_name,
            cab1_ir_long,
            cab1_ac200_slot,
            type_mem: self.block_type_mem(block),
        })
    }

    fn find_free_slot_for_copied(&self, copied: &CopiedFxBlock, exclude: Option<usize>) -> Option<usize> {
        let is_free = |b: usize| {
            Some(b) != exclude && !self.fx[b].enabled && !self.empty_blocks[b]
        };
        match copied.src_block {
            FX_NAM1 | FX_NAM2 => [FX_NAM2, FX_NAM1]
                .into_iter()
                .find(|&b| is_free(b) && self.removed_blocks[b])
                .or_else(|| [FX_NAM2, FX_NAM1].into_iter().find(|&b| is_free(b))),
            FX_CAB1 | FX_CAB2 => [FX_CAB2, FX_CAB1]
                .into_iter()
                .find(|&b| is_free(b) && self.removed_blocks[b])
                .or_else(|| [FX_CAB2, FX_CAB1].into_iter().find(|&b| is_free(b))),
            s if fx_is_assignable(s) => {
                let ok = |b: usize| fx_is_assignable(b) && is_free(b);
                (0..FX_NUM_BLOCKS)
                    .find(|&b| {
                        ok(b)
                            && self.removed_blocks[b]
                            && fx_effective_block(b, self.fx[b].model) == copied.eff_block
                    })
                    .or_else(|| (0..FX_NUM_BLOCKS).find(|&b| ok(b) && self.removed_blocks[b]))
                    .or_else(|| {
                        (0..FX_NUM_BLOCKS).find(|&b| {
                            ok(b) && fx_effective_block(b, self.fx[b].model) == copied.eff_block
                        })
                    })
                    .or_else(|| (0..FX_NUM_BLOCKS).find(|&b| ok(b)))
            }
            _ => None,
        }
    }

    pub fn can_paste_block_after(&self, copied: &CopiedFxBlock, after_block: usize) -> bool {
        self.find_free_slot_for_copied(copied, Some(after_block)).is_some()
    }

    pub fn can_duplicate_block(&self, block: usize) -> bool {
        if block >= FX_NUM_BLOCKS || self.empty_blocks[block] {
            return false;
        }
        let is_free = |b: usize| b != block && !self.fx[b].enabled && !self.empty_blocks[b];
        match block {
            FX_NAM1 | FX_NAM2 => [FX_NAM2, FX_NAM1].into_iter().any(is_free),
            FX_CAB1 | FX_CAB2 => [FX_CAB2, FX_CAB1].into_iter().any(is_free),
            b if fx_is_assignable(b) => (0..FX_NUM_BLOCKS).any(|s| fx_is_assignable(s) && is_free(s)),
            _ => false,
        }
    }

    fn apply_copied_block_to_slot(&mut self, copied: &CopiedFxBlock, dst_block: usize) -> bool {
        if !copied.can_paste_onto(dst_block) {
            return false;
        }
        if !matches!(dst_block, FX_NAM1 | FX_NAM2 | FX_CAB1 | FX_CAB2) {
            let sub_m = fx_sub_model(copied.src_block, copied.fx.model);
            return match self.assign_fx_slot_category(
                dst_block,
                copied.eff_block,
                sub_m,
                copied.fx.p,
                copied.fx.enabled,
            ) {
                Ok(_note) => {
                    self.empty_blocks[dst_block] = false;
                    self.removed_blocks[dst_block] = false;
                    self.apply_block_extras(dst_block, &copied.extras);
                    self.paste_block_type_mem(dst_block, &copied.type_mem);
                    true
                }
                Err(why) => {
                    self.limit_prompt = Some(why);
                    false
                }
            };
        }

        let slot = self.selected_slot;
        // Browsing another setlist: the pedal plays something else, so only the editor changes.
        let live = self.device.is_some() && !self.is_browsing_other_setlist();
        match dst_block {
            FX_NAM1 | FX_NAM2 => {
                let dst_unit = if dst_block == FX_NAM1 { 0u8 } else { 1u8 };
                let fb = copied.fx;
                self.empty_blocks[dst_block] = false;
                self.removed_blocks[dst_block] = false;
                let mut asset = copied.nam_asset.clone().unwrap_or_default();
                asset.path = copied.capture_path.clone();
                asset.name = copied.capture_name.clone();
                asset.meta_note = copied.meta_note.clone();
                asset.saved_enabled = fb.enabled;
                self.put_nam(slot, dst_unit, asset);
                if let Some(cal_u) = copied.nam_cal_unit {
                    if self.nam_cal_supported() {
                        self.nam_cal.units[dst_unit as usize] = cal_u;
                    }
                }
                if fb.model == 0 {
                    if let Some(ref path) = copied.capture_path {
                        if Path::new(path).exists() && live {
                            // Use Played so a bypassed source NAM isn't forced ON or auto-matched over fb.p.
                            let _ = self.upload_file_unit_ex(slot, dst_unit, path, CaptureLoad::Played);
                        }
                    }
                }
                self.fx[dst_block] = fb;
                if dst_block == FX_NAM1 {
                    self.gain = fb.p[0];
                }
                if self.nam_cal_supported() {
                    let cal = self.nam_cal;
                    if let Some(dev) = self.live_device() {
                        let _ = dev.set_nam_cal(0x7F, &cal);
                    }
                }
                if let Some(dev) = self.live_device() {
                    let _ = dev.set_fx_enable(dst_block as u8, fb.enabled);
                    let _ = dev.set_fx_model(dst_block as u8, fb.model & 0x7F);
                    for (pidx, &val) in fb.p.iter().enumerate() {
                        let _ = dev.set_fx_param(dst_block as u8, pidx as u8, val & 0x7F);
                    }
                }
                self.paste_block_type_mem(dst_block, &copied.type_mem);
                true
            }
            FX_CAB1 | FX_CAB2 => {
                let dst_unit = if dst_block == FX_CAB1 { 0usize } else { 1usize };
                let fb = copied.fx;
                let ac200_paste = (dst_unit == 0 && fb.model == 0)
                    .then_some(copied.cab1_ac200_slot)
                    .flatten();
                let loading = ac200_paste.is_none()
                    && fb.model == 0
                    && copied.ir_path.as_deref().is_some_and(|path| Path::new(path).exists())
                    && live;
                if live && !loading && dst_block == FX_CAB2 && fb.enabled && self.cab1_long(slot) {
                    self.ir_prompt = Some(IrPrompt::MemoryFull {
                        slot,
                        then: Cab2Action::Enable,
                    });
                    return false;
                }
                if let Some(ac) = ac200_paste {
                    if live {
                        if !self.assign_ac200_ir(slot, Some(ac)) {
                            return false;
                        }
                    } else if slot == self.active_slot {
                        self.live_cab_ir[0] = None;
                        self.live_cab_ir_name[0] = copied.ir_name.clone();
                        self.live_cab1_ir_long = false;
                        self.live_cab1_ac200_slot = Some(ac);
                        self.fx[FX_CAB2].enabled = false;
                    } else {
                        let p = &mut self.presets_mut()[slot as usize];
                        p.cab1_ir_path = None;
                        p.cab1_ir_name = copied.ir_name.clone();
                        p.cab1_ir_long = false;
                        p.cab1_ac200_slot = Some(ac);
                        p.fx[FX_CAB2].enabled = false;
                    }
                } else if loading {
                    let had_prompt = self.ir_prompt.is_some();
                    // Check and load the IR first so a LongIr/MemoryFull prompt never enables FX_CAB2 prematurely.
                    self.request_ir_load(slot, dst_unit as u8, copied.ir_path.clone().unwrap_or_default());
                    if self.ir_prompt.is_some() && !had_prompt {
                        return false;
                    }
                } else if slot == self.active_slot {
                    // Stage on live state only so the saved preset is untouched until Save.
                    if fb.model == 0 {
                        self.live_cab_ir[dst_unit] = copied.ir_path.clone();
                        self.live_cab_ir_name[dst_unit] = copied.ir_name.clone();
                        if dst_unit == 0 {
                            self.live_cab1_ir_long = copied.cab1_ir_long;
                            self.live_cab1_ac200_slot = None;
                            if copied.cab1_ir_long {
                                self.fx[FX_CAB2].enabled = false;
                            }
                        } else if fb.enabled || copied.ir_path.is_some() {
                            self.live_cab1_ir_long = false;
                            self.live_cab1_ac200_slot = None;
                        }
                    } else if dst_unit == 1 && fb.enabled {
                        self.live_cab1_ir_long = false;
                        self.live_cab1_ac200_slot = None;
                    }
                } else {
                    let p = &mut self.presets_mut()[slot as usize];
                    if dst_unit == 0 {
                        p.cab1_ir_path = copied.ir_path.clone();
                        p.cab1_ir_name = copied.ir_name.clone();
                        p.cab1_ir_long = copied.cab1_ir_long;
                        p.cab1_ac200_slot = None;
                        if copied.cab1_ir_long {
                            p.fx[FX_CAB2].enabled = false;
                        }
                    } else {
                        p.cab2_ir_path = copied.ir_path.clone();
                        p.cab2_ir_name = copied.ir_name.clone();
                        if fb.enabled || copied.ir_path.is_some() {
                            p.cab1_ir_long = false;
                            p.cab1_ac200_slot = None;
                        }
                    }
                }
                self.empty_blocks[dst_block] = false;
                self.removed_blocks[dst_block] = false;
                self.fx[dst_block] = fb;
                if let Some(dev) = self.live_device() {
                    let _ = dev.set_fx_enable(dst_block as u8, fb.enabled);
                    let _ = dev.set_fx_model(dst_block as u8, fb.model & 0x7F);
                    for (pidx, &val) in fb.p.iter().enumerate() {
                        let _ = dev.set_fx_param(dst_block as u8, pidx as u8, val & 0x7F);
                    }
                }
                let mut extras = copied.extras.clone();
                extras.category = fx_effective_block(dst_block, self.fx[dst_block].model);
                self.apply_block_extras(dst_block, &extras);
                self.paste_block_type_mem(dst_block, &copied.type_mem);
                true
            }
            _ => unreachable!(),
        }
    }

    fn find_spare_assignable_slot(&self, preferred_cat: usize) -> Option<usize> {
        let is_free = |b: usize| fx_is_assignable(b) && !self.fx[b].enabled && !self.empty_blocks[b];
        (0..FX_NUM_BLOCKS)
            .find(|&b| {
                is_free(b)
                    && self.removed_blocks[b]
                    && fx_effective_block(b, self.fx[b].model) == preferred_cat
            })
            .or_else(|| (0..FX_NUM_BLOCKS).find(|&b| is_free(b) && self.removed_blocks[b]))
            .or_else(|| {
                (0..FX_NUM_BLOCKS)
                    .find(|&b| is_free(b) && fx_effective_block(b, self.fx[b].model) == preferred_cat)
            })
            .or_else(|| (0..FX_NUM_BLOCKS).find(|&b| is_free(b)))
    }

    fn is_flow_slot_free(&self, b: usize) -> bool {
        !self.fx[b].enabled
            && !self.empty_blocks[b]
            && (self.removed_blocks[b] || openrig_core::ui_prefs::flow_active_only(&self.ctx, "tonex"))
    }

    /// True when at least one of the 14 hardware DSP slots is available for `+ Add Block` or
    /// `Insert After` (all 14 occupied plus Input and Output = 16 blocks max).
    pub fn has_free_flow_slot(&self) -> bool {
        (0..FX_NUM_BLOCKS).any(|b| self.is_flow_slot_free(b))
    }

    /// Adds a blank placeholder block right after `after_block` (or right after Input if none).
    fn add_empty_flow_block(&mut self, after_block: Option<usize>) {
        let fixed = [FX_NAM2, FX_CAB2, FX_NAM1, FX_CAB1];
        let assignable = (0..FX_NUM_BLOCKS).filter(|&b| fx_is_assignable(b));
        let mut slots = assignable.chain(fixed);
        let slot = slots
            .clone()
            .find(|&b| self.removed_blocks[b] && self.is_flow_slot_free(b))
            .or_else(|| slots.find(|&b| self.is_flow_slot_free(b)));
        let Some(slot) = slot else {
            self.status = Some(
                "All 14 blocks are visible - remove a block first or change an existing block's Type."
                    .into(),
            );
            return;
        };
        self.empty_blocks[slot] = true;
        self.removed_blocks[slot] = false;
        self.fx[slot].enabled = false;
        if let Some(anchor) = after_block {
            self.place_block_after(slot, anchor);
        } else {
            self.place_block_first(slot);
        }
        self.selected_node = TonexSelection::Block(slot);
        self.scroll_to_node = true;
    }

    /// Enables or assigns a block in the signal chain (fixing #105 / Add Block from Signal Flow).
    fn add_flow_block(&mut self, target_cat_block: usize, after_block: Option<usize>) {
        let is_fixed = matches!(target_cat_block, FX_NAM1 | FX_NAM2 | FX_CAB1 | FX_CAB2);
        let slot = if is_fixed {
            if self.fx[target_cat_block].enabled {
                self.selected_node = TonexSelection::Block(target_cat_block);
                self.scroll_to_node = true;
                self.status = Some(format!(
                    "{} is already active in the Signal Flow",
                    block_category_title(target_cat_block)
                ));
                return;
            }
            target_cat_block
        } else if fx_slot_can_run(target_cat_block) {
            let Some(s) = self.find_spare_assignable_slot(target_cat_block) else {
                self.status = Some(
                    "All 10 FX slots are active - remove a block first or change an existing block's Type."
                        .into(),
                );
                return;
            };
            s
        } else {
            return;
        };

        if !is_fixed && fx_effective_block(slot, self.fx[slot].model) != target_cat_block {
            let (def_sub, _) = self.default_sub_and_params_for_category(slot, target_cat_block);
            if let Some(why) = self.fx_limit_reason(slot, target_cat_block, def_sub) {
                self.limit_prompt = Some(why);
                return;
            }
            self.set_block_category(slot, target_cat_block, false);
            if self.limit_prompt.is_some() || self.delay_cap_prompt.is_some() {
                return;
            }
        }

        if self.prompt_delay_enable(slot) {
            return;
        }
        if slot == FX_CAB2 && self.cab1_long(self.active_slot) {
            self.ir_prompt = Some(IrPrompt::MemoryFull {
                slot: self.active_slot,
                then: Cab2Action::Enable,
            });
            return;
        }

        self.set_fx_enable(slot, true);
        if let Some(anchor) = after_block {
            self.place_block_after(slot, anchor);
        }
        self.selected_node = TonexSelection::Block(slot);
        self.scroll_to_node = true;
    }

    /// Deletes `block` from Signal Flow individually: clears any empty state, hides just this
    /// slot from the flow, bypasses it if active, and moves focus to another visible block.
    fn remove_flow_block(&mut self, block: usize) {
        if block >= FX_NUM_BLOCKS {
            return;
        }
        self.empty_blocks[block] = false;
        self.removed_blocks[block] = true;
        if self.selected_node == TonexSelection::Block(block) {
            let fallback = self
                .chain_order
                .iter()
                .map(|&b| b as usize)
                .find(|&b| {
                    b != block
                        && b < FX_NUM_BLOCKS
                        && !self.removed_blocks[b]
                        && (self.fx[b].enabled || self.empty_blocks[b])
                })
                .or_else(|| {
                    self.chain_order
                        .iter()
                        .map(|&b| b as usize)
                        .find(|&b| b != block && b < FX_NUM_BLOCKS && !self.removed_blocks[b])
                })
                .map(TonexSelection::Block)
                .unwrap_or(TonexSelection::Input);
            self.selected_node = fallback;
        }
        if self.fx[block].enabled {
            self.set_fx_enable(block, false);
        }
    }

    fn flow_fx_slot(&self, block: usize, target: usize) -> Option<usize> {
        if fx_is_assignable(block) { Some(block) } else { self.find_spare_assignable_slot(target) }
    }

    fn enable_flow_placeholder(&mut self, block: usize) {
        if self.fx[block].enabled {
            self.empty_blocks[block] = false;
            self.removed_blocks[block] = false;
        } else if !self.prompt_delay_enable(block) {
            self.set_fx_enable(block, true);
        }
    }

    /// Changes any block's type in the unified block header, including swapping Amp/NAM/Cab and FX slots.
    fn swap_flow_block(&mut self, block: usize, target_cat_block: usize) {
        let target_is_fixed = matches!(target_cat_block, FX_NAM1 | FX_NAM2 | FX_CAB1 | FX_CAB2);
        if block >= FX_NUM_BLOCKS || (!target_is_fixed && !fx_slot_can_run(target_cat_block)) {
            return;
        }
        let was_empty = self.empty_blocks[block];
        if target_is_fixed {
            if target_cat_block == FX_CAB2 && (was_empty || !self.fx[FX_CAB2].enabled) && self.cab1_long(self.active_slot) {
                self.ir_prompt = Some(IrPrompt::MemoryFull {
                    slot: self.active_slot,
                    then: Cab2Action::Enable,
                });
                return;
            }
            if block == target_cat_block {
                self.empty_blocks[block] = false;
                self.removed_blocks[block] = false;
                if was_empty && !self.fx[block].enabled {
                    self.set_fx_enable(block, true);
                }
                return;
            }
            self.empty_blocks[block] = false;
            if was_empty {
                self.removed_blocks[block] = true;
            }
            self.empty_blocks[target_cat_block] = false;
            self.removed_blocks[target_cat_block] = false;
            self.set_fx_enable(block, false);
            self.set_fx_enable(target_cat_block, true);
            self.swap_chain_slots(block, target_cat_block);
            self.selected_node = TonexSelection::Block(target_cat_block);
            self.scroll_to_node = true;
            return;
        }

        let Some(slot) = self.flow_fx_slot(block, target_cat_block) else {
            self.status = Some(
                "All 10 FX slots are active - remove a block first to switch this slot to an FX type."
                    .into(),
            );
            return;
        };
        if fx_effective_block(slot, self.fx[slot].model) != target_cat_block {
            let (def_sub, _) = self.default_sub_and_params_for_category(slot, target_cat_block);
            if let Some(why) = self.fx_limit_reason(slot, target_cat_block, def_sub) {
                self.limit_prompt = Some(why);
                return;
            }
            self.set_block_category(slot, target_cat_block, false);
            if fx_effective_block(slot, self.fx[slot].model) != target_cat_block
                || self.limit_prompt.is_some() || self.delay_cap_prompt.is_some()
            {
                return;
            }
        }
        if slot == block {
            if !was_empty {
                self.removed_blocks[block] = false;
            } else if !self.mark_pending_enable(block, None) {
                self.enable_flow_placeholder(block);
            }
        } else if !self.mark_pending_enable(slot, Some(block)) {
            self.swap_fixed_to_fx(block, slot);
        }
    }

    fn swap_fixed_to_fx(&mut self, block: usize, slot: usize) {
        if self.prompt_delay_enable(slot) {
            return;
        }
        let was_empty = self.empty_blocks[block];
        self.empty_blocks[block] = false;
        if was_empty {
            self.removed_blocks[block] = true;
        }
        self.set_fx_enable(block, false);
        self.set_fx_enable(slot, true);
        self.swap_chain_slots(block, slot);
        self.selected_node = TonexSelection::Block(slot);
        self.scroll_to_node = true;
    }

    fn default_sub_and_params_for_category(&self, slot: usize, target_cat_block: usize) -> (u8, [u8; 4]) {
        let (def_sub, def_p) = default_fx_params_for_category(target_cat_block);
        if target_cat_block == FX_MOD
            && self.supports_stereo_expanders()
            && self.fx_limit_reason(slot, FX_MOD, def_sub).is_some()
        {
            return (pod_midi::tonex::FXMOD_MODERN_STEREO, [127, 64, 64, 64]);
        }
        (def_sub, def_p)
    }

    /// Turns `block` into `target_cat_block` with its default settings. A slot that becomes the
    /// second delay starts within the delay memory the other one leaves; if even its shortest Time
    /// doesn't fit, asks first (unless `confirmed`).
    fn set_block_category(&mut self, block: usize, target_cat_block: usize, confirmed: bool) {
        if !fx_is_assignable(block) || !fx_slot_can_run(target_cat_block) {
            return;
        }
        let cur_eff = fx_effective_block(block, self.fx[block].model);
        if cur_eff == target_cat_block {
            return;
        }
        let (def_sub, mut def_p) = self.default_sub_and_params_for_category(block, target_cat_block);
        if self.pedal_types() {
            // The pedal brings back the type of this category the slot played last in this preset,
            // with its settings, or starts this one from its defaults.
            let label = format!("{} effect type", block_category_title(cur_eff));
            self.switch_type_on_pedal(block, fx_encode_model(block, target_cat_block, def_sub), true, label);
            return;
        }
        let keep_enabled = self.fx[block].enabled;
        if target_cat_block == FX_DELAY {
            if let Some(why) = self.fx_limit_reason(block, target_cat_block, def_sub) {
                self.limit_prompt = Some(why);
                return;
            }
            def_p = self.as_new_delay(block).p;
            if !confirmed && self.prompt_delay(DelayCapPending::Category { block }) {
                return;
            }
        }
        match self.assign_fx_slot_category(block, target_cat_block, def_sub, def_p, keep_enabled) {
            Ok(note) => {
                self.error = None;
                self.status = Some(note);
                if self.tempo.get(block) != TempoSubdiv::Free {
                    // Another effect type: its division doesn't carry over (nor come back later).
                    self.tempo.set(block, TempoSubdiv::Free);
                    self.apply_tempo(true);
                }
            }
            Err(why) => self.limit_prompt = Some(why),
        }
    }

    /// Effect types the Type menus offer (the inspector's and the signal flow's right-click), A to Z.
    /// Acoustic Sim (v1.3.19+), Audio Freeze (v1.3.26+), Boost / Fuzz and the Feedbacker (v1.3.46+)
    /// appear offline and on compatible firmware. Every one of them is a type [`Self::set_block_category`]
    /// accepts (test `every_type_the_menus_offer_can_be_chosen_on_every_slot`).
    pub fn offered_effect_types(&self) -> Vec<usize> {
        let mut types = pod_midi::tonex::ASSIGNABLE_FX_CATEGORIES.to_vec();
        if self.fw_ver.is_none_or(|v| v >= (1, 3, 19)) {
            types.push(FX_ACOUSTIC);
        }
        if self.fw_ver.is_none_or(|v| v >= (1, 3, 26)) {
            types.push(FX_FREEZE);
        }
        if self.fw_ver.is_none_or(|v| v >= pod_midi::tonex::DRIVE2_FW) {
            types.push(FX_DRIVE2);
            types.push(FX_FEEDBACK);
        }
        if self.fw_ver.is_none_or(|v| v >= pod_midi::tonex::DYNEQ_FW) {
            types.push(FX_DYNEQ);
        }
        const SIGNAL_CHAIN_ORDER: [usize; 15] = [
            FX_GATE,
            FX_COMP,
            FX_FILTER,
            FX_PITCH,
            FX_ACOUSTIC,
            FX_DRIVE,
            FX_DRIVE2,
            FX_FEEDBACK,
            FX_EQ,
            FX_DYNEQ,
            FX_MOD,
            FX_MOD2,
            FX_DELAY,
            FX_REVERB,
            FX_FREEZE,
        ];
        types.sort_by_key(|t| {
            SIGNAL_CHAIN_ORDER
                .iter()
                .position(|c| c == t)
                .unwrap_or(usize::MAX)
        });
        types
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
        if cat_block == FX_MOD && pod_midi::tonex::mod1_uses_pool(sub_model) {
            let here_pooled = cur_eff == FX_MOD && pod_midi::tonex::mod1_uses_pool(fx_sub_model(block, self.fx[block].model));
            let pooled_count = (0..FX_NUM_BLOCKS)
                .filter(|&b| {
                    b != block
                        && fx_is_assignable(b)
                        && fx_effective_block(b, self.fx[b].model) == FX_MOD
                        && pod_midi::tonex::mod1_uses_pool(fx_sub_model(b, self.fx[b].model))
                })
                .count();
            if !here_pooled && pooled_count >= pod_midi::tonex::MOD1_POOL_LIMIT {
                return Some((
                    "This preset already has 2 Mod 1 effects (chorus, flanger, vibrato)".into(),
                    "The pedal has memory for 2 Chorus / Flanger / Vibrato blocks per preset (Modern Stereo Widener, Classic Haas Widener, and Stereo Expander have no limit).\n\n\
                     To add another here, first change one of the others to a different effect."
                        .into(),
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
    /// Clears `fx_out_vol[block]` locally on a category change, and sends `0` to connected pedals
    /// running firmware older than v1.4.19 (or unknown yet) whose `dsp_set_fx_model` left it intact.
    fn reset_fx_out_vol_on_category_change(&mut self, block: usize) {
        let vol_was_non_unity = norm_fx_out_vol(self.v16_extras.fx_out_vol[block]) != 64;
        self.v16_extras.fx_out_vol[block] = 0;
        if vol_was_non_unity
            && self.hw_supports_v16()
            && self.fw_ver.is_none_or(|v| v < (1, 4, 19))
        {
            if let Some(dev) = self.live_device() {
                let _ = dev.set_v16_fx_out_vol(None, block as u8, 0);
            }
        }
    }

    /// Clears per-block v1.6 extended params and output trim when a slot switches effect category.
    fn clear_v16_extras_on_category_change(&mut self, block: usize, prev_model: u8, next_model: u8) {
        if block < FX_NUM_BLOCKS
            && fx_effective_block(block, prev_model) != fx_effective_block(block, next_model)
        {
            self.v16_extras.fx_ext_p[block] = [0; 4];
            if self.hw_supports_v16() {
                if let Some(dev) = self.live_device() {
                    let _ = dev.set_v16_fx_ext_p(None, block as u8, [0; 4]);
                }
            }
            self.reset_fx_out_vol_on_category_change(block);
        }
    }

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
        if target_cat_block == FX_FILTER
            && sub_model == pod_midi::tonex::FXFLT_RINGMOD
            && !self.supports_ring_mod()
        {
            return Err((
                "Ring Modulator requires newer firmware".into(),
                "Ring Modulator requires OpenRig firmware v1.4.22+ on the pedal.\n\nUpdate firmware from the Firmware window to paste this block.".into(),
            ));
        }
        if target_cat_block == FX_GATE
            && sub_model == pod_midi::tonex::FXGATE_SOFT
            && !self.soft_gate_supported()
        {
            return Err((
                "Soft Gate requires newer firmware".into(),
                "Soft Gate requires OpenRig firmware v1.4.34+ on the pedal.\n\nUpdate firmware from the Firmware window to paste this block.".into(),
            ));
        }
        let needs_stereo_fw = (target_cat_block == FX_MOD
            && sub_model >= pod_midi::tonex::FXMOD_MODERN_STEREO)
            || (target_cat_block == FX_DYNEQ && sub_model == pod_midi::tonex::FXEXT_DOUBLER);
        if needs_stereo_fw && !self.supports_stereo_expanders() {
            return Err((
                "Stereo effect requires newer firmware".into(),
                "Stereo Expanders and Attack Doubler require OpenRig firmware v1.4.18+ on the pedal.\n\nUpdate firmware from the Firmware window to paste this block.".into(),
            ));
        }

        let prev_model = self.fx[block].model;
        let encoded = fx_encode_model(block, target_cat_block, sub_model);
        self.fx[block].enabled = enabled;
        self.fx[block].model = encoded;
        self.clear_v16_extras_on_category_change(block, prev_model, encoded);
        self.fx[block].p = params;
        if block == FX_EQ && target_cat_block == FX_EQ {
            self.bass = params[0];
            self.mid = params[1];
            self.treble = params[2];
        }
        if let Some(dev) = self.live_device() {
            let _ = dev.set_fx_enable(block as u8, enabled);
            let _ = dev.set_fx_model(block as u8, encoded);
            for (pidx, &val) in params.iter().enumerate() {
                let _ = dev.set_fx_param(block as u8, pidx as u8, val & 0x7F);
            }
        }

        Ok(format!("Changed block to {}", block_category_title(target_cat_block)))
    }

    fn apply_ext_fs_to_all_presets(&mut self) {
        let ext = self.v16_extras.pedal_fs.sanitized().ext_switches;
        self.v16_extras.pedal_fs.ext_switches = ext;
        let sl_idx = self.active_setlist;
        let active_slot = self.active_slot as usize;
        let mut updated = 0usize;
        if let Some(sl) = self.setlists.get_mut(sl_idx) {
            for (i, p) in sl.slots.iter_mut().enumerate() {
                if preset_holds_something(p) || i == active_slot {
                    p.v16_extras.pedal_fs.ext_switches = ext;
                    updated += 1;
                }
            }
        }
        if let Some(b) = self.baseline.as_mut() {
            b.v16_extras.pedal_fs.ext_switches = ext;
        }
        for draft in self.unsaved_drafts.iter_mut().flatten() {
            draft.v16_extras.pedal_fs.ext_switches = ext;
        }
        for stored in self.pedal_stored.iter_mut().flatten() {
            stored.v16_extras.pedal_fs.ext_switches = ext;
        }
        self.save_bank();

        let mut pushed_to_pedal = false;
        let flush_persist = self.supports_flush_persist();
        if self.is_active_setlist_on_pedal() && self.pedal_fw().pedal_fs_toggle_stomp() {
            let ext_pairs = [(ext[0].act, ext[0].arg), (ext[1].act, ext[1].arg)];
            if let Some(dev) = self.device.as_mut() {
                if dev.set_all_ext_fs(&ext_pairs).is_ok() {
                    if flush_persist {
                        let _ = dev.flush_persist();
                    }
                    pushed_to_pedal = true;
                }
            }
            if pushed_to_pedal {
                self.arm_readback_suppression(500);
            }
        }
        let persist_note = if pushed_to_pedal {
            match self.fw_from_flash {
                Some(false) => self.ram_persist_note(),
                Some(true) if flush_persist => STORING_NOTE,
                _ => "",
            }
        } else {
            ""
        };
        self.status = Some(format!(
            "Applied EXT CONTROL switches to {updated} preset(s){persist_note}"
        ));
    }

    fn set_di_reamp(&mut self, playing: bool) {
        let want_reamp = playing || self.audio.input_send_enabled;
        if let Some(dev) = self.device.as_mut() {
            let _ = dev.set_param(CC_USB_REAMP, if want_reamp { 127 } else { 0 });
        }
    }

    fn route_di_input(&mut self, input: crate::di_looper::DiInput) {
        if input == crate::di_looper::DiInput::SplitRight {
            if self.di_pre_rec_route.is_none() {
                self.di_pre_rec_route = Some(self.route_mode);
                self.route_mode = 1;
                self.push_route_live();
            }
        } else {
            self.restore_di_route();
        }
        self.di_looper.confirm_input(input);
    }

    fn restore_di_route(&mut self) {
        if let Some(restore) = self.di_pre_rec_route.take() {
            self.route_mode = restore;
            self.push_route_live();
        }
    }

    fn finish_di_record_routing(&mut self, start_playing: bool) {
        self.restore_di_route();
        self.set_di_reamp(start_playing);
    }

    /// Carries on with a file the user picked in a dialog an intent asked for (see
    /// [`crate::file_requests`]).
    fn file_picked(&mut self, picked: PickedFile) {
        let pedal = self.pedal_name();
        match picked {
            PickedFile::ExportPreset { slot, path } => {
                let preset = self.preset_for_export(slot);
                let written = crate::tonex_bundle::export_preset(&path, preset)
                    .map_err(|e| e.to_string())
                    .and_then(|n| crate::file_requests::finish_save(&path).map(|()| n));
                match written {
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
            PickedFile::ImportPreset { slot, path } => {
                let s = self.clamp_slot(slot);
                match crate::tonex_bundle::import_bundle(&path) {
                    Ok((crate::tonex_bundle::BundlePayload::Preset { preset }, n)) => {
                        let name = preset.name.clone();
                        self.presets_mut()[s as usize] = preset;
                        self.unsaved_drafts[s as usize] = None;
                        self.save_bank();
                        if self.device.is_some() {
                            let _ = self.push_preset_to_hw(s, true);
                            if s == self.active_slot {
                                let has_sc = self.has_scenes_fw();
                                if let Some(dev) = self.device.as_mut() {
                                    let _ = dev.select_slot(s);
                                    let _ = dev.ping();
                                    let _ = dev.request_fx_state();
                                    if has_sc {
                                        let _ = dev.get_scenes_meta(Some(s));
                                    }
                                }
                                self.baseline = None;
                                self.pending_jump_scene = None;
                                self.scenes_hydrated_slot = None;
                            }
                        }
                        self.error = None;
                        self.status = Some(format!(
                            "Imported preset \"{name}\" into Slot {:02} ({n} asset(s) unpacked)",
                            s + 1
                        ));
                    }
                    Ok(_) => self.error = Some("That file is a Setlist or Backup, not a single Preset — use Share/Backup -> Import instead.".into()),
                    Err(e) => self.error = Some(format!("Import preset failed: {e:#}")),
                }
            }
            PickedFile::ExportSetlist(path) => {
                let sl = self.setlist_for_export();
                let written = crate::tonex_bundle::export_setlist(&path, sl)
                    .map_err(|e| e.to_string())
                    .and_then(|n| crate::file_requests::finish_save(&path).map(|()| n));
                match written {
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
            PickedFile::ImportSetlist(path) => {
                match crate::tonex_bundle::import_bundle(&path) {
                    Ok((crate::tonex_bundle::BundlePayload::Setlist { mut setlist }, n)) => {
                        if setlist.slots.len() < LEGACY_NUM_SLOTS {
                            setlist.slots.resize_with(LEGACY_NUM_SLOTS, TonexPreset::default);
                        }
                        if setlist.slots.len() > MAX_NUM_SLOTS {
                            setlist.slots.truncate(MAX_NUM_SLOTS);
                        }
                        let name = setlist.name.clone();
                        self.setlists.push(setlist);
                        let new_idx = self.setlists.len() - 1;
                        self.switch_setlist_to(new_idx, Some(0));
                        self.error = None;
                        self.status = Some(format!(
                            "Imported setlist \"{name}\" ({n} asset(s) unpacked) - click \"Push to Pedal\" to load onto {pedal}"
                        ));
                    }
                    Ok(_) => self.error = Some("That file is not a Setlist bundle (try Import Preset or Import Full Backup).".into()),
                    Err(e) => self.error = Some(format!("Import setlist failed: {e:#}")),
                }
            }
            PickedFile::ExportFullBackup(path) => {
                let payload = self.build_full_backup_payload(true);
                let written = crate::tonex_bundle::export_full_backup(&path, payload)
                    .map_err(|e| e.to_string())
                    .and_then(|n| crate::file_requests::finish_save(&path).map(|()| n));
                match written {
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
            PickedFile::ImportFullBackup(path) => self.ask_restore_backup(&path),
            PickedFile::Capture { slot, nam_unit, path } => {
                let path_str = path.to_string_lossy().into_owned();
                self.upload_file_unit(slot, nam_unit, &path_str);
            }
            PickedFile::Ir { slot, cab_unit, path } => {
                let path_str = path.to_string_lossy().into_owned();
                self.request_ir_load(slot, cab_unit, path_str);
            }
            PickedFile::Ac200Ir { ac_slot, assign_to_slot, path } => {
                let path_str = path.to_string_lossy().into_owned();
                self.upload_ac200_ir_file(ac_slot, &path_str, assign_to_slot);
            }
        }
    }

    /// `slot`'s preset as an export carries it: the live edits too when it is the active one.
    fn preset_for_export(&self, slot: u8) -> TonexPreset {
        self.live_preset(self.clamp_slot(slot))
    }

    /// The active setlist as an export carries it: the live edits of the active preset too.
    fn setlist_for_export(&self) -> TonexSetlist {
        let mut sl = self.setlists[self.active_setlist].clone();
        let a = self.active_slot as usize;
        if let Some(p) = sl.slots.get_mut(a) {
            *p = self.live_preset(self.active_slot);
        }
        sl
    }

    pub fn upload_file_unit(&mut self, slot: u8, nam_unit: u8, path_str: &str) -> bool {
        let slot = self.clamp_slot(slot);
        let ok = self.upload_file_unit_ex(slot, nam_unit, path_str, CaptureLoad::Picked);
        // A load into another slot makes the pedal play that one; into the active one it's an
        // edit, measured against the same saved preset as before.
        if ok && slot != self.active_slot {
            self.active_slot = slot;
            self.selected_slot = slot;
            self.baseline = None;
            self.pending_jump_scene = None;
            self.scenes_hydrated_slot = None;
        }
        ok
    }

    pub fn upload_file_unit_ex(&mut self, slot: u8, nam_unit: u8, path_str: &str, load: CaptureLoad) -> bool {
        let silent = load != CaptureLoad::Picked;
        let pedal = self.pedal_name();
        let slot = self.clamp_slot(slot);
        if self.refuses_load(slot) {
            return false;
        }
        let unit = nam_unit & 1;
        let path = Path::new(path_str);
        match tonex::extract_a2lite_with_meta(path) {
            Ok(extracted) => {
                let name = extracted.name;
                let weights = extracted.weights;
                let blk = if unit == 0 { FX_NAM1 } else { FX_NAM2 };

                // Only apply metadata calibration & auto-enable when the user EXPLICITLY loads a new
                // capture (!silent). During silent background sync (startup / Push Setlist / Swap),
                // NEVER mutate the user's saved block enabled/bypassed state or custom Block Level!
                let cal_fw = self.nam_cal_supported();
                let preset_auto = self.presets()[slot as usize]
                    .auto_level_nam
                    .unwrap_or(self.auto_level_nam);
                let mut meta_parts: Vec<String> = Vec::new();
                let mut matched_lvl_cc: Option<u8> = None;
                let mut updated_nam_cal: Option<TonexNamCalCfg> = None;
                if let Some(lufs) = extracted.loudness_db {
                    meta_parts.push(format!("Loudness {lufs:.1} dB"));
                    if !silent && preset_auto && !cal_fw {
                        // Legacy firmware fallback: write clamped gain into manual Level knob.
                        let (cc, applied_db) = tonex::nam_level_cc_for_db((-18.0 - lufs).clamp(-9.0, 9.0));
                        matched_lvl_cc = Some(cc);
                        meta_parts.push(format!("Auto-Match {applied_db:+.1} dB"));
                    }
                }
                if let Some(in_dbu) = extracted.input_level_dbu {
                    meta_parts.push(format!("In {in_dbu:+.1} dBu"));
                }
                if let Some(out_dbu) = extracted.output_level_dbu {
                    meta_parts.push(format!("Out {out_dbu:+.1} dBu"));
                }
                if let Some(sr) = extracted.sample_rate.filter(|sr| (sr - 48_000.0).abs() > 0.5) {
                    // The pedal runs NAM at 48 kHz: a capture trained at another rate plays shifted in tone.
                    meta_parts.push(format!("Trained at {:.1} kHz, pedal runs 48 kHz", sr / 1000.0));
                }
                let meta_note = meta_parts.join(" · ");

                let (final_name, g, b, m, t, v, c, lvl) = if silent {
                    let p = &self.presets()[slot as usize];
                    let nm = if unit == 0 {
                        if self.pedal_session.names_supported() && !name.trim().is_empty() {
                            name.clone()
                        } else if !p.nam1_name.trim().is_empty() {
                            p.nam1_name.clone()
                        } else if p.name.trim().is_empty() {
                            name.clone()
                        } else {
                            p.name.clone()
                        }
                    } else if p.nam2_name.trim().is_empty() {
                        name.clone()
                    } else {
                        p.nam2_name.clone()
                    };
                    (nm, p.gain, p.bass, p.mid, p.treble, p.volume, p.color_idx, None)
                } else {
                    self.nam_history.record(path_str);
                    let live_active = slot == self.active_slot;
                    let supports_names = self.pedal_session.names_supported();
                    let u_idx = unit as usize;
                    let level_ref = self.level_ref();
                    let mut cal = if live_active { self.nam_cal } else { self.presets()[slot as usize].nam_cal };
                    if cal_fw {
                        let cu = &mut cal.units[u_idx];
                        if preset_auto && cu.out_mode == TonexNamOutMode::Raw && extracted.loudness_db.is_some() {
                            cu.out_mode = TonexNamOutMode::Normalized;
                        }
                        // Input Cal follows the capture loaded (Gear Forum, v1.5.12): on when it
                        // carries its input level (input_level_dbu), off when it has none (it
                        // would do nothing). Still a switch: turn it off after loading.
                        cu.in_cal_on = extracted.input_level_dbu.is_some();
                        cu.in_db10 = if cu.in_cal_on {
                            extracted.input_level_dbu.map(|d| tonex::nam_in_cal_db10(level_ref, d)).unwrap_or(0)
                        } else {
                            0
                        };
                        cu.out_db10 = match cu.out_mode {
                            TonexNamOutMode::Raw => 0,
                            TonexNamOutMode::Normalized => extracted.loudness_db.map(tonex::nam_out_norm_db10).unwrap_or(0),
                            TonexNamOutMode::Calibrated => extracted.output_level_dbu.map(|d| tonex::nam_out_cal_db10(level_ref, d)).unwrap_or(0),
                        };
                        if live_active {
                            self.nam_cal = cal;
                        }
                        updated_nam_cal = Some(cal);
                    }
                    let asset = NamAsset {
                        path: Some(path_str.to_string()),
                        name: name.clone(),
                        meta_note: meta_note.clone(),
                        loudness_db: extracted.loudness_db,
                        input_dbu: extracted.input_level_dbu,
                        output_dbu: extracted.output_level_dbu,
                        saved_enabled: true,
                    };
                    let p = &mut self.presets_mut()[slot as usize];
                    // A display name is stored when it's set (the pedal names the preset at once too).
                    if unit == 0 && (p.name.trim().is_empty() || p.name == "Factory A2-Lite") {
                        p.name = name.clone();
                    }
                    let final_name = if unit == 0 && !supports_names { p.name.clone() } else { name.clone() };
                    if live_active {
                        // An edit of the preset that's playing: Save keeps it, Reset loads the saved one.
                        self.live_nam[unit as usize] = asset;
                        if let Some(cc) = matched_lvl_cc {
                            self.fx[blk].p[1] = cc;
                        }
                        self.fx[blk].enabled = true;
                    } else {
                        p.set_nam_asset(unit, &asset);
                        if let Some(cal) = updated_nam_cal {
                            p.nam_cal = cal;
                        }
                        if let Some(cc) = matched_lvl_cc {
                            p.fx[blk].p[1] = cc;
                        }
                    }
                    // The active/saved block's Level goes with the commit so Auto-Match applies live (#14).
                    let lvl_cc = if live_active { self.fx[blk].p[1] } else { self.presets()[slot as usize].fx[blk].p[1] };
                    let model = if live_active { self.fx[blk].model } else { self.presets()[slot as usize].fx[blk].model };
                    let lvl = (model == 0).then_some(lvl_cc);
                    let p = &self.presets()[slot as usize];
                    let vals = (final_name, p.gain, p.bass, p.mid, p.treble, p.volume, p.color_idx, lvl);
                    if !live_active {
                        self.save_bank();
                    }
                    vals
                };

                if let Some(dev) = self.device.as_mut() {
                    match dev.upload_capture_unit_ex(slot, unit, &final_name, &weights, g, b, m, t, v, c, lvl, load == CaptureLoad::Stored) {
                        Ok(()) => {
                            if unit == 0 {
                                // The pedal took the upload name as the preset's display name.
                                self.pedal_session.on_capture_uploaded(slot, &final_name);
                            }
                            if !silent {
                                if let Some(cc) = matched_lvl_cc {
                                    self.fx[blk].p[1] = cc;
                                    let _ = dev.set_fx_param(blk as u8, 1, cc);
                                }
                                if let Some(cal) = updated_nam_cal {
                                    let target = (slot != self.active_slot).then_some(slot);
                                    let _ = dev.set_nam_cal_opt(target, &cal);
                                }
                                let tag = if unit == 0 { "NAM 1" } else { "NAM 2" };
                                let extra = if meta_note.is_empty() { String::new() } else { format!(" ({meta_note})") };
                                self.status = Some(format!("Loaded \"{final_name}\" into Slot {} {tag}{extra}", slot + 1));
                            }
                            self.error = None;
                            if unit == 0 && self.is_active_setlist_on_pedal() {
                                self.sync_pedal_name(slot);
                            }
                            true
                        }
                        Err(e) => {
                            self.error = Some(format!("Upload failed: {e}"));
                            false
                        }
                    }
                } else {
                    self.error = Some(format!("{pedal} is not connected over USB MIDI"));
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
    /// What the pedal's DSP would read for the chain on screen, worked out without the pedal
    /// (`pod_midi::tonex_cpu`): shown in the top bar while offline.
    pub fn cpu_estimate(&self) -> pod_midi::tonex_cpu::CpuEstimate {
        let has = |path: &Option<String>| path.as_deref().is_some_and(|s| !s.is_empty());
        let nam = &self.live_nam;
        let ac200 = self.cab1_ac200_slot(self.active_slot).is_some();
        pod_midi::tonex_cpu::estimate_with_cab1(
            &self.fx,
            [has(&nam[0].path), has(&nam[1].path)],
            self.cab1_long_2048(self.active_slot),
            ac200,
        )
    }

    pub fn cab1_ac200_slot(&self, slot: u8) -> Option<u8> {
        let slot = self.clamp_slot(slot) as usize;
        let is_active = slot == self.active_slot as usize;
        let cab1_model = if is_active { self.fx[FX_CAB1].model } else { self.presets()[slot].fx[FX_CAB1].model };
        let ac = if is_active { self.live_cab1_ac200_slot } else { self.presets()[slot].cab1_ac200_slot };
        if cab1_model == 0 { ac } else { None }
    }

    fn cab1_long_2048(&self, slot: u8) -> bool {
        let slot = self.clamp_slot(slot) as usize;
        let is_active = slot == self.active_slot as usize;
        let cab1_model = if is_active { self.fx[FX_CAB1].model } else { self.presets()[slot].fx[FX_CAB1].model };
        let long = if is_active { self.live_cab1_ir_long } else { self.presets()[slot].cab1_ir_long };
        long && cab1_model == 0 && self.cab1_ac200_slot(slot as u8).is_none()
    }

    pub fn cab1_long(&self, slot: u8) -> bool {
        self.cab1_long_2048(slot) || self.cab1_ac200_slot(slot).is_some()
    }

    fn upload_ac200_ir_file(&mut self, ac_slot: u8, path_str: &str, assign_to_slot: Option<u8>) {
        let ac = (ac_slot as usize).min(tonex::CAB_AC200_SLOTS - 1) as u8;
        let (name, pcm, scale) = match tonex::extract_wav_ir_200ms(Path::new(path_str)) {
            Ok(v) => v,
            Err(e) => {
                self.error = Some(format!("200 ms Acoustic IR load failed: {e}"));
                return;
            }
        };
        self.ir_history.record(path_str);
        if let Some(dev) = self.device.as_mut() {
            if let Err(e) = dev.upload_ac200_slot(ac, &name, &pcm, scale) {
                self.error = Some(format!("200 ms Acoustic IR upload failed: {e}"));
                return;
            }
        }
        self.ac200_slots[ac as usize] = Some(name.clone());
        if let Some(slot) = assign_to_slot {
            let _ = self.assign_ac200_ir(slot, Some(ac));
        } else if self.device.is_none() {
            self.status = Some(format!("Loaded \"{name}\" into 200 ms Acoustic IR Slot {} (offline)", ac + 1));
        }
    }

    fn assign_ac200_ir(&mut self, slot: u8, ac_slot: Option<u8>) -> bool {
        let slot = self.clamp_slot(slot);
        if self.refuses_load(slot) {
            return false;
        }
        if let Some(ac) = ac_slot {
            if (ac as usize) >= tonex::CAB_AC200_SLOTS || self.ac200_slots[ac as usize].is_none() {
                self.error = Some(format!("200 ms Acoustic IR Slot {} is empty - load a .wav first.", ac + 1));
                return false;
            }
        }
        let ac_name = ac_slot
            .and_then(|ac| self.ac200_slots[ac as usize].clone())
            .unwrap_or_default();
        if slot == self.active_slot {
            self.live_cab1_ac200_slot = ac_slot;
            self.live_cab1_ir_long = false;
            if let Some(ac) = ac_slot {
                self.live_cab_ir[0] = None;
                self.live_cab_ir_name[0] = ac_name.clone();
                self.cab1_ir_ready = true;
                self.fx[FX_CAB1].model = 0;
                self.fx[FX_CAB1].enabled = true;
                self.fx[FX_CAB2].enabled = false;
                self.status = Some(format!("Cab 1 assigned to 200 ms Acoustic IR Slot {} ({ac_name})", ac + 1));
            } else {
                self.cab1_ir_ready = false;
                if self.fx[FX_CAB1].model == 0 {
                    self.fx[FX_CAB1].model = 1;
                }
            }
        } else if let Some(p) = self.presets_mut().get_mut(slot as usize) {
            p.cab1_ac200_slot = ac_slot;
            p.cab1_ir_long = false;
            if ac_slot.is_some() {
                p.cab1_ir_path = None;
                p.cab1_ir_name = ac_name;
                p.fx[FX_CAB1].model = 0;
                p.fx[FX_CAB1].enabled = true;
                p.fx[FX_CAB2].enabled = false;
            }
            self.save_bank();
        }
        if let Some(dev) = self.device.as_mut() {
            if let Err(e) = dev.assign_ac200_to_slot(slot, ac_slot, false) {
                self.error = Some(format!("Assign 200 ms Acoustic IR failed: {e}"));
                return false;
            }
        }
        true
    }

    fn cab2_enabled(&self, slot: u8) -> bool {
        let slot = self.clamp_slot(slot) as usize;
        if slot == self.active_slot as usize { self.fx[FX_CAB2].enabled } else { self.presets()[slot].fx[FX_CAB2].enabled }
    }

    /// Loading an IR picked by the user: loads it, or asks first when a long IR is involved.
    fn request_ir_load(&mut self, slot: u8, cab_unit: u8, path: String) {
        let (slot, unit) = (self.clamp_slot(slot), cab_unit & 1);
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
                if self.cab1_ac200_slot(slot).is_some() {
                    // Cab 1 holds a 200 ms Acoustic IR slot: unassign it from Cab 1 so Cab 2's memory is free.
                    self.apply(TonexIntent::ClearIr { slot, cab_unit: 0 });
                } else {
                    // Re-load Cab 1's live IR at 1024 samples (with its fade-out), which frees Cab 2's memory.
                    let Some(path1) = self.file_in(slot as usize, 0, true).map(str::to_string) else {
                        self.error = Some("Cannot shorten Cab 1 IR: no Cab 1 IR file is loaded.".into());
                        return;
                    };
                    let Some(ir1) = read(self, &path1) else {
                        return;
                    };
                    let ok = self.load_ir(slot, 0, &path1, &ir1, false, false);
                    if !ok && self.device.is_some() {
                        return;
                    }
                }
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
        let slot = self.clamp_slot(slot);
        let long_wanted = self.presets()[slot as usize].cab1_ir_long;
        self.upload_ir_file_with_len(slot, cab_unit, path_str, long_wanted, silent)
    }

    /// Re-sends an IR file to the pedal with an explicit `long_wanted` length (used by draft
    /// replay so unsaved length changes are preserved without reading the saved preset).
    pub fn upload_ir_file_with_len(
        &mut self,
        slot: u8,
        cab_unit: u8,
        path_str: &str,
        long_wanted: bool,
        silent: bool,
    ) -> bool {
        let (slot, unit) = (self.clamp_slot(slot), cab_unit & 1);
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
        if self.refuses_load(slot) {
            return false;
        }
        let pedal = self.pedal_name();
        let long = long && unit == 0 && ir.long.is_some();
        let blk = if unit == 0 { FX_CAB1 } else { FX_CAB2 };
        let name = ir.name.clone();
        if !silent {
            self.ir_history.record(path_str);
            if slot == self.active_slot {
                // Stage on live state only so loading a custom IR marks the preset dirty instead
                // of silently saving to disk before the user clicks Save.
                self.live_cab_ir[unit as usize] = Some(path_str.to_string());
                self.live_cab_ir_name[unit as usize] = name.clone();
                if unit == 0 {
                    self.live_cab1_ir_long = long;
                    self.live_cab1_ac200_slot = None;
                } else {
                    self.live_cab1_ir_long = false;
                }
                let dual_cab1_mix = unit == 1 && self.cab_mics[0].dual_ir_mix();
                if !dual_cab1_mix {
                    self.fx[blk].model = 0; // Custom .wav IR
                    self.fx[blk].enabled = true;
                }
                if long {
                    self.fx[FX_CAB2].enabled = false;
                }
            } else {
                let p = &mut self.presets_mut()[slot as usize];
                if unit == 0 {
                    p.cab1_ir_path = Some(path_str.to_string());
                    p.cab1_ir_name = name.clone();
                    p.cab1_ir_long = long;
                    p.cab1_ac200_slot = None;
                } else {
                    p.cab2_ir_path = Some(path_str.to_string());
                    p.cab2_ir_name = name.clone();
                    p.cab1_ir_long = false; // its slot held the long IR's second half
                }
                p.fx[blk].model = 0;
                p.fx[blk].enabled = true;
                if long {
                    p.fx[FX_CAB2].enabled = false;
                }
                self.save_bank();
            }
        }
        let Some(dev) = self.device.as_mut() else {
            self.error = Some(format!("{pedal} is not connected over USB MIDI"));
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

    /// Saves the USB audio setting on the pedal. The pedal answers, stays on the bus for 1.5 s,
    /// then leaves it and comes back as the other device (fw main.c `usb_reattach_tick`). The app
    /// closes its MIDI ports as soon as the answer arrives, while the pedal is still there: WinMM
    /// MIDI that is open (or closing) when the pedal vanishes and reappears under the same name
    /// wedges this process's MIDI until restart. It reconnects once the pedal is back, and the
    /// audio router reopens its streams on the new device the way it does after a replug.
    fn set_usb_audio_mode(&mut self, mode: tonex::UsbAudioMode) {
        let pedal = self.pedal_name();
        let same = self.usb_audio.is_some_and(|r| r.mode == mode);
        if same || self.is_ble_transport() || !self.pedal_fw().usb_audio_modes() {
            return;
        }
        let Some(dev) = self.device.take() else { return };
        // Close MIDI IN first, transmit 0x51, then close MIDI OUT off the UI thread while the pedal
        // is still online (pedal waits 1.5 s before USB detach) so Windows WinMM never deadlocks.
        dev.set_usb_audio_mode_and_close(mode);
        self.status = Some(match mode {
            tonex::UsbAudioMode::Uac2 => format!(
                "{USB_SWITCH_STATUS} 24-bit USB audio: it reconnects in a few seconds. If your DAW goes silent, pick {pedal} again in its audio settings"
            ),
            tonex::UsbAudioMode::Uac1 => format!(
                "{USB_SWITCH_STATUS} 16-bit compatibility USB audio: it reconnects in a few seconds. If your DAW goes silent, pick {pedal} again in its audio settings"
            ),
        });
        self.handle_disconnect();
        self.probe_paused_until = Some(Instant::now() + Duration::from_millis(3500));
        self.last_probe = Instant::now();
        self.usb_probe_completed = false;
    }

    /// An EQ panel showing `block` live is on screen: the pedal is asked for its spectrum while
    /// this keeps being called (every frame it draws).
    pub fn want_spectrum(&self, block: u8) {
        self.spectrum_wanted.set(Some((block, Instant::now())));
    }

    /// Clears the spectrum demand so `pump_spectrum` sends the stop command on the next frame.
    pub fn clear_spectrum_want(&self) {
        self.spectrum_wanted.set(None);
    }

    /// The newest spectrum frame of `block`, for the EQ panel; `None` until one came.
    pub fn spectrum_feed(&self, block: u8) -> Option<SpectrumFeed<'_>> {
        (self.spectrum_of == Some(block) && self.spectrum_seq > 0).then_some(SpectrumFeed { frame: &self.spectrum, seq: self.spectrum_seq })
    }

    /// Keeps the pedal's spectrum going while a panel wants it (renewed every second: the pedal
    /// stops by itself 3 s after the last request), and stops it when none does.
    fn pump_spectrum(&mut self, now: Instant) {
        let show_on = openrig_core::views::eq_spectrum::show(&self.ctx)
            != openrig_core::views::eq_spectrum::SpectrumShow::Off;
        let want = (show_on && !openrig_core::ui_prefs::live_meters_paused(&self.ctx))
            .then(|| {
                self.spectrum_wanted
                    .get()
                    .filter(|(_, t)| now.saturating_duration_since(*t) < Duration::from_millis(400))
                    .map(|(b, _)| b)
                    .filter(|_| self.pedal_fw().spectrum())
            })
            .flatten();
        let renew = match (want, self.spectrum_asked) {
            (Some(b), Some((asked, t))) => b != asked || now.saturating_duration_since(t) >= Duration::from_secs(1),
            (Some(_), None) | (None, Some(_)) => true,
            (None, None) => false,
        };
        if !renew {
            return;
        }
        if let Some(dev) = self.device.as_mut() {
            let _ = dev.request_spectrum(want);
        }
        if want != self.spectrum_asked.map(|(b, _)| b) {
            self.spectrum_of = None; // a new block (or none): the old frame is not its
        }
        self.spectrum_asked = want.map(|b| (b, now));
    }

    fn handle_disconnect(&mut self) {
        let pedal = self.pedal_name();
        // Unplugging drops transient in-session drafts so the app and a separately reconnected
        // pedal always fall back cleanly to their actual saved presets.
        self.reset_type_mem_link();
        self.device = None;
        self.scene_rx_parts.clear();
        self.pending_jump_scene = None;
        self.scenes_hydrated_slot = None;
        self.restore_di_route();
        self.spectrum_asked = None;
        self.spectrum_of = None;
        self.clear_fw_status();
        self.draft_replayed_slot = None;
        self.suppress_hw_readback_until = None;
        self.unsaved_drafts = vec![None; MAX_NUM_SLOTS];
        self.setlist_drafts.clear();
        self.undo = (0..MAX_NUM_SLOTS).map(|_| UndoHistory::default()).collect();
        self.push_setlist_prompt = None;
        self.autosave = None;
        self.autosave_reading = [0; 10];
        self.autosave_taken.clear();
        self.pedal_pull = None;
        if let Some(job) = self.pedal_pull_job.take() {
            job.cancel();
        }
        self.replay_events.clear();
        self.pending_pull_midi = false;
        self.pedal_stored = vec![None; MAX_NUM_SLOTS];
        self.pending_save_restore = None;
        let base = self.preset_snapshot(self.active_slot);
        self.set_from_snapshot(&base);
        self.baseline = Some(base);
        self.pending_mic_send = [None, None];
        self.pending_eq_send = None;
        self.hw_in_peak = 0.0;
        self.hw_out_peak = 0.0;
        self.hw_block_peaks = [0.0; FX_NUM_BLOCKS];
        self.has_block_peaks = false;
        self.looper_peaks = [0.0; 3];
        if self.di_looper.snapshot().mode != crate::di_looper::LooperMode::Idle {
            self.di_looper.stop();
        }
        if let Some(job) = self.backup_job.as_ref() {
            job.cancel();
        }
        if let Some(job) = self.flash_op_job.as_ref() {
            job.cancel();
        }
        // A USB audio switch (`set_usb_audio_mode`) already says the pedal is reconnecting.
        if !self.status.as_deref().is_some_and(|s| s.starts_with(USB_SWITCH_STATUS)) {
            self.status = Some(format!("{pedal} disconnected — waiting to reconnect…"));
        }
    }

    fn apply_save_ack(&mut self, slot: u8, ok: bool) {
        let restore = if self
            .pending_save_restore
            .as_ref()
            .is_some_and(|(s, _, _)| *s == slot)
        {
            self.pending_save_restore.take()
        } else {
            None
        };
        if ok {
            self.status = Some(format!("Saved preset & FX chain to slot {}", slot + 1));
            return;
        }
        if let Some((s, prev_baseline, prev_stored)) = restore {
            if let Some(cell) = self.pedal_stored.get_mut(s as usize) {
                *cell = prev_stored;
            }
            if s == self.active_slot {
                self.baseline = prev_baseline;
            }
        } else if slot == self.active_slot {
            self.baseline = None;
        }
        self.status = None;
        self.error = Some(format!(
            "Pedal could not write slot {} to flash; edits remain unsaved",
            slot + 1
        ));
    }

    fn serialize_bank(&self) -> Result<Vec<u8>, String> {
        let (pedal_setlist, pedal_setlist_replaced) = self.pedal_setlist.to_persisted();
        let bank = PresetBank {
            slots: Vec::new(),
            setlists: self.setlists.clone(),
            active_setlist: self.active_setlist,
            pedal_setlist,
            pedal_setlist_replaced,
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
            stomp_hold_action: self.stomp_hold_action,
            stomp_lock_mask: self.stomp_lock_mask,
            tuner_mute: self.tuner_mute,
            auto_level_nam: self.auto_level_nam,
            artist_setlist_seeded: true,
            global_knobs: self.global_knobs,
            nam_history: self.nam_history.clone(),
            ir_history: self.ir_history.clone(),
        };
        serde_json::to_string_pretty(&bank)
            .map(String::into_bytes)
            .map_err(|e| format!("Could not serialize bank: {e}"))
    }

    fn save_bank(&self) {
        if self.keep_bank_files {
            return;
        }
        match self.serialize_bank() {
            Ok(bytes) => self.bank_writer.write(&self.bank_path, bytes),
            Err(e) => self.bank_writer.record_error(e),
        }
    }

    /// Synchronously persists the bank so callers (e.g. autosave ack) only proceed once written.
    fn save_bank_now(&self) -> Result<(), String> {
        if self.keep_bank_files {
            return Err("persistence disabled (keep_bank_files)".into());
        }
        self.bank_writer.flush();
        let bytes = self.serialize_bank()?;
        write_bank_file(&self.bank_path, &bytes)
    }
}

/// Writes the bank on a thread of its own, so a slow disk never holds up the window: the newest
/// bank wins, each write after a copy of the one before (`.json.bak`). `flush` waits for it
/// (closing, bounded to 400 ms).
#[derive(Default)]
struct BankWriter {
    thread: std::sync::Mutex<Option<BankThread>>,
    last_error: Arc<std::sync::Mutex<Option<String>>>,
}

/// The writer thread: where to send each bank (path, bytes), a completion signal, and its handle.
type BankThread = (
    std::sync::mpsc::Sender<(PathBuf, Vec<u8>)>,
    std::sync::mpsc::Receiver<()>,
    std::thread::JoinHandle<()>,
);

impl BankWriter {
    fn record_error(&self, err: String) {
        record_bank_error(&self.last_error, err);
    }

    fn take_error(&self) -> Option<String> {
        self.last_error.lock().ok().and_then(|mut e| e.take())
    }

    fn write(&self, path: &Path, bytes: Vec<u8>) {
        let Ok(mut w) = self.thread.lock() else {
            if let Err(err) = write_bank_file(path, &bytes) {
                self.record_error(err);
            }
            return;
        };
        if w.is_none() {
            let (tx, rx) = std::sync::mpsc::channel::<(PathBuf, Vec<u8>)>();
            let (done_tx, done_rx) = std::sync::mpsc::channel::<()>();
            let err_slot = Arc::clone(&self.last_error);
            let spawned = std::thread::Builder::new().name("openrig-bank-writer".into()).spawn(move || {
                while let Ok(mut job) = rx.recv() {
                    while let Ok(newer) = rx.try_recv() {
                        job = newer;
                    }
                    if let Err(err) = write_bank_file(&job.0, &job.1) {
                        record_bank_error(&err_slot, err);
                    }
                }
                let _ = done_tx.send(());
            });
            match spawned {
                Ok(h) => *w = Some((tx, done_rx, h)),
                Err(e) => {
                    eprintln!("openrig-bank-writer: could not spawn writer thread ({e}); writing synchronously");
                    if let Err(err) = write_bank_file(path, &bytes) {
                        self.record_error(err);
                    }
                    return;
                }
            }
        }
        if let Some((tx, _, _)) = w.as_ref() {
            if let Err(e) = tx.send((path.to_path_buf(), bytes)) {
                if let Err(err) = write_bank_file(&e.0 .0, &e.0 .1) {
                    self.record_error(err);
                }
            }
        }
    }

    /// Waits for the queued write (bounded to <= 400 ms so a stalled disk never freezes shutdown).
    fn flush(&self) {
        let taken = self.thread.lock().ok().and_then(|mut w| w.take());
        if let Some((tx, done_rx, h)) = taken {
            drop(tx);
            match done_rx.recv_timeout(Duration::from_millis(400)) {
                Ok(()) => {
                    if h.is_finished() {
                        // Already bounded by the 400 ms recv_timeout above and verified finished.
                        #[allow(clippy::disallowed_methods)]
                        let _ = h.join();
                    }
                }
                Err(e) => {
                    eprintln!("openrig-bank-writer: flush did not finish within 400 ms ({e}); detaching writer thread");
                }
            }
        }
    }
}

fn record_bank_error(slot: &std::sync::Mutex<Option<String>>, err: String) {
    eprintln!("openrig-bank-writer: {err}");
    if let Ok(mut g) = slot.lock() {
        *g = Some(err);
    }
}

fn write_bank_file(path: &Path, bytes: &[u8]) -> Result<(), String> {
    let mut bak_err = None;
    if path.exists() {
        let bak_path = path.with_extension("json.bak");
        match std::fs::read(path) {
            Ok(prev) => {
                if let Err(e) = pod_store::write_atomic(&bak_path, &prev) {
                    bak_err = Some(format!("Could not write bank backup {}: {e}", bak_path.display()));
                }
            }
            Err(e) => {
                bak_err = Some(format!("Could not read bank for backup {}: {e}", path.display()));
            }
        }
    }
    if let Err(e) = pod_store::write_atomic(path, bytes) {
        if let Some(b) = bak_err {
            eprintln!("openrig-bank-writer: {b}");
        }
        return Err(format!("Could not save bank file {}: {e}", path.display()));
    }
    if let Some(err) = bak_err {
        return Err(err);
    }
    Ok(())
}

impl Drop for TonexManager {
    fn drop(&mut self) {
        // The edits still unsaved, for the next start (the pedal keeps playing them).
        self.keep_drafts(true);
        // Always cleanly disengage temporary DI Looper USB Re-Amp & L=Wet/R=Dry recording routing
        // on exit so Windows Speakers audio immediately returns to clean true stereo!
        let di_mode = self.di_looper.snapshot().mode;
        if di_mode != crate::di_looper::LooperMode::Idle {
            self.di_looper.stop();
        }
        if let Some(dev) = self.device.as_mut() {
            if !self.audio.input_send_enabled {
                let _ = dev.set_param(CC_USB_REAMP, 0);
            }
        }
        self.restore_di_route();
        // Last: whatever was saved above is on disk before the app is gone.
        self.bank_writer.flush();
    }
}


/// Connects to this window's pedal ([`crate::window_pedal`]): pedal after pedal
/// ([`TonexMidi::ports_nth`]), each asked who it is with a bare PING before anything else, until
/// one is this window's; only that one hears the editor HELLO. Another window's pedal fails to
/// open on Windows (a MIDI port opens once) or answers with its own chip ID elsewhere, and is
/// closed again having heard only the PING. The events read meanwhile go back with the
/// connection, for the app to handle as usual. Opening and closing ports can block: call off the
/// UI thread.
fn has_telemetry(events: &[TonexEvent]) -> bool {
    events.iter().any(|ev| matches!(ev, TonexEvent::Telemetry(_)))
}

fn connect_own_pedal(
    waker: pod_midi::tonex::Waker,
    editor: &str,
    ble_port: Option<(String, String)>,
) -> Result<(TonexMidi, Vec<TonexEvent>), String> {
    if let Some((key, name)) = ble_port {
        let mut backend = openrig_midi::OsBackend::new(tonex::MIDI_IN_CLIENT);
        let mut ports = TonexMidi::ports_via_key(&mut backend, &key, &key, name.clone(), waker, editor, true)
            .map_err(|e| e.to_string())?;
        let (uid, events) = ports.identify(Duration::from_millis(1200));
        if !has_telemetry(&events) {
            std::thread::spawn(move || drop(ports));
            return Err(format!("No OpenRig pedal answered on Bluetooth MIDI adapter {name}"));
        }
        if let Some(uid) = uid {
            crate::window_pedal::note_primary(uid);
        }
        return Ok((ports.open(), events));
    }
    #[cfg(target_os = "android")]
    {
        TonexMidi::connect(waker, editor).map(|d| (d, Vec::new())).map_err(|e| e.to_string())
    }
    #[cfg(not(target_os = "android"))]
    {
        let mut last_err = None;
        for nth in 0.. {
            let mut ports = match TonexMidi::ports_nth(Arc::clone(&waker), editor, nth) {
                Ok(p) => p,
                Err(e) if e.to_string() == tonex::NO_SUCH_PEDAL => break,
                Err(e) => {
                    last_err = Some(e.to_string());
                    continue;
                }
            };
            let (uid, events) = ports.identify(Duration::from_millis(800));
            if crate::window_pedal::window_accepts(uid) {
                if let Some(uid) = uid {
                    crate::window_pedal::note_primary(uid);
                }
                return Ok((ports.open(), events));
            }
        }
        Err(last_err.unwrap_or_else(|| tonex::NO_SUCH_PEDAL.into()))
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

    #[test]
    fn notes_round_trip_and_old_presets_have_none() {
        let mut p = TonexPreset::default();
        let json = serde_json::to_string(&p).unwrap();
        assert!(!json.contains("notes"), "empty notes aren't written");
        let old: TonexPreset = serde_json::from_str(&json).unwrap();
        assert!(old.notes.is_empty());
        p.notes = "Capo 2 · neck pickup\nSolo after 2nd chorus".into();
        let back: TonexPreset = serde_json::from_str(&serde_json::to_string(&p).unwrap()).unwrap();
        assert_eq!(back.notes, p.notes);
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
        assert_eq!(PedalSetlist::Known(0).adjust_after_delete(0), PedalSetlist::Unknown);
        assert_eq!(PedalSetlist::Known(2).adjust_after_delete(0), PedalSetlist::Known(1));
        assert_eq!(PedalSetlist::Known(1).adjust_after_delete(2), PedalSetlist::Known(1));
        assert_eq!(PedalSetlist::Unknown.adjust_after_delete(0), PedalSetlist::Unknown);
        assert_eq!(PedalSetlist::Replaced.adjust_after_delete(0), PedalSetlist::Replaced);
    }

    #[test]
    fn pedal_setlist_dto_compat_and_lifecycle() {
        let len = 2;
        // Missing fields -> Unknown
        let missing: PresetBank = serde_json::from_str("{}").unwrap();
        let norm_missing = missing.normalize();
        assert_eq!(
            PedalSetlist::from_persisted(norm_missing.pedal_setlist, norm_missing.pedal_setlist_replaced, norm_missing.setlists.len()),
            PedalSetlist::Unknown
        );
        // Conflicting DTO fields (`pedal_setlist` present AND `pedal_setlist_replaced = true`) -> Replaced wins
        let conflict: PresetBank = serde_json::from_str(r#"{"pedal_setlist":0,"pedal_setlist_replaced":true}"#).unwrap();
        let norm_conflict = conflict.normalize();
        assert_eq!(
            PedalSetlist::from_persisted(norm_conflict.pedal_setlist, norm_conflict.pedal_setlist_replaced, len),
            PedalSetlist::Replaced
        );
        // Out-of-range index -> Unknown
        let oor: PresetBank = serde_json::from_str(r#"{"pedal_setlist":99}"#).unwrap();
        let norm_oor = oor.normalize();
        assert_eq!(
            PedalSetlist::from_persisted(norm_oor.pedal_setlist, norm_oor.pedal_setlist_replaced, len),
            PedalSetlist::Unknown
        );

        // Lifecycle: Known -> Replaced -> disconnect/reconnect telemetry does not infer -> DTO roundtrip
        let mut m = TonexManager::new(egui::Context::default());
        m.keep_bank_files = true;
        let mut pack_a = TonexSetlist::empty(crate::starter_pack::SETLIST_NAME);
        pack_a.slots[0].name = "Pack A".into();
        m.commit_starter_pack(pack_a, None);
        let idx = m.active_setlist;
        m.pedal_setlist = PedalSetlist::Known(idx);
        let target = m.starter_pack_target().unwrap();
        let mut pack_b = TonexSetlist::empty(crate::starter_pack::SETLIST_NAME);
        pack_b.slots[0].name = "Pack B".into();
        m.commit_starter_pack(pack_b, Some(&target));
        assert_eq!(m.pedal_setlist, PedalSetlist::Replaced);
        m.handle_disconnect();
        assert_eq!(m.pedal_setlist, PedalSetlist::Replaced);

        // Simulate telemetry matching slot 0 of the replaced setlist: inference must stay blocked.
        let p0 = m.setlists[idx].slots[0].clone();
        m.apply_telemetry(tonex::TonexTelemetry {
            fw_major: 1,
            fw_minor: 3,
            fw_patch: 33,
            active_slot: 0,
            num_slots: NUM_SLOTS as u8,
            valid_mask: 1,
            gain: p0.gain,
            bass: p0.bass,
            mid: p0.mid,
            treble: p0.treble,
            volume: p0.volume,
            color_idx: p0.color_idx,
            route_mode: p0.route_mode,
            bypass: false,
            cpu_pct: 20,
            temp_c: None,
            booted_from_flash: Some(true),
            board: Default::default(),
            board_build: 0,
            board_variant: 0,
            chip_uid: None,
        });
        assert_eq!(m.pedal_setlist, PedalSetlist::Replaced);

        // Pushing with a connected pedal (or demo_connected via push_active_setlist_to_pedal check) restores Known:
        // verify to_persisted roundtrip for Known vs Replaced vs Unknown.
        assert_eq!(PedalSetlist::Known(idx).to_persisted(), (Some(idx), false));
        assert_eq!(PedalSetlist::Replaced.to_persisted(), (None, true));
        assert_eq!(PedalSetlist::Unknown.to_persisted(), (None, false));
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
            temp_c: None,
            fw_major: 1,
            fw_minor: 3,
            fw_patch: 18,
            booted_from_flash: Some(true),
            board: Default::default(),
            board_build: 0,
            board_variant: 0,
            chip_uid: None,
        };
        assert_eq!(infer_pedal_setlist_from_bank(&setlists, &t, &[]), Some(1));

        // Ambiguous when two setlists share identical active slot defaults -> None.
        t.active_slot = 1;
        t.valid_mask = 1 << 1;
        t.gain = 64;
        t.color_idx = 0;
        assert_eq!(infer_pedal_setlist_from_bank(&setlists, &t, &[]), None);
    }

    #[test]
    fn output_modes_follow_the_users_three_preset_example() {
        // Presets 1, 2 on Global (Stereo wet), preset 3 Per preset Stereo dry (tracker #157).
        let mut mgr = TonexManager::new(eframe::egui::Context::default());
        let mut g = OutMode::StereoAmp;
        let own_dry = tonex_out::set_mode(tonex_out::set_own(0, Output::Headphones, true, g), Output::Headphones, OutMode::StereoDry, &mut g);
        for (k, b) in [0u8, 0, own_dry].into_iter().enumerate() {
            mgr.presets_mut()[k].route_mode = b;
        }
        let hp = |m: &TonexManager| m.out_mode(Output::Headphones);
        mgr.apply(TonexIntent::SelectSlot(0));
        mgr.apply(TonexIntent::SetCc { cc: tonex_out::PARAM_OUT_HP, value: OutMode::Off as u8 });
        assert_eq!(hp(&mgr), OutMode::Off);
        mgr.apply(TonexIntent::SelectSlot(1));
        assert_eq!(hp(&mgr), OutMode::Off, "preset 2 follows Global");
        mgr.apply(TonexIntent::SelectSlot(2));
        assert_eq!(hp(&mgr), OutMode::StereoDry, "preset 3 keeps its own");
        mgr.apply(TonexIntent::SetCc { cc: tonex_out::PARAM_OUT_HP, value: OutMode::AmpLeftDryRight as u8 });
        assert_eq!((hp(&mgr), mgr.out_hp_g), (OutMode::AmpLeftDryRight, OutMode::Off), "only preset 3 changes");
        mgr.apply(TonexIntent::SetCc { cc: tonex_out::PARAM_OUT_HP_OWN, value: 0 });
        assert_eq!(hp(&mgr), OutMode::Off, "preset 3 on Global plays Off");
        mgr.apply(TonexIntent::SetCc { cc: tonex_out::PARAM_OUT_HP, value: OutMode::StereoDry as u8 });
        mgr.apply(TonexIntent::SelectSlot(0));
        assert_eq!(hp(&mgr), OutMode::StereoDry, "and from then on it follows");
        assert_eq!(mgr.out_mode(Output::Usb), OutMode::StereoAmp, "USB untouched");
        // Old presets load as before: route 1 (L wet / R dry) stays that on both outputs.
        mgr.presets_mut()[3].route_mode = 1;
        mgr.apply(TonexIntent::SelectSlot(3));
        assert_eq!((hp(&mgr), mgr.out_mode(Output::Usb)), (OutMode::AmpLeftDryRight, OutMode::AmpLeftDryRight));
    }

    #[test]
    fn the_test_riff_is_a_live_switch_that_leaves_the_outputs_alone() {
        let mut mgr = TonexManager::new(eframe::egui::Context::default());
        mgr.apply(TonexIntent::SetCc { cc: CC_ROUTE, value: 127 });
        assert!(mgr.test_riff);
        mgr.apply(TonexIntent::SetCc { cc: CC_ROUTE, value: 0 });
        assert!(!mgr.test_riff);
        assert_eq!((mgr.out_usb_g, mgr.out_hp_g), (OutMode::StereoAmp, OutMode::StereoAmp));
        mgr.apply_params_report(
            14,
            &{
                let mut v = vec![0u8; 28];
                v[(tonex_out::PARAM_OUT_HP - 14) as usize] = 3;
                v[(tonex_out::PARAM_HP_MIX - 14) as usize] = 0;
                v
            },
            0,
        );
        assert_eq!((mgr.out_hp_g, mgr.hp_mix_usb), (OutMode::Off, false), "Global values read from the pedal");
    }

    #[test]
    fn per_preset_auto_level_toggles_nam1_and_nam2_live() {
        let mut mgr = TonexManager::new(eframe::egui::Context::default());
        mgr.selected_slot = 0;
        mgr.fx[FX_NAM1].model = 0;
        mgr.fx[FX_NAM2].model = 0;
        mgr.fx[FX_NAM1].p[1] = 64;
        mgr.fx[FX_NAM2].p[1] = 64;
        {
            let p = &mut mgr.presets_mut()[0];
            p.nam1_loudness_db = Some(-12.0); // needs -6.0 dB match -> cc ~32
            p.nam2_loudness_db = Some(-22.0); // needs +4.0 dB match -> cc ~101
            p.auto_level_nam = Some(false);
        }
        mgr.sync_live_ir_from_preset(0);
        assert!(!mgr.preset_auto_level_nam());

        // Turn Auto-Level Match ON for slot 0 -> both NAM 1 & NAM 2 update live!
        mgr.apply(TonexIntent::SetAutoLevelNam(true));
        assert!(mgr.preset_auto_level_nam());
        assert_eq!(mgr.fx[FX_NAM1].p[1], tonex::nam_level_cc_for_db(-6.0).0);
        assert_eq!(mgr.fx[FX_NAM2].p[1], tonex::nam_level_cc_for_db(4.0).0);

        // Turn Auto-Level Match OFF -> both return cleanly to 0.0 dB (CC 64) live!
        mgr.apply(TonexIntent::SetAutoLevelNam(false));
        assert!(!mgr.preset_auto_level_nam());
        assert_eq!(mgr.fx[FX_NAM1].p[1], 64);
        assert_eq!(mgr.fx[FX_NAM2].p[1], 64);
    }

    #[test]
    fn foh_amp_split_sets_parallel_cab_lanes_and_stereo_wet_clears_it() {
        let mut mgr = TonexManager::new(eframe::egui::Context::default());
        // One-click FOH L (Cab) · Stage Amp R (No Cab) split routing preset
        mgr.apply(TonexIntent::ApplyFohAmpSplit);
        assert!(mgr.split.enabled);
        assert_eq!(mgr.split.split_type, 0);
        assert_eq!(mgr.split.pan_a, 0);
        assert_eq!(mgr.split.pan_b, 127);
        assert_eq!(mgr.split.blend_cc, 64);
        assert_eq!(mgr.block_lane[FX_CAB1], pod_midi::tonex::LANE_A);
        assert_eq!(mgr.block_lane[FX_CAB2], pod_midi::tonex::LANE_B);
        assert_eq!(mgr.block_lane[FX_NAM1], pod_midi::tonex::LANE_PRE);
        assert!(mgr.fx[FX_CAB1].enabled);
        assert!(!mgr.fx[FX_CAB2].enabled);
        assert_eq!(mgr.route_mode, 0);
        assert!(mgr.is_foh_amp_split());
        mgr.apply(TonexIntent::SetOutputStereoWet);
        assert!(!mgr.is_foh_amp_split());
        assert!(!mgr.split.enabled);
    }

    #[test]
    fn each_dynamic_eq_block_keeps_its_own_settings() {
        // #79: two Dynamic EQ blocks in one preset, each edited on its own.
        let mut mgr = TonexManager::new(egui::Context::default());
        mgr.fx[FX_DELAY].model = fx_encode_model(FX_DELAY, FX_DYNEQ, 0);
        mgr.fx[FX_REVERB].model = fx_encode_model(FX_REVERB, FX_DYNEQ, 0);
        mgr.baseline = Some(mgr.live_snapshot());
        let mut low = TonexDynEqCfg::default();
        low.bands[0].freq_cc = 20;
        mgr.apply(TonexIntent::SetDynEq { block: FX_DELAY, cfg: low });
        assert_eq!(mgr.dyneq.for_block(FX_DELAY), low);
        assert_eq!(mgr.dyneq.for_block(FX_REVERB), TonexDynEqCfg::default());
        let c = mgr.unsaved_changes().expect("an edit");
        assert!(c.dyneq[FX_DELAY] && !c.dyneq[FX_REVERB]);
        assert!(TonexManager::block_settings_changed(mgr.baseline.as_ref().unwrap(), &mgr.live_snapshot(), &c, FX_DELAY, true));
        assert!(!TonexManager::block_settings_changed(mgr.baseline.as_ref().unwrap(), &mgr.live_snapshot(), &c, FX_REVERB, true));
        // Saved with the preset, back as it was.
        let snap = mgr.live_snapshot();
        assert_eq!(snap.dyneq.for_block(FX_DELAY), low);
        // Firmware before v1.3.73 plays one setting on every block: the app shows it that way.
        mgr.fw_ver = Some((1, 3, 72));
        let mut high = TonexDynEqCfg::default();
        high.bands[0].freq_cc = 100;
        mgr.apply(TonexIntent::SetDynEq { block: FX_REVERB, cfg: high });
        assert_eq!((mgr.dyneq.for_block(FX_DELAY), mgr.dyneq.for_block(FX_REVERB)), (high, high));
    }

    #[test]
    fn each_multiband_eq_block_keeps_its_own_settings() {
        // #92: two Multi-Band EQ blocks in one preset, each edited on its own.
        let mut mgr = TonexManager::new(egui::Context::default());
        mgr.fx[FX_EQ].model = fx_encode_model(FX_EQ, FX_EQ, 5);
        mgr.fx[FX_DELAY].model = fx_encode_model(FX_DELAY, FX_EQ, 5);
        mgr.baseline = Some(mgr.live_snapshot());
        let mut eq_a = MultiBandEqCfg::default_10band();
        eq_a.bands[1].gain_cc = 88;
        mgr.apply(TonexIntent::SetEqExt { block: FX_DELAY, cfg: eq_a });
        assert_eq!(mgr.eq_ext.for_block(FX_DELAY), eq_a);
        assert_eq!(mgr.eq_ext.for_block(FX_EQ), MultiBandEqCfg::default_10band());
        let c = mgr.unsaved_changes().expect("an edit");
        assert!(c.eq_ext[FX_DELAY] && !c.eq_ext[FX_EQ]);
        assert!(TonexManager::block_settings_changed(mgr.baseline.as_ref().unwrap(), &mgr.live_snapshot(), &c, FX_DELAY, true));
        assert!(!TonexManager::block_settings_changed(mgr.baseline.as_ref().unwrap(), &mgr.live_snapshot(), &c, FX_EQ, true));
        // Saved with the preset, back as it was.
        let snap = mgr.live_snapshot();
        assert_eq!(snap.eq_ext.for_block(FX_DELAY), eq_a);
        // Backwards-compatible flat JSON deserialization of old single-eq_ext presets.
        let old_json = serde_json::to_string(&eq_a).unwrap();
        let parsed: TonexEqExtSet = serde_json::from_str(&old_json).unwrap();
        assert_eq!(parsed, TonexEqExtSet::from(eq_a));
        assert_eq!(serde_json::to_string(&parsed).unwrap(), old_json);
        let new_json = serde_json::to_string(&snap.eq_ext).unwrap();
        assert_eq!(serde_json::from_str::<TonexEqExtSet>(&new_json).unwrap(), snap.eq_ext);
        assert_eq!(serde_json::from_str::<MultiBandEqCfg>(&new_json).unwrap(), snap.eq_ext.preset);
        // Firmware before v1.3.77 plays one setting on every block: the app shows it that way.
        mgr.fw_ver = Some((1, 3, 76));
        let mut eq_b = MultiBandEqCfg::default_10band();
        eq_b.bands[2].gain_cc = 40;
        mgr.apply(TonexIntent::SetEqExt { block: FX_EQ, cfg: eq_b });
        assert_eq!((mgr.eq_ext.for_block(FX_DELAY), mgr.eq_ext.for_block(FX_EQ)), (eq_b, eq_b));
    }

    #[test]
    fn focus_card_does_not_scroll_and_asset_history_and_ir_dirty() {
        let mut mgr = TonexManager::new(egui::Context::default());
        mgr.scroll_to_node = false;
        mgr.apply(TonexIntent::FocusCard(TonexSelection::Block(FX_CAB1)));
        assert_eq!(mgr.selected_node, TonexSelection::Block(FX_CAB1));
        assert!(!mgr.scroll_to_node, "clicking inside a card must never yank scroll (#20)");

        mgr.apply(TonexIntent::SelectNode(TonexSelection::Block(FX_DELAY)));
        assert!(mgr.scroll_to_node, "clicking signal flow tile should scroll to card");

        // Changing a custom IR path marks the active preset dirty without saving to disk yet.
        mgr.baseline = Some(mgr.live_snapshot());
        assert!(!mgr.is_dirty());
        mgr.live_cab_ir[0] = Some("C:/IRs/v30.wav".into());
        assert!(mgr.is_dirty(), "loading a new custom IR must mark preset dirty");

        // Audio Freeze Latch mode toggles ON then OFF on consecutive presses; release (`false`) is ignored.
        mgr.fx[FX_MOD].enabled = true;
        mgr.fx[FX_MOD].model = fx_encode_model(FX_MOD, FX_FREEZE, 0); // Latch
        assert!(!mgr.freeze_active);
        mgr.apply(TonexIntent::SetFreezeTrigger(true));
        assert!(mgr.freeze_active);
        mgr.apply(TonexIntent::SetFreezeTrigger(false)); // key/footswitch release in Latch mode
        assert!(mgr.freeze_active, "release must not unlatch in Latch mode");
        mgr.apply(TonexIntent::SetFreezeTrigger(true));  // second click/tap releases
        assert!(!mgr.freeze_active, "second press must unlatch in Latch mode");

        // Switching from latched ON to Momentary clears freeze_active immediately.
        mgr.apply(TonexIntent::SetFreezeTrigger(true));
        assert!(mgr.freeze_active);
        mgr.apply(TonexIntent::SetFxModel {
            block: FX_MOD,
            model: fx_encode_model(FX_MOD, FX_FREEZE, 1), // Momentary
        });
        assert!(!mgr.freeze_active);

        // Switching from Momentary held ON to Latch also releases freeze_active immediately
        // instead of dropping a stale CC 33 = 127 hold on the pedal.
        mgr.apply(TonexIntent::SetFreezeTrigger(true));
        assert!(mgr.freeze_active);
        mgr.apply(TonexIntent::SetFxModel {
            block: FX_MOD,
            model: fx_encode_model(FX_MOD, FX_FREEZE, 0), // Back to Latch
        });
        assert!(!mgr.freeze_active);
        // Subsequent release after Latch owns the trigger remains a safe no-op.
        mgr.apply(TonexIntent::SetFreezeTrigger(false));
        assert!(!mgr.freeze_active);

        // Reconnect while pedal live RAM holds unsaved tweaks (0x73 != 0x63) MUST show dirty,
        // never adopt live RAM as saved baseline!
        let mut mgr2 = TonexManager::new(egui::Context::default());
        mgr2.fw_ver = Some((1, 3, 30));
        mgr2.demo_connected = true;
        let stored_fx = pod_midi::tonex::TonexFxState {
            slot: 0,
            nam1_ready: true,
            nam2_ready: false,
            cab1_ir_ready: false,
            cab2_ir_ready: false,
            cab1_ir_mode: 0,
            order: DEFAULT_CHAIN_ORDER,
            lanes: default_block_lanes(),
            split: TonexSplitCfg::default(),
            cab_mics: default_cab_mics(),
            eq_ext: None,
            eq_ext_blocks: [None; FX_NUM_BLOCKS],
            eq_cuts: None,
            fx_tone: Some(TonexFxToneCfg::default()),
            mtap: Some(TonexMtapCfg::default()),
            tempo: None,
            dyneq: None,
            nam_cal: None,
            eq_cut_ext: None,
            knobs: None,
            blocks: mgr2.presets()[0].fx,
        };
        let mut live_fx = stored_fx;
        live_fx.blocks[FX_DELAY].enabled = !stored_fx.blocks[FX_DELAY].enabled;
        let stored_preset = pod_midi::tonex::StoredPreset {
            gain: mgr2.presets()[0].gain,
            bass: mgr2.presets()[0].bass,
            mid: mgr2.presets()[0].mid,
            treble: mgr2.presets()[0].treble,
            volume: mgr2.presets()[0].volume,
            color_idx: mgr2.presets()[0].color_idx,
            route_mode: mgr2.presets()[0].route_mode,
            fx: stored_fx,
        };
        // Live (0x73) arrives first with unsaved Delay tweak, then Stored (0x63) arrives with original!
        mgr2.apply_fx_state(live_fx);
        mgr2.on_stored_preset(0, Some(&stored_preset));
        assert!(mgr2.is_dirty(), "live RAM edits surviving reconnect must stay visibly Unsaved");
        assert_eq!(mgr2.slot_sync_state(), SlotSyncState::UnsavedLiveEdits);

        // If Pedal Stored (0x63) differs from PC preset (e.g. edited on another controller),
        // slot_sync_state() reports PedalDiffersFromPc and PullSlotFromPedal resolves it cleanly!
        let mut ext_stored = stored_preset.clone();
        ext_stored.fx.blocks[FX_REVERB].enabled = !mgr2.presets()[0].fx[FX_REVERB].enabled;
        mgr2.on_stored_preset(0, Some(&ext_stored));
        assert_eq!(mgr2.slot_sync_state(), SlotSyncState::PedalDiffersFromPc);
        mgr2.apply(TonexIntent::PullSlotFromPedal(0));
        assert_eq!(mgr2.presets()[0].fx[FX_REVERB].enabled, ext_stored.fx.blocks[FX_REVERB].enabled);
        assert_ne!(mgr2.slot_sync_state(), SlotSyncState::PedalDiffersFromPc);

        // AssetHistory remembers folder, deduplicates, and caps at 10.
        let mut h = AssetHistory::default();
        for i in 0..12 {
            h.record(&format!("C:/caps/amp_{i}.nam"));
        }
        h.record("C:/caps/amp_5.nam");
        assert_eq!(h.last_dir.as_deref(), Some("C:/caps"));
        assert_eq!(h.recent.len(), 10);
        assert_eq!(h.recent[0], "C:/caps/amp_5.nam");
    }

    /// #50 regression (Gear Forum, laxu on v1.5.11): picking a stock preset other than the first
    /// showed it Unsaved. The pedal's stored presets can differ from the app's copy (stock presets
    /// the app never saved), and its replies to a preset switch (ping, live FX state, stored
    /// preset, live and stored type memory) come in any order. Whatever the order, a preset only
    /// picked (in the app or with the footswitch) is never Unsaved, and leaves no draft behind.
    #[test]
    fn a_picked_stock_preset_is_never_unsaved_whatever_order_the_pedal_answers_in() {
        use pod_midi::tonex::TypeMemRecord;
        // The pedal's truth for slot 2 differs from the app's copy in what stock presets differ in.
        let pedal_truth = |mgr: &TonexManager| {
            let mut t = mgr.preset_snapshot(2);
            t.color_idx = (t.color_idx + 3) % 8;
            t.volume = t.volume.wrapping_add(17) % 128;
            t.route_mode = tonex_out::norm(1);
            t.fx[FX_NAM1].p[1] = t.fx[FX_NAM1].p[1].wrapping_add(9) % 128;
            t.fx[FX_DELAY].enabled = !t.fx[FX_DELAY].enabled;
            t.fx[FX_EQ].p[0] = 33;
            t.fx[FX_NAM1].p[0] = 71;
            t.gain = 71;
            t.bass = 33;
            t.type_mem = vec![TypeMemRecord { block: FX_DELAY as u8, key: 9, payload: vec![1, 2, 3, 4] }];
            t
        };
        let fx_of = |t: &SavedSnapshot| pod_midi::tonex::TonexFxState {
            slot: t.slot,
            nam1_ready: true,
            nam2_ready: false,
            cab1_ir_ready: false,
            cab2_ir_ready: false,
            cab1_ir_mode: 0,
            order: t.chain_order,
            lanes: t.block_lane,
            split: t.split,
            cab_mics: t.cab_mics,
            eq_ext: Some(t.eq_ext.preset.to_bytes()),
            eq_ext_blocks: std::array::from_fn(|b| t.eq_ext.blocks.get(&b).map(MultiBandEqCfg::to_bytes)),
            knobs: None,
            eq_cuts: Some([t.eq_ext.for_block(FX_EQ).low_cut_cc, t.eq_ext.for_block(FX_EQ).high_cut_cc]),
            fx_tone: Some(t.fx_tone),
            mtap: Some(t.mtap),
            tempo: None,
            dyneq: Some(t.dyneq),
            nam_cal: Some(t.nam_cal),
            eq_cut_ext: Some(t.eq_cut_ext.clone()),
            blocks: t.fx,
        };
        let ping_of = |t: &SavedSnapshot| TonexTelemetry {
            fw_major: 1,
            fw_minor: 3,
            fw_patch: 69,
            active_slot: t.slot,
            num_slots: NUM_SLOTS as u8,
            valid_mask: 0xFFFF,
            gain: t.gain,
            bass: t.bass,
            mid: t.mid,
            treble: t.treble,
            volume: t.volume,
            color_idx: t.color_idx,
            route_mode: 0, // v1.3.51+ reports only the old view
            bypass: false,
            cpu_pct: 40,
            temp_c: None,
            booted_from_flash: Some(true),
            board: Default::default(),
            board_build: 0,
            board_variant: 0,
            chip_uid: None,
        };
        let mut failures = Vec::new();
        let mut tried = 0;
        for footswitch in [false, true] {
            for known_stored in [false, true] {
                let mut order = [0usize, 1, 2, 3, 4];
                // Every permutation (Heap's algorithm).
                let mut c = [0usize; 5];
                let mut perms = vec![order];
                let mut i = 0;
                while i < 5 {
                    if c[i] < i {
                        if i % 2 == 0 { order.swap(0, i) } else { order.swap(c[i], i) }
                        perms.push(order);
                        c[i] += 1;
                        i = 0;
                    } else {
                        c[i] = 0;
                        i += 1;
                    }
                }
                // The app asks for the type memories when 0x73 (live) and 0x63 (stored) come in.
                let at = |p: &[usize; 5], m: usize| p.iter().position(|&x| x == m).unwrap();
                perms.retain(|p| at(p, 3) > at(p, 1) && at(p, 4) > at(p, 2));
                tried += perms.len();
                for perm in perms {
                    let mut mgr = TonexManager::new(egui::Context::default());
                    mgr.fw_ver = Some((1, 3, 69));
                    mgr.valid_mask = 0xFFFF;
                    mgr.synced_after_connect = true;
                    mgr.pedal_setlist = PedalSetlist::Known(mgr.active_setlist);
                    let mut truth = pedal_truth(&mgr);
                    truth.slot = 2;
                    // Connected and clean on slot 0 (its stored copy = the app's).
                    let base0 = mgr.preset_snapshot(0);
                    mgr.pedal_stored[0] = Some(base0.clone());
                    mgr.set_from_snapshot(&base0);
                    mgr.baseline = Some(base0);
                    mgr.draft_replayed_slot = Some(0);
                    if known_stored {
                        mgr.pedal_stored[2] = Some(truth.clone());
                    }
                    if footswitch {
                        // Nothing happens in the app before the pedal's own messages.
                    } else {
                        // What SelectSlot does once the pedal is asked.
                        mgr.stash_active_if_dirty();
                        mgr.selected_slot = 2;
                        mgr.active_slot = 2;
                        mgr.baseline = None;
                        mgr.draft_replayed_slot = None;
                        mgr.arm_readback_suppression(500);
                    }
                    let stored = pod_midi::tonex::StoredPreset {
                        gain: truth.gain,
                        bass: truth.bass,
                        mid: truth.mid,
                        treble: truth.treble,
                        volume: truth.volume,
                        color_idx: truth.color_idx,
                        route_mode: truth.route_mode,
                        fx: fx_of(&truth),
                    };
                    for &m in &perm {
                        match m {
                            0 => mgr.apply_telemetry(ping_of(&truth)),
                            1 => mgr.apply_fx_state(fx_of(&truth)),
                            2 => mgr.on_stored_preset(2, Some(&stored)),
                            3 => mgr.on_type_mem(None, 0, false, truth.type_mem.clone()),
                            _ => mgr.on_type_mem(Some(2), 0, false, truth.type_mem.clone()),
                        }
                    }
                    // A later ping (the app polls) and readback suppression over.
                    mgr.suppress_hw_readback_until = None;
                    mgr.apply_telemetry(ping_of(&truth));
                    let dirty = mgr.active_slot == 2 && mgr.is_dirty();
                    let draft = mgr.unsaved_drafts.iter().position(Option::is_some);
                    if dirty || draft.is_some() {
                        let what = mgr.unsaved_changes().map(|c| {
                            let mut v = Vec::new();
                            if c.color_idx.is_some() { v.push("color") }
                            if c.volume.is_some() { v.push("volume") }
                            if c.route_mode.is_some() { v.push("route") }
                            if c.fx.iter().any(Option::is_some) { v.push("fx") }
                            if !c.types.is_empty() { v.push("types") }
                            if c.knobs { v.push("knobs") }
                            v
                        });
                        failures.push(format!(
                            "footswitch={footswitch} known_stored={known_stored} order={perm:?} slot={} dirty={dirty} draft={draft:?} what={what:?}",
                            mgr.active_slot
                        ));
                    }
                }
            }
        }
        assert!(failures.is_empty(), "{} of {tried} orders end Unsaved:\n{}", failures.len(), failures.iter().take(40).cloned().collect::<Vec<_>>().join("\n"));
    }

    #[test]
    fn unsaved_drafts_survive_slot_switches_stale_telemetry_and_unplug_replug() {
        let mut mgr = TonexManager::new(egui::Context::default());
        mgr.fw_ver = Some((1, 3, 33));
        mgr.valid_mask = 0xFFFF;

        // Establish stored Slot 0 and Slot 1 baselines (matching PC presets).
        let base0 = mgr.preset_snapshot(0);
        let base1 = mgr.preset_snapshot(1);
        mgr.pedal_stored[0] = Some(base0.clone());
        mgr.pedal_stored[1] = Some(base1.clone());
        mgr.baseline = Some(base0.clone());
        mgr.set_from_snapshot(&base0);
        mgr.draft_replayed_slot = Some(0);

        // Make unsaved tweaks across scalars, FX, cab mics, EQ, tone & route_mode on Slot 0.
        mgr.gain = 99;
        mgr.fx[FX_NAM1].p[0] = 99;
        mgr.volume = 111;
        mgr.route_mode = 1;
        mgr.color_idx = 5;
        mgr.fx[FX_DELAY].enabled = true;
        mgr.fx[FX_DELAY].p[2] = 88;
        mgr.cab_mics[0].mic_blend = 77;
        mgr.fx_tone.set_dly_kill_dry(true);
        let mut own = pod_midi::tonex::TonexMtapUnit::original(FX_DELAY as u8);
        own.taps[3].pan = 0;
        mgr.mtap.set_for_block(FX_DELAY as u8, Some(own));
        assert!(mgr.is_dirty());
        assert!(mgr.unsaved_changes().is_some_and(|c| c.mtap[FX_DELAY] && !c.mtap[FX_MOD2]));

        // Switch away to Slot 1 -> Slot 0's draft is stashed in memory (never saved to presets()).
        mgr.apply(TonexIntent::SelectSlot(1));
        assert_eq!(mgr.active_slot, 1);
        assert!(mgr.is_slot_dirty(0));
        assert_eq!(mgr.presets()[0].gain, base0.gain, "PC saved preset must stay untouched");

        // Now simulate returning to Slot 0 with pedal sending stored 0x73, a stale pre-replay
        // ping() telemetry, AND a duplicate stale 0x73!
        let stored_fx0 = pod_midi::tonex::TonexFxState {
            slot: 0,
            nam1_ready: true,
            nam2_ready: false,
            cab1_ir_ready: false,
            cab2_ir_ready: false,
            cab1_ir_mode: 0,
            order: base0.chain_order,
            lanes: base0.block_lane,
            split: base0.split,
            cab_mics: base0.cab_mics,
            eq_ext: Some(base0.eq_ext.preset.to_bytes()),
            eq_ext_blocks: [None; FX_NUM_BLOCKS],
            eq_cuts: Some([base0.eq_ext.preset.low_cut_cc, base0.eq_ext.preset.high_cut_cc]),
            fx_tone: Some(base0.fx_tone),
            mtap: Some(base0.mtap),
            tempo: None,
            dyneq: None,
            nam_cal: None,
            eq_cut_ext: None,
            knobs: None,
            blocks: base0.fx,
        };
        mgr.active_slot = 0;
        mgr.draft_replayed_slot = None;
        mgr.baseline = Some(base0.clone());
        mgr.apply_fx_state(stored_fx0);
        // Stale ping() with stored scalars arrives right after replay!
        mgr.apply_telemetry(TonexTelemetry {
            fw_major: 1,
            fw_minor: 3,
            fw_patch: 33,
            active_slot: 0,
            num_slots: NUM_SLOTS as u8,
            valid_mask: 0xFFFF,
            gain: base0.gain,
            bass: base0.bass,
            mid: base0.mid,
            treble: base0.treble,
            volume: base0.volume,
            color_idx: base0.color_idx,
            route_mode: base0.route_mode,
            bypass: false,
            cpu_pct: 40,
            temp_c: None,
            booted_from_flash: Some(false),
            board: Default::default(),
            board_build: 0,
            board_variant: 0,
            chip_uid: None,
        });
        // Duplicate stale 0x73 arrives right after replay!
        mgr.apply_fx_state(stored_fx0);

        // Every single tweaked setting on Slot 0 must remain intact and marked unsaved!
        assert_eq!(mgr.gain, 99);
        assert_eq!(mgr.volume, 111);
        assert_eq!(mgr.route_mode, 1);
        assert_eq!(mgr.color_idx, 5);
        assert!(mgr.fx[FX_DELAY].enabled);
        assert_eq!(mgr.fx[FX_DELAY].p[2], 88);
        assert_eq!(mgr.cab_mics[0].mic_blend, 77);
        assert!(mgr.fx_tone.dly_kill_dry());
        assert_eq!(mgr.mtap.for_block(FX_DELAY as u8), Some(&own), "own taps survive the stale dumps");
        assert!(mgr.is_dirty());

        // Unplug pedal -> transient in-session drafts clear cleanly and fall back to saved presets,
        // matching what the pedal plays when used standalone or reconnected separately.
        mgr.handle_disconnect();
        assert!(!mgr.is_dirty(), "disconnect must clear transient drafts back to saved baseline");
        assert!(!mgr.is_slot_dirty(0));
        assert_eq!(mgr.gain, base0.gain);
        assert_eq!(mgr.presets()[0].gain, base0.gain);
    }

    #[test]
    fn browse_first_setlist_switch_has_no_false_unsaved_and_preserves_pedal_drafts() {
        let mut mgr = TonexManager::new(egui::Context::default());
        mgr.setlists.push(TonexSetlist::default_setlist("Showcase"));
        mgr.active_setlist = 0;
        mgr.pedal_setlist = PedalSetlist::Known(0);
        mgr.demo_connected = true;

        // Start clean on Slot 1 of Setlist 0.
        let base0 = mgr.preset_snapshot(1);
        mgr.active_slot = 1;
        mgr.selected_slot = 1;
        mgr.pedal_stored[1] = Some(base0.clone());
        mgr.set_from_snapshot(&base0);
        mgr.baseline = Some(base0.clone());
        mgr.draft_replayed_slot = Some(1);
        assert!(!mgr.is_dirty());

        // Make an unsaved edit on Slot 1 of Setlist 0 (the pedal's active setlist).
        let edited_gain = (base0.gain + 25).min(127);
        mgr.apply(TonexIntent::SetFxParam { block: FX_NAM1, pidx: 0, value: edited_gain });
        assert!(mgr.is_dirty());
        assert_eq!(mgr.gain, edited_gain);

        // Switch dropdown to Setlist 1 ("Showcase") in browse-first mode:
        // 1) Pedal remains on Setlist 0; 2) Showcase Slot 1 loads cleanly with NO false "Unsaved"!
        mgr.apply(TonexIntent::SelectSetlist(1));
        assert_eq!(mgr.active_setlist, 1);
        assert_eq!(mgr.pedal_setlist, PedalSetlist::Known(0));
        assert!(mgr.is_browsing_other_setlist());
        assert!(!mgr.is_dirty(), "switching to another setlist must never flash false Unsaved");
        assert_eq!(mgr.slot_sync_state(), SlotSyncState::InSync);

        // Clicking Push to Pedal while Setlist 0 has unsaved drafts must prompt first!
        mgr.apply(TonexIntent::PushAllSaved);
        let prompt = mgr.push_setlist_prompt.clone().expect("must warn about unsaved pedal drafts");
        assert_eq!(prompt.target_setlist, 1);
        assert_eq!(prompt.pedal_setlist, 0);
        assert_eq!(mgr.setlist_dirty_slots(prompt.pedal_setlist), vec![1]);

        // Cancel keeps browsing Setlist 1 and preserves Setlist 0's draft when switching back!
        mgr.apply(TonexIntent::CancelPushSetlist);
        assert!(mgr.push_setlist_prompt.is_none());
        mgr.apply(TonexIntent::SelectSetlist(0));
        assert_eq!(mgr.active_setlist, 0);
        assert_eq!(mgr.gain, edited_gain, "pedal setlist draft must survive browsing another setlist");
        assert!(mgr.is_slot_dirty(1));

        // Now browse Setlist 1 again and choose Save & Push: Setlist 0's edit is saved before push!
        mgr.apply(TonexIntent::SelectSetlist(1));
        mgr.apply(TonexIntent::PushAllSaved);
        assert!(mgr.push_setlist_prompt.is_some());
        mgr.apply(TonexIntent::ConfirmPushSetlist { save_pedal_drafts: true });
        assert!(mgr.push_setlist_prompt.is_none());
        assert_eq!(mgr.setlists[0].slots[1].gain, edited_gain, "Save & Push must persist pedal setlist drafts");
        assert!(!mgr.is_dirty(), "post-push active slot must be clean");
    }

    /// A latching switch says on or off: the app acts only when that isn't already so, and "on"
    /// for Bypass is the rig playing (what the control's light shows).
    /// Every type the Type menus offer must work when picked, on every slot that offers it. v1.4.66
    /// shipped Boost / Fuzz and the Feedbacker in the menu while `set_block_category` refused them.
    #[test]
    fn every_type_the_menus_offer_can_be_chosen_on_every_slot() {
        let offered = TonexManager::new(egui::Context::default()).offered_effect_types();
        for t in [FX_DRIVE2, FX_FEEDBACK, FX_ACOUSTIC, FX_FREEZE, FX_DYNEQ] {
            assert!(offered.contains(&t), "{} missing offline", block_category_title(t));
        }
        for &t in &offered {
            assert_ne!(
                block_category_title(t),
                "FX Block",
                "offered effect type {t} fell back to generic \"FX Block\" title"
            );
        }
        assert_eq!(block_category_title(FX_DYNEQ), "Extended FX");
        let ctx = egui::Context::default();
        for &slot in &pod_midi::tonex::ASSIGNABLE_FX_CATEGORIES {
            for &t in &offered {
                let mut mgr = TonexManager::new(ctx.clone());
                mgr.set_block_category(slot, t, true);
                assert!(mgr.limit_prompt.is_none(), "{} on the {} slot hit a limit", block_category_title(t), block_category_title(slot));
                assert_eq!(
                    fx_effective_block(slot, mgr.fx[slot].model),
                    t,
                    "picking {} on the {} slot did nothing",
                    block_category_title(t),
                    block_category_title(slot)
                );
            }
        }
    }

    #[test]
    fn offered_effect_types_follow_signal_chain_order() {
        let offered = TonexManager::new(egui::Context::default()).offered_effect_types();
        assert_eq!(
            offered,
            vec![
                FX_GATE,
                FX_COMP,
                FX_FILTER,
                FX_PITCH,
                FX_ACOUSTIC,
                FX_DRIVE,
                FX_DRIVE2,
                FX_FEEDBACK,
                FX_EQ,
                FX_DYNEQ,
                FX_MOD,
                FX_MOD2,
                FX_DELAY,
                FX_REVERB,
                FX_FREEZE,
            ]
        );
    }

    #[test]
    fn switches_by_value_only_act_on_a_change() {
        use pod_midi::router::Switch;
        let mut mgr = TonexManager::new(egui::Context::default());
        mgr.bypass = false;
        assert_eq!(mgr.switch_flip(Switch::Bypass, true), None, "already playing");
        assert_eq!(mgr.switch_flip(Switch::Bypass, false), Some(TonexAction::ToggleBypass));
        mgr.fx[FX_DELAY].enabled = true;
        assert_eq!(mgr.switch_flip(Switch::Block(FX_DELAY), true), None);
        assert_eq!(mgr.switch_flip(Switch::Block(FX_DELAY), false), Some(TonexAction::ToggleBlock(FX_DELAY)));
        assert_eq!(mgr.switch_flip(Switch::Block(99), true), None, "no such block");
        mgr.autosave = None;
        assert_eq!(mgr.switch_flip(Switch::Autosave, true), None, "unknown until the pedal tells");
    }

    /// v1.3.46: looper reverse / half speed from the card, a MIDI button and a latching switch.
    #[test]
    fn looper_modes_flip_set_and_follow_latching_switches() {
        use pod_midi::router::Switch;
        use pod_midi::tonex::{LOOP_MODE_HALF, LOOP_MODE_REVERSE};
        let mut mgr = TonexManager::new(egui::Context::default());
        mgr.fw_ver = Some((1, 3, 45));
        mgr.looper_set_mode(0, false, Some(true));
        assert_eq!(mgr.looper_modes, None, "older firmware: nothing happens");
        mgr.fw_ver = Some((1, 3, 46));
        mgr.looper_loops = [(2, 127, 127, 40), (3, 127, 127, 40), (0, 127, 127, 0)];
        mgr.looper_set_mode(1, false, Some(true));
        assert_eq!(mgr.looper_modes, Some([0, LOOP_MODE_REVERSE, 0]));
        mgr.apply_midi_action(TonexAction::ToggleLooperReverse(ALL_LOOPS)); // some have it: all on
        assert_eq!(mgr.looper_modes, Some([LOOP_MODE_REVERSE; 3]));
        mgr.apply_midi_action(TonexAction::ToggleLooperReverse(ALL_LOOPS)); // all have it: all off
        assert_eq!(mgr.looper_modes, Some([0; 3]));
        mgr.apply_midi_action(TonexAction::ToggleLooperHalf(2));
        assert_eq!(mgr.looper_modes, Some([0, 0, LOOP_MODE_HALF]));
        assert_eq!(mgr.switch_flip(Switch::LoopHalf(2), true), None, "already at half speed");
        assert_eq!(mgr.switch_flip(Switch::LoopHalf(2), false), Some(TonexAction::ToggleLooperHalf(2)));
        assert_eq!(mgr.switch_flip(Switch::LoopReverse(0), true), Some(TonexAction::ToggleLooperReverse(0)));
    }

    /// GitHub #26: "Clear Preset…" asks, Cancel keeps the preset, Clear empties it; slot 1 and
    /// empty slots aren't offered; clearing the preset playing moves to the next filled one first.
    #[test]
    fn clear_preset_asks_then_empties_the_slot_and_leaves_the_one_playing() {
        let mut mgr = TonexManager::new(egui::Context::default());
        let sl = mgr.active_setlist;
        mgr.setlists[sl].slots = vec![TonexPreset::default(); NUM_SLOTS];
        for (s, name) in [(0, "Clean"), (3, "Mesa"), (6, "Lead")] {
            mgr.setlists[sl].slots[s].name = name.into();
        }
        mgr.setlists[sl].slots[3].capture_path = Some("C:/caps/mesa.nam".into());
        mgr.setlists[sl].slots[3].cab1_ir_path = Some("C:/irs/v30.wav".into());

        assert!(!mgr.can_clear_slot(0), "slot 1 stays");
        assert!(!mgr.can_clear_slot(5), "nothing to clear");
        assert!(mgr.can_clear_slot(3));
        mgr.apply(TonexIntent::AskClearSlot(0));
        mgr.apply(TonexIntent::AskClearSlot(5));
        assert_eq!(mgr.clear_prompt, None, "no question for what can't be cleared");

        mgr.apply(TonexIntent::AskClearSlot(3));
        assert_eq!(mgr.clear_prompt, Some(3));
        mgr.apply(TonexIntent::CancelClearSlot);
        assert_eq!(mgr.clear_prompt, None);
        assert_eq!(mgr.presets()[3].name, "Mesa", "Cancel changes nothing");

        mgr.apply(TonexIntent::AskClearSlot(3));
        mgr.apply(TonexIntent::ClearSlot(3));
        assert_eq!(mgr.clear_prompt, None);
        let p = &mgr.presets()[3];
        assert!(!preset_holds_something(p), "no name, capture or IR left: {p:?}");
        assert_eq!(p.chain_order, DEFAULT_CHAIN_ORDER);
        assert!(!mgr.can_clear_slot(3), "already empty");
        assert!(mgr.status.as_deref().is_some_and(|s| s.contains("Mesa") && s.contains("empty")), "{:?}", mgr.status);

        mgr.apply(TonexIntent::SelectSlot(6));
        assert_eq!(mgr.active_slot, 6);
        mgr.apply(TonexIntent::ClearSlot(6));
        assert_eq!(mgr.active_slot, 0, "the next preset with something in it, wrapping round");
        assert!(!preset_holds_something(&mgr.presets()[6]));
        assert_eq!(mgr.presets()[0].name, "Clean");

        // Clicking a cleared slot with the pedal connected writes nothing (it would fill it again).
        assert!(mgr.empty_slot_note(3).is_some_and(|n| n.contains("Slot 4 is empty")), "cleared");
        assert!(mgr.empty_slot_note(5).is_some(), "never filled");
        assert_eq!(mgr.empty_slot_note(0), None, "Clean plays");
        mgr.unsaved_drafts[5] = Some(mgr.preset_snapshot(5));
        assert_eq!(mgr.empty_slot_note(5), None, "unsaved edits there get pushed as before");
    }

    /// v1.3.46: the Feedbacker's Hold needs the trigger held and let go (127 / 0), not a tap, unless
    /// a Latch Freeze shares the preset (that one toggles on taps).
    #[test]
    fn feedbacker_makes_the_trigger_a_hold() {
        let mut mgr = TonexManager::new(egui::Context::default());
        assert_eq!(mgr.trigger_owner(), TriggerOwner::None);
        assert!(!mgr.freeze_trigger_holds(), "nothing to hold");
        mgr.fx[FX_DRIVE].model = fx_encode_model(FX_DRIVE, FX_FEEDBACK, pod_midi::tonex::FEEDBACK_HOLD);
        mgr.fx[FX_DRIVE].enabled = true;
        assert_eq!(mgr.trigger_owner(), TriggerOwner::FeedbackerHold);
        assert!(mgr.freeze_trigger_holds());
        mgr.fx[FX_MOD2].model = fx_encode_model(FX_MOD2, FX_FREEZE, 0);
        mgr.fx[FX_MOD2].enabled = true;
        assert_eq!(mgr.trigger_owner(), TriggerOwner::LatchFreeze);
        assert!(!mgr.freeze_trigger_holds(), "a Latch Freeze keeps its taps");
        mgr.fx[FX_MOD2].model = fx_encode_model(FX_MOD2, FX_FREEZE, 1);
        assert_eq!(mgr.trigger_owner(), TriggerOwner::MomentaryFreeze);
        assert!(mgr.freeze_trigger_holds(), "Momentary Freeze holds too");
    }

    #[test]
    fn trigger_owner_handles_auto_swell_and_grabber_modes() {
        let mut mgr = TonexManager::new(egui::Context::default());
        mgr.fx[FX_MOD2].enabled = true;

        // Momentary Freeze (sub 1) owns trigger as MomentaryFreeze.
        mgr.fx[FX_MOD2].model = fx_encode_model(FX_MOD2, FX_FREEZE, 1);
        assert_eq!(mgr.trigger_owner(), TriggerOwner::MomentaryFreeze);

        // Auto Swell (sub 2) never owns CC 33.
        mgr.fx[FX_MOD2].model = fx_encode_model(FX_MOD2, FX_FREEZE, pod_midi::tonex::FXFRZ_AUTO_SWELL);
        assert_eq!(mgr.trigger_owner(), TriggerOwner::None);

        // Grabber (sub 3): Mode 0 and 1 do not own CC 33; Mode 2 (Latch Grab) owns as LatchFreeze.
        mgr.fx[FX_MOD2].model = fx_encode_model(FX_MOD2, FX_FREEZE, pod_midi::tonex::FXFRZ_GRABBER);
        mgr.v16_extras.fx_ext_p[FX_MOD2][0] = 0;
        assert_eq!(mgr.trigger_owner(), TriggerOwner::None);
        mgr.v16_extras.fx_ext_p[FX_MOD2][0] = 1;
        assert_eq!(mgr.trigger_owner(), TriggerOwner::None);
        mgr.v16_extras.fx_ext_p[FX_MOD2][0] = 2;
        assert_eq!(mgr.trigger_owner(), TriggerOwner::LatchFreeze);
        assert!(!mgr.freeze_trigger_holds(), "Latch Grab toggles on taps");

        // Auto Swell or Grabber Mode 0/1 alongside Feedbacker Hold leaves CC 33 to Feedbacker Hold.
        mgr.fx[FX_DRIVE].model = fx_encode_model(FX_DRIVE, FX_FEEDBACK, pod_midi::tonex::FEEDBACK_HOLD);
        mgr.fx[FX_DRIVE].enabled = true;
        mgr.fx[FX_MOD2].model = fx_encode_model(FX_MOD2, FX_FREEZE, pod_midi::tonex::FXFRZ_AUTO_SWELL);
        assert_eq!(mgr.trigger_owner(), TriggerOwner::FeedbackerHold);
        assert!(mgr.freeze_trigger_holds());

        mgr.fx[FX_MOD2].model = fx_encode_model(FX_MOD2, FX_FREEZE, pod_midi::tonex::FXFRZ_GRABBER);
        mgr.v16_extras.fx_ext_p[FX_MOD2][0] = 0;
        assert_eq!(mgr.trigger_owner(), TriggerOwner::FeedbackerHold);
        mgr.v16_extras.fx_ext_p[FX_MOD2][0] = 1;
        assert_eq!(mgr.trigger_owner(), TriggerOwner::FeedbackerHold);
        mgr.v16_extras.fx_ext_p[FX_MOD2][0] = 2;
        assert_eq!(mgr.trigger_owner(), TriggerOwner::LatchFreeze);
    }

    /// v1.3.46: Extended Cycle indicator mode 4 (preset colour on ALT) is kept, anything above it
    /// isn't, and it's offered only on firmware that has it.
    #[test]
    fn ext_cycle_mode_4_is_kept_and_gated_on_firmware() {
        let mut mgr = TonexManager::new(egui::Context::default());
        let cfg = |led_mode| TonexIntent::SetExtStompCfg { count: 8, led_mode, bank_colors: [0, 3, 5, 1], slots: [0; NUM_SLOTS] };
        mgr.apply(cfg(4));
        assert_eq!(mgr.ext_led_mode, 4);
        mgr.apply(cfg(9));
        assert_eq!(mgr.ext_led_mode, tonex::EXT_LED_MODE_MAX);
        mgr.fw_ver = Some((1, 3, 45));
        assert!(!mgr.ext_preset_alt_supported());
        mgr.fw_ver = Some(tonex::EXT_PRESET_ALT_FW);
        assert!(mgr.ext_preset_alt_supported());
        mgr.fw_ver = None;
        assert!(mgr.ext_preset_alt_supported(), "offline: offered");
    }

    /// v1.3.46: Boost / Fuzz loads a circuit's own knobs between RC and Fuzz, keeps them Ge <-> Si.
    #[test]
    fn boost_fuzz_circuits_bring_their_own_knobs() {
        let mut mgr = TonexManager::new(egui::Context::default());
        mgr.apply(TonexIntent::SetFxModel { block: FX_DRIVE, model: fx_encode_model(FX_DRIVE, FX_DRIVE2, 0) });
        mgr.fx[FX_DRIVE].p = [90, 70, 50, 30];
        mgr.apply(TonexIntent::SetFxModel { block: FX_DRIVE, model: fx_encode_model(FX_DRIVE, FX_DRIVE2, 1) });
        assert_eq!(mgr.fx[FX_DRIVE].p, pod_midi::tonex::drive2_circuit_defaults(1), "RC -> Fuzz");
        mgr.fx[FX_DRIVE].p = [111, 22, 77, 99];
        mgr.apply(TonexIntent::SetFxModel { block: FX_DRIVE, model: fx_encode_model(FX_DRIVE, FX_DRIVE2, 2) });
        assert_eq!(mgr.fx[FX_DRIVE].p, [111, 22, 77, 99], "Ge -> Si keeps the knobs");
        mgr.apply(TonexIntent::SetFxModel { block: FX_DRIVE, model: fx_encode_model(FX_DRIVE, FX_DRIVE2, 0) });
        assert_eq!(mgr.fx[FX_DRIVE].p, pod_midi::tonex::drive2_circuit_defaults(0), "Fuzz -> RC");
    }

    /// v1.3.46: a preset's own 4-Tap taps are saved with it; presets without them stay as they were.
    #[test]
    fn presets_keep_their_own_taps() {
        let plain = TonexPreset::default();
        let json = serde_json::to_string(&plain).unwrap();
        assert!(!json.contains("mtap"), "no taps, nothing written");
        let back: TonexPreset = serde_json::from_str(&json).unwrap();
        assert!(back.mtap.is_empty());
        let mut p = TonexPreset::default();
        let mut u = pod_midi::tonex::TonexMtapUnit::original(FX_DELAY as u8);
        u.set_free(true, 300.0);
        u.taps[0].lvl = 3;
        p.mtap.set_for_block(FX_DELAY as u8, Some(u));
        let back: TonexPreset = serde_json::from_str(&serde_json::to_string(&p).unwrap()).unwrap();
        assert_eq!(back.mtap, p.mtap);
        let mut mgr = TonexManager::new(egui::Context::default());
        mgr.fw_ver = Some((1, 3, 45));
        assert!(!mgr.mtap_supported());
        mgr.fw_ver = Some((1, 3, 46));
        assert!(mgr.mtap_supported());
    }

    /// Tracker y1 (v1.4.84): tempo sync is the preset's, per block; the pedal plays it from FW
    /// v1.3.52. A Delay synced to the tempo follows a new BPM without the preset counting as edited.
    fn delay_preset(mgr: &mut TonexManager) -> SavedSnapshot {
        mgr.valid_mask = 0xFFFF;
        mgr.fx[FX_DELAY] = TonexFxBlock { enabled: true, model: fx_encode_model(FX_DELAY, FX_DELAY, 1), p: [40, 40, 40, 64] };
        let base = mgr.live_snapshot();
        mgr.baseline = Some(base.clone());
        base
    }

    #[test]
    fn a_synced_delay_lands_on_the_beat_and_saves_with_the_preset() {
        let mut mgr = TonexManager::new(egui::Context::default());
        delay_preset(&mut mgr);
        mgr.apply_intent(TonexIntent::SetBpm(120.0));
        mgr.apply_intent(TonexIntent::SetTempoSync { block: FX_DELAY, subdiv: TempoSubdiv::Quarter });
        let p0 = mgr.fx[FX_DELAY].p[0];
        assert_eq!(Some(p0), tempo::block_p0(FX_DELAY, mgr.fx[FX_DELAY].model, TempoSubdiv::Quarter, 120.0, true));
        assert!((pod_midi::tonex::delay_time_ms_sdram(1, p0) - 500.0).abs() < 15.0, "1/4 at 120 BPM = 500 ms");
        assert_eq!(mgr.tempo.get(FX_MOD), TempoSubdiv::Free, "only that block is synced");
        assert!(mgr.unsaved_changes().is_some_and(|c| c.tempo[FX_DELAY] == Some(TempoSubdiv::Free) && c.tempo[FX_MOD].is_none()));
        let snap = mgr.live_snapshot();
        let mut preset = TonexPreset::default();
        preset.tempo = snap.tempo;
        let json = serde_json::to_string(&preset).unwrap();
        let back: TonexPreset = serde_json::from_str(&json).unwrap();
        assert_eq!(back.tempo.get(FX_DELAY), TempoSubdiv::Quarter);
        assert!(!serde_json::to_string(&TonexPreset::default()).unwrap().contains("tempo"), "nothing synced, nothing written");
    }

    #[test]
    fn a_new_tempo_moves_synced_times_without_marking_the_preset_edited() {
        let mut mgr = TonexManager::new(egui::Context::default());
        delay_preset(&mut mgr);
        mgr.apply_intent(TonexIntent::SetTempoSync { block: FX_DELAY, subdiv: TempoSubdiv::Eighth });
        mgr.baseline = Some(mgr.live_snapshot()); // saved with 1/8
        assert!(!mgr.is_dirty());
        let before = mgr.fx[FX_DELAY].p[0];
        mgr.apply_intent(TonexIntent::SetBpm(90.0));
        assert!(mgr.fx[FX_DELAY].p[0] > before, "slower tempo, longer delay");
        assert!(!mgr.is_dirty(), "the Time follows the tempo: not an edit");
        mgr.apply_intent(TonexIntent::SetFxParam { block: FX_DELAY, pidx: 2, value: 99 });
        let c = mgr.unsaved_changes().unwrap();
        assert!(c.fx[FX_DELAY].is_some() && c.tempo[FX_DELAY].is_none(), "a real edit still shows");
        assert!(c.synced[FX_DELAY], "and the Time that moved with the BPM isn't one of the changes");
    }

    #[test]
    fn setting_the_time_by_hand_or_changing_the_type_frees_the_block() {
        let mut mgr = TonexManager::new(egui::Context::default());
        delay_preset(&mut mgr);
        mgr.apply_intent(TonexIntent::SetTempoSync { block: FX_DELAY, subdiv: TempoSubdiv::Quarter });
        mgr.apply_intent(TonexIntent::SetFxParam { block: FX_DELAY, pidx: 0, value: 10 });
        assert_eq!(mgr.tempo.get(FX_DELAY), TempoSubdiv::Free, "the knob wins, as on the pedal");
        assert_eq!(mgr.fx[FX_DELAY].p[0], 10);
        mgr.apply_intent(TonexIntent::SetBpm(150.0));
        assert_eq!(mgr.fx[FX_DELAY].p[0], 10, "a free delay keeps its time");
        mgr.apply_intent(TonexIntent::SetTempoSync { block: FX_DELAY, subdiv: TempoSubdiv::Quarter });
        mgr.set_block_category(FX_DELAY, FX_REVERB, true);
        assert_eq!(mgr.tempo.get(FX_DELAY), TempoSubdiv::Free, "a Reverb there doesn't inherit the division");
    }

    #[test]
    fn the_pedal_reports_its_tempo_and_divisions() {
        let mut mgr = TonexManager::new(egui::Context::default());
        delay_preset(&mut mgr);
        let mut st = mgr.known_state_for_test();
        let mut cfg = TonexTempoCfg::default();
        cfg.set(FX_DELAY, TempoSubdiv::Dotted8th);
        st.tempo = Some(tempo::TonexTempoState { cfg, bpm_x10: 1325 });
        mgr.apply_fx_state_fields(0, &st, false);
        assert_eq!(mgr.tempo.get(FX_DELAY), TempoSubdiv::Dotted8th);
        assert_eq!(mgr.bpm, 132.5, "the pedal keeps the tempo");
        st.tempo = None; // older firmware: the preset's own divisions
        mgr.apply_fx_state_fields(0, &st, false);
        assert_eq!(mgr.tempo, mgr.presets()[0].tempo);
    }

    #[test]
    fn taps_go_to_the_pedal_from_v1_3_52() {
        assert!(tonex::PedalFw(Some((1, 3, 52))).tempo());
        assert!(!tonex::PedalFw(Some((1, 3, 51))).tempo());
        assert!(tonex::PedalFw::CURRENT.tempo(), "the bundled firmware has it");
    }

    /// v1.3.41: per-loop tone and "back to the installed firmware" only with firmware that has them.
    #[test]
    fn loop_tone_and_run_installed_follow_the_firmware() {
        let mut mgr = TonexManager::new(egui::Context::default());
        assert!(!mgr.looper_has_tone());
        mgr.fw_ver = Some((1, 3, 40));
        assert!(!mgr.looper_has_tone());
        mgr.fw_ver = Some((1, 3, 41));
        assert!(mgr.looper_has_tone());
        mgr.fw_from_flash = Some(false);
        assert!(!mgr.can_run_installed(), "no pedal connected");
        mgr.apply(TonexIntent::RunInstalledFirmware);
        assert_eq!(mgr.fw_ver, Some((1, 3, 41)), "nothing happens without a pedal");
        assert_eq!(mgr.installed_fw_phrase(), "the installed firmware");
        mgr.fw_installed = Some(tonex::InstalledFirmware::NotInstalled);
        assert_eq!(mgr.installed_fw_phrase(), "the stock ToneX firmware");
        assert!(!mgr.openrig_installed());
        mgr.fw_installed = Some(tonex::InstalledFirmware::Different);
        assert_eq!(mgr.installed_fw_phrase(), "the installed OpenRig");
        assert!(mgr.openrig_installed());
    }

    #[test]
    fn fw_installed_resets_across_ram_boot_and_disconnect() {
        let mut mgr = TonexManager::new(egui::Context::default());
        let mk_tel = |patch: u8, from_flash: bool| tonex::TonexTelemetry {
            fw_major: 1,
            fw_minor: 3,
            fw_patch: patch,
            num_slots: 16,
            active_slot: 0,
            cpu_pct: 20,
            temp_c: None,
            valid_mask: 0x000F,
            gain: 64,
            bass: 64,
            mid: 64,
            treble: 64,
            volume: 64,
            bypass: false,
            route_mode: 0,
            color_idx: 0,
            booted_from_flash: Some(from_flash),
            board: Default::default(),
            board_build: 0,
            board_variant: 0,
            chip_uid: None,
        };

        // 1. Pedal boots from flash on older v1.3.33 -> fw_installed is Same (for v1.3.33).
        mgr.apply_telemetry(mk_tel(33, true));
        assert_eq!(mgr.fw_ver, Some((1, 3, 33)));
        assert_eq!(mgr.fw_from_flash, Some(true));
        assert_eq!(mgr.fw_installed, Some(tonex::InstalledFirmware::Same));

        // 2. Step 1 triggers RebootToSdp -> must clear stale fw_installed / fw_ver / fw_from_flash.
        mgr.apply(TonexIntent::RebootToSdp);
        assert_eq!(mgr.fw_ver, None);
        assert_eq!(mgr.fw_from_flash, None);
        assert_eq!(mgr.fw_installed, None);
        assert!(!mgr.fw_installed_asked);

        // 3. New v1.3.35 boots in RAM (booted_from_flash = false) -> must NEVER inherit stale Same!
        mgr.apply_telemetry(mk_tel(35, false));
        assert_eq!(mgr.fw_ver, Some((1, 3, 35)));
        assert_eq!(mgr.fw_from_flash, Some(false));
        assert_eq!(mgr.fw_installed, None);
        assert!(mgr.fw_installed_asked);

        // 4. Even without an intermediate disconnect, transitioning flash v1.3.33 -> RAM v1.3.35
        //    must still clear stale Same and re-arm the flash comparison query.
        mgr.apply_telemetry(mk_tel(33, true));
        assert_eq!(mgr.fw_installed, Some(tonex::InstalledFirmware::Same));
        mgr.apply_telemetry(mk_tel(35, false));
        assert_eq!(mgr.fw_installed, None);
        assert!(mgr.fw_installed_asked);

        // 5. Disconnect also clears firmware status cleanly.
        mgr.fw_installed = Some(tonex::InstalledFirmware::Different);
        mgr.handle_disconnect();
        assert_eq!(mgr.fw_ver, None);
        assert_eq!(mgr.fw_from_flash, None);
        assert_eq!(mgr.fw_installed, None);
        assert!(!mgr.fw_installed_asked);
    }
}

fn infer_pedal_setlist_from_bank(
    setlists: &[TonexSetlist],
    t: &tonex::TonexTelemetry,
    slot_filled_150: &[bool],
) -> Option<usize> {
    let slot = (t.active_slot as usize).min(MAX_NUM_SLOTS - 1);
    let loaded = (slot < LEGACY_NUM_SLOTS && (t.valid_mask & (1u16 << slot)) != 0)
        || slot_filled_150.get(slot).copied().unwrap_or(false);
    if !loaded {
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

#[cfg(test)]
mod editor_name_tests {
    use super::*;

    /// HELLO carries at most 16 characters; the pedal would cut a longer name.
    #[test]
    fn the_editor_name_fits_hello() {
        let name = editor_name();
        assert!(name.starts_with("OpenRig "));
        assert!(name.len() <= pod_midi::tonex_proto::HELLO_NAME_MAX, "{name}");
        assert!(name.bytes().all(|b| (0x20..=0x7E).contains(&b)));
        assert_eq!(editor_name_for("1.5.15"), "OpenRig 1.5.15");
        assert_eq!(editor_name_for("1.5.16-pedal.2"), "OpenRig 1.5.16p2");
        assert!(editor_name_for("10.10.10-pedal.12").len() <= pod_midi::tonex_proto::HELLO_NAME_MAX);
    }
}

#[cfg(test)]
mod undo_tests {
    use super::*;

    fn mgr() -> TonexManager {
        let mut m = TonexManager::new(egui::Context::default());
        m.keep_bank_files = true;
        m
    }

    fn set(m: &mut TonexManager, block: usize, pidx: usize, value: u8) {
        m.apply(TonexIntent::SetFxParam { block, pidx, value });
    }

    /// The bank goes to disk off the UI thread: the newest bank wins, the one before it becomes
    /// the `.bak`, and a flush (the manager dropping) waits for the write.
    #[test]
    fn the_bank_writer_keeps_the_newest_bank_and_the_one_before() {
        let dir = std::env::temp_dir().join(format!("openrig-bank-writer-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("tonex_presets.json");
        let holds = |bytes: &[u8]| std::fs::read(&path).is_ok_and(|kept| kept == bytes);
        let w = BankWriter::default();
        w.write(&path, b"first".to_vec());
        w.flush();
        crate::eventually("the first bank", || holds(b"first"));
        for i in 0..50 {
            w.write(&path, format!("edit {i}").into_bytes());
        }
        w.flush();
        crate::eventually("the newest wins", || holds(b"edit 49"));
        let bak = std::fs::read(path.with_extension("json.bak")).unwrap();
        assert!(bak.starts_with(b"first") || bak.starts_with(b"edit "), "the one before is the .bak");
        w.write(&path, b"after a flush".to_vec());
        drop(w); // no flush: the thread still finishes the queued write when the sender goes
        crate::eventually("the queued write", || holds(b"after a flush"));

        // Through the manager: a save, then the manager dropped, is on disk.
        let mut m = TonexManager::new(egui::Context::default());
        m.keep_bank_files = false;
        m.bank_path = path.clone();
        m.setlists[0].name = "Saved by the writer".into();
        m.save_bank();
        drop(m);
        let saved = || std::fs::read_to_string(&path).is_ok_and(|text| text.contains("Saved by the writer"));
        crate::eventually("flushed when the manager drops", saved);

        // A failed bank write is recorded and surfaced via take_error() / pump().
        let blocker = dir.join("blocker_file");
        std::fs::write(&blocker, b"not a directory").unwrap();
        let bad_path = blocker.join("tonex_presets.json");
        let w2 = BankWriter::default();
        w2.write(&bad_path, b"{}".to_vec());
        w2.flush();
        assert!(w2.take_error().is_some(), "failed write_atomic must record an error");
        assert!(w2.take_error().is_none(), "take_error clears the recorded error");

        let _ = std::fs::remove_dir_all(&dir);
    }

    fn pack(name: &str) -> TonexSetlist {
        let mut sl = TonexSetlist::empty(crate::starter_pack::SETLIST_NAME);
        sl.slots[0].name = name.into();
        sl
    }

    /// The starter pack comes as a setlist of its own and is selected; nothing goes to the pedal.
    /// Downloading it again replaces that setlist.
    #[test]
    fn the_starter_pack_is_a_setlist_that_an_install_again_replaces() {
        let mut m = mgr();
        let before = m.setlists.len();
        m.active_slot = 5;
        m.selected_slot = 5;
        assert!(m.starter_pack_target().is_none());
        let name = m.commit_starter_pack(pack("Deluxe Reverb"), None);
        assert_eq!(name, crate::starter_pack::SETLIST_NAME);
        assert_eq!(m.setlists.len(), before + 1);
        assert_eq!(m.active_setlist, before);
        assert_eq!(m.presets()[0].name, "Deluxe Reverb");
        assert_eq!((m.active_slot, m.selected_slot), (0, 0), "the pack opens on its first preset, and Push starts there");

        m.switch_setlist(0);
        let target = m.starter_pack_target().expect("the pack's setlist");
        assert_eq!(target.index, before);
        m.commit_starter_pack(pack("Twin Reverb"), Some(&target));
        assert_eq!(m.setlists.len(), before + 1, "replaced, not added");
        assert_eq!((m.active_setlist, m.presets()[0].name.as_str()), (before, "Twin Reverb"));
        assert_ne!(m.setlists[0].name, crate::starter_pack::SETLIST_NAME, "other setlists stay");
    }

    /// The setlist replaced is the one confirmed when the download started, found by its
    /// contents: another setlist renamed "Starter pack" meanwhile stays as it is, and so does the
    /// confirmed one when it was edited (the pack comes beside it).
    #[test]
    fn the_starter_pack_replaces_only_the_setlist_confirmed_at_the_start() {
        let mut m = mgr();
        m.commit_starter_pack(pack("Old pack"), None);
        let pack_idx = m.active_setlist;
        let target = m.starter_pack_target().unwrap();

        // During the download: Main Setlist renamed "Starter pack", and a setlist before the
        // pack deleted (the pack's index moves).
        m.setlists[0].name = crate::starter_pack::SETLIST_NAME.into();
        m.setlists[0].slots[0].name = "Mine".into();
        m.setlists.insert(0, TonexSetlist::empty("Gone soon"));
        m.setlists.remove(0);
        m.setlists.insert(1, TonexSetlist::empty("Moves the pack"));
        m.commit_starter_pack(pack("New pack"), Some(&target));
        assert_eq!(m.setlists[0].slots[0].name, "Mine", "the renamed setlist is not overwritten");
        assert_eq!(m.setlists[pack_idx + 1].slots[0].name, "New pack", "found where it moved to");

        // The confirmed setlist edited meanwhile: kept, and the pack comes as a new one.
        let target = Some(crate::starter_pack::Target { index: pack_idx + 1, before: m.setlists[pack_idx + 1].clone(), first: None, occupied_slots: Vec::new(), dest_snapshot: None });
        m.setlists[pack_idx + 1].slots[3].name = "Edited".into();
        let n = m.setlists.len();
        let name = m.commit_starter_pack(pack("Newer pack"), target.as_ref());
        assert_eq!(m.setlists.len(), n + 1);
        assert_eq!(m.setlists[pack_idx + 1].slots[3].name, "Edited");
        assert_eq!(name, format!("{} (2)", crate::starter_pack::SETLIST_NAME), "a name not in use");
        assert_eq!(m.setlists[n].slots[0].name, "Newer pack");
    }

    /// Into banks of the open setlist: only those slots change (their unsaved edits go, others
    /// stay), the setlist grows to hold them, and it opens on the pack's first preset. A setlist
    /// edited meanwhile is left alone: the pack comes as a setlist of its own.
    #[test]
    fn the_starter_pack_into_banks_changes_only_those_slots() {
        let mut m = mgr();
        let idx = m.active_setlist;
        m.setlists[idx].slots[0].name = "Mine 1".into();
        m.setlists[idx].slots[15].name = "Mine 16".into();
        m.unsaved_drafts[2] = Some(m.preset_snapshot(2));
        m.unsaved_drafts[19] = Some(m.preset_snapshot(0));
        let target = m.starter_pack_slots_target(6, 18).unwrap();
        assert_eq!(target.first, Some(18));
        let mut pack = TonexSetlist::empty(crate::starter_pack::SETLIST_NAME);
        pack.slots = (0..18).map(|i| TonexPreset { name: format!("Pack {}", i + 1), ..TonexPreset::default() }).collect();
        let name = m.commit_starter_pack(pack.clone(), Some(&target));
        let sl = &m.setlists[idx];
        assert_eq!(name, sl.name);
        assert_eq!(sl.slots.len(), 36, "grown to hold the pedal's banks 07-12");
        assert_eq!((sl.slots[0].name.as_str(), sl.slots[15].name.as_str()), ("Mine 1", "Mine 16"));
        assert!(sl.slots[16].name.is_empty() && sl.slots[17].name.is_empty(), "BANK 06's last two stay empty");
        assert_eq!((sl.slots[18].name.as_str(), sl.slots[35].name.as_str()), ("Pack 1", "Pack 18"));
        assert!(m.unsaved_drafts[2].is_some(), "an edit outside the pack's slots stays");
        assert!(m.unsaved_drafts[19].is_none(), "an edit in them goes with the preset replaced");
        assert_eq!((m.active_setlist, m.selected_slot), (idx, 18), "opens on the pack's first preset");

        let target = m.starter_pack_slots_target(0, 18).unwrap();
        m.setlists[idx].slots[1].name = "Edited".into();
        let n = m.setlists.len();
        m.commit_starter_pack(pack, Some(&target));
        assert_eq!(m.setlists.len(), n + 1, "edited meanwhile: a setlist of its own instead");
        assert_eq!((m.setlists[idx].slots[0].name.as_str(), m.setlists[idx].slots[1].name.as_str()), ("Mine 1", "Edited"));
        assert_eq!(m.setlists[n].slots[0].name, "Pack 1");
    }

    /// A pedal with 150 slots shows them in every setlist opened while it is connected: also in
    /// one made after it connected (a starter pack of 18, "+", Showcase, imported setlist, or
    /// telemetry switch), not only the one open then.
    #[test]
    fn a_setlist_opened_on_a_150_slot_pedal_has_its_150_slots() {
        let mut m = mgr();
        m.demo_connected = true;
        m.fw_ver = Some(pod_midi::tonex_proto::SLOTS_150_FW);
        m.ensure_active_setlist_len(MAX_NUM_SLOTS);
        m.active_slot = 105;
        m.selected_slot = 105;
        m.preset_bank = 7;

        let mut p = TonexSetlist::empty(crate::starter_pack::SETLIST_NAME);
        p.slots = (0..18).map(|i| TonexPreset { name: format!("Pack {}", i + 1), ..TonexPreset::default() }).collect();
        m.commit_starter_pack(p, None);
        assert_eq!(m.presets().len(), MAX_NUM_SLOTS, "the pack's setlist");
        assert_eq!((m.active_slot, m.selected_slot, m.preset_bank), (0, 0, 0), "Starter Pack opens on Bank 1 / Slot 1");
        assert_eq!((m.presets()[17].name.as_str(), m.presets()[18].name.as_str()), ("Pack 18", ""), "its presets stay, the rest is empty");

        m.apply(TonexIntent::NewSetlist);
        assert_eq!(m.presets().len(), MAX_NUM_SLOTS, "a new setlist");
        m.switch_setlist(0);
        assert_eq!(m.presets().len(), MAX_NUM_SLOTS, "one that was there before");

        // Showcase loaded while on Bank 8 / Slot 105 expands to 150 and jumps back to Bank 1 / Slot 1.
        m.active_slot = 105;
        m.selected_slot = 105;
        m.preset_bank = 7;
        m.apply(TonexIntent::LoadArtistSetlist);
        assert_eq!(m.presets().len(), MAX_NUM_SLOTS, "the Showcase setlist");
        assert_eq!((m.active_slot, m.selected_slot, m.preset_bank), (0, 0, 0), "Showcase opens on Bank 1 / Slot 1");

        // Reconnect telemetry jumping to a 16-slot pedal setlist on slot 40 grows ONLY the pedal's
        // setlist (leaving the unrelated setlist 0 at 16 slots), avoids clamping slot 40, and follows bank 3.
        let mut m2 = mgr();
        m2.demo_connected = true;
        m2.setlists.push(TonexSetlist::empty("Gig16"));
        let gig_idx = m2.setlists.len() - 1;
        m2.active_setlist = 0;
        m2.pedal_setlist = PedalSetlist::Known(gig_idx);
        m2.synced_after_connect = false;
        m2.apply_telemetry(tonex::TonexTelemetry {
            fw_major: 1,
            fw_minor: 4,
            fw_patch: 44,
            num_slots: 16,
            active_slot: 40,
            cpu_pct: 20,
            valid_mask: 0xFFFF,
            gain: 64,
            bass: 64,
            mid: 64,
            treble: 64,
            volume: 64,
            bypass: false,
            route_mode: 0,
            color_idx: 0,
            booted_from_flash: Some(true),
            board: tonex::Board::ToneXPedal,
            board_build: 0,
            board_variant: 0,
            chip_uid: None,
            temp_c: None,
        });
        assert_eq!(m2.active_setlist, gig_idx);
        assert_eq!(m2.setlists[0].slots.len(), LEGACY_NUM_SLOTS, "unrelated setlist 0 is not mutated before jump");
        assert_eq!(m2.presets().len(), MAX_NUM_SLOTS, "telemetry jump expands pedal setlist");
        assert_eq!(m2.active_slot, 40, "active_slot is not clamped to 15 before expansion");
        assert_eq!(m2.selected_slot, 40);
        assert_eq!(m2.preset_bank, 2, "sidebar bank follows slot 40 (Bank 3)");

        // 16-slot firmware, and no pedal: a setlist keeps its own length.
        for (connected, fw) in [(true, Some((1, 3, 0))), (false, None)] {
            let mut m = mgr();
            m.demo_connected = connected;
            m.fw_ver = fw;
            m.apply(TonexIntent::NewSetlist);
            assert_eq!(m.presets().len(), LEGACY_NUM_SLOTS, "connected {connected}, firmware {fw:?}");
        }
    }

    /// Slots read as TONEX Pedal banks while it is connected and after, not on a ToneX One.
    #[test]
    fn the_pedal_bank_numbering_outlasts_a_disconnect() {
        let mut m = mgr();
        assert!(!m.pedal_banks(), "no pedal yet");
        m.board = Some(tonex::Board::ToneXPedal);
        m.last_board = m.board;
        assert!(m.pedal_banks());
        m.board = None;
        assert!(m.pedal_banks(), "disconnected: still the Pedal's numbering");
        m.board = Some(tonex::Board::ToneXOne);
        m.last_board = m.board;
        assert!(!m.pedal_banks());
    }

    /// Into banks of the open setlist while the slot shown (outside them) has edits only in the
    /// live state: they are stashed under that slot, not lost to the reload of the pack's first.
    #[test]
    fn an_install_into_banks_keeps_the_shown_presets_live_edits() {
        let mut m = mgr();
        let idx = m.active_setlist;
        let base = m.preset_snapshot(5);
        m.active_slot = 5;
        m.selected_slot = 5;
        m.set_from_snapshot(&base);
        m.baseline = Some(base.clone());
        let edited = (base.gain + 25).min(127);
        m.apply(TonexIntent::SetFxParam { block: FX_NAM1, pidx: 0, value: edited });
        assert!(m.is_dirty());
        assert!(m.unsaved_drafts[5].is_none(), "only in the live state so far");

        let target = m.starter_pack_slots_target(6, 18).unwrap();
        let mut p = TonexSetlist::empty(crate::starter_pack::SETLIST_NAME);
        p.slots = (0..18).map(|i| TonexPreset { name: format!("Pack {}", i + 1), ..TonexPreset::default() }).collect();
        m.commit_starter_pack(p, Some(&target));
        assert_eq!((m.active_setlist, m.selected_slot), (idx, 18));
        assert_eq!(m.unsaved_drafts[5].as_ref().map(|d| d.gain), Some(edited), "06 keeps its edit");
    }

    /// Installing while preset 06 of another setlist has unsaved edits: they stay with 06 of that
    /// setlist, not with 01 (the slot the pack opens on).
    #[test]
    fn an_install_keeps_the_open_presets_edits_under_their_own_slot() {
        let mut m = mgr();
        let base = m.preset_snapshot(5);
        m.active_slot = 5;
        m.selected_slot = 5;
        m.set_from_snapshot(&base);
        m.baseline = Some(base.clone());
        let edited = (base.gain + 25).min(127);
        m.apply(TonexIntent::SetFxParam { block: FX_NAM1, pidx: 0, value: edited });
        assert!(m.is_dirty());

        m.commit_starter_pack(pack("Deluxe Reverb"), None);
        assert_eq!(m.setlist_dirty_slots(0), vec![5], "the edit stays on 06");
        m.switch_setlist(0);
        assert_eq!(m.unsaved_drafts[5].as_ref().map(|d| d.gain), Some(edited));
        assert!(m.unsaved_drafts[0].is_none(), "nothing lands in 01's draft");
    }

    /// Reinstalling the pack the pedal plays: the pedal still has the old presets, so the app
    /// browses (slot clicks and edits stay in the app) until Push to Pedal, and doesn't take
    /// the new presets for the ones on the pedal at the next connect either.
    #[test]
    fn reinstalling_the_pack_on_the_pedal_browses_until_push() {
        let mut m = mgr();
        m.commit_starter_pack(pack("Deluxe Reverb"), None);
        let idx = m.active_setlist;
        m.pedal_setlist = PedalSetlist::Known(idx);
        let target = m.starter_pack_target().unwrap();
        m.commit_starter_pack(pack("Twin Reverb"), Some(&target));
        assert_eq!(m.pedal_setlist, PedalSetlist::Replaced);
        assert!(m.pedal_plays_another_setlist(), "the browsing guard holds with no setlist on the pedal");

        // A restart with the flag: the live preset starts as defaults, and nothing from the pedal
        // fills it while browsing. The shown slot is loaded, so no unsaved edit appears.
        m.fx = default_fx_blocks();
        m.nam_cal = Default::default();
        m.baseline = None;
        m.unsaved_drafts = vec![None; MAX_NUM_SLOTS];
        m.setlists[m.active_setlist].slots[0].fx[FX_REVERB].enabled = true;
        m.setlists[m.active_setlist].slots[0].fx[FX_EQ].enabled = false;
        assert!(!m.snapshots_equal(&m.effective_baseline(0), &m.live_snapshot()), "defaults differ from the preset");
        m.show_shown_slot();
        assert!(m.snapshots_equal(&m.effective_baseline(0), &m.live_snapshot()), "no false unsaved edit after a restart");
        // Then the pedal reads back its own slot 01 (the old setlist's preset): it isn't the
        // shown slot's saved copy, so it neither shows nor leaves a draft.
        let p0 = m.presets()[0].clone();
        let stored = pod_midi::tonex::StoredPreset {
            gain: p0.gain,
            bass: p0.bass.wrapping_add(9) & 0x7F,
            mid: p0.mid,
            treble: p0.treble,
            volume: p0.volume.wrapping_add(7) & 0x7F,
            color_idx: p0.color_idx,
            route_mode: 128,
            fx: pod_midi::tonex::TonexFxState {
                slot: 0,
                nam1_ready: true,
                nam2_ready: false,
                cab1_ir_ready: false,
                cab2_ir_ready: false,
                cab1_ir_mode: 0,
                order: p0.chain_order,
                lanes: p0.block_lane,
                split: p0.split,
                cab_mics: p0.cab_mics,
                eq_ext: None,
                eq_ext_blocks: [None; FX_NUM_BLOCKS],
                knobs: None,
                eq_cuts: None,
                fx_tone: None,
                mtap: None,
                tempo: None,
                dyneq: None,
                nam_cal: None,
                eq_cut_ext: None,
                blocks: {
                    let mut b = p0.fx;
                    b[FX_EQ].p[0] = b[FX_EQ].p[0].wrapping_add(9) & 0x7F;
                    b
                },
            },
        };
        m.baseline = None; // as a connect leaves it
        m.on_stored_preset(0, Some(&stored));
        assert_ne!(m.route_mode, 128, "the pedal's slot doesn't show");
        m.stash_active_if_dirty();
        assert!(m.unsaved_drafts[0].is_none(), "the pedal's own slot leaves no draft on the shown one");
        // A preset the pedal saved on its own isn't taken into the shown setlist either.
        let before = serde_json::to_value(&m.setlists[m.active_setlist]).unwrap();
        m.on_autosave_state(pod_midi::tonex::AutosaveState { enabled: true, saved_mask: 1, writable: true, page: 0 });
        m.on_stored_preset(0, Some(&stored));
        assert_eq!(serde_json::to_value(&m.setlists[m.active_setlist]).unwrap(), before);
        let (dto_ps, dto_rep) = m.pedal_setlist.to_persisted();
        let bank: PresetBank = serde_json::from_str(&serde_json::to_string(&PresetBank {
            pedal_setlist: dto_ps,
            pedal_setlist_replaced: dto_rep,
            ..PresetBank::default_bank()
        })
        .unwrap())
        .unwrap();
        assert!(bank.pedal_setlist_replaced, "kept across a restart");
    }

    #[test]
    fn a_pushed_preset_counts_as_saved_once_the_pedal_says_so() {
        let mut m = mgr();
        let pushed = |note: &str| Some(format!("Pushed 3 preset(s) from \"Live\" to ToneX One{note}"));
        m.status = pushed(STORING_NOTE);
        m.presets_stored(0);
        assert_eq!((m.status.clone(), m.error.clone()), (pushed(STORED_NOTE), None));
        m.status = pushed(STORING_NOTE);
        m.presets_stored(2);
        assert_eq!(m.status, pushed(""), "nothing says they are saved");
        assert!(m.error.as_ref().is_some_and(|e| e.contains("could not write presets to flash")));
    }

    #[test]
    fn a_slider_drag_is_one_step_and_redo_puts_it_back() {
        let mut m = mgr();
        let start = m.fx[FX_DELAY].p[1];
        for v in [10, 20, 30] {
            set(&mut m, FX_DELAY, 1, v);
        }
        assert_eq!(m.undo_label(), Some("Stereo Delay setting"));
        m.apply(TonexIntent::Undo);
        assert_eq!(m.fx[FX_DELAY].p[1], start);
        assert_eq!(m.undo_label(), None, "the whole drag was one step");
        m.apply(TonexIntent::Redo);
        assert_eq!(m.fx[FX_DELAY].p[1], 30);
        assert_eq!(m.redo_label(), None);
    }

    #[test]
    fn separate_settings_are_separate_steps_and_a_new_edit_drops_redo() {
        let mut m = mgr();
        let (d, r) = (m.fx[FX_DELAY].p[1], m.fx[FX_REVERB].p[1]);
        set(&mut m, FX_DELAY, 1, d.wrapping_add(1) & 0x7F);
        set(&mut m, FX_REVERB, 1, r.wrapping_add(1) & 0x7F);
        m.apply(TonexIntent::Undo);
        assert_eq!(m.fx[FX_REVERB].p[1], r);
        assert_ne!(m.fx[FX_DELAY].p[1], d, "only the last step went back");
        assert!(m.redo_label().is_some());
        set(&mut m, FX_REVERB, 2, 5);
        assert_eq!(m.redo_label(), None, "a new edit replaces what could be redone");
        m.apply(TonexIntent::Undo);
        m.apply(TonexIntent::Undo);
        assert_eq!((m.fx[FX_DELAY].p[1], m.fx[FX_REVERB].p[1]), (d, r));
    }

    #[test]
    fn dragging_back_to_the_start_leaves_no_step() {
        let mut m = mgr();
        let start = m.fx[FX_DELAY].p[1];
        set(&mut m, FX_DELAY, 1, start.wrapping_add(5) & 0x7F);
        set(&mut m, FX_DELAY, 1, start);
        assert_eq!(m.undo_label(), None);
    }

    #[test]
    fn tempo_comes_back_with_undo() {
        let mut m = mgr();
        m.apply(TonexIntent::SetBpm(120.0));
        m.undo = (0..MAX_NUM_SLOTS).map(|_| UndoHistory::default()).collect();
        m.apply(TonexIntent::SetBpm(90.0));
        m.apply(TonexIntent::Undo);
        assert_eq!(m.bpm, 120.0);
    }

    #[test]
    fn ext_ctrl_knob_assign_event_and_fx_state_preserve() {
        let mut m = mgr();
        let dly_mix = TonexKnobTarget { block: FX_DELAY as u8, pidx: 2 };
        let rev_mix = TonexKnobTarget { block: FX_REVERB as u8, pidx: 2 };
        assert_eq!(m.knob_mode, KnobMode::Factory);
        assert_eq!(m.knobs.ext_ctrl, None);

        // Assigning EXT CONTROL on a Factory preset switches to Custom without touching rotary knobs.
        m.apply(TonexIntent::SetExtCtrlKnob { target: Some(dly_mix) });
        assert_eq!(m.knob_mode, KnobMode::Custom);
        assert_eq!(m.knobs.ext_ctrl, Some(dly_mix));
        assert_eq!(m.knobs.layers, [[None; 4]; 2]);

        // Clearing returns EXT CONTROL to built-in Master Volume.
        m.apply(TonexIntent::SetExtCtrlKnob { target: None });
        assert_eq!(m.knobs.ext_ctrl, None);

        // Global mode routes EXT CONTROL edits to global_knobs.
        m.apply(TonexIntent::SetKnobMode(KnobMode::Global));
        m.apply(TonexIntent::SetExtCtrlKnob { target: Some(rev_mix) });
        assert_eq!(m.global_knobs.ext_ctrl, Some(rev_mix));
        assert_eq!(m.effective_knobs().ext_ctrl, Some(rev_mix));

        // Incoming V16ExtCtrl updates stored + PC + live for a clean slot.
        m.apply(TonexIntent::SetKnobMode(KnobMode::Custom));
        m.apply(TonexIntent::SetExtCtrlKnob { target: Some(dly_mix) });
        let mut snap = m.preset_snapshot(0);
        snap.knob_mode = KnobMode::Factory;
        snap.knobs = TonexKnobMap::default();
        m.pedal_stored[0] = Some(snap.clone());
        m.baseline = Some(snap);
        m.apply_v16_event(TonexEvent::V16ExtCtrl { target: Some(2), ext_ctrl: Some(rev_mix) });
        assert_eq!(m.setlists[m.active_setlist].slots[2].knobs.ext_ctrl, Some(rev_mix));
        assert_eq!(m.setlists[m.active_setlist].slots[2].knob_mode, Some(KnobMode::Custom));

        // Incoming V16ExtCtrl must NOT overwrite an unsaved live edit.
        m.apply_v16_event(TonexEvent::V16ExtCtrl { target: None, ext_ctrl: Some(rev_mix) });
        assert_eq!(m.knobs.ext_ctrl, Some(dly_mix));

        // Clean slot accepts V16ExtCtrl even when readback suppression is armed & draft_replayed_slot is set.
        let mut clean = mgr();
        clean.active_slot = 0;
        let mut base = clean.preset_snapshot(0);
        base.knob_mode = KnobMode::Factory;
        base.knobs = TonexKnobMap::default();
        clean.baseline = Some(base.clone());
        clean.pedal_stored[0] = Some(base);
        clean.draft_replayed_slot = Some(0);
        clean.arm_readback_suppression(500);
        clean.apply_v16_event(TonexEvent::V16ExtCtrl { target: Some(0), ext_ctrl: Some(rev_mix) });
        assert_eq!(clean.knobs.ext_ctrl, Some(rev_mix));
        assert_eq!(clean.baseline.as_ref().unwrap().knobs.ext_ctrl, Some(rev_mix));
        assert_eq!(clean.setlists[clean.active_setlist].slots[0].knobs.ext_ctrl, Some(rev_mix));

        // Global preset must NOT be polluted by incoming V16ExtCtrl.
        let mut glob = mgr();
        glob.active_slot = 0;
        glob.knob_mode = KnobMode::Global;
        glob.knobs = TonexKnobMap::default();
        let mut gsnap = glob.preset_snapshot(0);
        gsnap.knob_mode = KnobMode::Global;
        gsnap.knobs = TonexKnobMap::default();
        glob.pedal_stored[0] = Some(gsnap.clone());
        glob.baseline = Some(gsnap);
        glob.setlists[glob.active_setlist].slots[0].knob_mode = Some(KnobMode::Global);
        glob.setlists[glob.active_setlist].slots[0].knobs = TonexKnobMap::default();
        glob.apply_v16_event(TonexEvent::V16ExtCtrl { target: Some(0), ext_ctrl: Some(rev_mix) });
        glob.apply_v16_event(TonexEvent::V16ExtCtrl { target: None, ext_ctrl: Some(rev_mix) });
        assert_eq!(glob.knobs.ext_ctrl, None);
        assert_eq!(glob.pedal_stored[0].as_ref().unwrap().knobs.ext_ctrl, None);
        assert_eq!(glob.setlists[glob.active_setlist].slots[0].knobs.ext_ctrl, None);

        // Subsequent 0x73 FX state dump preserves ext_ctrl on Custom preset.
        m.draft_replayed_slot = Some(m.active_slot);
        let mut fx_st = tonex::TonexFxState {
            slot: m.active_slot,
            nam1_ready: true,
            nam2_ready: false,
            cab1_ir_ready: false,
            cab2_ir_ready: false,
            cab1_ir_mode: 0,
            order: m.chain_order,
            lanes: m.block_lane,
            split: m.split,
            cab_mics: m.cab_mics,
            eq_ext: None,
            eq_ext_blocks: [None; FX_NUM_BLOCKS],
            knobs: Some(TonexKnobMap::default().to_wire()),
            eq_cuts: None,
            fx_tone: None,
            mtap: None,
            tempo: None,
            dyneq: None,
            nam_cal: None,
            eq_cut_ext: None,
            blocks: m.fx,
        };
        m.apply_fx_state(fx_st.clone());
        assert_eq!(m.knobs.ext_ctrl, Some(dly_mix));
        fx_st.knobs = Some([0x7F; 16]);
        m.apply_fx_state(fx_st);
        assert_eq!(m.knobs.ext_ctrl, Some(dly_mix));
    }

    #[test]
    fn pedal_fs_stomp_mode_unsaved_undo_and_bulk_extras_preserve() {
        use pod_midi::tonex::{
            TonexPedalFsCfg, TonexPedalFsSlot, FX_NAM2, PEDAL_FS_FREEZE, PEDAL_FS_TAP_TEMPO,
        };
        let mut m = mgr();
        m.fw_ver = Some(pod_midi::tonex::PEDAL_FS_FW);
        m.board = Some(tonex::Board::ToneXPedal);
        m.baseline = Some(m.live_snapshot());
        assert!(!m.is_dirty());

        let custom = TonexPedalFsCfg {
            switches: [
                TonexPedalFsSlot::toggle_block(FX_NAM2 as u8),
                TonexPedalFsSlot::simple(PEDAL_FS_TAP_TEMPO),
                TonexPedalFsSlot::simple(PEDAL_FS_FREEZE),
            ],
            ext_switches: [
                TonexPedalFsSlot::select_scene(3),
                TonexPedalFsSlot::simple(pod_midi::tonex::PEDAL_FS_NONE),
            ],
        };
        m.apply(TonexIntent::SetPedalFs(custom));
        assert_eq!(m.v16_extras.pedal_fs, custom);
        assert!(m.is_dirty(), "editing stomp switches marks preset unsaved");
        let ch = m.unsaved_changes().expect("unsaved changes present");
        assert_eq!(ch.v16_extras.unwrap().pedal_fs, TonexPedalFsCfg::default());

        // Undo restores default stomp switches cleanly.
        m.apply(TonexIntent::Undo);
        assert_eq!(m.v16_extras.pedal_fs, TonexPedalFsCfg::default());
        assert!(!m.is_dirty());

        // Incoming V16PedalFs updates stored + PC + live + baseline for a clean slot,
        // and a subsequent V16BulkExtras (0x6B 0x07) MUST preserve pedal_fs.
        let snap = m.live_snapshot();
        m.pedal_stored[0] = Some(snap);
        m.apply_v16_event(TonexEvent::V16PedalFs { target: Some(0), cfg: custom });
        assert_eq!(m.v16_extras.pedal_fs, custom);
        assert_eq!(m.baseline.as_ref().unwrap().v16_extras.pedal_fs, custom);
        assert_eq!(m.pedal_stored[0].as_ref().unwrap().v16_extras.pedal_fs, custom);
        assert_eq!(m.setlists[m.active_setlist].slots[0].v16_extras.pedal_fs, custom);

        let mut bulk = TonexV16PresetExtras::default();
        bulk.looper_pos = 1;
        m.apply_v16_event(TonexEvent::V16BulkExtras { target: Some(0), extras: bulk });
        assert_eq!(m.v16_extras.looper_pos, 1);
        assert_eq!(m.v16_extras.pedal_fs, custom, "V16BulkExtras must preserve pedal_fs");
        assert_eq!(m.baseline.as_ref().unwrap().v16_extras.pedal_fs, custom);
        assert_eq!(m.pedal_stored[0].as_ref().unwrap().v16_extras.pedal_fs, custom);

        // Clean slot accepts V16PedalFs even AFTER apply_fx_state (which arms draft_replayed_slot)
        // and arm_readback_suppression, AND a subsequent 0x63 SlotState (on_stored_preset) preserves it!
        let mut conn = mgr();
        conn.fw_ver = Some(pod_midi::tonex::PEDAL_FS_FW);
        conn.board = Some(tonex::Board::ToneXPedal);
        conn.arm_readback_suppression(500);
        let fx_st = tonex::TonexFxState {
            slot: 0,
            nam1_ready: true,
            nam2_ready: false,
            cab1_ir_ready: false,
            cab2_ir_ready: false,
            cab1_ir_mode: 0,
            order: conn.chain_order,
            lanes: conn.block_lane,
            split: conn.split,
            cab_mics: conn.cab_mics,
            eq_ext: None,
            eq_ext_blocks: [None; FX_NUM_BLOCKS],
            knobs: None,
            eq_cuts: None,
            fx_tone: None,
            mtap: None,
            tempo: None,
            dyneq: None,
            nam_cal: None,
            eq_cut_ext: None,
            blocks: conn.fx,
        };
        conn.apply_fx_state(fx_st.clone());
        assert_eq!(conn.draft_replayed_slot, Some(0));
        conn.pedal_stored[0] = Some(conn.live_snapshot());
        conn.apply_v16_event(TonexEvent::V16PedalFs { target: Some(0), cfg: custom });
        assert_eq!(conn.v16_extras.pedal_fs, custom, "V16PedalFs must update live even when draft_replayed_slot is set");
        assert_eq!(conn.baseline.as_ref().unwrap().v16_extras.pedal_fs, custom);
        assert_eq!(conn.setlists[conn.active_setlist].slots[0].v16_extras.pedal_fs, custom);
        assert!(!conn.is_dirty());

        // Subsequent 0x63 SlotState arriving after V16PedalFs must NOT wipe pedal_stored or baseline
        // back to stale PC defaults (even when PC still holds defaults).
        conn.setlists[conn.active_setlist].slots[0].v16_extras.pedal_fs = TonexPedalFsCfg::default();
        let stored = tonex::StoredPreset {
            gain: conn.gain,
            bass: conn.bass,
            mid: conn.mid,
            treble: conn.treble,
            volume: conn.volume,
            color_idx: conn.color_idx,
            route_mode: conn.route_mode,
            fx: fx_st,
        };
        conn.on_stored_preset(0, Some(&stored));
        assert_eq!(conn.pedal_stored[0].as_ref().unwrap().v16_extras.pedal_fs, custom);
        assert_eq!(conn.baseline.as_ref().unwrap().v16_extras.pedal_fs, custom);
        assert!(!conn.is_dirty(), "0x63 after V16PedalFs must not cause false unsaved dot");
    }

    #[test]
    fn another_setlist_becoming_active_drops_the_history() {
        let mut m = mgr();
        assert!(m.setlists.len() >= 2);
        let v = m.fx[FX_DELAY].p[1].wrapping_add(1) & 0x7F;
        set(&mut m, FX_DELAY, 1, v);
        assert!(m.undo_label().is_some());
        // As on connect, when the pedal turns out to hold another setlist.
        m.active_setlist = (m.active_setlist + 1) % m.setlists.len();
        assert_eq!(m.undo_label(), None);
        let v = m.fx[FX_DELAY].p[1];
        m.apply(TonexIntent::Undo);
        assert_eq!(m.fx[FX_DELAY].p[1], v, "the other setlist's step isn't applied");
    }

    #[test]
    fn an_edit_that_changes_nothing_is_not_a_step() {
        let mut m = mgr();
        let v = m.fx[FX_DELAY].p[1];
        set(&mut m, FX_DELAY, 1, v);
        assert_eq!(m.undo_label(), None);
    }

    #[test]
    fn the_same_setting_after_a_pause_is_a_new_step() {
        let mut m = mgr();
        let start = m.fx[FX_DELAY].p[1];
        set(&mut m, FX_DELAY, 1, 10);
        m.undo[m.active_slot as usize].past.last_mut().unwrap().at -= UNDO_MERGE_WINDOW;
        set(&mut m, FX_DELAY, 1, 20);
        m.apply(TonexIntent::Undo);
        assert_eq!(m.fx[FX_DELAY].p[1], 10);
        m.apply(TonexIntent::Undo);
        assert_eq!(m.fx[FX_DELAY].p[1], start);
    }

    #[test]
    fn history_is_per_preset_and_an_ir_change_clears_it() {
        let mut m = mgr();
        m.active_slot = 0;
        set(&mut m, FX_DELAY, 1, 11);
        assert!(m.undo_label().is_some());
        m.active_slot = 1;
        assert_eq!(m.undo_label(), None, "preset 2 has its own history");
        m.active_slot = 0;
        assert!(m.undo_label().is_some());
        m.apply(TonexIntent::ClearIr { slot: 0, cab_unit: 0 });
        assert_eq!(m.undo_label(), None, "an IR changed on the pedal: nothing to replay");
        assert_eq!(m.undo_nesting, 0);
    }

    #[test]
    fn input_and_output_settings_undo_too() {
        let mut m = mgr();
        m.vol_follow_knob = true;
        let (trim, boost, vol) = (m.input_trim_cc, m.hp_boost_cc, m.volume);
        m.apply(TonexIntent::SetCc { cc: CC_INPUT_TRIM, value: trim ^ 0x10 });
        m.apply(TonexIntent::SetCc { cc: CC_HP_BOOST, value: boost ^ 0x10 });
        m.apply(TonexIntent::SetCc { cc: CC_VOLUME, value: vol ^ 0x10 });
        assert_eq!(m.undo_label(), Some("Volume"));
        m.apply(TonexIntent::Undo);
        assert_eq!(m.volume, vol, "output volume even while it follows the knob");
        m.apply(TonexIntent::Undo);
        assert_eq!(m.hp_boost_cc, boost);
        m.apply(TonexIntent::Undo);
        assert_eq!(m.input_trim_cc, trim);
        m.apply(TonexIntent::Redo);
        assert_eq!(m.input_trim_cc, trim ^ 0x10);
    }

    #[test]
    fn the_twin_echos_own_settings_undo_and_redo_one_by_one() {
        let mut m = mgr();
        m.fx[FX_DELAY].model = pod_midi::tonex::FX_MODEL_TWIN_ECHO;
        let steps = [[0; 4], [0, 60, 0, 0], [0, 60, 90, 0], [0, 60, 90, 2]];
        for params in &steps[1..] {
            m.apply(TonexIntent::SetV16FxExtP { block: FX_DELAY, params: *params });
            // a second later: an edit of its own
            m.undo[m.active_slot as usize].past.last_mut().unwrap().at -= UNDO_MERGE_WINDOW * 2;
        }
        for params in steps[..3].iter().rev() {
            m.apply(TonexIntent::Undo);
            assert_eq!(m.v16_extras.fx_ext_p[FX_DELAY], *params);
        }
        for params in &steps[1..] {
            m.apply(TonexIntent::Redo);
            assert_eq!(m.v16_extras.fx_ext_p[FX_DELAY], *params);
        }
    }

    #[test]
    fn undo_keeps_changes_it_did_not_make() {
        let mut m = mgr();
        let start = m.fx[FX_DELAY].p[1];
        set(&mut m, FX_DELAY, 1, start.wrapping_add(9) & 0x7F);
        // The pedal's Gain knob turned afterwards (comes in from the pedal, not through apply).
        m.gain = m.gain.wrapping_add(20) & 0x7F;
        let gain = m.gain;
        m.apply(TonexIntent::Undo);
        assert_eq!(m.fx[FX_DELAY].p[1], start);
        assert_eq!(m.gain, gain, "the knob turn stays");
    }

    #[test]
    fn undo_on_one_preset_keeps_pedal_wide_settings_changed_on_another() {
        let mut m = mgr();
        m.active_slot = 0;
        let v = m.fx[FX_DELAY].p[1].wrapping_add(3) & 0x7F;
        set(&mut m, FX_DELAY, 1, v);
        m.active_slot = 1;
        let trim = m.input_trim_cc.wrapping_add(10) & 0x7F;
        m.apply(TonexIntent::SetCc { cc: CC_INPUT_TRIM, value: trim });
        m.active_slot = 0;
        m.apply(TonexIntent::Undo);
        assert_eq!(m.input_trim_cc, trim);
    }

    #[test]
    fn a_drag_back_to_the_start_keeps_redo() {
        let mut m = mgr();
        let start = m.fx[FX_REVERB].p[1];
        set(&mut m, FX_REVERB, 1, start.wrapping_add(4) & 0x7F);
        m.apply(TonexIntent::Undo);
        assert!(m.redo_label().is_some());
        let e = m.fx[FX_EQ].p[0];
        set(&mut m, FX_EQ, 0, e.wrapping_add(4) & 0x7F);
        set(&mut m, FX_EQ, 0, e);
        assert!(m.redo_label().is_some(), "nudged and put back: nothing changed, redo stays");
        let d = m.fx[FX_DELAY].p[2];
        set(&mut m, FX_DELAY, 2, d.wrapping_add(4) & 0x7F);
        assert_eq!(m.redo_label(), None, "a real edit drops redo");
    }

    #[test]
    fn discarding_another_presets_edits_drops_its_history() {
        let mut m = mgr();
        m.active_slot = 0;
        let v = m.fx[FX_DELAY].p[1].wrapping_add(3) & 0x7F;
        set(&mut m, FX_DELAY, 1, v);
        m.active_slot = 1;
        m.apply(TonexIntent::RevertSlot(0));
        m.active_slot = 0;
        assert_eq!(m.undo_label(), None);
    }

    #[test]
    fn a_knob_turned_during_a_drag_stays_out_of_the_step() {
        let mut m = mgr();
        let start = m.fx[FX_DELAY].p[2];
        set(&mut m, FX_DELAY, 2, start.wrapping_add(3) & 0x7F);
        m.gain = m.gain.wrapping_add(20) & 0x7F; // the pedal's Gain knob, mid-drag
        let gain = m.gain;
        set(&mut m, FX_DELAY, 2, start.wrapping_add(6) & 0x7F);
        m.apply(TonexIntent::Undo);
        assert_eq!(m.fx[FX_DELAY].p[2], start);
        assert_eq!(m.gain, gain);
    }

    #[test]
    fn an_edit_after_undo_does_not_merge_into_an_older_step() {
        let mut m = mgr();
        let (d, r) = (m.fx[FX_DELAY].p[1], m.fx[FX_REVERB].p[1]);
        set(&mut m, FX_DELAY, 1, d.wrapping_add(5) & 0x7F);
        set(&mut m, FX_REVERB, 1, r.wrapping_add(5) & 0x7F);
        m.apply(TonexIntent::Undo);
        set(&mut m, FX_DELAY, 1, d.wrapping_add(9) & 0x7F);
        m.apply(TonexIntent::Undo);
        assert_eq!(m.fx[FX_DELAY].p[1], d.wrapping_add(5) & 0x7F, "only the new edit went back");
    }

    #[test]
    fn global_knob_assignments_are_undoable() {
        let mut m = mgr();
        m.apply(TonexIntent::SetKnobMode(KnobMode::Global));
        let before = m.global_knobs;
        m.apply(TonexIntent::SetKnob { layer: 0, knob: 1, target: Some(TonexKnobTarget { block: FX_REVERB as u8, pidx: 2 }) });
        assert_ne!(m.global_knobs, before);
        m.apply(TonexIntent::Undo);
        assert_eq!(m.global_knobs, before);
    }

    /// A/B: each side keeps its own NAM capture. A capture loaded while listening to B is B's;
    /// flipping back to A puts A's capture back (and the other way round).
    #[test]
    fn a_b_sides_keep_their_own_nam_capture() {
        let dir = std::env::temp_dir().join(format!("openrig-ab-nam-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let (a, b) = (dir.join("a.nam"), dir.join("b.nam"));
        std::fs::write(&a, b"x").unwrap();
        std::fs::write(&b, b"x").unwrap();
        let (a, b) = (a.to_string_lossy().into_owned(), b.to_string_lossy().into_owned());
        let mut m = mgr();
        let slot = m.active_slot as usize;
        m.presets_mut()[slot].capture_path = Some(a.clone());
        m.sync_live_ir_from_preset(slot as u8);
        let live = |m: &TonexManager| m.nam_in(slot, 0).path;
        m.apply(TonexIntent::ToggleAbCompare); // reference taken, listening to A
        m.apply(TonexIntent::ToggleAbCompare); // listening to B
        assert!(m.ab_compare.as_ref().unwrap().listening_b);
        // A capture loaded on B.
        m.put_nam(slot as u8, 0, NamAsset { path: Some(b.clone()), ..Default::default() });
        m.apply(TonexIntent::ToggleAbCompare); // back to A
        assert_eq!(live(&m).as_deref(), Some(a.as_str()), "A has its own capture");
        m.apply(TonexIntent::ToggleAbCompare); // B again
        assert_eq!(live(&m).as_deref(), Some(b.as_str()), "B keeps the one loaded on it");
        assert_eq!(m.presets()[slot].capture_path.as_deref(), Some(a.as_str()), "nothing saved without Save");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A capture loaded into the preset that's playing is an unsaved edit, like a knob (v1.5.14,
    /// the A/B test that reopened as "saved"): the saved preset keeps its capture until Save, and
    /// Reset brings it back.
    #[test]
    fn a_capture_load_is_an_unsaved_edit_until_save() {
        let mut m = mgr();
        let slot = m.active_slot;
        let idx = slot as usize;
        m.presets_mut()[idx].capture_path = Some("C:/caps/saved.nam".into());
        m.sync_live_ir_from_preset(slot);
        m.baseline = Some(m.preset_snapshot(slot));
        assert!(!m.is_dirty());

        m.put_nam(slot, 0, NamAsset { path: Some("C:/caps/test.nam".into()), name: "test".into(), ..Default::default() });
        assert!(m.is_dirty(), "a new capture is an unsaved edit");
        assert_eq!(m.presets()[idx].capture_path.as_deref(), Some("C:/caps/saved.nam"), "the saved preset keeps its capture");
        assert_eq!(m.file_in(idx, 0, false), Some("C:/caps/test.nam"), "the browser marks the one playing");

        m.apply(TonexIntent::RevertSlot(slot));
        assert_eq!(m.nam_in(idx, 0).path.as_deref(), Some("C:/caps/saved.nam"), "Reset brings the saved capture back");
        assert!(!m.is_dirty());

        m.put_nam(slot, 0, NamAsset { path: Some("C:/caps/keeper.nam".into()), ..Default::default() });
        m.apply(TonexIntent::SaveSlot(slot));
        assert_eq!(m.presets()[idx].capture_path.as_deref(), Some("C:/caps/keeper.nam"), "Save keeps it");
        assert!(!m.is_dirty());
    }

    /// Clear NAM 2 on the preset that's playing is unsaved too.
    #[test]
    fn clearing_nam_2_is_an_unsaved_edit() {
        let mut m = mgr();
        let slot = m.active_slot;
        let idx = slot as usize;
        m.presets_mut()[idx].nam2_capture_path = Some("C:/caps/two.nam".into());
        m.sync_live_ir_from_preset(slot);
        m.baseline = Some(m.preset_snapshot(slot));
        m.apply(TonexIntent::ClearNam2(slot));
        assert!(m.nam_in(idx, 1).path.is_none());
        assert_eq!(m.presets()[idx].nam2_capture_path.as_deref(), Some("C:/caps/two.nam"));
        assert!(m.is_dirty());
    }

    /// Opened without a pedal, the app shows the saved preset, and that is no unsaved edit: nothing
    /// is marked and nothing is kept for the next start.
    #[test]
    fn opening_without_a_pedal_is_not_an_edit() {
        let mut m = mgr();
        // The live state is still the start-up one; the first preset saved is another sound.
        m.presets_mut()[0].fx[FX_DELAY].p[1] ^= 1;
        m.presets_mut()[0].route_mode = 128;
        m.show_shown_slot();
        let saved = m.preset_snapshot(m.active_slot);
        assert!(m.snapshots_equal(&saved, &m.live_snapshot()), "the saved preset is what shows");
        assert!(!m.is_dirty());
        assert!(m.unsaved_changes().is_none());
        assert!(m.draft_file().is_empty(), "nothing to keep");
    }

    /// v1.5.14 to v1.6.0-rc.17 kept the app's start-up settings as an edit of the first preset.
    /// Those files are still around: that entry goes, real edits stay.
    #[test]
    fn a_start_up_state_kept_by_an_older_version_is_dropped() {
        use crate::drafts_store::{DraftFile, SetlistDrafts, SlotDraft};
        let mut m = mgr();
        let mut saved = m.presets()[0].clone();
        saved.capture_path = Some("C:/caps/saved.nam".into());
        saved.fx[FX_DELAY].p[1] ^= 1;
        m.presets_mut()[0] = saved.clone();
        m.show_shown_slot();

        let mut start_up = saved.clone();
        snapshot_into_preset(&mut start_up, &start_up_state(&saved, 0));
        let mut edited = start_up.clone();
        edited.fx[FX_REVERB].p[0] ^= 1;
        let kept = |preset: &TonexPreset| DraftFile {
            version: 1,
            setlists: vec![SetlistDrafts { setlist: m.active_setlist, slots: vec![SlotDraft { slot: 0, preset: preset.clone() }] }],
        };
        let (phantom, real) = (kept(&start_up), kept(&edited));

        m.restore_drafts(phantom);
        m.show_shown_slot();
        assert!(m.unsaved_drafts[0].is_none() && !m.drafts_from_disk);
        assert!(!m.is_dirty() && m.draft_file().is_empty());

        m.restore_drafts(real);
        m.show_shown_slot();
        assert!(m.is_dirty(), "an edit someone made is kept");
        assert_eq!(m.fx[FX_REVERB].p[0], edited.fx[FX_REVERB].p[0]);
    }

    /// Unsaved edits outlive the app (`tonex_drafts.json`): the next start knows the preset as
    /// unsaved instead of taking what the pedal plays for the saved one.
    #[test]
    fn unsaved_edits_outlive_a_restart() {
        let mut m = mgr();
        let slot = m.active_slot;
        let idx = slot as usize;
        m.presets_mut()[idx].capture_path = Some("C:/caps/saved.nam".into());
        m.sync_live_ir_from_preset(slot);
        m.baseline = Some(m.preset_snapshot(slot));
        m.put_nam(slot, 0, NamAsset { path: Some("C:/caps/test.nam".into()), ..Default::default() });
        let v = m.fx[FX_DELAY].p[1].wrapping_add(5) & 0x7F;
        set(&mut m, FX_DELAY, 1, v);
        let file = m.draft_file();
        assert_eq!(file.setlists.len(), 1);
        assert_eq!(file.setlists[0].slots[0].preset.capture_path.as_deref(), Some("C:/caps/test.nam"));

        // Next start: the same saved bank, the drafts file read back.
        let mut next = mgr();
        next.presets_mut()[idx].capture_path = Some("C:/caps/saved.nam".into());
        next.sync_live_ir_from_preset(slot);
        next.restore_drafts(file);
        next.show_shown_slot();
        let draft = next.unsaved_drafts[idx].as_ref().expect("the draft is back");
        assert_eq!(draft.nam[0].path.as_deref(), Some("C:/caps/test.nam"));
        assert_eq!(draft.fx[FX_DELAY].p[1], v);
        assert_eq!(next.presets()[idx].capture_path.as_deref(), Some("C:/caps/saved.nam"), "the saved preset is untouched");
        assert!(next.is_dirty(), "shown as unsaved");
        assert!(next.drafts_from_disk, "the first connect follows the pedal's preset");

        // Connected: the pedal's stored preset (`0x63`) is the saved one; it reports the preset
        // (the draft is replayed), then reports it again.
        next.baseline = None;
        next.pedal_stored[idx] = Some(next.preset_snapshot(slot));
        next.synced_after_connect = false;
        let d = next.unsaved_drafts[idx].clone().unwrap();
        next.apply_telemetry(TonexTelemetry {
            fw_major: 1,
            fw_minor: 3,
            fw_patch: 72,
            active_slot: slot,
            num_slots: NUM_SLOTS as u8,
            valid_mask: 0xFFFF,
            gain: d.gain,
            bass: d.bass,
            mid: d.mid,
            treble: d.treble,
            volume: d.volume,
            color_idx: d.color_idx,
            route_mode: 0,
            bypass: false,
            cpu_pct: 40,
            temp_c: None,
            booted_from_flash: Some(true),
            board: Default::default(),
            board_build: 0,
            board_variant: 0,
            chip_uid: None,
        });
        assert!(next.unsaved_drafts[idx].is_some(), "a new connection keeps the kept edits");
        let st = next.known_state_for_test();
        next.apply_fx_state(st.clone());
        next.suppress_hw_readback_until = None;
        next.apply_fx_state(st);
        assert_eq!(next.nam_in(idx, 0).path.as_deref(), Some("C:/caps/test.nam"), "a later report keeps the draft's capture");
        assert!(next.is_dirty());
    }

    #[test]
    fn taking_an_a_b_reference_keeps_the_history() {
        let mut m = mgr();
        let v = m.fx[FX_DELAY].p[1].wrapping_add(3) & 0x7F;
        set(&mut m, FX_DELAY, 1, v);
        m.apply(TonexIntent::ToggleAbCompare);
        assert!(m.undo_label().is_some());
    }

    #[test]
    fn four_tap_settings_are_undoable() {
        let mut m = mgr();
        let before = m.mtap;
        let mut cfg = m.mtap;
        cfg.units[0].block = FX_DELAY as u8;
        m.apply(TonexIntent::SetMtap(cfg));
        assert_ne!(m.mtap, before);
        m.apply(TonexIntent::Undo);
        assert_eq!(m.mtap, before);
    }

    #[test]
    fn history_is_capped() {
        let mut m = mgr();
        for i in 0..(UNDO_MAX_STEPS + 20) {
            set(&mut m, FX_DELAY, i % 4, (i % 100) as u8 + 1);
            if let Some(top) = m.undo[m.active_slot as usize].past.last_mut() {
                top.at -= UNDO_MERGE_WINDOW;
            }
        }
        assert_eq!(m.undo[m.active_slot as usize].past.len(), UNDO_MAX_STEPS);
    }

    /// Pulled data for all 16 slots: `stored` for the slots given, the rest answered empty.
    fn pulled_bank(filled: &[(u8, &tonex::StoredPreset)]) -> PulledBankData {
        PulledBankData {
            slots: (0..NUM_SLOTS as u8)
                .map(|slot| PulledSlotData {
                    slot,
                    stored: filled.iter().find(|(s, _)| *s == slot).map(|(_, sp)| (*sp).clone()),
                    v16_extras: None,
                    ext_ctrl: None,
                    pedal_fs: None,
                    scenes: None,
                    assets_meta: None,
                    downloaded: Vec::new(),
                })
                .collect(),
            ..Default::default()
        }
    }

    /// Stands in for a started pull (the worker's device side is tested in `pull_worker_*`).
    fn begin_pull(m: &mut TonexManager, dest: PullDest) {
        m.pedal_pull = Some(PedalPullState { dest, pulled_presets: 0, pulled_captures: 0, pulled_irs: 0 });
    }

    #[test]
    fn pull_all_from_pedal_populates_slots_names_custom_knobs_and_clears_empty() {
        let mut m = mgr();
        m.is_fresh_bank = true;
        m.setlists.truncate(1);
        m.active_setlist = 0;
        m.pedal_setlist = PedalSetlist::Unknown;

        // Pedal reports 2 filled slots with names via PRESETS.
        let mut entries = vec![
            tonex::PresetEntry { filled: false, unsaved: false, name: String::new() };
            NUM_SLOTS
        ];
        entries[0].filled = true;
        entries[0].name = "Clean Twin".into();
        entries[2].filled = true;
        entries[2].name = "Lead 800".into();
        m.pedal_session.on_presets(&entries);
        assert_eq!(m.pedal_session.filled_count(), 2);

        let base_fx = |slot: u8| tonex::TonexFxState {
            slot,
            nam1_ready: true,
            nam2_ready: false,
            cab1_ir_ready: false,
            cab2_ir_ready: false,
            cab1_ir_mode: 0,
            order: DEFAULT_CHAIN_ORDER,
            lanes: default_block_lanes(),
            split: TonexSplitCfg::default(),
            cab_mics: default_cab_mics(),
            eq_ext: None,
            eq_ext_blocks: [None; FX_NUM_BLOCKS],
            knobs: None,
            eq_cuts: None,
            fx_tone: None,
            mtap: None,
            tempo: None,
            dyneq: None,
            nam_cal: None,
            eq_cut_ext: None,
            blocks: default_fx_blocks(),
        };

        let mut sp0 = tonex::StoredPreset {
            gain: 77,
            bass: 64,
            mid: 64,
            treble: 64,
            volume: 101,
            color_idx: 4,
            route_mode: 0x80,
            fx: base_fx(0),
        };
        sp0.fx.blocks[FX_NAM1].p[0] = 77;
        let mut km = TonexKnobMap::default();
        km.layers[1][1] = Some(tonex::TonexKnobTarget { block: FX_DELAY as u8, pidx: 1 });
        sp0.fx.knobs = Some(km.to_wire());

        let mut sp2 = tonex::StoredPreset {
            gain: 64,
            bass: 64,
            mid: 64,
            treble: 64,
            volume: 88,
            color_idx: 2,
            route_mode: 0x80,
            fx: base_fx(2),
        };
        sp2.fx.blocks[FX_DRIVE].enabled = true;

        // A stale stored copy of an empty slot must not survive the import.
        m.pedal_stored[5] = Some(m.preset_snapshot(5));

        assert_eq!(m.pull_all_dest(false), PullDest::FreshBank);
        begin_pull(&mut m, PullDest::FreshBank);
        m.apply_pulled_bank_data(pulled_bank(&[(0, &sp0), (2, &sp2)]));

        assert!(m.pedal_pull.is_none());
        assert!(!m.is_fresh_bank);
        assert_eq!(m.setlists.len(), 1);
        assert_eq!(m.setlists[0].name, "ToneX One");
        assert_eq!(m.pedal_setlist, PedalSetlist::Known(0));
        assert_eq!(m.setlists[0].slots[0].name, "Clean Twin");
        assert_eq!(m.setlists[0].slots[0].volume, 101);
        assert_eq!(m.setlists[0].slots[0].gain, 77);
        assert_eq!(m.setlists[0].slots[0].knob_mode, Some(KnobMode::Custom));
        assert_eq!(m.setlists[0].slots[0].knobs, km);
        assert_eq!(m.setlists[0].slots[1].name, "");
        assert_eq!(m.setlists[0].slots[2].name, "Lead 800");
        assert!(m.setlists[0].slots[2].fx[FX_DRIVE].enabled);
        assert!(m.pedal_stored[5].is_none(), "empty slot keeps no stale stored copy");

        // Pulling again on a non-fresh bank creates a new "From ToneX One" setlist without overwriting.
        assert_eq!(m.pull_all_dest(false), PullDest::NewSetlist);
        begin_pull(&mut m, PullDest::NewSetlist);
        m.apply_pulled_bank_data(pulled_bank(&[(2, &sp2)]));
        assert_eq!(m.setlists.len(), 2);
        assert_eq!(m.setlists[1].name, "From ToneX One");
        assert_eq!(m.active_setlist, 1);
        assert_eq!(m.setlists[0].slots[0].name, "Clean Twin", "existing setlist untouched");

        // Pulling with overwrite_current = true replaces the active setlist in place (no duplicate setlist).
        assert_eq!(m.pull_all_dest(true), PullDest::Overwrite(1));
        begin_pull(&mut m, PullDest::Overwrite(1));
        m.apply_pulled_bank_data(pulled_bank(&[(0, &sp0)]));
        assert_eq!(m.setlists.len(), 2);
        assert_eq!(m.active_setlist, 1);
        assert_eq!(m.setlists[1].name, "From ToneX One");
        assert_eq!(m.setlists[1].slots[0].name, "Clean Twin");
        assert_eq!(m.setlists[1].slots[2].name, "", "overwrite clears slots the pedal has empty");

        // Single-slot pull targets only that slot in the active setlist.
        begin_pull(&mut m, PullDest::Slot(2));
        let mut one = pulled_bank(&[(2, &sp2)]);
        one.slots.retain(|d| d.slot == 2);
        m.apply_pulled_bank_data(one);
        assert!(m.pedal_pull.is_none());
        assert_eq!(m.setlists[1].slots[2].name, "Lead 800");
        assert_eq!(m.setlists[1].slots[0].name, "Clean Twin", "other slots untouched");
        assert_eq!(m.setlists.len(), 2);
    }

    /// v1.5.9 saved a half-read import (an unplug mid-way) as if it had worked. A pull that
    /// stopped early changes nothing, says so, and hands back the pedal's other events.
    #[test]
    fn pull_that_stopped_early_changes_no_setlist() {
        for dest in [PullDest::Overwrite(0), PullDest::NewSetlist, PullDest::Slot(3)] {
            let mut m = mgr();
            let before: Vec<String> =
                m.setlists.iter().flat_map(|sl| sl.slots.iter().map(|p| p.name.clone())).collect();
            let count = m.setlists.len();
            begin_pull(&mut m, dest);
            let mut data = pulled_bank(&[]);
            data.slots.truncate(5);
            data.failure = Some(PullFailure::LinkLost);
            data.passthrough = vec![TonexEvent::Param { id: 7, value: 9 }];
            m.apply_pulled_bank_data(data);

            let after: Vec<String> =
                m.setlists.iter().flat_map(|sl| sl.slots.iter().map(|p| p.name.clone())).collect();
            assert_eq!(after, before, "{dest:?}: setlists unchanged");
            assert_eq!(m.setlists.len(), count, "{dest:?}: no setlist added");
            assert!(m.pedal_pull.is_none());
            assert!(m.error.as_deref().is_some_and(|e| e.contains("Nothing was changed")), "{dest:?}");
            assert_eq!(m.replay_events, vec![TonexEvent::Param { id: 7, value: 9 }]);
        }
    }

    /// Two capture files to load, copied from the bundled A2-Lite capture into a fresh folder.
    pub(super) fn capture_files(tag: &str) -> (std::path::PathBuf, String, String) {
        let dir = std::env::temp_dir().join(format!("openrig-undo-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("../assets/firmware/a2lite.namb");
        let a = dir.join("Clean A.namb");
        let b = dir.join("Crunch B.namb");
        std::fs::copy(&src, &a).unwrap();
        std::fs::copy(&src, &b).unwrap();
        (dir, a.to_string_lossy().into_owned(), b.to_string_lossy().into_owned())
    }

    pub(super) fn load(m: &mut TonexManager, unit: u8, path: &str) {
        let slot = m.active_slot;
        m.apply(TonexIntent::UploadCaptureFile { slot, nam_unit: unit, path: path.into() });
    }

    /// The capture playing (a load is unsaved until Save).
    fn nam_path(m: &TonexManager, unit: u8) -> Option<String> {
        m.nam_in(m.active_slot as usize, unit).path
    }

    // Same A2-Lite weights, without input metadata and with -3 dBu (+15 dB on both boards).
    pub(super) fn calibration_files(tag: &str) -> (std::path::PathBuf, String, String) {
        let (dir, plain, calibrated) = capture_files(tag);
        let mut bytes = std::fs::read(&calibrated).unwrap();
        bytes[35] |= 2;
        bytes[52..60].copy_from_slice(&(-3.0f64).to_le_bytes());
        let crc = tonex::crc32_ieee(&[&bytes[..24], &bytes[28..]].concat());
        bytes[24..28].copy_from_slice(&crc.to_le_bytes());
        std::fs::write(&calibrated, bytes).unwrap();
        (dir, plain, calibrated)
    }

    #[test]
    fn live_backup_keeps_nam_cal_with_its_capture() {
        let (dir, plain, calibrated) = calibration_files("cal-backup");
        let mut m = mgr();
        let slot = m.active_slot as usize;
        load(&mut m, 0, &plain);
        m.apply(TonexIntent::SaveSlot(m.active_slot));
        assert_eq!(m.live_nam[0].input_dbu, None);
        load(&mut m, 0, &calibrated);
        for live in [false, true] {
            let crate::tonex_bundle::BundlePayload::FullBackup { setlists, active_setlist, .. } =
                m.build_full_backup_payload(live) else { unreachable!() };
            let p = &setlists[active_setlist].slots[slot];
            let wire = p.nam_cal.to_wire();
            assert_eq!(wire[0] & 1, live as u8);
            assert_eq!(&wire[1..3], if live { &[3, 6] } else { &[1, 112] });
            assert_eq!(p.nam1_input_dbu, live.then_some(-3.0));
            assert_eq!(p.capture_path.as_ref(), Some(if live { &calibrated } else { &plain }));
        }
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn missing_ab_capture_cannot_boost_no_meta_nam() {
        let (dir, plain, missing) = calibration_files("cal-ab");
        let mut m = mgr();
        load(&mut m, 0, &missing);
        assert_eq!(m.nam_cal.units[0].in_db10, 150);
        m.apply(TonexIntent::ToggleAbCompare);
        std::fs::remove_file(missing).unwrap();
        load(&mut m, 0, &plain);
        let original = m.nam_cal.units[0];
        m.apply(TonexIntent::ToggleAbCompare);
        assert_eq!(nam_path(&m, 0), Some(plain));
        assert_eq!(m.live_nam[0].input_dbu, None);
        assert_eq!(m.nam_cal.units[0], original);
        std::fs::remove_dir_all(dir).unwrap();
    }

    /// v1.5.11: loading a NAM capture wiped the preset's undo history. Now it's one step: undo
    /// loads the previous capture back, redo the new one, and edits around it keep their order.
    #[test]
    fn loading_a_capture_is_one_undo_step() {
        let (dir, a, b) = capture_files("load");
        let mut m = mgr();
        load(&mut m, 0, &a);
        assert_eq!(nam_path(&m, 0).as_deref(), Some(a.as_str()));
        set(&mut m, FX_DELAY, 1, 30);
        load(&mut m, 0, &b);
        assert_eq!(nam_path(&m, 0).as_deref(), Some(b.as_str()));
        assert_eq!(m.undo_label(), Some("Load capture \"Crunch B\""));

        m.apply(TonexIntent::Undo);
        assert_eq!(nam_path(&m, 0).as_deref(), Some(a.as_str()), "undo loads the previous capture back");
        assert_eq!(m.fx[FX_DELAY].p[1], 30, "the edit before the load stays");
        m.apply(TonexIntent::Redo);
        assert_eq!(nam_path(&m, 0).as_deref(), Some(b.as_str()), "redo loads the new one again");
        m.apply(TonexIntent::Undo);
        m.apply(TonexIntent::Undo);
        assert_ne!(m.fx[FX_DELAY].p[1], 30, "the edit before the load undoes next");
        assert_eq!(nam_path(&m, 0).as_deref(), Some(a.as_str()));
        let _ = std::fs::remove_dir_all(dir);
    }

    /// The first capture in a preset replaces one that isn't a file here (the factory capture,
    /// or one pulled from the pedal): that load can't be undone, and nothing older can either.
    #[test]
    fn a_load_over_a_capture_without_a_file_cannot_be_undone() {
        let (dir, a, _) = capture_files("nofile");
        let mut m = mgr();
        let slot = m.active_slot as usize;
        m.presets_mut()[slot].capture_path = None;
        m.sync_live_ir_from_preset(slot as u8);
        set(&mut m, FX_DELAY, 1, 30);
        load(&mut m, 0, &a);
        assert_eq!(nam_path(&m, 0).as_deref(), Some(a.as_str()));
        assert_eq!(m.undo_label(), None);
        assert!(m.status.as_deref().unwrap_or("").contains("Undo can't go back past this load"));
        let _ = std::fs::remove_dir_all(dir);
    }

    /// A capture file deleted after its load: undo can't load it back, says so and stops.
    #[test]
    fn undo_of_a_load_whose_previous_file_is_gone_clears_the_history() {
        let (dir, a, b) = capture_files("gone");
        let mut m = mgr();
        load(&mut m, 0, &a);
        load(&mut m, 0, &b);
        std::fs::remove_file(&a).unwrap();
        m.apply(TonexIntent::Undo);
        assert_eq!(nam_path(&m, 0).as_deref(), Some(b.as_str()), "nothing changes");
        assert_eq!(m.undo_label(), None);
        assert!(m.status.as_deref().unwrap_or("").contains("no longer on this computer"));
        let _ = std::fs::remove_dir_all(dir);
    }

    /// A TONE3000 load adds a credit note: undo takes the capture and the note back together.
    #[test]
    fn a_load_with_a_credit_note_undoes_both() {
        let (dir, a, b) = capture_files("credit");
        let mut m = mgr();
        let slot = m.active_slot;
        load(&mut m, 0, &a);
        m.presets_mut()[slot as usize].notes = "My notes".into();
        let credit = "Tone: Crunch B by someone - https://www.tone3000.com/tones/1".to_string();
        m.apply(TonexIntent::LoadCaptureWithCredit { slot, nam_unit: 0, path: b.clone(), credit: credit.clone() });
        assert_eq!(nam_path(&m, 0).as_deref(), Some(b.as_str()));
        assert_eq!(m.presets()[slot as usize].notes, format!("My notes\n{credit}"));
        assert_eq!(m.undo_label(), Some("Load capture \"Crunch B\""));
        m.apply(TonexIntent::Undo);
        assert_eq!(nam_path(&m, 0).as_deref(), Some(a.as_str()));
        assert_eq!(m.presets()[slot as usize].notes, "My notes", "the credit goes with the capture");
        m.apply(TonexIntent::Redo);
        assert_eq!(m.presets()[slot as usize].notes, format!("My notes\n{credit}"));
        let _ = std::fs::remove_dir_all(dir);
    }

    /// NAM 2: a load over "no NAM 2", and Clear NAM 2, both undo.
    #[test]
    fn nam2_load_and_clear_undo() {
        let (dir, a, _) = capture_files("nam2");
        let mut m = mgr();
        let slot = m.active_slot;
        m.apply(TonexIntent::ClearNam2(slot));
        assert_eq!(nam_path(&m, 1), None);
        load(&mut m, 1, &a);
        assert_eq!(nam_path(&m, 1).as_deref(), Some(a.as_str()));
        m.apply(TonexIntent::ClearNam2(slot));
        assert_eq!(nam_path(&m, 1), None);
        assert_eq!(m.undo_label(), Some("Clear NAM 2"));
        m.apply(TonexIntent::Undo);
        assert_eq!(nam_path(&m, 1).as_deref(), Some(a.as_str()), "the cleared capture comes back");
        assert!(m.fx[FX_NAM2].enabled, "and the block is on again");
        m.apply(TonexIntent::Undo);
        assert_eq!(nam_path(&m, 1), None, "back to no NAM 2");
        let _ = std::fs::remove_dir_all(dir);
    }

    /// "+ New setlist" used to copy the first run's demo presets (Factory A2-Lite, Lead Boost,
    /// Ambient Stereo, Crunch Rhythm) into slots 1-4. A new setlist is now 16 empty slots.
    #[test]
    fn a_new_setlist_starts_with_sixteen_empty_slots() {
        let mut m = mgr();
        let before = m.setlists.len();
        m.apply(TonexIntent::NewSetlist);
        assert_eq!(m.setlists.len(), before + 1);
        assert_eq!(m.active_setlist, before, "the new setlist is shown");
        let sl = &m.setlists[before];
        assert_eq!(sl.name, format!("Setlist {}", before + 1));
        assert_eq!(sl.slots.len(), NUM_SLOTS);
        for (i, p) in sl.slots.iter().enumerate() {
            assert!(p.name.is_empty(), "slot {} is named {:?}", i + 1, p.name);
            let empty = serde_json::to_string(&TonexPreset::default()).unwrap();
            assert_eq!(serde_json::to_string(p).unwrap(), empty, "slot {} is not an empty slot", i + 1);
        }
    }

    /// v1.5.9 cleared the setlist and then waited forever when an import started while a
    /// firmware job (or nothing) held the pedal. Now it refuses before touching anything.
    #[test]
    fn pull_without_the_device_is_refused_and_changes_nothing() {
        let mut m = mgr();
        assert!(m.device.is_none());
        let before: Vec<String> = m.setlists[m.active_setlist].slots.iter().map(|p| p.name.clone()).collect();
        assert!(before.iter().any(|n| !n.is_empty()), "fixture has named presets");
        m.start_pull_all_from_pedal(true);
        m.start_pull_single_slot(1);
        let after: Vec<String> = m.setlists[m.active_setlist].slots.iter().map(|p| p.name.clone()).collect();
        assert_eq!(after, before);
        assert!(m.pedal_pull.is_none());
        assert!(m.pedal_pull_job.is_none());
        assert!(m.error.is_some());
    }

    /// A ToneX One on a fake MIDI port layer: echoes barriers and answers slot reads (as empty)
    /// for slots below `answer_below`; after `unplug_after` answers every send fails (unplugged).
    struct FakePedal {
        answer_below: u8,
        unplug_after: Option<usize>,
        sink: std::sync::Arc<std::sync::Mutex<Option<openrig_midi::InputSink>>>,
    }

    struct FakePedalOut {
        answer_below: u8,
        unplug_after: Option<usize>,
        answered: usize,
        sink: std::sync::Arc<std::sync::Mutex<Option<openrig_midi::InputSink>>>,
    }

    impl openrig_midi::OutputPort for FakePedalOut {
        fn send(&mut self, b: &[u8]) -> bool {
            if self.unplug_after.is_some_and(|n| self.answered >= n) {
                return false;
            }
            let reply = match *b {
                [0xF0, 0x7D, 0x4E, 0x32, 0x36, 5, tok, 0xF7] => Some(vec![0xF0, 0x7D, 0x4E, 0x32, 0x76, 5, tok, 0, 0xF7]),
                [0xF0, 0x7D, 0x4E, 0x32, 0x25, slot, 0xF7] if slot < self.answer_below => {
                    self.answered += 1;
                    Some(vec![0xF0, 0x7D, 0x4E, 0x32, 0x63, slot, 0xF7])
                }
                _ => None,
            };
            if let (Some(r), Some(sink)) = (reply, self.sink.lock().unwrap().as_mut()) {
                sink(&r);
            }
            true
        }
    }

    impl openrig_midi::Backend for FakePedal {
        fn inputs(&mut self) -> Vec<(String, String)> {
            vec![("in".into(), "ToneX One".into())]
        }
        fn outputs(&mut self) -> Vec<(String, String)> {
            vec![("out".into(), "ToneX One".into())]
        }
        fn open_input(&mut self, _: &str, sink: openrig_midi::InputSink) -> Result<openrig_midi::InputConnection, String> {
            *self.sink.lock().unwrap() = Some(sink);
            Ok(Box::new(()))
        }
        fn open_output(&mut self, _: &str) -> Result<Box<dyn openrig_midi::OutputPort>, String> {
            Ok(Box::new(FakePedalOut {
                answer_below: self.answer_below,
                unplug_after: self.unplug_after,
                answered: 0,
                sink: std::sync::Arc::clone(&self.sink),
            }))
        }
    }

    fn fake_pedal_pull(answer_below: u8, unplug_after: Option<usize>) -> PulledBankData {
        let mut backend = FakePedal { answer_below, unplug_after, sink: Default::default() };
        let mut dev = TonexMidi::connect_via(&mut backend, std::sync::Arc::new(|| {}), "test").expect("fake pedal");
        let cancel = std::sync::atomic::AtomicBool::new(false);
        run_pedal_pull(&mut dev, 0, NUM_SLOTS as u8, false, false, false, false, false, &cancel, &|| {})
    }

    #[test]
    fn pull_worker_reads_every_slot_of_an_answering_pedal() {
        let data = fake_pedal_pull(NUM_SLOTS as u8, None);
        assert_eq!(data.failure, None);
        assert_eq!(data.slots.len(), NUM_SLOTS);
        assert!(data.slots.iter().all(|d| d.stored.is_none()));
    }

    /// v1.5.9 counted a slot that never answered as empty and carried on.
    #[test]
    fn pull_worker_stops_when_the_pedal_goes_quiet() {
        let data = fake_pedal_pull(5, None);
        assert_eq!(data.failure, Some(PullFailure::NoAnswer(5)));
        assert_eq!(data.slots.len(), 5);
    }

    #[test]
    fn pull_worker_stops_when_the_pedal_is_unplugged() {
        let data = fake_pedal_pull(NUM_SLOTS as u8, Some(3));
        assert_eq!(data.failure, Some(PullFailure::LinkLost));
        assert!(data.slots.len() <= 3);
    }

    /// A pedal that answers every chunk request with a valid but empty chunk made no progress and
    /// reset the retry count each time, so the pull never ended.
    #[test]
    fn pull_worker_gives_up_on_a_file_whose_chunks_come_back_empty() {
        use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
        struct EmptyChunkOut {
            chunk_requests: Arc<AtomicU64>,
            cancel: Arc<AtomicBool>,
            sink: Arc<std::sync::Mutex<Option<openrig_midi::InputSink>>>,
        }
        impl openrig_midi::OutputPort for EmptyChunkOut {
            fn send(&mut self, b: &[u8]) -> bool {
                let reply = match *b {
                    [0xF0, 0x7D, 0x4E, 0x32, 0x36, 5, tok, 0xF7] => Some(vec![0xF0, 0x7D, 0x4E, 0x32, 0x76, 5, tok, 0, 0xF7]),
                    [0xF0, 0x7D, 0x4E, 0x32, 0x25, slot, 0xF7] => {
                        let mut v = vec![0xF0, 0x7D, 0x4E, 0x32, 0x63, slot, 1, 0, FX_NUM_BLOCKS as u8];
                        v.extend(0..FX_NUM_BLOCKS as u8);
                        for i in 0..FX_NUM_BLOCKS as u8 {
                            v.extend([i % 2, 0, i, 10 + i, 20 + i, 30 + i]);
                        }
                        v.extend([0u8; FX_NUM_BLOCKS]);
                        v.extend([1, 0, 64, 100, 100, 0, 127, 0, 77]);
                        v.extend([0u8; 2 + 24 + 32 + 12]);
                        v.extend([0, 127, 0]);
                        v.extend([FX_DRIVE as u8, 0, FX_DRIVE as u8, 1]);
                        v.extend([11, 22, 33, 44, 55, 3, 1]);
                        v.push(0xF7);
                        Some(v)
                    }
                    [0xF0, 0x7D, 0x4E, 0x32, 0x55, slot, 0xF7] => {
                        let mut v = vec![0xF0, 0x7D, 0x4E, 0x32, 0x1E, slot];
                        v.extend([1, 0, 4, 0, 0, 0, 0, 0, 1, b'x']);
                        v.extend([0u8; 9 * 3]);
                        v.push(0xF7);
                        Some(v)
                    }
                    [0xF0, 0x7D, 0x4E, 0x32, 0x56, slot, kind, off_hi, off_lo, _, _, 0xF7] => {
                        if self.chunk_requests.fetch_add(1, Ordering::Relaxed) >= 20 {
                            self.cancel.store(true, Ordering::Relaxed);
                        }
                        Some(vec![0xF0, 0x7D, 0x4E, 0x32, 0x1F, 0, slot, kind, off_hi, off_lo, 0, 0, 0, 0, 0, 0, 0, 0xF7])
                    }
                    _ => None,
                };
                if let (Some(r), Some(sink)) = (reply, self.sink.lock().unwrap().as_mut()) {
                    sink(&r);
                }
                true
            }
        }
        struct EmptyChunkPedal {
            chunk_requests: Arc<AtomicU64>,
            cancel: Arc<AtomicBool>,
            sink: Arc<std::sync::Mutex<Option<openrig_midi::InputSink>>>,
        }
        impl openrig_midi::Backend for EmptyChunkPedal {
            fn inputs(&mut self) -> Vec<(String, String)> {
                vec![("in".into(), "ToneX One".into())]
            }
            fn outputs(&mut self) -> Vec<(String, String)> {
                vec![("out".into(), "ToneX One".into())]
            }
            fn open_input(&mut self, _: &str, sink: openrig_midi::InputSink) -> Result<openrig_midi::InputConnection, String> {
                *self.sink.lock().unwrap() = Some(sink);
                Ok(Box::new(()))
            }
            fn open_output(&mut self, _: &str) -> Result<Box<dyn openrig_midi::OutputPort>, String> {
                Ok(Box::new(EmptyChunkOut {
                    chunk_requests: Arc::clone(&self.chunk_requests),
                    cancel: Arc::clone(&self.cancel),
                    sink: Arc::clone(&self.sink),
                }))
            }
        }

        let chunk_requests = Arc::new(AtomicU64::new(0));
        let cancel = Arc::new(AtomicBool::new(false));
        let mut backend = EmptyChunkPedal { chunk_requests: Arc::clone(&chunk_requests), cancel: Arc::clone(&cancel), sink: Default::default() };
        let mut dev = TonexMidi::connect_via(&mut backend, Arc::new(|| {}), "test").expect("fake pedal");
        let data = run_pedal_pull(&mut dev, 0, 1, true, false, false, false, false, &cancel, &|| {});

        assert!(!cancel.load(Ordering::Relaxed), "the pull ended by itself");
        assert_eq!(chunk_requests.load(Ordering::Relaxed), 4, "one request and three retries");
        assert_eq!(data.failure, None);
        assert_eq!(data.slots.len(), 1, "the preset itself still imports");
        assert!(data.slots[0].stored.is_some() && data.slots[0].assets_meta.is_some());
        assert!(data.slots[0].downloaded.is_empty());
    }

    #[test]
    fn pull_passthrough_keeps_the_newest_events_without_growing_unbounded() {
        let mut out = Vec::new();
        for i in 0..PULL_PASSTHROUGH_MAX {
            keep_passthrough(&mut out, TonexEvent::Param { id: (i % 100) as u8, value: 0 });
        }
        keep_passthrough(&mut out, TonexEvent::Param { id: 1, value: 1 });
        assert_eq!(out.len(), PULL_PASSTHROUGH_MAX, "full of non-telemetry: newest dropped, no growth");
    }

    /// #50: Selecting Main Setlist slots 2..4 (which have non-default color_idx / volume / route)
    /// must not falsely mark them Unsaved when `0x73` and `0x63` arrive before (or without) `ping()`.
    #[test]
    fn entering_non_first_slot_aligns_scalars_and_stays_clean() {
        let mut m = TonexManager::new(egui::Context::default());
        m.fw_ver = Some((1, 3, 65));

        // Slot 2 ("Ambient Stereo") has color_idx = 1, volume = 70 (differs from Slot 0's 0 / 64).
        let p2 = m.presets()[2].clone();
        assert_ne!(p2.color_idx, m.color_idx);
        assert_ne!(p2.volume, m.volume);

        // Simulate SelectSlot(2) -> active_slot = 2, baseline = None, then 0x73 arrives before 0x63.
        m.active_slot = 2;
        m.selected_slot = 2;
        m.baseline = None;
        m.draft_replayed_slot = None;

        let fx2 = pod_midi::tonex::TonexFxState {
            slot: 2,
            nam1_ready: true,
            nam2_ready: false,
            cab1_ir_ready: false,
            cab2_ir_ready: false,
            cab1_ir_mode: 0,
            order: p2.chain_order,
            lanes: p2.block_lane,
            split: p2.split,
            cab_mics: p2.cab_mics,
            eq_ext: Some(p2.eq_ext.preset.to_bytes()),
            eq_ext_blocks: std::array::from_fn(|b| p2.eq_ext.blocks.get(&b).map(MultiBandEqCfg::to_bytes)),
            knobs: None,
            eq_cuts: Some([p2.eq_ext.for_block(FX_EQ).low_cut_cc, p2.eq_ext.for_block(FX_EQ).high_cut_cc]),
            fx_tone: Some(p2.fx_tone),
            mtap: Some(p2.mtap),
            tempo: None,
            dyneq: Some(p2.dyneq),
            nam_cal: Some(p2.nam_cal),
            eq_cut_ext: Some(p2.eq_cut_ext.clone()),
            blocks: p2.fx,
        };
        m.apply_fx_state(fx2.clone());
        let sp2 = pod_midi::tonex::StoredPreset {
            gain: p2.gain,
            bass: p2.bass,
            mid: p2.mid,
            treble: p2.treble,
            volume: p2.volume,
            color_idx: p2.color_idx,
            route_mode: p2.route_mode,
            fx: fx2,
        };
        m.on_stored_preset(2, Some(&sp2));

        assert!(!m.is_dirty(), "cleanly selected slot 2 must not be marked Unsaved (#50)");
        assert_eq!(m.color_idx, p2.color_idx);
        assert_eq!(m.volume, p2.volume);
    }

    /// #50: Legacy `tonex_presets.json` saved before v1.4.91 had gain/EQ scalars unmirrored in
    /// `fx[FX_NAM1].p[0]` / `fx[FX_EQ].p[0..3]`; `normalize_legacy_presets` migrates them cleanly.
    #[test]
    fn legacy_unmirrored_presets_normalize_on_load() {
        let mut bank = PresetBank::default_bank();
        let p = &mut bank.setlists[0].slots[1];
        p.gain = 92;
        p.bass = 70;
        p.mid = 83;
        p.treble = 79;
        p.fx[FX_NAM1].p[0] = 64;
        p.fx[FX_EQ].p[0] = 64;
        p.fx[FX_EQ].p[1] = 64;
        p.fx[FX_EQ].p[2] = 64;

        normalize_legacy_presets(&mut bank);
        let p = &bank.setlists[0].slots[1];
        assert_eq!(p.fx[FX_NAM1].p[0], 92);
        assert_eq!([p.fx[FX_EQ].p[0], p.fx[FX_EQ].p[1], p.fx[FX_EQ].p[2]], [70, 83, 79]);
    }

    #[test]
    fn stateful_model_randomized_sequences_preserve_structural_invariants() {
        struct Rng(u64);
        impl Rng {
            fn next_u64(&mut self) -> u64 {
                let mut x = self.0;
                x ^= x << 13;
                x ^= x >> 7;
                x ^= x << 17;
                self.0 = x;
                x
            }
            fn usize(&mut self, n: usize) -> usize {
                (self.next_u64() as usize) % n
            }
            fn u8_7bit(&mut self) -> u8 {
                (self.next_u64() & 0x7F) as u8
            }
        }

        // Independent minimal reference model tracking saved preset snapshots and session bounds.
        #[derive(Clone)]
        struct RefModel {
            saved: Vec<Vec<SavedSnapshot>>,
            active_setlist: usize,
            active_slot: u8,
            connected: bool,
        }

        for seed in [0x51A7_E001_2026_0001u64, 0x51A7_E002_2026_0002u64] {
            let mut rng = Rng(seed);
            let mut mgr = mgr();
            mgr.fw_ver = Some((1, 3, 78));
            let base0 = mgr.preset_snapshot(0);
            mgr.set_from_snapshot(&base0);
            mgr.baseline = Some(base0);
            let mut ref_m = RefModel {
                saved: mgr
                    .setlists
                    .iter()
                    .map(|sl| {
                        (0..NUM_SLOTS as u8)
                            .map(|s| snapshot_of(&sl.slots[s as usize], s))
                            .collect()
                    })
                    .collect(),
                active_setlist: mgr.active_setlist,
                active_slot: mgr.active_slot,
                connected: false,
            };

            #[derive(Clone, Copy)]
            enum TraceOp {
                SetFxParam(usize, usize, u8),
                SetFxEnable(usize, bool),
                SetCc(u8, u8),
                SelectSlot(u8),
                SaveSlot(u8),
                RevertSlot(u8),
                Undo,
                Redo,
                SelectSetlist(usize),
                NewSetlist,
                CommitStarterPack(bool),
                SetFxModel(usize, u8),
                SetFreezeTrigger(bool),
                SetEqExt(usize, u8),
                SetDynEq(usize, u8),
                ToggleAbCompare,
                HandleDisconnect,
                ApplyTelemetry(u8),
            }
            let format_trace = |ops: &[(usize, TraceOp)]| -> String {
                let mut lines = Vec::with_capacity(ops.len());
                for &(s, op) in ops {
                    let msg = match op {
                        TraceOp::SetFxParam(blk, pidx, v) => format!("{s}: SetFxParam(blk={blk}, p={pidx}, v={v})"),
                        TraceOp::SetFxEnable(blk, en) => format!("{s}: SetFxEnable(blk={blk}, en={en})"),
                        TraceOp::SetCc(cc, v) => format!("{s}: SetCc(cc={cc}, v={v})"),
                        TraceOp::SelectSlot(sl) => format!("{s}: SelectSlot({sl})"),
                        TraceOp::SaveSlot(sl) => format!("{s}: SaveSlot({sl})"),
                        TraceOp::RevertSlot(sl) => format!("{s}: RevertSlot({sl})"),
                        TraceOp::Undo => format!("{s}: Undo"),
                        TraceOp::Redo => format!("{s}: Redo"),
                        TraceOp::SelectSetlist(idx) => format!("{s}: SelectSetlist({idx})"),
                        TraceOp::NewSetlist => format!("{s}: NewSetlist"),
                        TraceOp::CommitStarterPack(rep) => format!("{s}: commit_starter_pack(replace={rep})"),
                        TraceOp::SetFxModel(blk, m) => format!("{s}: SetFxModel(blk={blk}, m={m:#04x})"),
                        TraceOp::SetFreezeTrigger(p) => format!("{s}: SetFreezeTrigger({p})"),
                        TraceOp::SetEqExt(blk, g0) => format!("{s}: SetEqExt(blk={blk}, g0={g0})"),
                        TraceOp::SetDynEq(blk, thr) => format!("{s}: SetDynEq(blk={blk}, thr={thr})"),
                        TraceOp::ToggleAbCompare => format!("{s}: ToggleAbCompare"),
                        TraceOp::HandleDisconnect => format!("{s}: handle_disconnect"),
                        TraceOp::ApplyTelemetry(sl) => format!("{s}: apply_telemetry(slot={sl})"),
                    };
                    lines.push(msg);
                }
                lines.join("\n")
            };
            let trace_enabled = std::env::var_os("OPENRIG_TEST_TRACE").is_some_and(|v| !v.is_empty() && v != "0");
            let mut trace: Vec<(usize, TraceOp)> = Vec::with_capacity(220);
            for step in 0..220 {
                let op = rng.usize(16);
                match op {
                    0 => {
                        let blk = rng.usize(FX_NUM_BLOCKS);
                        let pidx = rng.usize(4);
                        let v = rng.u8_7bit();
                        trace.push((step, TraceOp::SetFxParam(blk, pidx, v)));
                        mgr.apply(TonexIntent::SetFxParam { block: blk, pidx, value: v });
                    }
                    1 => {
                        let blk = rng.usize(FX_NUM_BLOCKS);
                        let en = (rng.next_u64() & 1) == 0;
                        trace.push((step, TraceOp::SetFxEnable(blk, en)));
                        mgr.apply(TonexIntent::SetFxEnable { block: blk, enabled: en });
                    }
                    2 => {
                        let cc = if (rng.next_u64() & 1) == 0 { CC_GAIN } else { CC_VOLUME };
                        let v = rng.u8_7bit();
                        trace.push((step, TraceOp::SetCc(cc, v)));
                        mgr.apply(TonexIntent::SetCc { cc, value: v });
                    }
                    3 => {
                        let s = rng.usize(4) as u8;
                        trace.push((step, TraceOp::SelectSlot(s)));
                        mgr.apply(TonexIntent::SelectSlot(s));
                        ref_m.active_slot = s;
                    }
                    4 => {
                        let s = mgr.active_slot;
                        trace.push((step, TraceOp::SaveSlot(s)));
                        mgr.apply(TonexIntent::SaveSlot(s));
                        if mgr.ab_compare.is_none() {
                            ref_m.saved[mgr.active_setlist][s as usize] = mgr.live_snapshot();
                        }
                    }
                    5 => {
                        let s = mgr.active_slot;
                        trace.push((step, TraceOp::RevertSlot(s)));
                        mgr.apply(TonexIntent::RevertSlot(s));
                    }
                    6 => {
                        trace.push((step, TraceOp::Undo));
                        mgr.apply(TonexIntent::Undo);
                    }
                    7 => {
                        trace.push((step, TraceOp::Redo));
                        mgr.apply(TonexIntent::Redo);
                    }
                    8 => {
                        let idx = rng.usize(mgr.setlists.len());
                        trace.push((step, TraceOp::SelectSetlist(idx)));
                        mgr.apply(TonexIntent::SelectSetlist(idx));
                        ref_m.active_setlist = idx;
                    }
                    9 => {
                        if mgr.setlists.len() < 4 {
                            trace.push((step, TraceOp::NewSetlist));
                            mgr.apply(TonexIntent::NewSetlist);
                            let idx = mgr.active_setlist;
                            let sl = &mgr.setlists[idx];
                            ref_m.saved.push(
                                (0..NUM_SLOTS as u8)
                                    .map(|s| snapshot_of(&sl.slots[s as usize], s))
                                    .collect(),
                            );
                            ref_m.active_setlist = idx;
                        } else {
                            let target = mgr.starter_pack_target();
                            let pack = TonexSetlist::empty(crate::starter_pack::SETLIST_NAME);
                            trace.push((step, TraceOp::CommitStarterPack(target.is_some())));
                            let replaced = target.as_ref().map(|t| t.index);
                            mgr.commit_starter_pack(pack, target.as_ref());
                            let idx = mgr.active_setlist;
                            let snaps = (0..NUM_SLOTS as u8)
                                .map(|s| snapshot_of(&mgr.setlists[idx].slots[s as usize], s))
                                .collect();
                            if replaced == Some(idx) {
                                ref_m.saved[idx] = snaps;
                            } else if idx == ref_m.saved.len() {
                                ref_m.saved.push(snaps);
                            } else {
                                ref_m.saved[idx] = snaps;
                            }
                            ref_m.active_setlist = idx;
                            ref_m.active_slot = mgr.active_slot;
                        }
                    }
                    10 => {
                        let (blk, m) = match rng.usize(5) {
                            0 => (FX_MOD, fx_encode_model(FX_MOD, FX_FREEZE, 0)),
                            1 => (FX_MOD, fx_encode_model(FX_MOD, FX_FREEZE, 1)),
                            2 => (FX_DRIVE, fx_encode_model(FX_DRIVE, FX_FEEDBACK, pod_midi::tonex::FEEDBACK_HOLD)),
                            3 => (FX_MOD, fx_encode_model(FX_MOD, FX_DYNEQ, 0)),
                            _ => (FX_MOD, fx_encode_model(FX_MOD, FX_EQ, 5)),
                        };
                        trace.push((step, TraceOp::SetFxModel(blk, m)));
                        mgr.apply(TonexIntent::SetFxModel { block: blk, model: m });
                    }
                    11 => {
                        let pressed = (rng.next_u64() & 1) == 0;
                        trace.push((step, TraceOp::SetFreezeTrigger(pressed)));
                        mgr.apply(TonexIntent::SetFreezeTrigger(pressed));
                    }
                    12 => {
                        let mut cfg = MultiBandEqCfg::default();
                        cfg.bands[0].gain_cc = rng.u8_7bit();
                        let blk = if (rng.next_u64() & 1) == 0 { FX_EQ } else { FX_MOD };
                        trace.push((step, TraceOp::SetEqExt(blk, cfg.bands[0].gain_cc)));
                        mgr.apply(TonexIntent::SetEqExt { block: blk, cfg });
                    }
                    13 => {
                        let mut cfg = TonexDynEqCfg::default();
                        cfg.bands[0].thr_cc = rng.u8_7bit();
                        let blk = if (rng.next_u64() & 1) == 0 { FX_DELAY } else { FX_REVERB };
                        trace.push((step, TraceOp::SetDynEq(blk, cfg.bands[0].thr_cc)));
                        mgr.apply(TonexIntent::SetDynEq { block: blk, cfg });
                    }
                    14 => {
                        trace.push((step, TraceOp::ToggleAbCompare));
                        mgr.apply(TonexIntent::ToggleAbCompare);
                    }
                    _ => {
                        if ref_m.connected && (rng.next_u64() % 3 == 0) {
                            trace.push((step, TraceOp::HandleDisconnect));
                            mgr.demo_connected = false;
                            mgr.handle_disconnect();
                            ref_m.connected = false;
                        } else {
                            let active_slot = rng.usize(4) as u8;
                            trace.push((step, TraceOp::ApplyTelemetry(active_slot)));
                            mgr.demo_connected = true;
                            ref_m.connected = true;
                            let t = pod_midi::tonex::TonexTelemetry {
                                fw_major: 1,
                                fw_minor: 3,
                                fw_patch: 78,
                                active_slot,
                                num_slots: 16,
                                valid_mask: 0xFFFF,
                                bypass: false,
                                cpu_pct: 25,
                                temp_c: None,
                                route_mode: 0,
                                gain: rng.u8_7bit(),
                                bass: 64,
                                mid: 64,
                                treble: 64,
                                volume: 72,
                                color_idx: 0,
                                booted_from_flash: Some(true),
                                board: pod_midi::tonex::Board::ToneXOne,
                                board_build: 8,
                                board_variant: 0,
                                chip_uid: Some(0x1122_3344_5566_7788),
                            };
                            mgr.apply_telemetry(t);
                            ref_m.active_slot = mgr.active_slot;
                        }
                    }
                }
                if trace_enabled {
                    eprintln!("{}", format_trace(&trace[trace.len() - 1..]));
                }

                // Structural invariants checked after every step.
                let assert_ctx = |cond: bool, msg: &str| {
                    if !cond {
                        panic!(
                            "Stateful model invariant failed (seed=0x{seed:016X}, step={step}): {msg}\nTrace:\n{}",
                            format_trace(&trace)
                        );
                    }
                };
                assert_ctx(mgr.active_setlist < mgr.setlists.len(), "active_setlist in bounds");
                assert_ctx((mgr.active_slot as usize) < NUM_SLOTS, "active_slot in bounds");
                assert_ctx((mgr.selected_slot as usize) < NUM_SLOTS, "selected_slot in bounds");
                assert_ctx(mgr.setlists.len() == ref_m.saved.len(), "setlist count matches reference model");
                for (si, sl) in mgr.setlists.iter().enumerate() {
                    assert_ctx(sl.slots.len() == NUM_SLOTS, &format!("setlist {si} has NUM_SLOTS"));
                }
                let mut seen_blocks = [false; FX_NUM_BLOCKS];
                for &b in &mgr.chain_order {
                    assert_ctx((b as usize) < FX_NUM_BLOCKS, "chain_order block id in bounds");
                    assert_ctx(!seen_blocks[b as usize], "chain_order has no duplicates");
                    seen_blocks[b as usize] = true;
                }
                for (bi, &ln) in mgr.block_lane.iter().enumerate() {
                    assert_ctx(ln <= pod_midi::tonex::LANE_POST, &format!("block_lane[{bi}] valid"));
                }
                for (bi, blk) in mgr.fx.iter().enumerate() {
                    assert_ctx(blk.model < 0x80, &format!("fx[{bi}].model 7-bit"));
                    for (pi, &pv) in blk.p.iter().enumerate() {
                        assert_ctx(pv < 0x80, &format!("fx[{bi}].p[{pi}] 7-bit"));
                    }
                }
                if let PedalSetlist::Known(p_idx) = mgr.pedal_setlist {
                    assert_ctx(p_idx < mgr.setlists.len(), "pedal_setlist in bounds");
                }
                for dirty_s in mgr.setlist_dirty_slots(mgr.active_setlist) {
                    assert_ctx((dirty_s as usize) < NUM_SLOTS, "dirty slot index in bounds");
                }
                assert_ctx(
                    mgr.trigger_owner().holds() == mgr.freeze_trigger_holds(),
                    "trigger_owner agrees with freeze_trigger_holds",
                );
                if mgr.ab_compare.is_none() {
                    let expected_dirty = mgr
                        .baseline
                        .as_ref()
                        .filter(|b| b.slot == mgr.active_slot)
                        .is_some_and(|b| !mgr.snapshots_equal(b, &mgr.live_snapshot()));
                    assert_ctx(mgr.is_dirty() == expected_dirty, "is_dirty matches loaded baseline vs live_snapshot");
                }
            }
        }
    }

    #[test]
    fn failed_save_ack_restores_previous_baseline_and_surfaces_error() {
        let mut mgr = TonexManager::new(egui::Context::default());
        mgr.active_slot = 2;
        mgr.selected_slot = 2;
        let mut prev_base = mgr.live_snapshot();
        prev_base.slot = 2;
        let prev_gain = prev_base.gain;
        mgr.baseline = Some(prev_base.clone());
        mgr.pedal_stored[2] = Some(prev_base.clone());

        mgr.gain = prev_gain.wrapping_add(17) & 0x7F;
        if mgr.gain == prev_gain {
            mgr.gain = (prev_gain + 1) & 0x7F;
        }
        let mut edited = mgr.live_snapshot();
        edited.slot = 2;
        mgr.pending_save_restore = Some((2, mgr.baseline.clone(), mgr.pedal_stored[2].clone()));
        mgr.pedal_stored[2] = Some(edited.clone());
        mgr.baseline = Some(edited);
        assert!(!mgr.is_dirty(), "optimistic save clears dirty before ack");

        mgr.apply_save_ack(2, false);
        assert!(
            mgr.is_dirty(),
            "failed flash save must restore prior baseline so edits remain dirty"
        );
        assert_eq!(mgr.pedal_stored[2].as_ref().map(|s| s.gain), Some(prev_gain));
        assert!(mgr.status.is_none());
        assert!(
            mgr.error.as_deref().is_some_and(|e| e.contains("slot 3")),
            "failed flash save must surface an error to the user: {:?}",
            mgr.error
        );
    }

    #[test]
    fn add_and_remove_flow_block_toggles_reassigns_and_positions() {
        let mut mgr = TonexManager::new(egui::Context::default());
        for b in 0..FX_NUM_BLOCKS {
            mgr.fx[b].enabled = false;
        }
        mgr.fx[FX_NAM1].enabled = true;
        mgr.selected_node = TonexSelection::Block(FX_NAM1);

        mgr.apply(TonexIntent::AddFlowBlock {
            target_cat_block: FX_DELAY,
            after_block: Some(FX_NAM1),
        });
        assert!(mgr.fx[FX_DELAY].enabled, "matching spare slot must turn ON");
        let nam_pos = mgr.chain_order.iter().position(|&b| b as usize == FX_NAM1).unwrap();
        let dly_pos = mgr.chain_order.iter().position(|&b| b as usize == FX_DELAY).unwrap();
        assert_eq!(dly_pos, nam_pos + 1, "added block must sit right after anchor");
        assert_eq!(mgr.selected_node, TonexSelection::Block(FX_DELAY));

        mgr.apply(TonexIntent::RemoveFlowBlock(FX_DELAY));
        assert!(!mgr.fx[FX_DELAY].enabled, "removed block must bypass");
        assert_ne!(
            mgr.selected_node,
            TonexSelection::Block(FX_DELAY),
            "focus must move off removed block so Active Only hides it immediately"
        );
    }

    #[test]
    fn swap_flow_block_exchanges_amp_cab_and_fx_in_place() {
        let mut mgr = TonexManager::new(egui::Context::default());
        for b in 0..FX_NUM_BLOCKS {
            mgr.fx[b].enabled = false;
        }
        mgr.fx[FX_NAM1].enabled = true;
        let orig_nam_pos = mgr.chain_order.iter().position(|&b| b as usize == FX_NAM1).unwrap();

        // Swap fixed Amp/NAM 1 card into a Chorus (Mod) slot
        mgr.apply(TonexIntent::SwapFlowBlock {
            block: FX_NAM1,
            target_cat_block: FX_MOD,
        });
        assert!(!mgr.fx[FX_NAM1].enabled);
        assert!(mgr.fx[FX_MOD].enabled);
        let new_mod_pos = mgr.chain_order.iter().position(|&b| b as usize == FX_MOD).unwrap();
        assert_eq!(new_mod_pos, orig_nam_pos, "swapped FX slot must take Amp 1's position");

        // Swap it right back to Amp/NAM 2 at the same slot position
        mgr.apply(TonexIntent::SwapFlowBlock {
            block: FX_MOD,
            target_cat_block: FX_NAM2,
        });
        assert!(!mgr.fx[FX_MOD].enabled);
        assert!(mgr.fx[FX_NAM2].enabled);
        let nam2_pos = mgr.chain_order.iter().position(|&b| b as usize == FX_NAM2).unwrap();
        assert_eq!(nam2_pos, orig_nam_pos);
    }

    #[test]
    fn flow_all_reuses_only_deleted_slots() {
        let mut mgr = TonexManager::new(egui::Context::default());
        mgr.fx[FX_GATE].enabled = false;
        mgr.fx[FX_NAM1].enabled = true;
        let gate = mgr.fx[FX_GATE];
        let order = mgr.chain_order;
        assert!(!mgr.has_free_flow_slot());
        mgr.add_empty_flow_block(None);
        assert_eq!(mgr.fx[FX_GATE], gate);
        assert_eq!(mgr.chain_order, order);
        assert!(!mgr.empty_blocks[FX_GATE]);

        let deleted = [FX_EQ, FX_NAM2, FX_CAB1];
        for b in deleted {
            mgr.remove_flow_block(b);
        }
        for b in deleted {
            assert!(mgr.has_free_flow_slot());
            mgr.add_empty_flow_block(None);
            assert_eq!(mgr.selected_node, TonexSelection::Block(b));
            assert!(mgr.empty_blocks[b] && !mgr.removed_blocks[b]);
        }
        assert!(!mgr.has_free_flow_slot());
    }

    #[test]
    fn flow_active_only_can_fill_all_hidden_slots() {
        let mut mgr = TonexManager::new(egui::Context::default());
        openrig_core::ui_prefs::set_flow_active_only(&mgr.ctx, "tonex", true);
        for b in 0..FX_NUM_BLOCKS {
            mgr.fx[b].enabled = b == FX_NAM1;
        }
        for _ in 1..FX_NUM_BLOCKS {
            assert!(mgr.has_free_flow_slot());
            mgr.add_empty_flow_block(None);
        }
        assert!(!mgr.has_free_flow_slot());
        assert!((0..FX_NUM_BLOCKS).all(|b| mgr.fx[b].enabled || mgr.empty_blocks[b]));
    }

    #[test]
    fn swap_flow_block_accepts_extended_categories_from_active_and_empty_slots() {
        for target_cat_block in [FX_ACOUSTIC, FX_FREEZE, FX_DRIVE2, FX_FEEDBACK, FX_DYNEQ] {
            for empty in [false, true] {
                let mut mgr = TonexManager::new(egui::Context::default());
                mgr.fx[FX_EQ].enabled = !empty;
                mgr.empty_blocks[FX_EQ] = empty;
                mgr.apply(TonexIntent::SwapFlowBlock { block: FX_EQ, target_cat_block });
                assert_eq!(fx_effective_block(FX_EQ, mgr.fx[FX_EQ].model), target_cat_block);
                assert!(mgr.fx[FX_EQ].enabled && !mgr.empty_blocks[FX_EQ]);
            }
        }
    }

    #[test]
    fn swap_flow_block_keeps_placeholder_when_delay_limit_is_reached() {
        let mut mgr = TonexManager::new(egui::Context::default());
        for b in [FX_DELAY, FX_COMP] {
            mgr.fx[b].model = fx_encode_model(b, FX_DELAY, 0);
        }
        mgr.fx[FX_EQ].enabled = false;
        mgr.empty_blocks[FX_EQ] = true;
        mgr.swap_flow_block(FX_EQ, FX_DELAY);
        assert!(mgr.limit_prompt.is_some());
        assert!(mgr.empty_blocks[FX_EQ] && !mgr.fx[FX_EQ].enabled);
        assert_eq!(fx_effective_block(FX_EQ, mgr.fx[FX_EQ].model), FX_EQ);
    }

    #[test]
    fn swap_empty_fixed_to_fx_hides_vacated_slot() {
        let mut m = mgr();
        m.fx[FX_NAM1].enabled = false;
        m.empty_blocks[FX_NAM1] = true;
        m.fx[FX_EQ].enabled = false;
        m.swap_flow_block(FX_NAM1, FX_EQ);
        assert!(m.removed_blocks[FX_NAM1] && !m.empty_blocks[FX_NAM1]);
        assert!(m.fx[FX_EQ].enabled);
    }

    #[test]
    fn swap_empty_cab2_checks_long_cab1() {
        let mut m = mgr();
        let slot = m.active_slot as usize;
        m.presets_mut()[slot].cab1_ir_long = true;
        m.live_cab1_ir_long = true;
        m.fx[FX_CAB1].model = 0;
        m.fx[FX_CAB2].enabled = false;
        m.empty_blocks[FX_CAB2] = true;
        m.swap_flow_block(FX_CAB2, FX_CAB2);
        assert!(matches!(m.ir_prompt, Some(IrPrompt::MemoryFull { then: Cab2Action::Enable, .. })));
        assert!(m.empty_blocks[FX_CAB2] && !m.fx[FX_CAB2].enabled);
    }

    #[test]
    fn swap_empty_delay_checks_shared_memory() {
        let mut m = mgr();
        m.fw_ver = Some((1, 3, 27));
        for b in [FX_DELAY, FX_EQ] {
            m.fx[b].model = fx_encode_model(b, FX_DELAY, 0);
            m.fx[b].enabled = b == FX_DELAY;
            m.fx[b].p[0] = 127;
        }
        m.empty_blocks[FX_EQ] = true;
        m.swap_flow_block(FX_EQ, FX_DELAY);
        assert!(matches!(m.delay_cap_prompt, Some(DelayCapPrompt { pending: DelayCapPending::Enable(FX_EQ) })));
        assert!(m.empty_blocks[FX_EQ] && !m.fx[FX_EQ].enabled);

        m.delay_cap_prompt = None;
        m.empty_blocks[FX_EQ] = false;
        m.fx[FX_NAM1].enabled = true;
        let before = m.live_snapshot();
        m.swap_fixed_to_fx(FX_NAM1, FX_EQ);
        assert!(matches!(m.delay_cap_prompt, Some(DelayCapPrompt { pending: DelayCapPending::Enable(FX_EQ) })));
        assert_eq!(m.live_snapshot(), before);
    }

    fn live_swap_manager() -> TonexManager {
        let mut m = mgr();
        let mut backend = FakePedal { answer_below: 0, unplug_after: None, sink: Default::default() };
        m.device = Some(TonexMidi::connect_via(&mut backend, std::sync::Arc::new(|| {}), "test").unwrap());
        m.fw_ver = Some((1, 3, 65));
        m.draft_replayed_slot = Some(m.active_slot);
        m.fx[FX_EQ].enabled = false;
        m.removed_blocks[FX_EQ] = true;
        assert!(m.pedal_types());
        m
    }

    #[test]
    fn run_installed_firmware_is_blocked_over_ble_but_allowed_over_usb() {
        let mut usb_backend = FakePedal { answer_below: 0, unplug_after: None, sink: Default::default() };
        let mut m = mgr();
        m.device = Some(
            TonexMidi::ports_via_key(&mut usb_backend, "in", "out", "ToneX One+".into(), std::sync::Arc::new(|| {}), "test", false)
                .unwrap()
                .open(),
        );
        m.fw_ver = Some((1, 4, 16));
        m.fw_from_flash = Some(false);
        assert!(m.can_run_installed(), "RAM boot over USB can return to installed firmware");

        let mut ble_backend = FakePedal { answer_below: 0, unplug_after: None, sink: Default::default() };
        m.device = Some(
            TonexMidi::ports_via_key(&mut ble_backend, "in", "out", "ToneX One+ 0624 (Data)".into(), std::sync::Arc::new(|| {}), "test", true)
                .unwrap()
                .open(),
        );
        assert!(m.is_ble_transport());
        assert!(!m.can_run_installed(), "RAM boot over BLE must not offer RunInstalledFirmware");
        m.apply(TonexIntent::RunInstalledFirmware);
        assert!(m.device.is_some(), "BLE connection must stay open when RunInstalledFirmware is refused");
        assert!(m.status.as_deref().unwrap_or("").contains("USB-C"));
    }

    #[test]
    fn deliberate_usb_reconnect_pauses_keep_ble_auto_attach_yielded() {
        let mut usb_backend = FakePedal { answer_below: 0, unplug_after: None, sink: Default::default() };
        let mut m = mgr();
        m.usb_probe_completed = true;
        m.device = Some(
            TonexMidi::ports_via_key(&mut usb_backend, "in", "out", "ToneX One+".into(), std::sync::Arc::new(|| {}), "test", false)
                .unwrap()
                .open(),
        );
        m.fw_ver = Some((1, 4, 16));
        assert!(!m.usb_auto_connect_pending());
        m.apply(TonexIntent::SetUsbAudioMode(tonex::UsbAudioMode::Uac1));
        assert!(m.usb_auto_connect_pending(), "UAC mode switch pause must keep BLE fallback yielded until USB re-probes");

        let mut m2 = mgr();
        m2.usb_probe_completed = true;
        m2.set_fw_boot_active(true);
        m2.set_fw_boot_active(false);
        assert!(m2.usb_auto_connect_pending(), "post-SDP settle pause must keep BLE fallback yielded");
    }

    fn pedal_accepts_swap(m: &mut TonexManager, mut st: TonexFxState, status: tonex::TypeSwitchStatus) {
        st.blocks[FX_EQ].model = m.fx[FX_EQ].model;
        st.blocks[FX_EQ].p = [12, 34, 56, 78];
        m.on_type_switched(FX_EQ as u8, st.blocks[FX_EQ].model, status);
        assert!(!m.fx[FX_EQ].enabled);
        m.apply_fx_state(st);
        if status == tonex::TypeSwitchStatus::Switched {
            assert!(!m.fx[FX_EQ].enabled && m.undo_label().is_none());
            m.on_type_mem(None, 0, false, vec![]);
        }
        assert_eq!(m.fx[FX_EQ].p, [12, 34, 56, 78]);
    }

    fn undo_live_swap(m: &mut TonexManager, before: SavedSnapshot, masks: FlowSlotMasks) {
        assert!(m.undo_label().is_some());
        m.apply(TonexIntent::Undo);
        assert!(m.undo_label().is_none());
        assert_eq!(m.live_snapshot(), before);
        assert_eq!(m.flow_slot_masks(), masks);
    }

    #[test]
    fn live_fixed_to_fx_records_only_the_pedal_step() {
        let mut m = live_swap_manager();
        m.fx[FX_NAM1].enabled = true;
        m.block_lane[FX_NAM1] = tonex::LANE_A;
        m.block_lane[FX_EQ] = tonex::LANE_B;
        let before = m.live_snapshot();
        let masks = m.flow_slot_masks();
        let st = m.known_state_for_test();
        let mut order = m.chain_order;
        let a = order.iter().position(|&b| b as usize == FX_NAM1).unwrap();
        let b = order.iter().position(|&b| b as usize == FX_EQ).unwrap();
        order.swap(a, b);
        let mut lanes = m.block_lane;
        lanes.swap(FX_NAM1, FX_EQ);
        let intent = TonexIntent::SwapFlowBlock { block: FX_NAM1, target_cat_block: FX_FREEZE };
        assert_eq!(m.find_spare_assignable_slot(FX_FREEZE), Some(FX_EQ));
        assert!(matches!(m.undo_kind(&intent), UndoKind::Keep));
        m.apply(intent);
        assert!(m.type_switch_waiting() && m.undo_label().is_none());
        assert!(m.fx[FX_NAM1].enabled && !m.fx[FX_EQ].enabled);
        pedal_accepts_swap(&mut m, st, tonex::TypeSwitchStatus::Switched);
        assert!(!m.empty_blocks[FX_NAM1] && !m.empty_blocks[FX_EQ] && !m.removed_blocks[FX_EQ]);
        assert!(!m.fx[FX_NAM1].enabled && m.fx[FX_EQ].enabled);
        assert_eq!(m.chain_order, order);
        assert_eq!(m.block_lane, lanes);
        undo_live_swap(&mut m, before, masks);
    }

    #[test]
    fn refused_fixed_swap_keeps_the_source_active() {
        let mut m = live_swap_manager();
        m.fx[FX_NAM1].enabled = true;
        let old = m.fx[FX_EQ].model;
        m.swap_flow_block(FX_NAM1, FX_FREEZE);
        m.on_type_switched(FX_EQ as u8, old, tonex::TypeSwitchStatus::CategoryLimit);
        assert!(m.limit_prompt.is_some() && m.undo_label().is_none());
        assert!(m.fx[FX_NAM1].enabled && !m.fx[FX_EQ].enabled && m.removed_blocks[FX_EQ]);
    }

    #[test]
    fn live_empty_swap_waits_for_acceptance_and_survives_refusal() {
        use pod_midi::tonex::TypeSwitchStatus;
        let mut m = live_swap_manager();
        m.removed_blocks[FX_EQ] = false;
        m.empty_blocks[FX_EQ] = true;
        let old = m.fx[FX_EQ].model;
        m.swap_flow_block(FX_EQ, FX_FREEZE);
        assert!(m.type_switch_waiting() && m.empty_blocks[FX_EQ] && !m.fx[FX_EQ].enabled);
        m.on_type_switched(FX_EQ as u8, old, TypeSwitchStatus::CategoryLimit);
        assert!(m.empty_blocks[FX_EQ] && !m.fx[FX_EQ].enabled);
        assert!(m.limit_prompt.take().is_some() && m.undo_label().is_none());
        for status in [TypeSwitchStatus::Switched, TypeSwitchStatus::Same] {
            let before = m.live_snapshot();
            let masks = m.flow_slot_masks();
            let st = m.known_state_for_test();
            m.apply(TonexIntent::SwapFlowBlock { block: FX_EQ, target_cat_block: FX_FREEZE });
            pedal_accepts_swap(&mut m, st, status);
            assert!(!m.empty_blocks[FX_EQ] && !m.removed_blocks[FX_EQ] && m.fx[FX_EQ].enabled);
            assert_eq!(m.chain_order, before.chain_order);
            assert_eq!(m.block_lane, before.block_lane);
            undo_live_swap(&mut m, before, masks);
        }
    }

    #[test]
    fn swap_flow_block_to_fixed_slot_hides_old_placeholder() {
        let mut mgr = TonexManager::new(egui::Context::default());
        mgr.fx[FX_EQ].enabled = false;
        mgr.empty_blocks[FX_EQ] = true;
        mgr.swap_flow_block(FX_EQ, FX_NAM1);
        assert!(mgr.removed_blocks[FX_EQ] && !mgr.empty_blocks[FX_EQ]);
        assert!(mgr.fx[FX_NAM1].enabled);
    }

    #[test]
    fn add_empty_flow_block_inserts_after_selected_or_after_input_and_activates_on_pick() {
        let mut mgr = TonexManager::new(egui::Context::default());
        openrig_core::ui_prefs::set_flow_active_only(&mgr.ctx, "tonex", true);
        for b in 0..FX_NUM_BLOCKS {
            mgr.fx[b].enabled = false;
        }
        mgr.fx[FX_NAM1].enabled = true;

        // With Input (nothing) selected, inserts right after Input (index 0 in chain_order).
        mgr.selected_node = TonexSelection::Input;
        mgr.apply(TonexIntent::AddEmptyFlowBlock { after_block: None });
        let first_slot = match mgr.selected_node {
            TonexSelection::Block(b) => b,
            other => panic!("expected new empty block selected, got {other:?}"),
        };
        assert!(mgr.empty_blocks[first_slot]);
        assert!(!mgr.fx[first_slot].enabled);
        assert_eq!(mgr.chain_order[0] as usize, first_slot);

        // Selecting a block and adding another empty block inserts immediately after that anchor.
        mgr.selected_node = TonexSelection::Block(FX_NAM1);
        mgr.apply(TonexIntent::AddEmptyFlowBlock {
            after_block: Some(FX_NAM1),
        });
        let second_slot = match mgr.selected_node {
            TonexSelection::Block(b) => b,
            other => panic!("expected second empty block selected, got {other:?}"),
        };
        assert_ne!(second_slot, first_slot);
        assert!(mgr.empty_blocks[second_slot]);
        let nam_pos = mgr.chain_order.iter().position(|&b| b as usize == FX_NAM1).unwrap();
        let second_pos = mgr.chain_order.iter().position(|&b| b as usize == second_slot).unwrap();
        assert_eq!(second_pos, nam_pos + 1);

        // Picking a type on an empty block clears empty_blocks and activates the block.
        mgr.apply(TonexIntent::SwapFlowBlock {
            block: second_slot,
            target_cat_block: FX_DELAY,
        });
        assert!(!mgr.empty_blocks[second_slot]);
        assert!(mgr.fx[second_slot].enabled);
        assert_eq!(
            fx_effective_block(second_slot, mgr.fx[second_slot].model),
            FX_DELAY
        );
    }

    #[test]
    fn flow_add_empty_swap_and_delete_all_support_undo_and_redo() {
        let mut mgr = TonexManager::new(egui::Context::default());
        openrig_core::ui_prefs::set_flow_active_only(&mgr.ctx, "tonex", true);
        for b in 0..FX_NUM_BLOCKS {
            mgr.fx[b].enabled = false;
            mgr.empty_blocks[b] = false;
        }
        mgr.fx[FX_NAM1].enabled = true;
        mgr.selected_node = TonexSelection::Block(FX_NAM1);
        let orig_order = mgr.chain_order;

        // 1. AddEmptyFlowBlock -> Undo -> Redo
        mgr.apply(TonexIntent::AddEmptyFlowBlock { after_block: Some(FX_NAM1) });
        let slot = match mgr.selected_node {
            TonexSelection::Block(b) => b,
            other => panic!("expected empty block selected, got {other:?}"),
        };
        let added_order = mgr.chain_order;
        assert!(mgr.empty_blocks[slot]);
        assert_eq!(mgr.undo_label(), Some("Add block"));
        mgr.apply(TonexIntent::Undo);
        assert!(!mgr.empty_blocks[slot], "undo must clear added empty block");
        assert_eq!(mgr.chain_order, orig_order, "undo must restore chain order");
        mgr.apply(TonexIntent::Redo);
        assert!(mgr.empty_blocks[slot], "redo must restore added empty block");
        assert_eq!(mgr.chain_order, added_order, "redo must restore chain order");

        // 2. RemoveFlowBlock on empty block -> Undo -> Redo
        mgr.apply(TonexIntent::RemoveFlowBlock(slot));
        assert!(!mgr.empty_blocks[slot]);
        assert_eq!(mgr.undo_label(), Some("Delete Empty Block"));
        mgr.apply(TonexIntent::Undo);
        assert!(mgr.empty_blocks[slot], "undo must restore deleted empty block");
        assert_eq!(mgr.selected_node, TonexSelection::Block(slot));
        mgr.apply(TonexIntent::Redo);
        assert!(!mgr.empty_blocks[slot], "redo must delete empty block again");

        // Bring the empty block back for swap test
        mgr.apply(TonexIntent::Undo);
        assert!(mgr.empty_blocks[slot]);

        // 3. SwapFlowBlock on empty block -> Undo -> Redo
        mgr.apply(TonexIntent::SwapFlowBlock {
            block: slot,
            target_cat_block: FX_DELAY,
        });
        assert!(!mgr.empty_blocks[slot]);
        assert!(mgr.fx[slot].enabled);
        assert_eq!(fx_effective_block(slot, mgr.fx[slot].model), FX_DELAY);
        mgr.apply(TonexIntent::Undo);
        assert!(mgr.empty_blocks[slot], "undo swap must restore empty block");
        assert!(!mgr.fx[slot].enabled, "undo swap must turn swapped block off");
        mgr.apply(TonexIntent::Redo);
        assert!(!mgr.empty_blocks[slot], "redo swap must clear empty state");
        assert!(mgr.fx[slot].enabled, "redo swap must re-enable swapped block");
        assert_eq!(fx_effective_block(slot, mgr.fx[slot].model), FX_DELAY);

        // 4. RemoveFlowBlock on active block -> Undo -> Redo
        mgr.apply(TonexIntent::RemoveFlowBlock(slot));
        assert!(!mgr.fx[slot].enabled);
        assert!(mgr.removed_blocks[slot]);
        assert_eq!(mgr.undo_label(), Some("Delete Stereo Delay"));
        mgr.apply(TonexIntent::Undo);
        assert!(mgr.fx[slot].enabled, "undo delete must re-enable block");
        assert!(!mgr.removed_blocks[slot], "undo delete must restore visibility");
        assert_eq!(mgr.selected_node, TonexSelection::Block(slot));
        mgr.apply(TonexIntent::Redo);
        assert!(!mgr.fx[slot].enabled, "redo delete must turn block off again");
        assert!(mgr.removed_blocks[slot], "redo delete must hide block again");

        // 5. RemoveFlowBlock on unused/bypassed block hides ONLY that block, supports Undo/Redo,
        // and + Add Block reuses the deleted slot first.
        mgr.removed_blocks = [false; FX_NUM_BLOCKS];
        let other_off = FX_COMP;
        let target_off = FX_GATE;
        assert!(!mgr.fx[other_off].enabled && !mgr.fx[target_off].enabled);
        mgr.apply(TonexIntent::RemoveFlowBlock(target_off));
        assert!(mgr.removed_blocks[target_off], "deleted unused block must hide individually");
        assert!(!mgr.removed_blocks[other_off], "other unused blocks must stay visible");
        assert!(mgr.undo_label().is_some(), "deleting an unused block must record undo");
        mgr.apply(TonexIntent::Undo);
        assert!(!mgr.removed_blocks[target_off], "undo must show the deleted unused block again");
        assert_eq!(mgr.selected_node, TonexSelection::Block(target_off));
        mgr.apply(TonexIntent::Redo);
        assert!(mgr.removed_blocks[target_off], "redo must hide the unused block again");
        mgr.apply(TonexIntent::AddEmptyFlowBlock { after_block: None });
        assert_eq!(mgr.selected_node, TonexSelection::Block(target_off), "Add Block must reuse deleted slot first");
        assert!(mgr.empty_blocks[target_off] && !mgr.removed_blocks[target_off]);
    }

    #[test]
    fn paged_discovery_advances_retries_and_resets() {
        let mut d = PresetsPageDiscovery::default();
        let t0 = Instant::now();
        assert_eq!(d.start(150, t0), Some((0, 16)));
        // Out-of-order reply is ignored
        assert_eq!(d.on_page(32, 16, 150, t0), None);
        // Sequential advance
        assert_eq!(d.on_page(0, 16, 150, t0), Some((16, 16)));
        assert_eq!(d.next_start, 16);
        assert_eq!(d.retries, 0);
        // Timeout before 500ms does nothing
        assert_eq!(d.poll_timeout(t0 + Duration::from_millis(400)), None);
        // Timeout at 500ms retries up to 3 times
        let t1 = t0 + Duration::from_millis(500);
        assert_eq!(d.poll_timeout(t1), Some((16, 16)));
        let t2 = t1 + Duration::from_millis(500);
        assert_eq!(d.poll_timeout(t2), Some((16, 16)));
        let t3 = t2 + Duration::from_millis(500);
        assert_eq!(d.poll_timeout(t3), Some((16, 16)));
        let t4 = t3 + Duration::from_millis(500);
        assert_eq!(d.poll_timeout(t4), None);

        // A click that needs the slots goes on where the reading had given up.
        assert!(!d.active && !d.complete);
        assert_eq!(d.resume(t4), Some((16, 16)));
        assert_eq!(d.resume(t4), None, "it is reading already");
        assert_eq!(d.poll_timeout(t4 + PresetsPageDiscovery::TIMEOUT), Some((16, 16)));

        // Full completion
        assert_eq!(d.start(20, t4), Some((0, 16)));
        assert_eq!(d.on_page(0, 16, 20, t4), Some((16, 4)));
        assert_eq!(d.on_page(16, 4, 20, t4), None);
        assert!(d.complete && !d.active);

        // Reset clears everything
        d.reset();
        assert!(!d.active && !d.complete && d.next_start == 0 && d.retries == 0);
    }

    #[test]
    fn slot_149_does_not_alias_slot_5() {
        let mut mgr = TonexManager::new(egui::Context::default());
        mgr.pedal_total_slots = MAX_NUM_SLOTS;
        mgr.ensure_active_setlist_len(MAX_NUM_SLOTS);
        assert_eq!(mgr.clamp_slot(149), 149);
        assert_ne!(mgr.clamp_slot(149), 5);

        mgr.set_slot_loaded(5, false);
        mgr.set_slot_loaded(149, true);
        assert!(mgr.slot_is_loaded(149));
        assert!(!mgr.slot_is_loaded(5));

        mgr.setlists[mgr.active_setlist].slots[5].name = "Five".into();
        mgr.setlists[mgr.active_setlist].slots[149].name = "OneFortyNine".into();
        mgr.apply(TonexIntent::SaveSlot(149));
        assert_eq!(mgr.setlists[mgr.active_setlist].slots[5].name, "Five");
        assert_eq!(mgr.setlists[mgr.active_setlist].slots[149].name, "OneFortyNine");

        // PedalSession tracks slot 149 separately from slot 5
        let mut sess = PedalSession::default();
        sess.on_presets_page(148, &[
            pod_midi::tonex::PresetEntry { filled: false, unsaved: false, name: String::new() },
            pod_midi::tonex::PresetEntry { filled: true, unsaved: false, name: "Slot150".into() },
        ]);
        assert_eq!(sess.name(149), Some("Slot150"));
        assert_eq!(sess.name(5), None);
        assert_eq!(sess.filled_count(), 1);
    }

    #[test]
    fn setlist_import_preserves_150_slots() {
        let mut sl = TonexSetlist::empty("Big");
        sl.ensure_slot_count(MAX_NUM_SLOTS);
        sl.slots[149].name = "Last".into();
        let len = sl.slots.len();
        assert_eq!(len, MAX_NUM_SLOTS);
        // Simulate our non-truncating resize rule
        if sl.slots.len() < LEGACY_NUM_SLOTS {
            sl.slots.resize_with(LEGACY_NUM_SLOTS, TonexPreset::default);
        }
        if sl.slots.len() > MAX_NUM_SLOTS {
            sl.slots.truncate(MAX_NUM_SLOTS);
        }
        assert_eq!(sl.slots.len(), MAX_NUM_SLOTS);
        assert_eq!(sl.slots[149].name, "Last");
    }

    #[test]
    fn legacy_push_rejects_slot_ge_16_instead_of_overwriting_slot_15() {
        let mut mgr = TonexManager::new(egui::Context::default());
        mgr.fw_ver = Some((1, 3, 77));
        mgr.pedal_total_slots = LEGACY_NUM_SLOTS;
        mgr.ensure_active_setlist_len(MAX_NUM_SLOTS);
        mgr.setlists[mgr.active_setlist].slots[15].name = "KeepSlot15".into();
        mgr.setlists[mgr.active_setlist].slots[16].name = "HighSlot16".into();

        // Direct push of slot 16 to legacy firmware (< v1.4.0) must fail without touching slot 15.
        assert!(!mgr.push_preset_to_hw(16, true));
        assert!(mgr.error.as_deref().is_some_and(|e| e.contains("Cannot push slot 17")));
        assert_eq!(mgr.setlists[mgr.active_setlist].slots[15].name, "KeepSlot15");

        // Full setlist push must also record a skip error for slots >= 16 instead of overwriting slot 15.
        mgr.error = None;
        mgr.push_active_setlist_to_pedal();
        assert!(mgr.error.as_deref().is_some_and(|e| e.contains("Skipped 1 preset(s)")));
        assert_eq!(mgr.setlists[mgr.active_setlist].slots[15].name, "KeepSlot15");
    }

    #[test]
    fn undiscovered_high_slot_blocks_occupancy_confirmed_and_scratch_selection() {
        let mut mgr = TonexManager::new(egui::Context::default());
        mgr.fw_ver = Some((1, 4, 0));
        mgr.pedal_total_slots = MAX_NUM_SLOTS;
        mgr.ensure_active_setlist_len(MAX_NUM_SLOTS);
        mgr.presets_page_discovery.active = true;
        mgr.presets_page_discovery.complete = false;
        mgr.presets_page_discovery.next_start = 32;

        // Slots < 16 and discovered slots (< next_start) are confirmed; >= 32 are NOT.
        assert!(mgr.slot_occupancy_confirmed(0));
        assert!(mgr.slot_occupancy_confirmed(15));
        assert!(mgr.slot_occupancy_confirmed(31));
        assert!(!mgr.slot_occupancy_confirmed(32));
        assert!(!mgr.slot_occupancy_confirmed(149));

        // Searching for an empty scratch slot must skip undiscovered slots.
        for s in 0..32 {
            mgr.set_slot_loaded(s, true);
        }
        let scratch = (0..mgr.slot_count() as u8).find(|&t| {
            t != 0
                && t != 1
                && !mgr.slot_is_loaded(t as usize)
                && mgr.slot_occupancy_confirmed(t as usize)
        });
        assert_eq!(scratch, None);

        // Once discovery completes, slot 32 becomes eligible.
        mgr.presets_page_discovery.complete = true;
        assert!(mgr.slot_occupancy_confirmed(32));
        assert!(mgr.slot_occupancy_confirmed(149));
    }

    #[test]
    fn switching_to_16_slot_setlist_while_active_slot_gt_15_does_not_panic() {
        let mut mgr = TonexManager::new(egui::Context::default());
        mgr.fw_ver = Some((1, 4, 0));
        mgr.pedal_total_slots = MAX_NUM_SLOTS;
        mgr.ensure_active_setlist_len(MAX_NUM_SLOTS);
        mgr.active_slot = 149;
        mgr.selected_slot = 149;

        // Add a 16-slot setlist and switch to it.
        mgr.setlists.push(TonexSetlist::empty("Small16"));
        let small_idx = mgr.setlists.len() - 1;
        mgr.switch_setlist(small_idx);
        assert!(mgr.active_slot < 16);
        assert!(mgr.selected_slot < 16);
        assert_eq!(mgr.current_preset().name, "");
        assert_eq!(mgr.preset_snapshot(mgr.active_slot).slot, mgr.active_slot);

        // Also test NewSetlist intent while active_slot > 15.
        mgr.switch_setlist(0);
        mgr.active_slot = 120;
        mgr.selected_slot = 120;
        mgr.apply(TonexIntent::NewSetlist);
        assert!(mgr.active_slot < 16);
        assert!(mgr.selected_slot < 16);
    }

    #[test]
    fn params_report_decodes_extended_ab_slot_high_bits() {
        let mut mgr = TonexManager::new(egui::Context::default());
        mgr.fw_ver = Some((1, 4, 0));
        mgr.pedal_total_slots = MAX_NUM_SLOTS;
        mgr.ensure_active_setlist_len(MAX_NUM_SLOTS);
        // values starting at first = 14: CC_AB_SLOT_A = 27 (idx 13), CC_AB_SLOT_B = 28 (idx 14).
        let mut vals = vec![0u8; pod_midi::tonex_proto::PROTO_PARAMS_LEN];
        vals[27 - 14] = 21; // lo7 = 21 -> with hi bit 0 = 1 -> 149
        vals[28 - 14] = 0; // lo7 = 0 -> with hi bit 1 = 1 -> 128
        mgr.apply_params_report(14, &vals, 0x03);
        assert_eq!(mgr.ab_slot_a, 149);
        assert_eq!(mgr.ab_slot_b, 128);
    }

    #[test]
    fn params_report_and_local_cc_round_trip_knob_pickup_and_input_pad() {
        let mut mgr = TonexManager::new(egui::Context::default());
        mgr.fw_ver = Some((1, 4, 6));
        assert!(!mgr.knob_pickup);
        assert!(!mgr.input_pad);

        // Legacy 23-value and 31-value reports leave both false.
        let legacy23 = vec![127u8; 23];
        mgr.apply_params_report(14, &legacy23, 0);
        assert!(!mgr.knob_pickup);
        assert!(!mgr.input_pad);

        let legacy31 = vec![0u8; 31];
        mgr.apply_params_report(14, &legacy31, 0);
        assert!(!mgr.knob_pickup);
        assert!(!mgr.input_pad);

        // 33-value report (CC 14..=46): idx 31 = CC_KNOB_PICKUP (45), idx 32 = CC_INPUT_PAD (46).
        let mut vals33 = vec![0u8; 33];
        vals33[(tonex::CC_KNOB_PICKUP - 14) as usize] = 64;
        vals33[(tonex::CC_INPUT_PAD - 14) as usize] = 127;
        mgr.apply_params_report(14, &vals33, 0);
        assert!(mgr.knob_pickup);
        assert!(mgr.input_pad);

        // Local CC echo round-trip.
        mgr.apply_cc_local(tonex::CC_KNOB_PICKUP, 63);
        mgr.apply_cc_local(tonex::CC_INPUT_PAD, 0);
        assert!(!mgr.knob_pickup);
        assert!(!mgr.input_pad);
        mgr.apply_cc_local(tonex::CC_KNOB_PICKUP, 127);
        mgr.apply_cc_local(tonex::CC_INPUT_PAD, 64);
        assert!(mgr.knob_pickup);
        assert!(mgr.input_pad);

        // clear_fw_status() resets both global v1.4.6 flags.
        mgr.clear_fw_status();
        assert!(!mgr.knob_pickup);
        assert!(!mgr.input_pad);

        // SetCc is ignored when fw_ver is unknown (None) or < (1, 4, 6).
        mgr.fw_ver = None;
        mgr.apply_intent(TonexIntent::SetCc { cc: tonex::CC_KNOB_PICKUP, value: 127 });
        mgr.apply_intent(TonexIntent::SetCc { cc: tonex::CC_INPUT_PAD, value: 127 });
        assert!(!mgr.knob_pickup);
        assert!(!mgr.input_pad);

        mgr.fw_ver = Some((1, 4, 5));
        mgr.apply_intent(TonexIntent::SetCc { cc: tonex::CC_KNOB_PICKUP, value: 127 });
        mgr.apply_intent(TonexIntent::SetCc { cc: tonex::CC_INPUT_PAD, value: 127 });
        assert!(!mgr.knob_pickup);
        assert!(!mgr.input_pad);

        // SetCc succeeds once firmware >= (1, 4, 6) is confirmed.
        mgr.fw_ver = Some((1, 4, 6));
        mgr.apply_intent(TonexIntent::SetCc { cc: tonex::CC_KNOB_PICKUP, value: 127 });
        mgr.apply_intent(TonexIntent::SetCc { cc: tonex::CC_INPUT_PAD, value: 127 });
        assert!(mgr.knob_pickup);
        assert!(mgr.input_pad);
    }

    #[test]
    fn beat_one_without_a_pedal_says_what_it_needs() {
        let mut mgr = TonexManager::new(egui::Context::default());
        for fw in [None, Some((1, 4, 7))] {
            mgr.status = None;
            mgr.fw_ver = fw;
            mgr.apply_intent(TonexIntent::BeatOne);
            assert_eq!(mgr.status.as_deref(), Some("Beat 1 requires a connected pedal on firmware v1.4.7+"));
        }
    }

    #[test]
    fn infer_and_dirty_slots_cover_high_slots_above_15() {
        let mut mgr = TonexManager::new(egui::Context::default());
        mgr.fw_ver = Some((1, 4, 0));
        mgr.pedal_total_slots = MAX_NUM_SLOTS;
        mgr.ensure_active_setlist_len(MAX_NUM_SLOTS);
        let p149 = TonexPreset { gain: 99, name: "High".into(), ..TonexPreset::default() };
        mgr.setlists[0].slots[149] = p149;
        let mut sl1 = TonexSetlist::empty("Second");
        sl1.ensure_slot_count(MAX_NUM_SLOTS);
        mgr.setlists.push(sl1);

        let t = tonex::TonexTelemetry {
            fw_major: 1,
            fw_minor: 4,
            fw_patch: 0,
            num_slots: 0,
            active_slot: 149,
            cpu_pct: 20,
            valid_mask: 0,
            gain: 99,
            bass: 64,
            mid: 64,
            treble: 64,
            volume: 64,
            bypass: false,
            route_mode: 0,
            color_idx: 0,
            booted_from_flash: Some(true),
            board: Default::default(),
            board_build: 0,
            board_variant: 0,
            chip_uid: None,
            temp_c: None,
        };
        let mut filled = vec![false; MAX_NUM_SLOTS];
        assert_eq!(infer_pedal_setlist_from_bank(&mgr.setlists, &t, &filled), None);
        filled[149] = true;
        assert_eq!(infer_pedal_setlist_from_bank(&mgr.setlists, &t, &filled), Some(0));

        // setlist_dirty_slots includes slot 149.
        mgr.unsaved_drafts[149] = Some(snapshot_of(&mgr.setlists[0].slots[149], 149));
        assert!(mgr.setlist_dirty_slots(0).contains(&149));
    }

    #[test]
    fn save_and_revert_high_slot_on_legacy_16_slot_pedal_does_not_touch_slot_15() {
        let mut mgr = TonexManager::new(egui::Context::default());
        mgr.fw_ver = Some((1, 3, 77));
        mgr.pedal_total_slots = LEGACY_NUM_SLOTS;
        mgr.ensure_active_setlist_len(MAX_NUM_SLOTS);

        // Populate distinct presets and IRs in slot 15 vs slot 20.
        mgr.setlists[0].slots[15].name = "Slot15Name".into();
        mgr.setlists[0].slots[15].gain = 11;
        mgr.setlists[0].slots[15].cab1_ir_path = Some("ir_slot_15.wav".into());
        mgr.setlists[0].slots[15].cab1_ir_name = "IR15".into();

        mgr.setlists[0].slots[20].name = "Slot20Name".into();
        mgr.setlists[0].slots[20].gain = 77;
        mgr.setlists[0].slots[20].cab1_ir_path = Some("ir_slot_20.wav".into());
        mgr.setlists[0].slots[20].cab1_ir_name = "IR20".into();

        // current_preset() and preset_snapshot() must read slot 20, not slot 15.
        mgr.selected_slot = 20;
        assert_eq!(mgr.current_preset().name, "Slot20Name");
        assert_eq!(mgr.preset_snapshot(20).gain, 77);

        // sync_live_ir_from_preset(20) must load slot 20's IR, not slot 15's.
        mgr.sync_live_ir_from_preset(20);
        assert_eq!(mgr.live_cab_ir[0].as_deref(), Some("ir_slot_20.wav"));
        assert_eq!(mgr.live_cab_ir_name[0], "IR20");

        // SaveSlot(20) must save slot 20 on PC without overwriting slot 15 or arming a hardware save.
        mgr.active_slot = 20;
        mgr.gain = 88;
        mgr.pending_save_restore = None;
        mgr.pedal_stored[15] = None;
        mgr.apply(TonexIntent::SaveSlot(20));

        assert_eq!(mgr.setlists[0].slots[15].gain, 11);
        assert_eq!(mgr.setlists[0].slots[15].name, "Slot15Name");
        assert_eq!(mgr.setlists[0].slots[20].gain, 88);
        assert!(mgr.pending_save_restore.is_none());
        assert!(mgr.pedal_stored[15].is_none());
        assert!(
            mgr.status
                .as_deref()
                .is_some_and(|s| s.contains("Saved slot 21 on PC") && s.contains("16 slots"))
        );

        // apply_snapshot_to_preset(20, ...) must also write slot 20, not slot 15.
        let mut snap20 = mgr.preset_snapshot(20);
        snap20.gain = 55;
        mgr.apply_snapshot_to_preset(20, &snap20);
        assert_eq!(mgr.setlists[0].slots[15].gain, 11);
        assert_eq!(mgr.setlists[0].slots[20].gain, 55);
    }

    #[test]
    fn effective_baseline_high_slot_does_not_read_pedal_stored_15() {
        let mut mgr = TonexManager::new(egui::Context::default());
        mgr.fw_ver = Some((1, 3, 77));
        mgr.pedal_total_slots = LEGACY_NUM_SLOTS;
        mgr.ensure_active_setlist_len(MAX_NUM_SLOTS);

        mgr.setlists[0].slots[15].gain = 15;
        mgr.setlists[0].slots[20].gain = 77;
        let mut hw15 = snapshot_of(&mgr.setlists[0].slots[15], 15);
        hw15.gain = 33;
        mgr.pedal_stored[15] = Some(hw15);
        mgr.pedal_stored[20] = None;
        mgr.baseline = None;

        let base20 = mgr.effective_baseline(20);
        assert_eq!(base20.slot, 20);
        assert_eq!(base20.gain, 77);
    }

    #[test]
    fn v16_extras_serde_backwards_compatible_and_new_default() {
        let plain = TonexPreset::default();
        let json = serde_json::to_string(&plain).unwrap();
        assert!(!json.contains("v16_extras"), "default v16_extras omitted from JSON");
        let loaded: TonexPreset = serde_json::from_str(&json).unwrap();
        assert_eq!(loaded.v16_extras, TonexV16PresetExtras::default());
        assert_eq!(loaded.v16_extras.flags, 0);

        let mut p = TonexPreset::default();
        p.v16_extras = TonexV16PresetExtras::new_preset_default();
        assert!(p.v16_extras.log_mix());
        assert!(p.v16_extras.unity_drive());
        assert!(!p.v16_extras.mtap_loud());
        p.v16_extras.looper_pos = pod_midi::tonex::LOOPER_POS_PRE;
        p.v16_extras.fx_out_vol[FX_REVERB] = 95;
        p.v16_extras.fx_ext_p[FX_MOD][0] = 64;
        let roundtrip: TonexPreset = serde_json::from_str(&serde_json::to_string(&p).unwrap()).unwrap();
        assert_eq!(roundtrip.v16_extras, p.v16_extras);
    }

    #[test]
    fn cab1_long_reflects_live_unsaved_ir_on_active_slot() {
        let mut mgr = TonexManager::new(egui::Context::default());
        let active = mgr.active_slot;
        mgr.setlists[mgr.active_setlist].slots[active as usize].cab1_ir_long = false;
        mgr.fx[FX_CAB1].model = 0;
        mgr.live_cab1_ir_long = true;
        assert!(mgr.cab1_long(active));

        mgr.fx[FX_CAB1].model = 1;
        assert!(!mgr.cab1_long(active));

        mgr.fx[FX_CAB1].model = 0;
        mgr.live_cab1_ir_long = false;
        assert!(!mgr.cab1_long(active));
    }

    #[test]
    fn offline_cab1_copy_paste_preserves_cab1_ir_long() {
        let mut mgr = TonexManager::new(egui::Context::default());
        mgr.fx[FX_CAB1].model = 0;
        mgr.live_cab_ir[0] = Some("long_cab.wav".into());
        mgr.live_cab_ir_name[0] = "long_cab".into();
        mgr.live_cab1_ir_long = true;

        mgr.apply_intent(TonexIntent::CopyFxBlock(FX_CAB1));
        assert!(mgr.copied_fx.as_ref().is_some_and(|c| c.cab1_ir_long));

        mgr.live_cab1_ir_long = false;
        mgr.fx[FX_CAB2].enabled = true;
        let saved_path_before = mgr.presets()[mgr.active_slot as usize].cab1_ir_path.clone();
        mgr.apply_intent(TonexIntent::PasteFxBlock(FX_CAB1));
        assert!(mgr.live_cab1_ir_long);
        assert!(!mgr.fx[FX_CAB2].enabled, "pasting long Cab 1 offline must disable Cab 2");
        assert_eq!(
            mgr.presets()[mgr.active_slot as usize].cab1_ir_path,
            saved_path_before,
            "offline Cab 1 paste must not mutate saved preset"
        );

        // Pasting enabled Cab 2 while Cab 1 is long clears live_cab1_ir_long.
        mgr.fx[FX_CAB2].enabled = true;
        mgr.apply_intent(TonexIntent::CopyFxBlock(FX_CAB2));
        mgr.fx[FX_CAB2].enabled = false;
        mgr.live_cab1_ir_long = true;
        mgr.apply_intent(TonexIntent::PasteFxBlock(FX_CAB2));
        assert!(!mgr.live_cab1_ir_long, "pasting enabled Cab 2 must clear live_cab1_ir_long");
    }

    #[test]
    fn ir_prompt_abort_preserves_undo_history() {
        let mut mgr = TonexManager::new(egui::Context::default());
        let slot = mgr.active_slot;
        mgr.apply(TonexIntent::SetCc { cc: CC_GAIN, value: 80 });
        let before = mgr.undo[slot as usize].past.len();
        assert!(before > 0);
        mgr.live_cab_ir[0] = None;
        mgr.live_cab1_ir_long = true;
        mgr.ir_prompt = Some(IrPrompt::MemoryFull { slot, then: Cab2Action::Enable });
        mgr.apply(TonexIntent::IrPromptAnswer(IrPromptChoice::ShortenCab1));
        assert_eq!(mgr.undo[slot as usize].past.len(), before, "aborted IrPromptAnswer must preserve undo history");
    }

    #[test]
    fn shorten_cab1_aborts_on_missing_live_path_without_touching_saved() {
        let mut mgr = TonexManager::new(egui::Context::default());
        let slot = mgr.active_slot;
        mgr.presets_mut()[slot as usize].cab1_ir_long = true;
        mgr.presets_mut()[slot as usize].cab1_ir_path = Some("saved_ir.wav".into());
        mgr.live_cab_ir[0] = None;
        mgr.live_cab1_ir_long = true;
        mgr.fx[FX_CAB1].model = 0;
        mgr.fx[FX_CAB2].enabled = false;
        mgr.ir_prompt = Some(IrPrompt::MemoryFull { slot, then: Cab2Action::Enable });
        mgr.answer_ir_prompt(IrPromptChoice::ShortenCab1);
        assert!(mgr.presets()[slot as usize].cab1_ir_long, "saved preset must stay untouched");
        assert!(mgr.live_cab1_ir_long, "live flag must stay untouched on abort");
        assert!(!mgr.fx[FX_CAB2].enabled, "Cab 2 must not be enabled on abort");
        assert!(mgr.error.is_some());
    }

    #[test]
    fn pump_spectrum_stops_immediately_when_show_is_off() {
        let ctx = egui::Context::default();
        let mut mgr = TonexManager::new(ctx.clone());
        mgr.fw_ver = Some((1, 4, 5));
        let now = Instant::now();
        mgr.spectrum_wanted.set(Some((FX_EQ as u8, now)));
        mgr.spectrum_asked = Some((FX_EQ as u8, now));
        openrig_core::views::eq_spectrum::set_show(
            &ctx,
            openrig_core::views::eq_spectrum::SpectrumShow::Off,
        );
        mgr.pump_spectrum(now);
        assert_eq!(mgr.spectrum_asked, None);
    }

    #[test]
    fn v16_events_update_manager_and_preset() {
        let mut mgr = TonexManager::new(egui::Context::default());
        mgr.fw_ver = Some((1, 4, 0));
        mgr.active_slot = 2;
        assert!(mgr.supports_v16());
        assert!(mgr.hw_supports_v16());

        // Offline shows v1.6 UI while gating hardware sends; legacy FW hides both.
        mgr.fw_ver = None;
        assert!(mgr.supports_v16());
        assert!(!mgr.hw_supports_v16());
        mgr.fw_ver = Some((1, 3, 83));
        assert!(!mgr.supports_v16());
        assert!(!mgr.hw_supports_v16());
        mgr.fw_ver = Some((1, 4, 0));

        let mut extras = TonexV16PresetExtras::new_preset_default();
        extras.looper_pos = pod_midi::tonex::LOOPER_POS_PRE;
        extras.fx_out_vol[FX_REVERB] = 100;
        extras.fx_ext_p[FX_MOD][0] = 77;
        mgr.apply_v16_event(TonexEvent::V16BulkExtras { target: Some(2), extras });
        assert_eq!(mgr.v16_extras, extras);
        assert_eq!(mgr.setlists[mgr.active_setlist].slots[2].v16_extras, extras);

        let mode = TonexFsModeCfg { mask: 0x0F, order: [3, 0, 1, 2, 4] };
        mgr.apply_v16_event(TonexEvent::V16FsModeCfg(mode));
        assert_eq!(mgr.fs_mode_cfg, mode);

        let hold = TonexFsHoldCfg { action: pod_midi::tonex::FS_HOLD_TOGGLE_BLOCK, arg0: FX_DELAY as u8 };
        mgr.apply_v16_event(TonexEvent::V16FsHoldCfg(hold));
        assert_eq!(mgr.fs_hold_cfg, hold);

        assert!(!mgr.supports_fs_opts());
        let opts = TonexFsOptsCfg {
            trigger_mode: pod_midi::tonex::FS_TRIG_PRESS_CHORD,
            active_action: pod_midi::tonex::FS_ACTIVE_NO_BYPASS,
            ext_cycle_bank: pod_midi::tonex::FS_CYCLE_CURRENT_BANK,
            ext_ctrl_mode: pod_midi::tonex::EXT_JACK_SW1_NO,
        };
        mgr.apply_v16_event(TonexEvent::V16FsOptsCfg(opts));
        assert!(mgr.supports_fs_opts());
        assert_eq!(mgr.fs_opts_cfg, opts);
        mgr.apply_intent(TonexIntent::SetV16FsOptsCfg(TonexFsOptsCfg {
            trigger_mode: pod_midi::tonex::FS_TRIG_PRESS_INSTANT,
            active_action: pod_midi::tonex::FS_ACTIVE_BYPASS,
            ext_cycle_bank: 4,
            ext_ctrl_mode: pod_midi::tonex::EXT_JACK_SW2_NO,
        }));
        assert_eq!(mgr.fs_opts_cfg.ext_cycle_bank, 4);
        assert_eq!(mgr.fs_opts_cfg.bank_cycle_limit(), Some(4));
        assert_eq!(mgr.fs_opts_cfg.ext_switch_count(), 2);
        mgr.apply_intent(TonexIntent::SetV16FsOptsCfg(TonexFsOptsCfg {
            trigger_mode: 99,
            active_action: 99,
            ext_cycle_bank: 99,
            ext_ctrl_mode: 99,
        }));
        assert_eq!(mgr.fs_opts_cfg, TonexFsOptsCfg::default());

        assert!(mgr.audio_mode.is_none());
        // Connected before first PING telemetry (`fw_ver == None`) counts as probing (no premature WARN).
        mgr.demo_connected = true;
        mgr.fw_ver = None;
        assert!(mgr.audio_mode_probing());
        mgr.fw_ver = Some((1, 4, 20));
        mgr.demo_connected = false;
        assert!(!mgr.audio_mode_probing());
        // Final retry window stays probing for 1s after retries reach 0 until the deadline expires.
        let t0 = Instant::now();
        mgr.audio_mode_probe_retries = 1;
        mgr.audio_mode_probe_next = Some(t0);
        mgr.poll_audio_mode_probe(t0);
        assert_eq!(mgr.audio_mode_probe_retries, 0);
        assert!(mgr.audio_mode_probing(), "still probing during final retry reply window");
        mgr.poll_audio_mode_probe(t0 + Duration::from_millis(500));
        assert!(mgr.audio_mode_probing(), "still probing before final 1s window expires");
        mgr.poll_audio_mode_probe(t0 + Duration::from_secs(1));
        assert!(!mgr.audio_mode_probing(), "stops probing once final 1s reply window expires");
        let am = pod_midi::tonex::DspAudioModeReport {
            mode: pod_midi::tonex::DspAudioMode::HighHeadroom,
            block_size: 48,
            codec_osr: 1,
            tx_target_frames: 144,
            supported_mask: 0x03,
            saved: Some(0),
        };
        mgr.apply_v16_event(TonexEvent::V16AudioMode(am));
        assert_eq!(mgr.audio_mode, Some(am));
        assert!(!mgr.audio_mode_switching());
        assert!(!mgr.audio_mode_can_switch(), "offline manager with no device/demo cannot switch");
        assert!(mgr.error.is_none());
        let am_fail = pod_midi::tonex::DspAudioModeReport { saved: Some(3), ..am };
        mgr.apply_v16_event(TonexEvent::V16AudioMode(am_fail));
        assert!(mgr.error.as_deref().is_some_and(|e| e.contains("couldn't save")));
        mgr.apply_v16_event(TonexEvent::V16AudioMode(am));
        assert!(mgr.error.is_none(), "subsequent clean report clears stale audio mode error");
        mgr.audio_mode_switch_pending = Some(Instant::now());
        mgr.handle_arrived(vec![TonexEvent::PedalError {
            cmd: pod_midi::tonex::SYSEX_V16_CMD,
            code: pod_midi::tonex::PedalErrorCode::UnknownCommand,
        }]);
        assert!(!mgr.audio_mode_switching());
        assert!(mgr.error.as_deref().is_some_and(|e| e.contains("rejected the audio mode")));
        mgr.error = None;
        mgr.demo_connected = true;
        assert!(mgr.audio_mode_can_switch());
        mgr.apply_intent(TonexIntent::SetDspAudioMode(pod_midi::tonex::DspAudioMode::LowLatency));
        assert_eq!(mgr.audio_mode.map(|r| (r.mode, r.block_size, r.codec_osr, r.tx_target_frames)), Some((pod_midi::tonex::DspAudioMode::LowLatency, 12, 4, 48)));
        mgr.demo_connected = false;

        // Active-slot reload clears unsaved draft & restores saved v16_extras cleanly
        mgr.active_slot = 2;
        mgr.selected_slot = 2;
        let saved = mgr.preset_snapshot(2);
        mgr.pedal_stored[2] = Some(saved.clone());
        mgr.baseline = Some(saved);
        mgr.draft_replayed_slot = Some(2);
        mgr.v16_extras.looper_pos = 0;
        mgr.v16_extras.fx_out_vol[FX_REVERB] = 42;
        mgr.stash_active_if_dirty();
        assert!(mgr.unsaved_drafts[2].is_some());
        mgr.unsaved_drafts[2] = None;
        mgr.baseline = None;
        mgr.draft_replayed_slot = None;
        let mut st = mgr.known_state_for_test();
        st.slot = 2;
        mgr.apply_fx_state(st);
        assert_eq!(mgr.v16_extras.fx_out_vol[FX_REVERB], 100);
        assert_eq!(mgr.v16_extras.looper_pos, pod_midi::tonex::LOOPER_POS_PRE);
    }

    #[test]
    fn v16_live_intents_do_not_mutate_saved_setlist_slot() {
        let mut mgr = TonexManager::new(egui::Context::default());
        mgr.fw_ver = Some((1, 4, 0));
        mgr.active_slot = 1;
        let saved_before = mgr.setlists[mgr.active_setlist].slots[1].v16_extras;

        mgr.apply_intent(TonexIntent::SetV16PresetFlags(pod_midi::tonex::PRESET_V2_FLAGS_NEW_DEFAULT));
        mgr.apply_intent(TonexIntent::SetV16FxOutVol { block: FX_REVERB, vol: 99 });
        mgr.apply_intent(TonexIntent::SetV16FxExtP { block: FX_MOD, params: [12, 34, 56, 78] });
        mgr.apply_intent(TonexIntent::SetV16LooperPos(pod_midi::tonex::LOOPER_POS_PRE));

        assert_eq!(mgr.v16_extras.flags, pod_midi::tonex::PRESET_V2_FLAGS_NEW_DEFAULT);
        assert_eq!(mgr.v16_extras.fx_out_vol[FX_REVERB], 99);
        assert_eq!(mgr.v16_extras.fx_ext_p[FX_MOD], [12, 34, 56, 78]);
        assert_eq!(mgr.v16_extras.looper_pos, pod_midi::tonex::LOOPER_POS_PRE);
        assert_eq!(
            mgr.setlists[mgr.active_setlist].slots[1].v16_extras,
            saved_before,
            "live intents must not overwrite saved preset slot"
        );
    }

    #[test]
    fn v16_bulk_extras_reply_bypasses_readback_suppression_for_active_slot() {
        let mut mgr = TonexManager::new(egui::Context::default());
        mgr.fw_ver = Some((1, 4, 0));
        mgr.active_slot = 3;
        mgr.arm_readback_suppression(500);
        assert!(mgr.suppress_hw_readback());

        let mut extras = TonexV16PresetExtras::new_preset_default();
        extras.fx_out_vol[FX_DELAY] = 88;
        mgr.apply_v16_event(TonexEvent::V16BulkExtras { target: Some(3), extras });

        assert_eq!(mgr.v16_extras, extras);
        assert_eq!(mgr.setlists[mgr.active_setlist].slots[3].v16_extras, extras);
    }

    #[test]
    fn v16_events_ignored_when_pedal_plays_another_setlist() {
        let mut mgr = TonexManager::new(egui::Context::default());
        mgr.fw_ver = Some((1, 4, 0));
        mgr.active_slot = 0;
        mgr.setlists.push(TonexSetlist::empty("Other"));
        mgr.pedal_setlist = PedalSetlist::Known(1);
        assert!(mgr.pedal_plays_another_setlist());

        let before_live = mgr.v16_extras;
        let before_slot = mgr.setlists[mgr.active_setlist].slots[0].v16_extras;

        let mut incoming = TonexV16PresetExtras::new_preset_default();
        incoming.fx_out_vol[FX_MOD] = 111;
        mgr.apply_v16_event(TonexEvent::V16BulkExtras { target: Some(0), extras: incoming });
        mgr.apply_v16_event(TonexEvent::V16PresetFlags { target: Some(0), flags: 0x0007 });
        mgr.apply_v16_event(TonexEvent::V16LooperPos { target: Some(0), pos: pod_midi::tonex::LOOPER_POS_PRE });

        assert_eq!(mgr.v16_extras, before_live);
        assert_eq!(mgr.setlists[mgr.active_setlist].slots[0].v16_extras, before_slot);
    }

    #[test]
    fn send_snapshot_live_diff_emits_zeroed_fx_ext_p_resets() {
        let (dev, sent) = recording_pedal::connect();

        let mut mgr = TonexManager::new(egui::Context::default());
        mgr.fw_ver = Some((1, 4, 0));
        mgr.device = Some(dev);

        let snap = mgr.preset_snapshot(0);
        assert_eq!(snap.v16_extras.fx_ext_p[FX_MOD], [0; 4]);
        mgr.send_snapshot_live_diff(&snap, None);

        let expected_mod_reset = TonexMidi::v16_set_fx_ext_p_msg(None, FX_MOD as u8, [0; 4]);
        crate::eventually("send_snapshot_live_diff puts FX_MOD's fx_ext_p back to zero", || {
            sent.lock().unwrap().contains(&expected_mod_reset)
        });
    }

    #[test]
    fn setlist_bank_names_serde_backwards_compat() {
        let legacy_json = r#"{"name":"Legacy","slots":[]}"#;
        let sl: TonexSetlist = serde_json::from_str(legacy_json).expect("legacy setlist deserializes");
        assert!(sl.bank_names.is_empty());
        assert_eq!(sl.bank_label(0, 150, false), "Bank 01 (1-15)");
        assert_eq!(sl.bank_label(9, 150, false), "Bank 10 (136-150)");
        assert_eq!(sl.bank_label(0, 150, true), "Banks 01-05");
        let mut used = TonexSetlist::empty("Used");
        used.ensure_slot_count(150);
        used.slots[0].name = "A".into();
        used.slots[14].name = "B".into();
        used.slots[15].name = "C".into();
        assert_eq!((used.page_used(0), used.page_used(1), used.page_used(2), used.page_used(10)), (2, 1, 0, 0));
        assert_eq!(sl.bank_label(9, 150, true), "Banks 46-50");
        let reserialized = serde_json::to_string(&sl).expect("serialize");
        assert!(!reserialized.contains("bank_names"), "empty bank_names omitted: {reserialized}");

        let mut custom = sl.clone();
        custom.bank_names = vec!["Clean".into(), "".into(), "Lead".into()];
        assert_eq!(custom.bank_label(0, 150, false), "01 Clean");
        assert_eq!(custom.bank_label(1, 150, false), "Bank 02 (16-30)");
        assert_eq!(custom.bank_label(2, 150, false), "03 Lead");
        assert_eq!(custom.bank_label(2, 150, true), "11-15 Lead");
        assert_eq!((pedal_slot_label(0), pedal_slot_label(20), pedal_slot_label(149)), ("01A".into(), "07C".into(), "50C".into()));
        let ser = serde_json::to_string(&custom).expect("serialize custom");
        assert!(ser.contains("bank_names"));
        let roundtrip: TonexSetlist = serde_json::from_str(&ser).expect("roundtrip");
        assert_eq!(roundtrip.bank_names, custom.bank_names);
    }

    #[test]
    fn bank_rename_step_and_select_intents_behave_cleanly() {
        let mut mgr = TonexManager::new(egui::Context::default());
        mgr.fw_ver = Some((1, 4, 1));
        mgr.setlists[0].slots.resize_with(150, Default::default);
        mgr.preset_search = "twin".into();

        // Step forward / backward wrap-around over 10 banks.
        mgr.apply(TonexIntent::SelectBank(0));
        assert_eq!(mgr.preset_bank, 0);
        assert!(mgr.preset_search.is_empty());

        mgr.apply(TonexIntent::StepBank { forward: false });
        assert_eq!(mgr.preset_bank, 9);

        mgr.apply(TonexIntent::StepBank { forward: true });
        assert_eq!(mgr.preset_bank, 0);

        // Select clamps to 0..9.
        mgr.apply(TonexIntent::SelectBank(99));
        assert_eq!(mgr.preset_bank, 9);

        // Rename trims whitespace and trailing empty strings.
        mgr.apply(TonexIntent::RenameBank { bank: 2, name: "  Ambient  ".into() });
        assert_eq!(mgr.setlists[0].bank_names, vec!["", "", "Ambient"]);
        assert_eq!(mgr.setlists[0].bank_label(2, 150, false), "03 Ambient");

        mgr.apply(TonexIntent::RenameBank { bank: 2, name: "   ".into() });
        assert!(mgr.setlists[0].bank_names.is_empty());
        assert_eq!(mgr.setlists[0].bank_label(2, 150, false), "Bank 03 (31-45)");
    }

    #[test]
    fn dirty_active_preset_skips_auto_push_without_discarding_edits_or_undo() {
        let mut mgr = TonexManager::new(egui::Context::default());
        let saved = mgr.preset_snapshot(0);
        mgr.baseline = Some(saved);
        // Dirty the active preset and ensure an undo step exists.
        mgr.apply(TonexIntent::SetCc { cc: pod_midi::tonex::CC_GAIN, value: 99 });
        assert!(mgr.has_unsaved_changes());
        let undo_before = mgr.undo[0].past.len();

        let res = mgr.push_setlist_to_ram_direct(0);
        assert!(res.is_err());
        assert!(mgr.has_unsaved_changes(), "dirty state must be preserved");
        assert_eq!(mgr.undo[0].past.len(), undo_before, "undo history must be preserved");
        assert!(mgr.auto_push_job.is_none());
    }

    #[test]
    fn auto_push_snapshot_includes_unnamed_ir_only_presets_and_preserves_mid_push_switch() {
        let mut slots = vec![TonexPreset::default(); 4];
        // Unnamed preset holding only a Cab 1 IR.
        slots[2].cab1_ir_path = Some("C:\\ir\\cab.wav".to_string());
        let snap = collect_auto_push_snapshot(&slots);
        assert_eq!(snap.len(), 1);
        assert_eq!(snap[0].0, 2);

        // Finishing auto-push for setlist 0 while user switched to setlist 1 updates
        // pedal_setlist to Known(0) when succeeded cleanly, while leaving active_setlist
        // and any unsaved edits untouched.
        let mut mgr = TonexManager::new(egui::Context::default());
        mgr.setlists.push(TonexSetlist::empty("Other"));
        mgr.active_setlist = 1;
        mgr.pedal_setlist = PedalSetlist::Unknown;
        let saved = mgr.preset_snapshot(0);
        mgr.baseline = Some(saved);
        mgr.apply(TonexIntent::SetCc { cc: pod_midi::tonex::CC_GAIN, value: 88 });
        assert!(mgr.has_unsaved_changes());

        mgr.finish_auto_push_result(AutoPushResult {
            setlist_idx: 0,
            pushed: 1,
            rejected_high: 0,
            first_error: None,
            loaded_slots: vec![],
            uploaded_names: vec![],
        });
        assert_eq!(mgr.active_setlist, 1);
        assert_eq!(mgr.pedal_setlist, PedalSetlist::Known(0));
        assert!(mgr.has_unsaved_changes(), "unsaved edits on active setlist must stay untouched");

        // Error result must NOT mark pedal_setlist as Known.
        mgr.pedal_setlist = PedalSetlist::Unknown;
        mgr.finish_auto_push_result(AutoPushResult {
            setlist_idx: 0,
            pushed: 1,
            rejected_high: 0,
            first_error: Some("write failed".to_string()),
            loaded_slots: vec![],
            uploaded_names: vec![],
        });
        assert_eq!(mgr.pedal_setlist, PedalSetlist::Unknown);
    }

    #[test]
    fn build_auto_push_caps_preserves_150_slots_before_device_take() {
        let mut mgr = TonexManager::new(egui::Context::default());
        mgr.demo_connected = true;
        mgr.fw_ver = Some((1, 4, 2));
        mgr.pedal_total_slots = MAX_NUM_SLOTS;
        mgr.setlists[0].slots.resize_with(16, Default::default);
        let mut big = TonexSetlist::empty("Big 150");
        big.slots.resize_with(MAX_NUM_SLOTS, Default::default);
        mgr.setlists.push(big);
        mgr.set_slot_loaded(5, true);

        let caps = mgr.build_auto_push_caps();
        assert_eq!(caps.max_slots, MAX_NUM_SLOTS);
        assert!(caps.already_hw[5]);
        assert!(!caps.already_hw[6]);
    }

    #[test]
    fn v16_bulk_extras_with_draft_preserves_live_and_updates_pedal_stored() {
        let mut mgr = TonexManager::new(egui::Context::default());
        mgr.active_slot = 0;
        mgr.v16_extras.fx_out_vol[FX_DELAY] = 80;
        let stored_snap = mgr.preset_snapshot(0);
        mgr.pedal_stored[0] = Some(stored_snap.clone());
        mgr.unsaved_drafts[0] = Some(stored_snap);

        let mut incoming = TonexV16PresetExtras::default();
        incoming.fx_out_vol[FX_DELAY] = 40;
        mgr.apply_v16_event(TonexEvent::V16BulkExtras { target: Some(0), extras: incoming });

        assert_eq!(mgr.v16_extras.fx_out_vol[FX_DELAY], 80, "draft must protect live v16_extras");
        assert_eq!(
            mgr.pedal_stored[0].as_ref().unwrap().v16_extras.fx_out_vol[FX_DELAY],
            40,
            "pedal_stored must stay authoritative"
        );
    }

    /// A default written out is the sound that was saved; a changed setting is named, and only while a type
    /// that has it plays.
    #[test]
    fn a_types_own_settings_count_as_changed_by_what_they_play() {
        use pod_midi::tonex::{DELAY_REVERSE, FX_MODEL_TWIN_ECHO, TWIN_RATE_DEFAULT, TWIN_SAT_DEFAULT};
        let ctx = egui::Context::default();
        let mut m = TonexManager::new(ctx.clone());
        m.fw_ver = Some(pod_midi::tonex::TWIN_ECHO_FW);
        let changes = |m: &TonexManager, block| {
            crate::views::unsaved::publish(&ctx, m);
            let names = crate::views::unsaved::node_changes(&ctx, m, openrig_core::rig::NodeId::Block(block));
            assert_eq!(m.is_dirty(), !names.is_empty(), "unsaved without a name, or named without being unsaved: {names:?}");
            names
        };
        m.fx[FX_DELAY].model = FX_MODEL_TWIN_ECHO;
        m.baseline = Some(m.live_snapshot());
        m.v16_extras.fx_ext_p[FX_DELAY] = [0, TWIN_RATE_DEFAULT, TWIN_SAT_DEFAULT, 0];
        assert!(changes(&m, FX_DELAY).is_empty());
        assert_eq!(crate::views::unsaved::saved_own(&ctx, &m, FX_DELAY, 1), None);
        m.v16_extras.fx_ext_p[FX_DELAY] = [0, 60, TWIN_SAT_DEFAULT, 2];
        assert_eq!(changes(&m, FX_DELAY), ["Mod Rate", "Spacing"]);
        assert_eq!([1, 2, 3].map(|i| crate::views::unsaved::saved_own(&ctx, &m, FX_DELAY, i)), [Some(TWIN_RATE_DEFAULT), None, Some(0)]);
        // the Reverse has none of them, though the bytes stay
        m.fx[FX_DELAY].model = DELAY_REVERSE;
        assert_eq!(changes(&m, FX_DELAY), ["Type"]);
        m.baseline = Some(m.live_snapshot());
        m.v16_extras.fx_ext_p[FX_DELAY] = [0; 4];
        assert!(changes(&m, FX_DELAY).is_empty());

        // every other type: from never set to its default, and to another value
        for &(cat, sub, id) in pod_midi::tonex_models::CATALOG_IDS.iter().filter(|e| e.0 <= 15) {
            m.fx[FX_DRIVE].model = pod_midi::tonex::fx_type_byte(cat, sub);
            m.v16_extras.fx_ext_p[FX_DRIVE] = [0; 4];
            m.fx_tone = TonexFxToneCfg::default();
            m.baseline = Some(m.live_snapshot());
            for e in pod_midi::tonex_extras::of_type(cat, sub) {
                if e.idx == pod_midi::tonex_extras::EXTRA_MOTION {
                    m.fx_tone.frz_motion_cc = e.default;
                    assert!(changes(&m, FX_DRIVE).is_empty(), "{id} {}", e.name);
                }
                let Some(at) = Some(usize::from(e.idx)).filter(|&i| i < 4) else { continue };
                m.v16_extras.fx_ext_p[FX_DRIVE][at] = e.default;
                assert!(changes(&m, FX_DRIVE).is_empty(), "{id} {}: its default isn't a change", e.name);
                m.v16_extras.fx_ext_p[FX_DRIVE][at] = 1 + u8::from(e.default == 1);
                assert_eq!(changes(&m, FX_DRIVE), [e.name], "{id}");
                m.v16_extras.fx_ext_p[FX_DRIVE][at] = 0;
            }
        }
    }

    #[test]
    fn save_slot_clears_pending_mtap_send_and_v16_changes_track_unsaved() {
        let ctx = egui::Context::default();
        let mut mgr = TonexManager::new(ctx.clone());
        mgr.fw_ver = Some((1, 4, 2));
        mgr.active_slot = 0;
        mgr.fx[FX_MOD2].model = 3; // Optical Tremolo
        let base = mgr.live_snapshot();
        mgr.baseline = Some(base);

        // v1.6 Output Level & a type's own settings appear in UnsavedChanges + node_changes.
        mgr.apply(TonexIntent::SetV16FxOutVol { block: FX_DELAY, vol: 90 });
        mgr.apply(TonexIntent::SetV16FxExtP { block: FX_MOD2, params: [77, 0, 0, 0] });
        assert!(mgr.unsaved_changes().is_some());
        crate::views::unsaved::publish(&ctx, &mgr);
        let dly_changes = crate::views::unsaved::node_changes(&ctx, &mgr, openrig_core::rig::NodeId::Block(FX_DELAY));
        assert!(dly_changes.contains(&"Output Level".to_string()), "{dly_changes:?}");
        let mod_changes = crate::views::unsaved::node_changes(&ctx, &mgr, openrig_core::rig::NodeId::Block(FX_MOD2));
        assert_eq!(mod_changes, ["Shape"]);

        // SaveSlot clears stale pending_mtap_send.
        mgr.pending_mtap_send = Some(mgr.mtap.clone());
        mgr.apply(TonexIntent::SaveSlot(0));
        assert!(mgr.pending_mtap_send.is_none());
    }

    #[test]
    fn a_pc_that_stalls_takes_no_old_answer_for_the_new_preset() {
        let mut mgr = TonexManager::new(egui::Context::default());
        mgr.fw_ver = Some((1, 4, 0));
        let old_answer = || vec![TonexEvent::Param { id: CC_GAIN, value: 9 }];
        let gain = mgr.gain;
        assert_ne!(gain, 9);
        // The echo time ran out while the PC stood still; the old answer was already waiting.
        let long_ago = Instant::now().checked_sub(Duration::from_secs(1)).expect("a clock that runs for a second");
        mgr.suppress_hw_readback_until = Some(long_ago);
        mgr.v16_save_suppress_until = Some((0, long_ago));
        mgr.handle_arrived(old_answer());
        assert_eq!(mgr.gain, gain, "an answer from before the change");
        // From the next frame on the pedal is believed again.
        assert!(!mgr.suppress_hw_readback() && mgr.v16_save_suppress_until.is_none());
        mgr.handle_arrived(old_answer());
        assert_eq!(mgr.gain, 9);
    }

    /// A knob turned in the EQ or the NAM block jumped back, and was saved like that, when a status
    /// answer was on its way just then (every 1.5 s there is one).
    #[test]
    fn a_status_answer_from_before_an_edit_does_not_undo_it() {
        let answer = |mgr: &TonexManager| {
            let [gain, bass, mid, treble, volume, color_idx, route_mode] = mgr.status_values();
            TonexTelemetry {
                fw_major: 1,
                fw_minor: 4,
                fw_patch: 14,
                active_slot: mgr.active_slot,
                num_slots: NUM_SLOTS as u8,
                valid_mask: 0xFFFF,
                gain,
                bass,
                mid,
                treble,
                volume,
                color_idx,
                route_mode,
                bypass: false,
                cpu_pct: 40,
                temp_c: None,
                booted_from_flash: Some(true),
                board: Default::default(),
                board_build: 0,
                board_variant: 0,
                chip_uid: None,
            }
        };
        let mut mgr = TonexManager::new(egui::Context::default());
        mgr.apply_telemetry(answer(&mgr));
        mgr.suppress_hw_readback_until = None;
        for (block, pidx) in [(FX_EQ, 0), (FX_EQ, 1), (FX_EQ, 2), (FX_NAM1, 0)] {
            let before = answer(&mgr);
            let value = mgr.fx[block].p[pidx] ^ 1;
            mgr.apply(TonexIntent::SetFxParam { block, pidx, value });
            mgr.apply_telemetry(before);
            assert_eq!(mgr.fx[block].p[pidx], value, "block {block} knob {pidx}");
        }
        // Later answers count again: the pedal has the last word.
        mgr.status_values_edited_until = Instant::now().checked_sub(Duration::from_millis(1));
        mgr.end_echo_time();
        let mut later = answer(&mgr);
        later.bass ^= 2;
        let bass = later.bass;
        mgr.apply_telemetry(later);
        assert_eq!((mgr.bass, mgr.fx[FX_EQ].p[0]), (bass, bass));
    }

    #[test]
    fn v16_save_suppression_blocks_delayed_pre_save_bulk_reply() {
        let mut mgr = TonexManager::new(egui::Context::default());
        mgr.fw_ver = Some((1, 4, 2));
        mgr.active_slot = 2;
        mgr.v16_extras.fx_out_vol[FX_DELAY] = 95;
        let mut saved = mgr.preset_snapshot(2);
        saved.v16_extras.fx_out_vol[FX_DELAY] = 95;
        mgr.pedal_stored[2] = Some(saved.clone());
        mgr.baseline = Some(saved);
        mgr.v16_save_suppress_until = Some((2, Instant::now() + Duration::from_millis(500)));

        let mut stale = TonexV16PresetExtras::default();
        stale.fx_out_vol[FX_DELAY] = 20;
        mgr.apply_v16_event(TonexEvent::V16BulkExtras { target: Some(2), extras: stale });

        assert_eq!(mgr.v16_extras.fx_out_vol[FX_DELAY], 95);
        assert_eq!(mgr.pedal_stored[2].as_ref().unwrap().v16_extras.fx_out_vol[FX_DELAY], 95);

        // Switching to slot 3 during the window keeps saved slot 2 protected while allowing slot 3.
        mgr.active_slot = 3;
        mgr.baseline = None;
        mgr.v16_extras = TonexV16PresetExtras::default();
        mgr.apply_v16_event(TonexEvent::V16BulkExtras { target: Some(2), extras: stale });
        assert_eq!(mgr.pedal_stored[2].as_ref().unwrap().v16_extras.fx_out_vol[FX_DELAY], 95);

        let mut s3_extras = TonexV16PresetExtras::default();
        s3_extras.fx_out_vol[FX_DELAY] = 77;
        mgr.apply_v16_event(TonexEvent::V16BulkExtras { target: Some(3), extras: s3_extras });
        assert_eq!(mgr.v16_extras.fx_out_vol[FX_DELAY], 77);
    }

    #[test]
    fn v16_was_dirty_blocks_live_overwrite_and_inactive_pc_is_scoped_per_slot() {
        let mut mgr = TonexManager::new(egui::Context::default());
        mgr.fw_ver = Some((1, 4, 2));
        mgr.demo_connected = true;
        mgr.active_slot = 0;

        // Active slot is dirty (and PedalDiffersFromPc).
        let mut active_stored = mgr.preset_snapshot(0);
        active_stored.gain = 10;
        mgr.pedal_stored[0] = Some(active_stored);
        mgr.baseline = Some(mgr.preset_snapshot(0));
        mgr.apply(TonexIntent::SetV16FxOutVol { block: FX_DELAY, vol: 99 });
        assert!(mgr.is_dirty());
        assert_eq!(mgr.slot_sync_state(), SlotSyncState::PedalDiffersFromPc);

        // Incoming V16BulkExtras for active slot must NOT overwrite live edit.
        let mut incoming = TonexV16PresetExtras::default();
        incoming.fx_out_vol[FX_DELAY] = 33;
        mgr.apply_v16_event(TonexEvent::V16BulkExtras { target: Some(0), extras: incoming });
        assert_eq!(mgr.v16_extras.fx_out_vol[FX_DELAY], 99);

        // Unrelated clean inactive slot 1 MUST still accept its PC update.
        let mut clean_s1 = TonexV16PresetExtras::default();
        clean_s1.fx_out_vol[FX_MOD] = 72;
        mgr.apply_v16_event(TonexEvent::V16BulkExtras { target: Some(1), extras: clean_s1 });
        assert_eq!(mgr.setlists[mgr.active_setlist].slots[1].v16_extras.fx_out_vol[FX_MOD], 72);

        // Inactive slot 2 whose PC copy differs from prev_stored must NOT be overwritten.
        let mut s2_stored = mgr.preset_snapshot(2);
        s2_stored.v16_extras.fx_out_vol[FX_MOD] = 55;
        mgr.pedal_stored[2] = Some(s2_stored);
        mgr.setlists[mgr.active_setlist].slots[2].v16_extras.fx_out_vol[FX_MOD] = 88;
        let mut s2_incoming = TonexV16PresetExtras::default();
        s2_incoming.fx_out_vol[FX_MOD] = 12;
        mgr.apply_v16_event(TonexEvent::V16BulkExtras { target: Some(2), extras: s2_incoming });
        assert_eq!(mgr.setlists[mgr.active_setlist].slots[2].v16_extras.fx_out_vol[FX_MOD], 88);
    }

    #[test]
    fn v16_untargeted_events_respect_draft_and_draft_replayed_guards() {
        let mut mgr = TonexManager::new(egui::Context::default());
        mgr.fw_ver = Some((1, 4, 2));
        mgr.active_slot = 0;
        mgr.v16_extras.fx_out_vol[FX_DELAY] = 84;
        mgr.draft_replayed_slot = Some(0);

        let mut incoming = TonexV16PresetExtras::default();
        incoming.fx_out_vol[FX_DELAY] = 11;
        mgr.apply_v16_event(TonexEvent::V16BulkExtras { target: None, extras: incoming });
        mgr.apply_v16_event(TonexEvent::V16FxOutVol { target: None, fx_out_vol: incoming.fx_out_vol });
        assert_eq!(mgr.v16_extras.fx_out_vol[FX_DELAY], 84);

        mgr.draft_replayed_slot = None;
        let snap = mgr.preset_snapshot(0);
        mgr.unsaved_drafts[0] = Some(snap);
        mgr.apply_v16_event(TonexEvent::V16PresetFlags { target: None, flags: 7 });
        assert_eq!(mgr.v16_extras.flags, 0);
    }

    #[test]
    fn v16_out_vol_0_and_64_are_semantically_clean() {
        let ctx = egui::Context::default();
        let mut mgr = TonexManager::new(ctx.clone());
        mgr.fw_ver = Some((1, 4, 2));
        mgr.active_slot = 0;
        let base = mgr.preset_snapshot(0);
        assert_eq!(base.v16_extras.fx_out_vol[FX_DELAY], 0);
        mgr.baseline = Some(base);

        // Moving 0 -> 65 marks dirty.
        mgr.apply(TonexIntent::SetV16FxOutVol { block: FX_DELAY, vol: 65 });
        assert!(mgr.is_dirty());
        assert!(mgr.unsaved_changes().is_some());

        // Returning to 64 (unity) while baseline is raw 0 must be semantically clean everywhere.
        mgr.apply(TonexIntent::SetV16FxOutVol { block: FX_DELAY, vol: 64 });
        assert!(!mgr.is_dirty(), "fx_out_vol 64 must match baseline raw 0");
        assert!(mgr.unsaved_changes().is_none());
        crate::views::unsaved::publish(&ctx, &mgr);
        assert!(crate::views::unsaved::node_changes(&ctx, &mgr, openrig_core::rig::NodeId::Block(FX_DELAY)).is_empty());
    }

    #[test]
    fn v148_per_block_delay_kill_dry_dual_independence_sync_and_copy_paste() {
        let ctx = egui::Context::default();
        let mut mgr = TonexManager::new(ctx.clone());
        mgr.active_slot = 0;

        // V148_FW gating matches supports_v143 / supports_v144 (offline-true).
        mgr.fw_ver = None;
        assert!(mgr.supports_v148());
        mgr.fw_ver = Some((1, 4, 7));
        assert!(!mgr.supports_v148());
        mgr.fw_ver = Some((1, 4, 8));
        assert!(mgr.supports_v148());

        // Assign Delay 2 onto FX_REVERB slot (after FX_DELAY in DEFAULT_CHAIN_ORDER) so we have two independent Delay blocks.
        let delay2 = FX_REVERB;
        mgr.assign_fx_slot_category(delay2, FX_DELAY, 0, [40, 40, 40, 40], true).unwrap();
        assert_eq!(fx_effective_block(FX_DELAY, mgr.fx[FX_DELAY].model), FX_DELAY);
        assert_eq!(fx_effective_block(delay2, mgr.fx[delay2].model), FX_DELAY);

        // Legacy INHERIT (0) follows global fx_tone.dly_kill_dry().
        let mut tone = mgr.fx_tone;
        tone.set_dly_kill_dry(false);
        assert!(!resolve_delay_kill_dry(&tone, tonex::DLY_KILL_DRY_INHERIT));
        assert!(!resolve_delay_kill_dry(&tone, tonex::DLY_KILL_DRY_OFF));
        assert!(resolve_delay_kill_dry(&tone, tonex::DLY_KILL_DRY_ON));
        tone.set_dly_kill_dry(true);
        assert!(resolve_delay_kill_dry(&tone, tonex::DLY_KILL_DRY_INHERIT));
        assert!(!resolve_delay_kill_dry(&tone, tonex::DLY_KILL_DRY_OFF));
        assert!(resolve_delay_kill_dry(&tone, tonex::DLY_KILL_DRY_ON));

        // Capture clean baseline with global Kill Dry OFF and both delays INHERIT.
        mgr.fx_tone.set_dly_kill_dry(false);
        mgr.v16_extras.fx_ext_p[FX_DELAY] = [tonex::DLY_KILL_DRY_INHERIT, 0, 0, 0];
        mgr.v16_extras.fx_ext_p[delay2] = [tonex::DLY_KILL_DRY_INHERIT, 0, 0, 0];
        mgr.baseline = Some(mgr.live_snapshot());

        // Toggle Delay 1 ON via ext_p[0]: Delay 2 stays OFF, only Delay 1 reports "Kill Dry" (no "Extra params").
        mgr.apply(TonexIntent::SetV16FxExtP {
            block: FX_DELAY,
            params: [tonex::DLY_KILL_DRY_ON, 0, 0, 0],
        });
        assert!(mgr.delay_kill_dry_for(FX_DELAY));
        assert!(!mgr.delay_kill_dry_for(delay2));
        crate::views::unsaved::publish(&ctx, &mgr);
        let d1_changes = crate::views::unsaved::node_changes(&ctx, &mgr, openrig_core::rig::NodeId::Block(FX_DELAY));
        let d2_changes = crate::views::unsaved::node_changes(&ctx, &mgr, openrig_core::rig::NodeId::Block(delay2));
        assert_eq!(d1_changes, vec!["Kill Dry".to_string()]);
        assert!(d2_changes.is_empty(), "Delay 2 must stay clean: {d2_changes:?}");

        // Global ToggleDelayKillDry flips effective state (true -> false) and resets both delays to INHERIT.
        assert!(mgr.effective_delay_kill_dry());
        mgr.apply_midi_action(TonexAction::ToggleDelayKillDry);
        assert!(!mgr.fx_tone.dly_kill_dry());
        assert_eq!(mgr.v16_extras.fx_ext_p[FX_DELAY][0], tonex::DLY_KILL_DRY_INHERIT);
        assert_eq!(mgr.v16_extras.fx_ext_p[delay2][0], tonex::DLY_KILL_DRY_INHERIT);
        assert!(!mgr.delay_kill_dry_for(FX_DELAY));
        assert!(!mgr.delay_kill_dry_for(delay2));

        // CopyFxBlock / PasteFxBlock preserves fx_ext_p and fx_out_vol.
        mgr.apply(TonexIntent::SetV16FxExtP {
            block: FX_DELAY,
            params: [tonex::DLY_KILL_DRY_ON, 12, 34, 56],
        });
        mgr.apply(TonexIntent::SetV16FxOutVol { block: FX_DELAY, vol: 88 });
        mgr.apply_intent(TonexIntent::CopyFxBlock(FX_DELAY));
        mgr.apply_intent(TonexIntent::PasteFxBlock(delay2));
        assert_eq!(mgr.v16_extras.fx_ext_p[delay2], [tonex::DLY_KILL_DRY_ON, 12, 34, 56]);
        assert_eq!(mgr.v16_extras.fx_out_vol[delay2], 88);
    }

    /// A controller plugged into the pedal moves a mapped Output Level: the app follows it, also in a preset
    /// that has unsaved edits already (the first move makes them).
    #[test]
    fn a_mapped_output_level_shows_with_unsaved_edits() {
        let mut mgr = TonexManager::new(egui::Context::default());
        mgr.fw_ver = Some((1, 4, 15));
        mgr.active_slot = 0;
        mgr.baseline = Some(mgr.live_snapshot());
        for vol in [70, 71, 90] {
            let mut incoming = mgr.v16_extras;
            incoming.fx_out_vol[FX_DELAY] = vol;
            mgr.apply_v16_event(TonexEvent::V16FxOutVol { target: None, fx_out_vol: incoming.fx_out_vol });
            assert_eq!(mgr.v16_extras.fx_out_vol[FX_DELAY], vol);
        }
        assert_eq!(mgr.baseline.as_ref().unwrap().v16_extras.fx_out_vol[FX_DELAY], 0, "still unsaved");
    }

    #[test]
    fn codex_pass1_fixes_v148_and_starter_pack_occupancy() {
        let ctx = egui::Context::default();
        let mut mgr = TonexManager::new(ctx.clone());
        mgr.fw_ver = Some((1, 4, 8));
        mgr.active_slot = 0;

        // Fix 1: live V16FxExtP (target: None) is accepted even while dirty / draft_replayed.
        let base = mgr.live_snapshot();
        mgr.baseline = Some(base.clone());
        mgr.draft_replayed_slot = Some(0);
        mgr.v16_extras.fx_ext_p[FX_REVERB] = [5, 6, 7, 8];
        mgr.apply_v16_event(TonexEvent::V16FxExtP {
            target: None,
            blk: FX_DELAY as u8,
            params: [tonex::DLY_KILL_DRY_ON, 1, 2, 3],
        });
        assert_eq!(mgr.v16_extras.fx_ext_p[FX_DELAY], [tonex::DLY_KILL_DRY_ON, 1, 2, 3]);
        assert_eq!(mgr.v16_extras.fx_ext_p[FX_REVERB], [5, 6, 7, 8], "unrelated block untouched");
        assert_eq!(mgr.baseline.as_ref().unwrap().v16_extras.fx_ext_p[FX_DELAY], [0; 4], "baseline untouched");
        mgr.draft_replayed_slot = None;

        // Fix 7: redundant INHERIT -> explicit OFF (same resolved false) reports "Kill Dry mode".
        mgr.fx_tone.set_dly_kill_dry(false);
        mgr.v16_extras.fx_ext_p[FX_DELAY] = [0; 4];
        mgr.v16_extras.fx_ext_p[FX_REVERB] = [0; 4];
        mgr.baseline = Some(mgr.live_snapshot());
        mgr.apply(TonexIntent::SetV16FxExtP {
            block: FX_DELAY,
            params: [tonex::DLY_KILL_DRY_OFF, 0, 0, 0],
        });
        assert!(mgr.is_dirty());
        crate::views::unsaved::publish(&ctx, &mgr);
        assert_eq!(
            crate::views::unsaved::node_changes(&ctx, &mgr, openrig_core::rig::NodeId::Block(FX_DELAY)),
            vec!["Kill Dry mode".to_string()]
        );

        // Fix 6: pre-v1.4.8 ignores per-block ext_p[0] and follows global fx_tone.
        mgr.v16_extras.fx_ext_p[FX_DELAY] = [tonex::DLY_KILL_DRY_ON, 0, 0, 0];
        mgr.fw_ver = Some((1, 4, 7));
        assert!(!mgr.delay_kill_dry_for(FX_DELAY));
        assert!(!mgr.effective_delay_kill_dry());
        mgr.fw_ver = Some((1, 4, 8));
        assert!(mgr.delay_kill_dry_for(FX_DELAY));
        assert!(mgr.effective_delay_kill_dry());

        // Fix 4: category change clears fx_ext_p[block] to [0; 4].
        mgr.v16_extras.fx_ext_p[FX_MOD] = [1, 2, 3, 4];
        mgr.assign_fx_slot_category(FX_MOD, FX_DELAY, 0, [40, 40, 40, 40], true).unwrap();
        assert_eq!(mgr.v16_extras.fx_ext_p[FX_MOD], [0; 4]);
        mgr.v16_extras.fx_ext_p[FX_MOD] = [9, 8, 7, 6];
        mgr.apply(TonexIntent::SetFxModel {
            block: FX_MOD,
            model: fx_encode_model(FX_MOD, FX_MOD, 0),
        });
        assert_eq!(mgr.v16_extras.fx_ext_p[FX_MOD], [0; 4]);

        // Fix 5: block_extras always records default [0; 4] / 0, and pasting a Delay never leaks global Kill Dry.
        mgr.v16_extras.fx_ext_p[FX_DELAY] = [0; 4];
        mgr.v16_extras.fx_out_vol[FX_DELAY] = 0;
        let def_extras = mgr.block_extras(FX_DELAY);
        assert_eq!(def_extras.fx_ext_p, Some([0; 4]));
        assert_eq!(def_extras.fx_out_vol, Some(0));

        mgr.fx_tone.set_dly_kill_dry(true);
        let mut src_delay = mgr.block_extras(FX_DELAY);
        src_delay.fx_ext_p = Some([tonex::DLY_KILL_DRY_INHERIT, 0, 0, 0]);
        mgr.fx_tone.set_dly_kill_dry(false);
        mgr.v16_extras.fx_ext_p[FX_DELAY] = [tonex::DLY_KILL_DRY_INHERIT, 0, 0, 0];
        mgr.apply_block_extras(FX_DELAY, &src_delay);
        assert!(!mgr.fx_tone.dly_kill_dry(), "destination global Kill Dry must stay untouched");
        assert_eq!(mgr.v16_extras.fx_ext_p[FX_DELAY][0], tonex::DLY_KILL_DRY_ON, "inherited ON resolves per-block");

        // Fix 2: Starter Pack occupancy includes unsaved drafts and live edits; commit falls back to new setlist.
        mgr.setlists[0] = TonexSetlist::empty("Main");
        mgr.setlists[0].ensure_slot_count(MAX_NUM_SLOTS);
        mgr.active_setlist = 0;
        mgr.active_slot = 0;
        mgr.unsaved_drafts = vec![None; MAX_NUM_SLOTS];
        mgr.baseline = Some(mgr.live_snapshot());
        let target = mgr.starter_pack_slots_target(0, 3).unwrap();
        assert!(!target.replaces(3));
        assert_eq!(mgr.starter_pack_used_in(0, 0, 3), 0);

        mgr.unsaved_drafts[2] = Some(mgr.live_snapshot());
        assert_eq!(mgr.starter_pack_used_in(0, 0, 3), 1);
        assert_eq!(mgr.starter_pack_free_bank(0, 3, MAX_NUM_SLOTS), Some(1));

        let mut pack = TonexSetlist::empty("Starter pack");
        pack.slots = vec![TonexPreset { name: "P1".into(), ..TonexPreset::default() }; 3];
        let before_len = mgr.setlists.len();
        let name = mgr.commit_starter_pack(pack, Some(&target));
        assert_eq!(mgr.setlists.len(), before_len + 1, "falls back to new setlist when empty bank gained a draft");
        assert_eq!(name, "Starter pack");
    }

    #[test]
    fn codex_round2_fixes_fingerprints_cat_clear_legacy_fav_and_eq_guard() {
        let ctx = egui::Context::default();
        let mut mgr = TonexManager::new(ctx.clone());
        mgr.fw_ver = Some((1, 4, 8));
        mgr.active_slot = 0;

        // 1 & 2: Partial-bank and whole-setlist dest_snapshot catch draft/live mutations even on occupied banks.
        mgr.setlists[0] = TonexSetlist::empty("Main");
        mgr.setlists[0].ensure_slot_count(MAX_NUM_SLOTS);
        mgr.setlists[0].slots[0].name = "Keep".into();
        mgr.active_setlist = 0;
        mgr.unsaved_drafts = vec![None; MAX_NUM_SLOTS];
        mgr.baseline = Some(mgr.live_snapshot());

        let bank_target = mgr.starter_pack_slots_target(0, 3).unwrap();
        let before_oauth = crate::views::starter_pack::Place::Bank(0).before_snapshot(&mgr, 3);
        let mut modified = mgr.live_snapshot();
        modified.gain = modified.gain.wrapping_add(11).min(127);
        mgr.unsaved_drafts[1] = Some(modified);
        let after_oauth = crate::views::starter_pack::Place::Bank(0).before_snapshot(&mgr, 3);
        assert_ne!(before_oauth, after_oauth, "draft edit must change OAuth fingerprint even with unchanged occupancy");
        let mut pack = TonexSetlist::empty("Starter pack");
        pack.slots = vec![TonexPreset { name: "P1".into(), ..TonexPreset::default() }; 3];
        let len_before = mgr.setlists.len();
        mgr.commit_starter_pack(pack.clone(), Some(&bank_target));
        assert_eq!(mgr.setlists.len(), len_before + 1, "partial-bank draft mutation falls back to new setlist");

        // Whole-setlist replace also falls back on draft mutation.
        mgr.setlists = vec![TonexSetlist::empty(crate::starter_pack::SETLIST_NAME)];
        mgr.active_setlist = 0;
        mgr.unsaved_drafts = vec![None; MAX_NUM_SLOTS];
        mgr.baseline = Some(mgr.live_snapshot());
        let whole_target = mgr.starter_pack_target().unwrap();
        mgr.unsaved_drafts[0] = Some(mgr.live_snapshot());
        let len_before = mgr.setlists.len();
        mgr.commit_starter_pack(pack, Some(&whole_target));
        assert_eq!(mgr.setlists.len(), len_before + 1, "whole-setlist draft mutation falls back to new setlist");

        // 3: on_type_switched and apply_fx_state clear fx_ext_p on category change.
        mgr.v16_extras.fx_ext_p[FX_MOD] = [1, 2, 3, 4];
        mgr.fx[FX_MOD].model = fx_encode_model(FX_MOD, FX_MOD, 0);
        let new_delay_m = fx_encode_model(FX_MOD, FX_DELAY, 0);
        mgr.on_type_switched(FX_MOD as u8, new_delay_m, tonex::TypeSwitchStatus::Switched);
        assert_eq!(mgr.v16_extras.fx_ext_p[FX_MOD], [0; 4]);

        mgr.v16_extras.fx_ext_p[FX_MOD] = [5, 6, 7, 8];
        let mut st = tonex::TonexFxState {
            slot: 0,
            nam1_ready: false,
            nam2_ready: false,
            cab1_ir_ready: false,
            cab2_ir_ready: false,
            cab1_ir_mode: 0,
            order: DEFAULT_CHAIN_ORDER,
            lanes: default_block_lanes(),
            split: TonexSplitCfg::default(),
            cab_mics: [TonexCabMicCfg::default(); 2],
            eq_ext: None,
            eq_ext_blocks: [None; FX_NUM_BLOCKS],
            knobs: None,
            eq_cuts: None,
            fx_tone: None,
            mtap: None,
            tempo: None,
            dyneq: None,
            nam_cal: None,
            eq_cut_ext: None,
            blocks: mgr.fx,
        };
        st.blocks[FX_MOD].model = fx_encode_model(FX_MOD, FX_REVERB, 0);
        mgr.apply_fx_state(st);
        assert_eq!(mgr.v16_extras.fx_ext_p[FX_MOD], [0; 4]);

        // 4: Pre-v1.4.8 unsaved::node_changes never emits "Kill Dry mode".
        mgr.fw_ver = Some((1, 4, 7));
        mgr.fx_tone.set_dly_kill_dry(false);
        mgr.v16_extras.fx_ext_p[FX_DELAY] = [0; 4];
        mgr.baseline = Some(mgr.live_snapshot());
        mgr.v16_extras.fx_ext_p[FX_DELAY] = [tonex::DLY_KILL_DRY_OFF, 0, 0, 0];
        crate::views::unsaved::publish(&ctx, &mgr);
        assert!(
            !crate::views::unsaved::node_changes(&ctx, &mgr, openrig_core::rig::NodeId::Block(FX_DELAY))
                .iter()
                .any(|s| s == "Kill Dry mode")
        );

        // 5: Legacy delay favourite (fx_ext_p: None) replaces stale override and resets to INHERIT when globals match.
        mgr.fw_ver = Some((1, 4, 8));
        let mut legacy_fav = mgr.block_extras(FX_DELAY);
        legacy_fav.fx_ext_p = None;
        let mut fav_tone = mgr.fx_tone;
        fav_tone.set_dly_kill_dry(false);
        legacy_fav.tone = Some(fav_tone);
        mgr.fx_tone.set_dly_kill_dry(false);
        mgr.v16_extras.fx_ext_p[FX_DELAY] = [tonex::DLY_KILL_DRY_ON, 0, 0, 0];
        mgr.apply_block_extras(FX_DELAY, &legacy_fav);
        assert_eq!(mgr.v16_extras.fx_ext_p[FX_DELAY][0], tonex::DLY_KILL_DRY_INHERIT);

        fav_tone.set_dly_kill_dry(true);
        legacy_fav.tone = Some(fav_tone);
        mgr.apply_block_extras(FX_DELAY, &legacy_fav);
        assert_eq!(mgr.v16_extras.fx_ext_p[FX_DELAY][0], tonex::DLY_KILL_DRY_ON);

        // 6: Secondary EQ ignores primary EQ slope changes in block_settings_changed.
        let sec_eq = FX_MOD;
        mgr.fx[sec_eq].model = fx_encode_model(sec_eq, FX_EQ, 0);
        let base_eq = mgr.live_snapshot();
        let mut cur_eq = base_eq.clone();
        cur_eq.fx_tone.set_eq_lo_slope(1);
        let changes = UnsavedChanges::default();
        assert!(!TonexManager::block_settings_changed(&base_eq, &cur_eq, &changes, sec_eq, true));
        assert!(TonexManager::block_settings_changed(&base_eq, &cur_eq, &changes, FX_EQ, true));

        // 7 (Round 3 #1): entering_slot = true loads destination v16_extras without clearing across differing categories;
        // entering_slot = false clears fx_ext_p[block] on category change.
        let sl_i = mgr.active_setlist;
        mgr.setlists[sl_i].ensure_slot_count(MAX_NUM_SLOTS);
        mgr.setlists[sl_i].slots[1].v16_extras.fx_ext_p[FX_MOD] = [2, 3, 4, 5];
        mgr.pedal_stored[1] = None;
        mgr.fx[FX_MOD].model = fx_encode_model(FX_MOD, FX_MOD, 0);
        let mut dst_st = st;
        dst_st.slot = 1;
        dst_st.blocks[FX_MOD].model = fx_encode_model(FX_MOD, FX_DELAY, 0);
        mgr.apply_fx_state_fields(1, &dst_st, true);
        assert_eq!(mgr.v16_extras.fx_ext_p[FX_MOD], [2, 3, 4, 5], "entering slot preserves destination extras");
        dst_st.blocks[FX_MOD].model = fx_encode_model(FX_MOD, FX_REVERB, 0);
        mgr.apply_fx_state_fields(1, &dst_st, false);
        assert_eq!(mgr.v16_extras.fx_ext_p[FX_MOD], [0; 4], "same-slot category change clears fx_ext_p");

        // 8 (Round 3 #2): block_settings_changed(..., v148 = false) ignores stale fx_ext_p[b][0]
        // and detects global dly_kill_dry changes.
        let mut base_dly = mgr.live_snapshot();
        base_dly.fx_tone.set_dly_kill_dry(false);
        base_dly.v16_extras.fx_ext_p[FX_DELAY] = [tonex::DLY_KILL_DRY_INHERIT, 0, 0, 0];
        let mut cur_dly_p0 = base_dly.clone();
        cur_dly_p0.v16_extras.fx_ext_p[FX_DELAY] = [tonex::DLY_KILL_DRY_ON, 0, 0, 0];
        assert!(!TonexManager::block_settings_changed(&base_dly, &cur_dly_p0, &changes, FX_DELAY, false));
        assert!(TonexManager::block_settings_changed(&base_dly, &cur_dly_p0, &changes, FX_DELAY, true));
        let mut cur_dly_global = base_dly.clone();
        cur_dly_global.fx_tone.set_dly_kill_dry(true);
        assert!(TonexManager::block_settings_changed(&base_dly, &cur_dly_global, &changes, FX_DELAY, false));
    }

    #[test]
    fn stereo_expanders_and_doubler_ui_edge_cases() {
        let mut mgr = TonexManager::new(egui::Context::default());
        // 1. Firmware gate rejects shipped v1.4.12..v1.4.17 and accepts STEREO_EXPANDERS_FW+ / offline.
        assert!(mgr.supports_stereo_expanders());
        for v in [(1, 4, 12), (1, 4, 13), (1, 4, 14), (1, 4, 15), (1, 4, 16), (1, 4, 17)] {
            mgr.fw_ver = Some(v);
            assert!(!mgr.supports_stereo_expanders(), "v{v:?} must not offer stereo expanders");
        }
        mgr.fw_ver = Some(pod_midi::tonex::STEREO_EXPANDERS_FW);
        assert!(mgr.supports_stereo_expanders());
        mgr.fw_ver = None;

        // 2. Offline cross-category SetFxModel (Attack Doubler -> Classic Haas Widener) loads defaults.
        mgr.fx[FX_MOD].model = fx_encode_model(FX_MOD, FX_DYNEQ, pod_midi::tonex::FXEXT_DOUBLER);
        mgr.fx[FX_MOD].p = [22, 94, 0, 0];
        mgr.apply(TonexIntent::SetFxModel {
            block: FX_MOD,
            model: fx_encode_model(FX_MOD, FX_MOD, pod_midi::tonex::FXMOD_CLASSIC_STEREO),
        });
        assert_eq!(mgr.fx[FX_MOD].p, [64, 42, 64, 64], "Classic Haas Widener must not inherit Doubler 0% levels");

        // 3. Switching/adding Modulation 1 when 2 Choruses exist lands on Modern Stereo Widener.
        mgr.fx[FX_MOD].model = fx_encode_model(FX_MOD, FX_MOD, 0);
        mgr.fx[FX_MOD2].model = fx_encode_model(FX_MOD2, FX_MOD, 1);
        mgr.limit_prompt = None;
        mgr.apply(TonexIntent::SetBlockCategory { block: FX_FILTER, target_cat_block: FX_MOD });
        assert!(mgr.limit_prompt.is_none());
        assert_eq!(fx_effective_block(FX_FILTER, mgr.fx[FX_FILTER].model), FX_MOD);
        assert_eq!(fx_sub_model(FX_FILTER, mgr.fx[FX_FILTER].model), pod_midi::tonex::FXMOD_MODERN_STEREO);

        // 4. ApplyFxPreset respects MOD1_POOL_LIMIT (cannot turn Modern Stereo Widener into a 3rd Chorus).
        mgr.apply(TonexIntent::ApplyFxPreset {
            block: FX_FILTER,
            model: 0,
            p: [26, 48, 46, 18],
            extras: None,
        });
        assert!(mgr.limit_prompt.is_some());
        assert_eq!(fx_sub_model(FX_FILTER, mgr.fx[FX_FILTER].model), pod_midi::tonex::FXMOD_MODERN_STEREO);
    }

    #[test]
    fn cpu_warn_popup_requires_two_consecutive_high_readings() {
        let mut mgr = TonexManager::new(egui::Context::default());
        let mk = |cpu_pct: u8| tonex::TonexTelemetry {
            fw_major: 1,
            fw_minor: 4,
            fw_patch: 18,
            active_slot: 0,
            num_slots: NUM_SLOTS as u8,
            valid_mask: 1,
            gain: 64,
            bass: 64,
            mid: 64,
            treble: 64,
            volume: 64,
            color_idx: 0,
            route_mode: 0,
            bypass: false,
            cpu_pct,
            temp_c: None,
            booted_from_flash: Some(true),
            board: Default::default(),
            board_build: 0,
            board_variant: 0,
            chip_uid: None,
        };

        // A single transient spike >= 90% must not pop the warning.
        mgr.apply_telemetry(mk(92));
        assert!(!mgr.cpu_warn_popup);
        assert_eq!(mgr.cpu_warn_streak, 1);

        // Dropping below 90% resets the streak.
        mgr.apply_telemetry(mk(75));
        assert!(!mgr.cpu_warn_popup);
        assert_eq!(mgr.cpu_warn_streak, 0);

        // Two consecutive ticks >= 90% trigger the popup once.
        mgr.apply_telemetry(mk(91));
        assert!(!mgr.cpu_warn_popup);
        mgr.apply_telemetry(mk(93));
        assert!(mgr.cpu_warn_popup);
        assert!(!mgr.cpu_warn_armed);

        // Dismissing while still >= 85% does not immediately re-arm; < 85% re-arms it.
        mgr.cpu_warn_popup = false;
        mgr.apply_telemetry(mk(86));
        assert!(!mgr.cpu_warn_armed);
        mgr.apply_telemetry(mk(84));
        assert!(mgr.cpu_warn_armed);

        // During preset-switch grace window, transient >= 90% pings do not trip the popup or banner.
        mgr.arm_cpu_warn_suppress(1500);
        assert!(mgr.cpu_warn_suppressed());
        mgr.apply_telemetry(mk(98));
        mgr.apply_telemetry(mk(99));
        assert!(!mgr.cpu_warn_popup);
        assert_eq!(mgr.cpu_warn_streak, 0);

        // Once the grace window expires, steady >= 90% triggers it again.
        mgr.cpu_warn_suppress_until = Some(Instant::now() - Duration::from_millis(1));
        assert!(!mgr.cpu_warn_suppressed());
        mgr.apply_telemetry(mk(92));
        assert!(!mgr.cpu_warn_popup);
        mgr.apply_telemetry(mk(95));
        assert!(mgr.cpu_warn_popup);
    }

    #[test]
    fn soft_gate_gated_on_fw_1_4_34() {
        let mut mgr = TonexManager::new(egui::Context::default());
        assert!(mgr.soft_gate_supported());
        let start = fx_encode_model(FX_GATE, FX_GATE, 0);
        let soft = fx_encode_model(FX_GATE, FX_GATE, pod_midi::tonex::FXGATE_SOFT);
        mgr.fx[FX_GATE].model = start;

        for old_fw in [(1, 4, 33), (2, 0, 0)] {
            mgr.fw_ver = Some(old_fw);
            assert!(!mgr.soft_gate_supported(), "Soft Gate must be gated on {old_fw:?}");
            mgr.apply(TonexIntent::SetFxModel { block: FX_GATE, model: soft });
            assert_eq!(mgr.fx[FX_GATE].model, start, "SetFxModel must reject Soft Gate on {old_fw:?}");
            mgr.apply(TonexIntent::ApplyFxPreset {
                block: FX_GATE,
                model: pod_midi::tonex::FXGATE_SOFT,
                p: [34, 48, 64, 0],
                extras: None,
            });
            assert_eq!(mgr.fx[FX_GATE].model, start, "ApplyFxPreset must reject Soft Gate on {old_fw:?}");
        }

        mgr.fw_ver = Some(pod_midi::tonex::SOFT_GATE_FW);
        assert!(mgr.soft_gate_supported());
        mgr.apply(TonexIntent::SetFxModel { block: FX_GATE, model: soft });
        assert_eq!(mgr.fx[FX_GATE].model, soft);

        mgr.apply(TonexIntent::CopyFxBlock(FX_GATE));
        mgr.fw_ver = Some((1, 4, 33));
        let dst = FX_DRIVE;
        let orig_dst = mgr.fx[dst].model;
        mgr.limit_prompt = None;
        mgr.apply(TonexIntent::PasteFxBlock(dst));
        assert_eq!(mgr.fx[dst].model, orig_dst, "PasteFxBlock must reject Soft Gate on v1.4.33");
        assert!(mgr.limit_prompt.is_some());
    }

    #[test]
    fn set_fx_model_gates_stereo_expanders_on_old_fw() {
        let mut mgr = TonexManager::new(egui::Context::default());
        mgr.fw_ver = Some((1, 4, 17));
        let start_model = fx_encode_model(FX_MOD, FX_MOD, 0);
        mgr.fx[FX_MOD].model = start_model;

        let modern_stereo = fx_encode_model(FX_MOD, FX_MOD, pod_midi::tonex::FXMOD_MODERN_STEREO);
        let classic_stereo = fx_encode_model(FX_MOD, FX_MOD, pod_midi::tonex::FXMOD_CLASSIC_STEREO);
        let doubler = fx_encode_model(FX_MOD, FX_DYNEQ, pod_midi::tonex::FXEXT_DOUBLER);

        for blocked in [modern_stereo, classic_stereo, doubler] {
            mgr.apply(TonexIntent::SetFxModel { block: FX_MOD, model: blocked });
            assert_eq!(mgr.fx[FX_MOD].model, start_model, "model {blocked} must be rejected on v1.4.17");
        }

        mgr.fw_ver = Some(pod_midi::tonex::STEREO_EXPANDERS_FW);
        mgr.apply(TonexIntent::SetFxModel { block: FX_MOD, model: classic_stereo });
        assert_eq!(mgr.fx[FX_MOD].model, classic_stereo);
    }

    #[test]
    fn ring_mod_gated_on_fw_1_4_22() {
        let mut mgr = TonexManager::new(egui::Context::default());
        assert!(mgr.supports_ring_mod());
        mgr.fw_ver = Some((1, 4, 21));
        assert!(!mgr.supports_ring_mod());
        let start = fx_encode_model(FX_FILTER, FX_FILTER, 0);
        let rm = fx_encode_model(FX_FILTER, FX_FILTER, pod_midi::tonex::FXFLT_RINGMOD);
        mgr.fx[FX_FILTER].model = start;
        mgr.apply(TonexIntent::SetFxModel { block: FX_FILTER, model: rm });
        assert_eq!(mgr.fx[FX_FILTER].model, start, "Ring Mod must be rejected on v1.4.21");

        mgr.fw_ver = Some(pod_midi::tonex::RING_MOD_FW);
        assert!(mgr.supports_ring_mod());
        mgr.apply(TonexIntent::SetFxModel { block: FX_FILTER, model: rm });
        assert_eq!(mgr.fx[FX_FILTER].model, rm);

        // Copying Ring Mod and pasting onto another slot must be rejected on FW < v1.4.22.
        mgr.apply(TonexIntent::CopyFxBlock(FX_FILTER));
        mgr.fw_ver = Some((1, 4, 21));
        let dst = FX_DRIVE;
        let orig_dst = mgr.fx[dst].model;
        mgr.limit_prompt = None;
        mgr.apply(TonexIntent::PasteFxBlock(dst));
        assert_eq!(mgr.fx[dst].model, orig_dst, "pasting Ring Mod must be rejected on v1.4.21");
        assert!(mgr.limit_prompt.is_some(), "expected limit_prompt when pasting Ring Mod on v1.4.21");

        // Also check circuit_switch_defaults doesn't carry Auto-Wah Range into Ring Mod Level.
        assert_eq!(
            pod_midi::tonex::circuit_switch_defaults(FX_FILTER, 0, pod_midi::tonex::FXFLT_RINGMOD),
            Some(pod_midi::tonex::FILTER_RINGMOD_DEFAULTS)
        );
        assert_eq!(
            pod_midi::tonex::circuit_switch_defaults(FX_FILTER, pod_midi::tonex::FXFLT_RINGMOD, 0),
            Some(pod_midi::tonex::default_fx_params_for_category(FX_FILTER).1)
        );
    }

    #[test]
    fn duplicate_fx_block_inserts_copy_after_source_and_preserves_clipboard() {
        let mut mgr = TonexManager::new(egui::Context::default());
        for b in 0..FX_NUM_BLOCKS {
            mgr.fx[b].enabled = false;
            mgr.empty_blocks[b] = false;
            mgr.removed_blocks[b] = false;
        }
        mgr.fx[FX_DELAY].enabled = true;
        mgr.fx[FX_DELAY].p = [33, 44, 55, 66];
        mgr.apply(TonexIntent::CopyFxBlock(FX_DELAY));
        assert_eq!(mgr.copied_fx.as_ref().map(|c| c.src_block), Some(FX_DELAY));

        mgr.fx[FX_DRIVE].enabled = true;
        mgr.fx[FX_DRIVE].model = fx_encode_model(FX_DRIVE, FX_DRIVE, 2);
        mgr.fx[FX_DRIVE].p = [80, 70, 60, 50];
        mgr.v16_extras.fx_out_vol[FX_DRIVE] = 90;
        mgr.split.enabled = true;
        mgr.block_lane[FX_DRIVE] = 1;
        let orig_order = mgr.chain_order;

        mgr.apply(TonexIntent::DuplicateFxBlock(FX_DRIVE));
        let dst = match mgr.selected_node {
            TonexSelection::Block(b) => b,
            other => panic!("expected duplicated block selected, got {other:?}"),
        };
        assert_ne!(dst, FX_DRIVE);
        assert!(fx_is_assignable(dst));
        assert!(mgr.fx[dst].enabled);
        assert_eq!(fx_effective_block(dst, mgr.fx[dst].model), FX_DRIVE);
        assert_eq!(fx_sub_model(dst, mgr.fx[dst].model), 2);
        assert_eq!(mgr.fx[dst].p, [80, 70, 60, 50]);
        assert_eq!(mgr.v16_extras.fx_out_vol[dst], 90);
        assert_eq!(mgr.block_lane[dst], 1, "duplicate stays on same split lane");
        let drive_pos = mgr.chain_order.iter().position(|&b| b as usize == FX_DRIVE).unwrap();
        assert_eq!(mgr.chain_order[drive_pos + 1] as usize, dst);
        assert_eq!(mgr.copied_fx.as_ref().map(|c| c.src_block), Some(FX_DELAY), "Duplicate must not clobber clipboard");

        // Undo restores the original chain cleanly.
        mgr.apply(TonexIntent::Undo);
        assert!(!mgr.fx[dst].enabled);
        assert_eq!(mgr.chain_order, orig_order);

        // Duplicating a bypassed block must never choose itself as the destination slot.
        mgr.fx[FX_COMP].enabled = false;
        mgr.fx[FX_COMP].p = [12, 34, 56, 78];
        mgr.apply(TonexIntent::DuplicateFxBlock(FX_COMP));
        let comp_copy = match mgr.selected_node {
            TonexSelection::Block(b) => b,
            other => panic!("expected duplicated comp selected, got {other:?}"),
        };
        assert_ne!(comp_copy, FX_COMP);
        assert_eq!(mgr.fx[comp_copy].p, [12, 34, 56, 78]);
    }

    #[test]
    fn paste_fx_block_after_inserts_new_block_and_respects_category_limits() {
        let mut mgr = TonexManager::new(egui::Context::default());
        for b in 0..FX_NUM_BLOCKS {
            mgr.fx[b].enabled = false;
            mgr.empty_blocks[b] = false;
            mgr.removed_blocks[b] = false;
        }
        mgr.fx[FX_NAM1].enabled = true;
        mgr.fx[FX_DELAY].enabled = true;
        mgr.fx[FX_DELAY].p = [41, 52, 63, 74];
        mgr.apply(TonexIntent::CopyFxBlock(FX_DELAY));

        mgr.apply(TonexIntent::PasteFxBlockAfter { after_block: FX_NAM1 });
        let d2 = match mgr.selected_node {
            TonexSelection::Block(b) => b,
            other => panic!("expected pasted delay selected, got {other:?}"),
        };
        assert_ne!(d2, FX_DELAY);
        assert!(mgr.fx[d2].enabled);
        assert_eq!(fx_effective_block(d2, mgr.fx[d2].model), FX_DELAY);
        assert_eq!(mgr.fx[d2].p, [41, 52, 63, 74]);
        let amp_pos = mgr.chain_order.iter().position(|&b| b as usize == FX_NAM1).unwrap();
        assert_eq!(mgr.chain_order[amp_pos + 1] as usize, d2);

        // Pick a removed spare slot and verify a 3rd Delay triggers limit_prompt without un-removing it.
        let spare = (0..FX_NUM_BLOCKS)
            .find(|&b| fx_is_assignable(b) && b != FX_DELAY && b != d2)
            .unwrap();
        mgr.removed_blocks[spare] = true;
        mgr.limit_prompt = None;
        mgr.apply(TonexIntent::PasteFxBlockAfter { after_block: FX_NAM1 });
        assert!(mgr.limit_prompt.is_some());
        assert!(mgr.removed_blocks[spare], "rejected paste must not un-remove the spare slot");
        assert!(!mgr.fx[spare].enabled);
    }

    #[test]
    fn duplicate_and_paste_after_work_for_nam_and_cab_slots() {
        let mut mgr = TonexManager::new(egui::Context::default());
        mgr.fx[FX_NAM1].enabled = true;
        mgr.fx[FX_NAM1].p = [77, 66, 55, 44];
        mgr.fx[FX_NAM2].enabled = false;
        mgr.empty_blocks[FX_NAM2] = false;
        assert!(mgr.can_duplicate_block(FX_NAM1));

        mgr.apply(TonexIntent::DuplicateFxBlock(FX_NAM1));
        assert!(mgr.fx[FX_NAM2].enabled);
        assert_eq!(mgr.fx[FX_NAM2].p, [77, 66, 55, 44]);
        assert!(!mgr.can_duplicate_block(FX_NAM1), "both NAM slots active");
    }

    #[test]
    fn revert_inactive_slot_restores_pedal_slot_and_clears_draft() {
        let (dev, sent) = recording_pedal::connect();
        let mut mgr = TonexManager::new(egui::Context::default());
        mgr.fw_ver = Some((1, 4, 18));
        mgr.device = Some(dev);

        // Slot 1 (user's slot 2) has a saved baseline and an unsaved draft with different Delay param.
        let mut saved_s1 = mgr.preset_snapshot(1);
        saved_s1.fx[FX_DELAY].p[0] = 22;
        mgr.pedal_stored[1] = Some(saved_s1.clone());
        let mut draft_s1 = saved_s1.clone();
        draft_s1.fx[FX_DELAY].p[0] = 99;
        mgr.unsaved_drafts[1] = Some(draft_s1);

        // Active slot is Slot 3 (user's slot 4).
        mgr.active_slot = 3;
        mgr.selected_slot = 3;
        mgr.baseline = Some(mgr.preset_snapshot(3));

        // Reset inactive slot 1.
        mgr.apply(TonexIntent::RevertSlot(1));
        assert!(mgr.unsaved_drafts[1].is_none(), "draft cleared in app");
        assert_eq!(mgr.active_slot, 3, "active slot remains unchanged");

        // Pedal received write_slot_state (0x35) for slot 1 and set_slot_draft(1, false) (0x3E).
        let clear_draft_s1 = vec![0xF0, 0x7D, 0x4E, 0x32, 0x3E, 1, 0, 0xF7];
        crate::eventually("inactive RevertSlot sends 0x35 and 0x3E(false) for slot 1", || {
            let frames = sent.lock().unwrap();
            let wrote_slot1 = frames.iter().any(|f| f.len() >= 6 && f[..5] == [0xF0, 0x7D, 0x4E, 0x32, 0x35] && f[5] == 1);
            let cleared_draft = frames.contains(&clear_draft_s1);
            wrote_slot1 && cleared_draft
        });

        // Switching back to slot 1 sees the saved state and is clean (not unsaved).
        let mut fx_state = mgr.known_state_for_test();
        fx_state.slot = 1;
        fx_state.blocks = saved_s1.fx;
        mgr.active_slot = 1;
        mgr.selected_slot = 1;
        mgr.draft_replayed_slot = None;
        mgr.apply_fx_state(fx_state);
        assert!(!mgr.is_slot_dirty(1), "re-entering reset slot 1 must not show unsaved");
    }

    #[test]
    fn paste_after_excludes_anchor_and_cab2_guards_long_ir_and_saved_preset() {
        let mut mgr = TonexManager::new(egui::Context::default());
        for b in 0..FX_NUM_BLOCKS {
            mgr.fx[b].enabled = false;
            mgr.empty_blocks[b] = false;
            mgr.removed_blocks[b] = false;
        }
        // Finding 1: Paste Amp After on bypassed NAM2 must NOT overwrite NAM2 in place.
        mgr.fx[FX_NAM1].enabled = true;
        mgr.fx[FX_NAM1].p = [81, 64, 64, 64];
        mgr.apply(TonexIntent::CopyFxBlock(FX_NAM1));
        let copied = mgr.copied_fx.clone().unwrap();
        assert!(!mgr.can_paste_block_after(&copied, FX_NAM2), "NAM2 is the only other slot, so cannot paste after NAM2");
        mgr.apply(TonexIntent::PasteFxBlockAfter { after_block: FX_NAM2 });
        assert!(!mgr.fx[FX_NAM2].enabled, "NAM2 must not be overwritten by Paste After");

        // Finding 2a & 2b: Connected built-in Cab paste onto Cab 2 while Cab 1 has a long IR
        // opens MemoryFull prompt and never mutates the saved preset.
        let (dev, _sent) = recording_pedal::connect();
        mgr.device = Some(dev);
        mgr.fw_ver = Some((1, 4, 18));
        mgr.active_slot = 0;
        mgr.selected_slot = 0;
        mgr.presets_mut()[0].cab1_ir_long = true;
        mgr.live_cab1_ir_long = true;
        mgr.fx[FX_CAB1].model = 0; // custom 2048-sample long IR
        mgr.fx[FX_CAB1].enabled = true;
        mgr.fx[FX_CAB2].model = 3; // built-in cab
        mgr.fx[FX_CAB2].enabled = true;
        mgr.apply(TonexIntent::CopyFxBlock(FX_CAB2));
        mgr.fx[FX_CAB2].enabled = false;
        mgr.ir_prompt = None;
        mgr.apply(TonexIntent::PasteFxBlock(FX_CAB2));
        assert!(matches!(mgr.ir_prompt, Some(IrPrompt::MemoryFull { slot: 0, then: Cab2Action::Enable })));
        assert!(!mgr.fx[FX_CAB2].enabled, "Cab 2 must stay off while MemoryFull prompt is pending");
        assert!(mgr.presets()[0].cab1_ir_long, "saved preset must not be mutated before Save");
    }

    #[test]
    fn revert_inactive_slot_keeps_long_ir_tail_and_resets_fx_when_nam_missing() {
        let (dev, sent) = recording_pedal::connect();
        let mut mgr = TonexManager::new(egui::Context::default());
        mgr.fw_ver = Some((1, 4, 18));
        mgr.device = Some(dev);

        // Saved slot 1 has a long Cab 1 IR (cab_ir[1] == None) and an un-restorable missing NAM file.
        let mut saved_s1 = mgr.preset_snapshot(1);
        saved_s1.cab1_ir_long = true;
        saved_s1.cab_ir[0] = Some("Z:/nonexistent/long_ir.wav".into());
        saved_s1.cab_ir[1] = None;
        saved_s1.nam[0].path = Some("Z:/nonexistent/saved.nam".into());
        saved_s1.fx[FX_DELAY].p[0] = 17;
        mgr.presets_mut()[1].cab1_ir_long = true;
        mgr.presets_mut()[1].cab1_ir_path = saved_s1.cab_ir[0].clone();
        mgr.presets_mut()[1].capture_path = saved_s1.nam[0].path.clone();
        mgr.pedal_stored[1] = Some(saved_s1.clone());

        let mut draft_s1 = saved_s1.clone();
        draft_s1.cab1_ir_long = false;
        draft_s1.cab_ir[1] = Some("Z:/nonexistent/cab2.wav".into());
        draft_s1.nam[0].path = Some("Z:/nonexistent/draft.nam".into());
        draft_s1.fx[FX_DELAY].p[0] = 99;
        mgr.unsaved_drafts[1] = Some(draft_s1);

        mgr.active_slot = 3;
        mgr.selected_slot = 3;
        mgr.apply(TonexIntent::RevertSlot(1));

        // Must write_snapshot_to_slot (0x35) + clear draft (0x3E) even when kept==true,
        // and must NOT send clear_ir_unit(1, 1) (which would unreserve the long IR's tail).
        let clear_draft_s1 = vec![0xF0, 0x7D, 0x4E, 0x32, 0x3E, 1, 0, 0xF7];
        crate::eventually("inactive RevertSlot writes slot 1 and clears draft even with missing NAM", || {
            let frames = sent.lock().unwrap();
            let wrote_s1 = frames.iter().any(|f| f.len() >= 6 && f[..5] == [0xF0, 0x7D, 0x4E, 0x32, 0x35] && f[5] == 1);
            let cleared_draft = frames.contains(&clear_draft_s1);
            wrote_s1 && cleared_draft
        });
        let frames = sent.lock().unwrap();
        let cleared_cab2 = frames.iter().any(|f| {
            f.len() >= 7 && f[..5] == [0xF0, 0x7D, 0x4E, 0x32, 0x17] && f[5] == 1 && f[6] == 1
        });
        assert!(!cleared_cab2, "must not clear Cab 2 IR unit while Cab 1 holds a long IR");
    }

    #[test]
    fn fx_out_vol_clears_on_category_switch_and_persists_within_category() {
        // 1. Offline SetFxModel: Delay (+trim) -> Comp clears fx_out_vol to 0.
        let mut mgr = TonexManager::new(egui::Context::default());
        mgr.fw_ver = None;
        mgr.v16_extras.fx_out_vol[FX_DELAY] = 90;
        mgr.apply(TonexIntent::SetFxModel {
            block: FX_DELAY,
            model: fx_encode_model(FX_DELAY, FX_COMP, 0),
        });
        assert_eq!(mgr.v16_extras.fx_out_vol[FX_DELAY], 0);

        // 2. Sub-model switch within Comp keeps fx_out_vol.
        mgr.v16_extras.fx_out_vol[FX_DELAY] = 90;
        mgr.apply(TonexIntent::SetFxModel {
            block: FX_DELAY,
            model: fx_encode_model(FX_DELAY, FX_COMP, 4),
        });
        assert_eq!(mgr.v16_extras.fx_out_vol[FX_DELAY], 90);

        // 3. Offline SetBlockCategory: Comp (+trim) -> Delay clears fx_out_vol to 0.
        mgr.apply(TonexIntent::SetBlockCategory { block: FX_DELAY, target_cat_block: FX_DELAY });
        assert_eq!(mgr.v16_extras.fx_out_vol[FX_DELAY], 0);

        // 4. Connected 0x1C on_type_switched: Delay (+trim) -> Comp clears local state AND sends vol=0.
        let (dev, sent) = recording_pedal::connect();
        let mut conn = TonexManager::new(egui::Context::default());
        conn.fw_ver = Some((1, 4, 18));
        conn.device = Some(dev);
        conn.fx[FX_DELAY].model = fx_encode_model(FX_DELAY, FX_DELAY, 0);
        conn.v16_extras.fx_out_vol[FX_DELAY] = 90;
        let comp_m = fx_encode_model(FX_DELAY, FX_COMP, 0);
        conn.on_type_switched(FX_DELAY as u8, comp_m, pod_midi::tonex::TypeSwitchStatus::Switched);
        assert_eq!(conn.v16_extras.fx_out_vol[FX_DELAY], 0);
        let reset_msg = pod_midi::tonex::TonexMidi::v16_set_fx_out_vol_msg(None, FX_DELAY as u8, 0);
        crate::eventually("on_type_switched sends fx_out_vol=0 on category change", || {
            sent.lock().unwrap().contains(&reset_msg)
        });

        // 5. apply_fx_state_fields (!entering_slot) on FW < 1.4.19 clears locally AND sends vol=0.
        let (dev_old, sent_old) = recording_pedal::connect();
        let mut conn_old = TonexManager::new(egui::Context::default());
        conn_old.fw_ver = Some((1, 4, 18));
        conn_old.device = Some(dev_old);
        conn_old.fx[FX_DELAY].model = fx_encode_model(FX_DELAY, FX_DELAY, 0);
        conn_old.v16_extras.fx_out_vol[FX_DELAY] = 90;
        let mut st = TonexFxState {
            slot: conn_old.active_slot,
            nam1_ready: false,
            nam2_ready: false,
            cab1_ir_ready: false,
            cab2_ir_ready: false,
            cab1_ir_mode: 0,
            order: conn_old.chain_order,
            lanes: conn_old.block_lane,
            split: conn_old.split,
            cab_mics: conn_old.cab_mics,
            eq_ext: None,
            eq_ext_blocks: [None; FX_NUM_BLOCKS],
            knobs: None,
            eq_cuts: None,
            fx_tone: Some(conn_old.fx_tone),
            mtap: Some(conn_old.mtap),
            tempo: None,
            dyneq: Some(conn_old.dyneq),
            nam_cal: Some(conn_old.nam_cal),
            eq_cut_ext: Some(conn_old.eq_cut_ext.clone()),
            blocks: conn_old.fx,
        };
        st.blocks[FX_DELAY].model = comp_m;
        conn_old.apply_fx_state_fields(conn_old.active_slot, &st, false);
        assert_eq!(conn_old.v16_extras.fx_out_vol[FX_DELAY], 0);
        crate::eventually("apply_fx_state_fields sends fx_out_vol=0 on FW < 1.4.19", || {
            sent_old.lock().unwrap().contains(&reset_msg)
        });

        // 6. Connected 0x1C on_type_switched on FW >= 1.4.19 clears locally WITHOUT redundant vol=0 send.
        let (dev19, sent19) = recording_pedal::connect();
        let mut conn19 = TonexManager::new(egui::Context::default());
        conn19.fw_ver = Some((1, 4, 19));
        conn19.device = Some(dev19);
        conn19.fx[FX_DELAY].model = fx_encode_model(FX_DELAY, FX_DELAY, 0);
        conn19.v16_extras.fx_out_vol[FX_DELAY] = 90;
        conn19.on_type_switched(FX_DELAY as u8, comp_m, pod_midi::tonex::TypeSwitchStatus::Switched);
        assert_eq!(conn19.v16_extras.fx_out_vol[FX_DELAY], 0);
        let sentinel = pod_midi::tonex::TonexMidi::v16_set_fx_out_vol_msg(None, FX_REVERB as u8, 77);
        let _ = conn19.device.as_mut().unwrap().set_v16_fx_out_vol(None, FX_REVERB as u8, 77);
        crate::eventually("drain async MIDI queue via sentinel", || {
            sent19.lock().unwrap().contains(&sentinel)
        });
        assert!(
            !sent19.lock().unwrap().contains(&reset_msg),
            "FW >= 1.4.19 already clears fx_out_vol in dsp_set_fx_model"
        );
    }

    #[test]
    fn output_phase_invert_and_ac200_slot_lifecycle() {
        let mut mgr = TonexManager::new(egui::Context::default());
        mgr.fw_ver = Some((1, 4, 37));
        let slot = mgr.active_slot;
        mgr.baseline = Some(mgr.live_snapshot());

        // 1. Output phase invert toggles via PARAM_OUT_PHASE, dirties preset, and persists on Save.
        assert!(!mgr.v16_extras.out_phase_inv());
        mgr.apply(TonexIntent::SetCc { cc: tonex_out::PARAM_OUT_PHASE, value: 127 });
        assert!(mgr.v16_extras.out_phase_inv());
        assert!(mgr.has_unsaved_changes());
        assert!(mgr.led_state().out_phase_inv);
        mgr.apply(TonexIntent::SaveSlot(slot));
        assert!(mgr.presets()[slot as usize].v16_extras.out_phase_inv());

        // 2. MIDI ToggleOutPhase action flips phase invert back to normal.
        mgr.apply_midi_action(pod_midi::router::TonexAction::ToggleOutPhase);
        assert!(!mgr.v16_extras.out_phase_inv());
        assert!(!mgr.led_state().out_phase_inv);

        // 3. Assign 200 ms Acoustic IR slot 2 -> disables Cab 2, marks Cab 1 long & AC200, updates CPU.
        mgr.ac200_slots[2] = Some("Martin D-28".into());
        mgr.fx[FX_CAB2].enabled = true;
        mgr.apply(TonexIntent::AssignAc200Ir { slot, ac_slot: Some(2) });
        assert_eq!(mgr.cab1_ac200_slot(slot), Some(2));
        assert!(mgr.cab1_long(slot));
        assert!(!mgr.fx[FX_CAB2].enabled);
        assert_eq!(mgr.fx[FX_CAB1].model, 0);
        assert!(mgr.fx[FX_CAB1].enabled);

        // 4. Copy/paste Cab 1 preserves cab1_ac200_slot.
        mgr.apply(TonexIntent::CopyFxBlock(FX_CAB1));
        assert_eq!(mgr.copied_fx.as_ref().and_then(|c| c.cab1_ac200_slot), Some(2));
        mgr.live_cab1_ac200_slot = None;
        mgr.apply(TonexIntent::PasteFxBlock(FX_CAB1));
        assert_eq!(mgr.live_cab1_ac200_slot, Some(2));

        // 5. Enabling Cab 2 while AC200 is active triggers MemoryFull prompt; ShortenCab1 clears AC200 & enables Cab 2.
        mgr.apply(TonexIntent::SetFxEnable { block: FX_CAB2, enabled: true });
        assert!(matches!(mgr.ir_prompt, Some(IrPrompt::MemoryFull { .. })));
        mgr.apply(TonexIntent::IrPromptAnswer(IrPromptChoice::ShortenCab1));
        assert_eq!(mgr.live_cab1_ac200_slot, None);
        assert!(mgr.fx[FX_CAB2].enabled);

        // 6. Save preset with AC200 slot 4, switch away and back -> RevertSlot restores AC200 slot 4.
        mgr.ac200_slots[4] = Some("Gibson J-45".into());
        mgr.apply(TonexIntent::AssignAc200Ir { slot, ac_slot: Some(4) });
        mgr.apply(TonexIntent::SaveSlot(slot));
        assert_eq!(mgr.presets()[slot as usize].cab1_ac200_slot, Some(4));
        mgr.baseline = Some(mgr.preset_snapshot(slot));
        mgr.live_cab1_ac200_slot = None;
        mgr.apply(TonexIntent::RevertSlot(slot));
        assert_eq!(mgr.live_cab1_ac200_slot, Some(4));
    }

    #[test]
    fn balanced_mono_global_setting_syncs_without_dirtying_preset() {
        let mut mgr = TonexManager::new(egui::Context::default());
        mgr.fw_ver = Some((1, 4, 43));
        mgr.baseline = Some(mgr.live_snapshot());
        assert!(!mgr.out_bal_mono);
        assert!(mgr.pedal_fw().out_bal_mono());

        // Toggling Balanced Mono updates live state without marking the active preset dirty.
        mgr.apply(TonexIntent::SetCc { cc: tonex_out::PARAM_OUT_BAL_MONO, value: 127 });
        assert!(mgr.out_bal_mono);
        assert!(!mgr.has_unsaved_changes(), "Balanced Mono is global and must not dirty the active preset");

        // Pedal PARAMS (0x77) report covering 14..=48 (35 values) syncs out_bal_mono cleanly.
        let mut vals = vec![0u8; 35];
        vals[(tonex_out::PARAM_HP_MIX - 14) as usize] = 127;
        vals[(tonex_out::PARAM_OUT_BAL_MONO - 14) as usize] = 0;
        mgr.apply_params_report(14, &vals, 0);
        assert!(!mgr.out_bal_mono);

        vals[(tonex_out::PARAM_OUT_BAL_MONO - 14) as usize] = 127;
        mgr.apply_params_report(14, &vals, 0);
        assert!(mgr.out_bal_mono);

        // Older firmware (< v1.4.43) reports out_bal_mono() == false, ignores SetCc,
        // clears stale out_bal_mono on 34-param PARAMS readback, and resets on disconnect.
        mgr.fw_ver = Some((1, 4, 42));
        assert!(!mgr.pedal_fw().out_bal_mono());
        let mut old_vals = vec![0u8; 34];
        old_vals[(tonex_out::PARAM_HP_MIX - 14) as usize] = 127;
        mgr.apply_params_report(14, &old_vals, 0);
        assert!(!mgr.out_bal_mono, "34-param older-FW PARAMS must clear stale out_bal_mono");
        mgr.apply(TonexIntent::SetCc { cc: tonex_out::PARAM_OUT_BAL_MONO, value: 127 });
        assert!(!mgr.out_bal_mono, "SetCc must ignore PARAM_OUT_BAL_MONO on older FW");

        mgr.fw_ver = Some((1, 4, 43));
        mgr.apply(TonexIntent::SetCc { cc: tonex_out::PARAM_OUT_BAL_MONO, value: 127 });
        assert!(mgr.out_bal_mono);
        mgr.clear_fw_status();
        assert!(!mgr.out_bal_mono, "clear_fw_status must reset out_bal_mono on disconnect");
    }

    #[test]
    fn di_input_routing_only_overrides_a_stereo_capture() {
        use crate::di_looper::DiInput;
        let mut mgr = TonexManager::new(eframe::egui::Context::default());
        let original = tonex_out::set_own(0, Output::Headphones, true, OutMode::StereoDry);
        mgr.route_mode = original;
        mgr.route_di_input(DiInput::DedicatedThird);
        assert_eq!((mgr.route_mode, mgr.di_pre_rec_route), (original, None));
        mgr.finish_di_record_routing(false);
        assert_eq!(mgr.route_mode, original);

        mgr.route_di_input(DiInput::SplitRight);
        mgr.route_di_input(DiInput::SplitRight);
        assert_eq!(mgr.out_mode(Output::Usb), OutMode::AmpLeftDryRight);
        mgr.finish_di_record_routing(true);
        assert_eq!(mgr.route_mode, original);

        // A re-open can expose input 3 again during the same take.
        mgr.route_di_input(DiInput::SplitRight);
        mgr.route_di_input(DiInput::DedicatedThird);
        assert_eq!((mgr.route_mode, mgr.di_pre_rec_route), (original, None));

        // Temporary SplitRight override must never mark the preset dirty, never save route_mode=1,
        // and must restore before SelectSlot switches away so the new slot is never clobbered.
        mgr.baseline = Some(mgr.live_snapshot());
        assert!(!mgr.is_dirty());
        mgr.route_di_input(DiInput::SplitRight);
        assert_eq!(mgr.route_mode, 1);
        assert_eq!(mgr.live_snapshot().route_mode, original);
        assert!(!mgr.is_dirty(), "SplitRight override must not mark preset unsaved");

        let slot1_route = tonex_out::set_own(0, Output::Usb, true, OutMode::StereoDry);
        mgr.presets_mut()[1].route_mode = slot1_route;
        mgr.apply(TonexIntent::SelectSlot(1));
        assert_eq!(mgr.active_slot, 1);
        assert_eq!(mgr.di_pre_rec_route, None, "SelectSlot must clear temporary DI route before switching");
        assert_eq!(mgr.route_mode, slot1_route, "new slot must keep its own route_mode");

        // SaveSlot while SplitRight override is active restores and saves the real route_mode.
        mgr.route_di_input(DiInput::SplitRight);
        assert_eq!(mgr.route_mode, 1);
        mgr.apply(TonexIntent::SaveSlot(1));
        assert_eq!(mgr.di_pre_rec_route, None);
        assert_eq!(mgr.route_mode, slot1_route);
        assert_eq!(mgr.presets()[1].route_mode, slot1_route);
    }

    #[test]
    fn pedal_fs_toggle_stomp_mode_round_trip_and_apply_ext_fs_to_all_presets() {
        use pod_midi::tonex::{
            TonexPedalFsCfg, TonexPedalFsSlot, PEDAL_FS_NONE, PEDAL_FS_TAP_TEMPO,
            PEDAL_FS_TOGGLE_STOMP_MODE,
        };
        let mut cfg = TonexPedalFsCfg::default();
        cfg.ext_switches[0] = TonexPedalFsSlot::simple(PEDAL_FS_TOGGLE_STOMP_MODE);
        cfg.ext_switches[1] = TonexPedalFsSlot::simple(PEDAL_FS_TAP_TEMPO);
        let wire = cfg.to_wire_v2();
        let decoded = TonexPedalFsCfg::from_wire(&wire);
        assert_eq!(decoded, cfg.sanitized());
        assert_eq!(decoded.ext_switches[0], TonexPedalFsSlot::simple(PEDAL_FS_TOGGLE_STOMP_MODE));

        // ApplyExtFsToAllPresets copies current ext_switches to occupied presets only,
        // preserves per-preset FS A/B/C switches, leaves empty trailing slots untouched,
        // never invents pedal_stored entries, and sends ONE atomic 0x6B 0x0D 0x02 frame on FW >= 1.4.45.
        let (dev, sent) = recording_pedal::connect();
        let mut mgr = TonexManager::new(egui::Context::default());
        mgr.fw_ver = Some((1, 4, 45));
        mgr.fw_from_flash = Some(false);
        mgr.device = Some(dev);
        mgr.pedal_setlist = PedalSetlist::Known(mgr.active_setlist);
        mgr.presets_mut()[2].v16_extras.pedal_fs.switches[0] = TonexPedalFsSlot::simple(PEDAL_FS_TAP_TEMPO);
        let expected_occupied = mgr
            .presets()
            .iter()
            .enumerate()
            .filter(|&(i, p)| preset_holds_something(p) || i == mgr.active_slot as usize)
            .count();
        assert!(expected_occupied < mgr.presets().len(), "fixture must have trailing empty slots");

        mgr.apply(TonexIntent::SetPedalFs(cfg));
        let want_live = pod_midi::tonex::TonexMidi::v16_set_pedal_fs_msg(None, &cfg);
        crate::eventually("live SetPedalFs flushed before bulk test", || {
            sent.lock().unwrap().contains(&want_live)
        });
        sent.lock().unwrap().clear();
        mgr.apply(TonexIntent::ApplyExtFsToAllPresets);

        for (i, p) in mgr.presets().iter().enumerate() {
            if preset_holds_something(p) || i == mgr.active_slot as usize {
                assert_eq!(
                    p.v16_extras.pedal_fs.ext_switches,
                    cfg.ext_switches,
                    "occupied slot {i} must receive bulk Ext FS assignments"
                );
            } else {
                assert_eq!(
                    p.v16_extras.pedal_fs.ext_switches,
                    [TonexPedalFsSlot::simple(PEDAL_FS_NONE); 2],
                    "empty trailing slot {i} must not be mutated"
                );
            }
        }
        assert_eq!(
            mgr.presets()[2].v16_extras.pedal_fs.switches[0],
            TonexPedalFsSlot::simple(PEDAL_FS_TAP_TEMPO),
            "per-preset FS A/B/C switches must stay untouched"
        );
        assert!(
            mgr.pedal_stored.iter().all(Option::is_none),
            "must never invent pedal_stored entries for unvisited slots"
        );
        assert!(
            mgr.status.as_deref().is_some_and(|s| s.starts_with(&format!(
                "Applied EXT CONTROL switches to {expected_occupied} preset(s)"
            ))),
            "unexpected status: {:?}",
            mgr.status
        );
        let want_bulk = pod_midi::tonex::set_all_ext_fs_msg(&[
            (PEDAL_FS_TOGGLE_STOMP_MODE, 0),
            (PEDAL_FS_TAP_TEMPO, 0),
        ]);
        let want_flush = vec![0xF0, 0x7D, 0x4E, 0x32, 0x54, 0xF7];
        crate::eventually("single atomic SET_ALL_EXT_FS + flush_persist sent", || {
            let frames = sent.lock().unwrap();
            frames.contains(&want_bulk) && frames.contains(&want_flush)
        });
        let frames = sent.lock().unwrap();
        assert!(
            !frames.iter().any(|f| {
                f.len() >= 8
                    && f[..4] == [0xF0, 0x7D, 0x4E, 0x32]
                    && f[4] == pod_midi::tonex::SYSEX_V16_CMD
                    && f[5] == pod_midi::tonex::V16_SUB_PEDAL_FS
                    && f[6] == 1
            }),
            "must not send per-slot 0x6B 0x0D 0x01 SysEx burst"
        );
    }

    #[test]
    fn out_lr_levels_global_setting_syncs_without_dirtying_preset() {
        let mut mgr = TonexManager::new(egui::Context::default());
        mgr.fw_ver = Some((1, 4, 45));
        mgr.baseline = Some(mgr.live_snapshot());
        assert!(!mgr.out_lr_split);
        assert_eq!(mgr.out_level_l_cc, tonex_out::OUT_LR_UNITY_CC);
        assert_eq!(mgr.out_level_r_cc, tonex_out::OUT_LR_UNITY_CC);
        assert!(mgr.supports_out_lr_levels());

        // Enabling and adjusting separate L/R levels must NOT dirty the active preset.
        mgr.set_out_lr_split(true);
        mgr.set_out_level_l(80);
        mgr.set_out_level_r(110);
        assert!(mgr.out_lr_split);
        assert_eq!((mgr.out_level_l_cc, mgr.out_level_r_cc), (80, 110));
        assert!(!mgr.has_unsaved_changes(), "Global L/R levels must not dirty active preset");

        // 38-param PARAMS (0x77) report covering 14..=51 syncs all three values cleanly.
        let mut vals = vec![0u8; 38];
        vals[(tonex_out::PARAM_HP_MIX - 14) as usize] = 127;
        vals[(tonex_out::PARAM_OUT_LR_SPLIT - 14) as usize] = 127;
        vals[(tonex_out::PARAM_OUT_LEVEL_L - 14) as usize] = 72;
        vals[(tonex_out::PARAM_OUT_LEVEL_R - 14) as usize] = 104;
        mgr.apply_params_report(14, &vals, 0);
        assert!(mgr.out_lr_split);
        assert_eq!((mgr.out_level_l_cc, mgr.out_level_r_cc), (72, 104));

        // Older firmware (< v1.4.45) resets stale L/R state on 35-param PARAMS and ignores SetCc.
        mgr.fw_ver = Some((1, 4, 44));
        assert!(!mgr.supports_out_lr_levels());
        let mut old_vals = vec![0u8; 35];
        old_vals[(tonex_out::PARAM_HP_MIX - 14) as usize] = 127;
        mgr.apply_params_report(14, &old_vals, 0);
        assert!(!mgr.out_lr_split);
        assert_eq!(
            (mgr.out_level_l_cc, mgr.out_level_r_cc),
            (tonex_out::OUT_LR_UNITY_CC, tonex_out::OUT_LR_UNITY_CC)
        );
        mgr.set_out_lr_split(true);
        mgr.set_out_level_l(40);
        assert!(!mgr.out_lr_split);
        assert_eq!(mgr.out_level_l_cc, tonex_out::OUT_LR_UNITY_CC);

        // Disconnect resets cleanly.
        mgr.fw_ver = Some((1, 4, 45));
        mgr.set_out_lr_split(true);
        mgr.set_out_level_r(55);
        mgr.clear_fw_status();
        assert!(!mgr.out_lr_split);
        assert_eq!(
            (mgr.out_level_l_cc, mgr.out_level_r_cc),
            (tonex_out::OUT_LR_UNITY_CC, tonex_out::OUT_LR_UNITY_CC)
        );
    }

    #[test]
    fn filter_lfo_tempo_sync_uses_app_fallback_on_pre_1445_fw() {
        let (dev, sent) = recording_pedal::connect();
        let mut mgr = TonexManager::new(egui::Context::default());
        mgr.fw_ver = Some((1, 4, 44));
        mgr.device = Some(dev);
        mgr.bpm = 120.0;
        mgr.fx[FX_FILTER].model = fx_encode_model(FX_FILTER, FX_FILTER, 4);
        mgr.fx[FX_FILTER].p[0] = 0;
        assert!(!mgr.filter_tempo_supported());

        mgr.apply(TonexIntent::SetTempoSync { block: FX_FILTER, subdiv: TempoSubdiv::Quarter });
        let want_p0 = tempo::block_p0(FX_FILTER, mgr.fx[FX_FILTER].model, TempoSubdiv::Quarter, 120.0, true)
            .expect("LFO Auto-Filter p0");
        assert_eq!(mgr.fx[FX_FILTER].p[0], want_p0);
        let expect_msg = vec![0xF0, 0x7D, 0x4E, 0x32, 0x30, FX_FILTER as u8, 0, want_p0, 0xF7];
        crate::eventually("pre-v1.4.45 firmware receives fallback set_fx_param for synced FX_FILTER/4", || {
            sent.lock().unwrap().contains(&expect_msg)
        });

        // send_snapshot_live_diff() (draft replay / undo / A-B) also pushes synced FX_FILTER/4 p0 on FW 1.3.52..1.4.44.
        let mut snap = mgr.live_snapshot();
        snap.fx[FX_FILTER].p[0] = 0; // stale saved p0 from another BPM
        mgr.bpm = 90.0;
        let want_90 = tempo::block_p0(FX_FILTER, snap.fx[FX_FILTER].model, TempoSubdiv::Quarter, 90.0, true)
            .expect("LFO Auto-Filter p0 at 90 BPM");
        let expect_90 = vec![0xF0, 0x7D, 0x4E, 0x32, 0x30, FX_FILTER as u8, 0, want_90, 0xF7];
        sent.lock().unwrap().clear();
        mgr.send_snapshot_live_diff(&snap, None);
        assert_eq!(mgr.fx[FX_FILTER].p[0], want_90);
        crate::eventually("send_snapshot_live_diff pushes synced FX_FILTER/4 p0 on pre-v1.4.45 FW", || {
            sent.lock().unwrap().contains(&expect_90)
        });

        // SetBpm calls apply_tempo(false) and must also re-send set_tempo_sync after Filter fallback p0
        // so pre-v1.4.45 firmware does not leave FX_FILTER cleared to TEMPO_FREE on the next 0x73 reply.
        sent.lock().unwrap().clear();
        mgr.apply(TonexIntent::SetBpm(140.0));
        let want_140 = tempo::block_p0(FX_FILTER, mgr.fx[FX_FILTER].model, TempoSubdiv::Quarter, 140.0, true)
            .expect("LFO Auto-Filter p0 at 140 BPM");
        let expect_140 = vec![0xF0, 0x7D, 0x4E, 0x32, 0x30, FX_FILTER as u8, 0, want_140, 0xF7];
        let want_sync = tempo::msg_set_all(0x7F, &mgr.tempo);
        crate::eventually("SetBpm pushes Filter p0 and re-sends set_tempo_sync on pre-v1.4.45 FW", || {
            let frames = sent.lock().unwrap();
            let p0_idx = frames.iter().position(|f| f == &expect_140);
            let sync_idx = frames.iter().rposition(|f| f == &want_sync);
            matches!((p0_idx, sync_idx), (Some(p), Some(s)) if p < s)
        });
    }

    #[test]
    fn same_slot_midi_pc_preserves_live_block_bypass_without_reload() {
        // Parity contract for GitHub #206: sending a MIDI PC for the already-active slot
        // preserves live block bypass edits (e.g. Delay un-bypassed via CC) and does not
        // send SYSEX_SELECT_SLOT (0x27) to reload the slot on the pedal.
        let (dev, sent) = recording_pedal::connect();
        let mut mgr = TonexManager::new(egui::Context::default());
        mgr.fw_ver = Some((1, 4, 46));
        mgr.device = Some(dev);
        mgr.pedal_setlist = PedalSetlist::Known(mgr.active_setlist);
        mgr.active_slot = 0;
        mgr.selected_slot = 0;
        mgr.set_slot_loaded(0, true);
        mgr.set_slot_loaded(1, true);
        mgr.fx[FX_DELAY].enabled = false;

        // Toggle Delay ON via MIDI CC action, then clear sent frames.
        mgr.apply_midi_action(TonexAction::ToggleBlock(FX_DELAY));
        assert!(mgr.fx[FX_DELAY].enabled);
        sent.lock().unwrap().clear();

        // Re-select the already-active slot 0 via MIDI PC action.
        mgr.apply_midi_action(TonexAction::SelectSlot(0));
        assert!(mgr.fx[FX_DELAY].enabled, "same-slot PC must preserve live Delay bypass state");
        assert_eq!(mgr.active_slot, 0);
        let select_0 = vec![0xF0, 0x7D, 0x4E, 0x32, 0x27, 0, 0xF7];
        assert!(
            !sent.lock().unwrap().contains(&select_0),
            "same-slot PC must not send SYSEX_SELECT_SLOT reload to pedal"
        );

        // Selecting a different slot still switches normally and sends SYSEX_SELECT_SLOT(1).
        // Checking `!contains(select_0)` AFTER `select_1` arrives acts as a deterministic FIFO barrier
        // on AsyncMidiOut's worker thread so a regression can never slip past asynchronously.
        mgr.apply_midi_action(TonexAction::SelectSlot(1));
        let select_1 = vec![0xF0, 0x7D, 0x4E, 0x32, 0x27, 1, 0xF7];
        crate::eventually("different-slot PC sends SYSEX_SELECT_SLOT", || {
            sent.lock().unwrap().contains(&select_1)
        });
        assert!(
            !sent.lock().unwrap().contains(&select_0),
            "same-slot PC must not send SYSEX_SELECT_SLOT reload to pedal"
        );
    }
}
