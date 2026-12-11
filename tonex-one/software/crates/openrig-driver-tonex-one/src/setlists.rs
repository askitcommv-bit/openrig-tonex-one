//! Multi-setlist banks, curated 16-slot Showcase setlist, disk persistence, and portable bundle
//! import/export (`.orpreset`/`.orsetlist`/`.orbackup` + legacy `.txpreset`/`.txsetlist`/`.txbackup`)
//! for the ToneX One driver.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use anyhow::{anyhow, Context, Result};
use openrig_fx::bundle::{Backup, Bundle, Payload, Setlist};
use openrig_fx::chain::{Chain, ChainBlock};
use pod_midi::tonex::{
    TonexCabMicCfg, TonexFxBlock, TonexFxState, TonexFxToneCfg, TonexMtapCfg, TonexSplitCfg,
    TonexTelemetry, FX_CAB1, FX_CAB2, FX_COMP, FX_DELAY, FX_DRIVE, FX_EQ, FX_FILTER, FX_GATE,
    FX_MOD, FX_NAM1, FX_NAM2, FX_NUM_BLOCKS, FX_PITCH, FX_REVERB, NUM_SLOTS,
};
use pod_midi::tonex_tempo::{TonexTempoCfg, TonexTempoState};
use serde::{Deserialize, Serialize};

use crate::convert::{
    default_fx_state, encode_catalog_id_for_slot, fx_cab_mic_to_tonex, fx_eq_ext_to_tonex,
    fx_lane_to_tonex, fx_mtap_to_tonex, fx_state_to_chain, fx_tone_to_tonex,
};

pub const SLOT_PALETTE: [[u8; 3]; 8] = [
    [60, 220, 90],   // Green
    [70, 145, 255],  // Blue
    [245, 75, 75],   // Red
    [245, 215, 65],  // Yellow
    [65, 225, 235],  // Cyan
    [225, 90, 235],  // Magenta
    [235, 235, 240], // White
    [70, 72, 78],    // Off
];

#[derive(Clone)]
pub struct SlotBackup {
    pub name: String,
    pub notes: String,
    pub empty: bool,
    pub color_idx: u8,
    pub fx: TonexFxState,
    pub telem: TonexTelemetry,
    pub input_trim: u8,
    pub hp_boost: u8,
    /// Per-block display names for loaded NAM captures / Cab IRs (`FX_NAM1`, `FX_NAM2`, `FX_CAB1`, `FX_CAB2`).
    pub asset_names: HashMap<usize, String>,
    /// Per-block local file paths for loaded NAM captures / Cab IRs.
    pub asset_paths: HashMap<usize, String>,
    /// Per-block metadata notes (e.g. `"Loudness -28.5 dB · Auto-Match +9.0 dB"`).
    pub asset_notes: HashMap<usize, String>,
    /// Cached `.nam`/`.namb` loudness (dB LUFS) per block.
    pub nam_loudness_db: HashMap<usize, f32>,
    /// Cached `.nam` calibration input level (dBu) per block.
    pub nam_input_dbu: HashMap<usize, f32>,
    /// Optional per-preset override for NAM Auto-Level Match.
    pub auto_level_nam: Option<bool>,
    /// True when Cab 1 holds a 2048-sample long IR (occupying Cab 2's memory).
    pub cab1_ir_long: bool,
}

#[derive(Clone)]
pub struct TonexSetlistBank {
    pub name: String,
    pub slots: Vec<SlotBackup>,
}

impl TonexSetlistBank {
    pub fn empty_named(name: String, fw: Option<(u8, u8, u8)>) -> Self {
        let mut slots = Vec::with_capacity(NUM_SLOTS);
        for i in 0..NUM_SLOTS {
            let mut s = base_slot(i, &format!("Preset {}", i + 1), (i % 8) as u8, fw);
            s.empty = i > 0;
            slots.push(s);
        }
        Self { name, slots }
    }
}

fn base_slot(idx: usize, name: &str, color_idx: u8, fw: Option<(u8, u8, u8)>) -> SlotBackup {
    let fx = default_fx_state(idx as u8);
    let telem = TonexTelemetry {
        fw_major: fw.map_or(1, |v| v.0),
        fw_minor: fw.map_or(3, |v| v.1),
        fw_patch: fw.map_or(57, |v| v.2),
        num_slots: NUM_SLOTS as u8,
        active_slot: idx as u8,
        cpu_pct: 28,
        valid_mask: 0xFFFF,
        gain: 64,
        bass: 64,
        mid: 64,
        treble: 64,
        volume: 86,
        bypass: false,
        route_mode: 0x80,
        color_idx,
        booted_from_flash: Some(true),
    };
    SlotBackup {
        name: name.into(),
        notes: String::new(),
        empty: false,
        color_idx,
        fx,
        telem,
        input_trim: 64,
        hp_boost: 64,
        asset_names: HashMap::new(),
        asset_paths: HashMap::new(),
        asset_notes: HashMap::new(),
        nam_loudness_db: HashMap::new(),
        nam_input_dbu: HashMap::new(),
        auto_level_nam: None,
        cab1_ir_long: false,
    }
}

fn is_placeholder_asset_name(name: &str) -> bool {
    matches!(
        name.trim(),
        "" | "NAM 1 Capture"
            | "NAM 2 Capture"
            | "Empty NAM Slot"
            | "Custom IR 1"
            | "Custom IR 2"
            | "No IR Loaded"
    )
}

fn file_leaf(path: &str) -> String {
    path.rsplit(['/', '\\'])
        .next()
        .unwrap_or(path)
        .trim()
        .to_string()
}

/// Built-in 16-slot "Showcase" bank using ToneX One's 16 onboard amps, 16 cabs, and stereo FX.
pub fn showcase_bank(fw: Option<(u8, u8, u8)>) -> TonexSetlistBank {
    let specs: &[(&str, u8, u8, u8, [u8; 4], Option<(usize, u8, [u8; 4])>, Option<(usize, u8, [u8; 4])>)] = &[
        ("Glassy Thump Clean", 4, 3, 11, [38, 72, 74, 64], Some((FX_COMP, 1, [74, 68, 84, 64])), Some((FX_REVERB, 1, [58, 48, 32, 92]))),
        ("8-String Djent", 2, 14, 1, [82, 58, 76, 64], Some((FX_GATE, 1, [58, 18, 16, 0])), Some((FX_DRIVE, 0, [14, 84, 96, 0]))),
        ("Texas Blues Strat", 1, 1, 8, [56, 74, 66, 64], Some((FX_DRIVE, 0, [44, 72, 68, 64])), Some((FX_REVERB, 2, [42, 54, 34, 72]))),
        ("Plexi Crunch", 3, 6, 2, [72, 66, 64, 64], Some((FX_DRIVE, 2, [34, 68, 78, 64])), Some((FX_DELAY, 1, [62, 36, 26, 78]))),
        ("800 Hot Lead", 2, 7, 3, [78, 64, 70, 64], Some((FX_DRIVE, 0, [32, 76, 82, 64])), Some((FX_DELAY, 2, [68, 44, 34, 76]))),
        ("Dual Recto Metal", 2, 9, 1, [84, 60, 74, 64], Some((FX_GATE, 1, [60, 20, 18, 0])), Some((FX_DRIVE, 1, [18, 78, 92, 64]))),
        ("AC30 Chime", 0, 4, 9, [48, 70, 68, 64], Some((FX_COMP, 0, [58, 64, 64, 64])), Some((FX_REVERB, 0, [48, 46, 30, 80]))),
        ("Ambient Cloud", 5, 3, 11, [34, 72, 70, 64], Some((FX_DELAY, 7, [74, 54, 48, 86])), Some((FX_REVERB, 6, [82, 72, 54, 90]))),
        ("Liquid Fusion", 4, 12, 4, [76, 66, 68, 64], Some((FX_COMP, 0, [54, 64, 64, 64])), Some((FX_DELAY, 0, [66, 46, 36, 74]))),
        ("Funky Auto-Wah", 3, 1, 8, [40, 72, 70, 64], Some((FX_FILTER, 0, [52, 68, 64, 80])), Some((FX_COMP, 1, [72, 70, 80, 64]))),
        ("Octave Fuzz", 5, 6, 2, [70, 64, 64, 64], Some((FX_PITCH, 0, [64, 64, 58, 64])), Some((FX_DRIVE, 4, [78, 62, 72, 64]))),
        ("Stereo Chorus Clean", 1, 2, 10, [36, 74, 68, 64], Some((FX_MOD, 1, [30, 56, 46, 64])), Some((FX_REVERB, 1, [54, 50, 32, 84]))),
        ("5150 Modern Rhythm", 2, 10, 1, [80, 62, 72, 64], Some((FX_GATE, 1, [56, 22, 18, 0])), Some((FX_EQ, 1, [64, 54, 72, 74]))),
        ("Boutique Edge", 0, 5, 7, [54, 68, 66, 64], Some((FX_DRIVE, 2, [38, 66, 70, 64])), Some((FX_REVERB, 2, [38, 44, 28, 76]))),
        ("Bass SVT Punch", 4, 15, 14, [62, 74, 68, 64], Some((FX_COMP, 1, [74, 64, 78, 64])), Some((FX_EQ, 0, [72, 58, 66, 64]))),
        ("Acoustic Shimmer", 6, 3, 11, [28, 76, 70, 64], Some((FX_MOD, 0, [24, 42, 30, 64])), Some((FX_REVERB, 5, [76, 66, 44, 86]))),
    ];

    let mut slots = Vec::with_capacity(NUM_SLOTS);
    for (i, &(name, col, amp, cab, amp_p, fx1, fx2)) in specs.iter().enumerate() {
        let mut s = base_slot(i, name, col, fw);
        s.fx.blocks[FX_NAM1].enabled = true;
        s.fx.blocks[FX_NAM1].model = amp;
        s.fx.blocks[FX_NAM1].p = amp_p;
        s.fx.blocks[FX_CAB1].enabled = true;
        s.fx.blocks[FX_CAB1].model = cab;
        if let Some((blk, model, p)) = fx1 {
            s.fx.blocks[blk].enabled = true;
            s.fx.blocks[blk].model = model;
            s.fx.blocks[blk].p = p;
        }
        if let Some((blk, model, p)) = fx2 {
            s.fx.blocks[blk].enabled = true;
            s.fx.blocks[blk].model = model;
            s.fx.blocks[blk].p = p;
        }
        slots.push(s);
    }
    TonexSetlistBank {
        name: "Showcase".into(),
        slots,
    }
}

/// Convert a ToneX `SlotBackup` into a portable `openrig_fx::Chain` for `.orpreset`/`.orsetlist`/`.orbackup`.
pub fn slot_to_chain(slot: &SlotBackup) -> Chain {
    let empty_unsaved = HashMap::new();
    let chain_state = fx_state_to_chain(
        &slot.fx,
        &slot.fx,
        &slot.asset_names,
        &slot.asset_paths,
        &slot.asset_notes,
        &empty_unsaved,
        0,
    );
    let mut blocks = Vec::new();
    for b in chain_state.blocks {
        if let Some(v) = b.fx_block {
            if let Ok(cb) = serde_json::from_value::<ChainBlock>(v) {
                blocks.push(cb);
            }
        }
    }
    Chain {
        name: slot.name.clone(),
        notes: slot.notes.clone(),
        volume: slot.telem.volume,
        bpm: slot.fx.tempo.as_ref().map(|t| t.bpm()),
        blocks,
        ..Chain::default()
    }
}

/// Apply an `openrig_fx::Chain` onto a ToneX `SlotBackup`.
pub fn chain_to_slot(chain: &Chain, idx: usize, fw: Option<(u8, u8, u8)>) -> SlotBackup {
    let mut s = base_slot(idx, &chain.name, (idx % 8) as u8, fw);
    s.notes = chain.notes.clone();
    s.telem.volume = chain.volume;
    s.empty = false;
    for blk in 0..FX_NUM_BLOCKS {
        s.fx.blocks[blk].enabled = false;
    }
    let mut placed_order: Vec<u8> = Vec::new();
    for cb in &chain.blocks {
        // Match by original slot uid when valid, else pick the slot matching the model's family.
        let candidate_blk = if (cb.uid as usize) < FX_NUM_BLOCKS
            && encode_catalog_id_for_slot(cb.uid as usize, &cb.model).is_some()
        {
            Some(cb.uid as usize)
        } else {
            (0..FX_NUM_BLOCKS)
                .find(|&b| !placed_order.contains(&(b as u8)) && encode_catalog_id_for_slot(b, &cb.model).is_some())
        };
        let Some(blk) = candidate_blk else { continue };
        let Some(encoded) = encode_catalog_id_for_slot(blk, &cb.model) else { continue };
        s.fx.blocks[blk] = TonexFxBlock {
            enabled: cb.enabled,
            model: encoded,
            p: [cb.p[0] & 0x7F, cb.p[1] & 0x7F, cb.p[2] & 0x7F, cb.p[3] & 0x7F],
        };
        s.fx.lanes[blk] = fx_lane_to_tonex(cb.lane);
        if let Some(eq) = &cb.eq {
            s.fx.eq_ext = Some(fx_eq_ext_to_tonex(eq));
        }
        if let Some(cut) = cb.eq_cut {
            s.fx.eq_cuts = Some([cut.lo_cc & 0x7F, cut.hi_cc & 0x7F]);
        }
        if let Some(t) = &cb.tone {
            s.fx.fx_tone = Some(fx_tone_to_tonex(t));
        }
        if let Some(cm) = &cb.cab_mic {
            let unit = if blk == pod_midi::tonex::FX_CAB2 { 1 } else { 0 };
            s.fx.cab_mics[unit] = fx_cab_mic_to_tonex(cm);
        }
        if let Some(mt) = &cb.mtap {
            let m = s.fx.mtap.get_or_insert_with(Default::default);
            m.set_for_block(blk as u8, Some(fx_mtap_to_tonex(blk as u8, mt)));
        }
        for a in &cb.assets {
            let valid_blk = match a.role.as_str() {
                "nam" => blk == FX_NAM1 || blk == FX_NAM2,
                "ir" | "ir2" => blk == FX_CAB1 || blk == FX_CAB2,
                _ => false,
            };
            if !valid_blk {
                continue;
            }
            if !a.path.trim().is_empty() {
                s.asset_paths.insert(blk, a.path.clone());
            }
            let resolved_name = if !is_placeholder_asset_name(&a.name) {
                Some(a.name.trim().to_string())
            } else if !a.path.trim().is_empty() {
                let leaf = file_leaf(&a.path);
                (!leaf.is_empty()).then_some(leaf)
            } else {
                None
            };
            if let Some(nm) = resolved_name {
                s.asset_names.insert(blk, nm);
            }
            match blk {
                FX_NAM1 => s.fx.nam1_ready = true,
                FX_NAM2 => s.fx.nam2_ready = true,
                FX_CAB1 => s.fx.cab1_ir_ready = true,
                FX_CAB2 => s.fx.cab2_ir_ready = true,
                _ => {}
            }
        }
        if !placed_order.contains(&(blk as u8)) {
            placed_order.push(blk as u8);
        }
    }
    for b in 0..FX_NUM_BLOCKS as u8 {
        if !placed_order.contains(&b) {
            placed_order.push(b);
        }
    }
    for (i, b) in placed_order.into_iter().take(FX_NUM_BLOCKS).enumerate() {
        s.fx.order[i] = b;
    }
    s
}

#[derive(Default, Serialize, Deserialize)]
struct SlotExtMeta {
    #[serde(default, skip_serializing_if = "HashMap::is_empty")]
    asset_notes: HashMap<usize, String>,
    #[serde(default, skip_serializing_if = "HashMap::is_empty")]
    nam_loudness_db: HashMap<usize, f32>,
    #[serde(default, skip_serializing_if = "HashMap::is_empty")]
    nam_input_dbu: HashMap<usize, f32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    auto_level_nam: Option<bool>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    cab1_ir_long: bool,
}

pub fn bank_to_setlist(bank: &TonexSetlistBank) -> Setlist {
    let presets = bank.slots.iter().map(slot_to_chain).collect();
    let mut ext = serde_json::Map::new();
    let colors: Vec<u8> = bank.slots.iter().map(|s| s.color_idx).collect();
    let empties: Vec<bool> = bank.slots.iter().map(|s| s.empty).collect();
    let slot_meta: Vec<SlotExtMeta> = bank
        .slots
        .iter()
        .map(|s| SlotExtMeta {
            asset_notes: s.asset_notes.clone(),
            nam_loudness_db: s.nam_loudness_db.clone(),
            nam_input_dbu: s.nam_input_dbu.clone(),
            auto_level_nam: s.auto_level_nam,
            cab1_ir_long: s.cab1_ir_long,
        })
        .collect();
    ext.insert(
        "tonex-one".into(),
        serde_json::json!({
            "colors": colors,
            "empties": empties,
            "slot_meta": slot_meta,
        }),
    );
    Setlist {
        name: bank.name.clone(),
        presets,
        ext,
    }
}

pub fn setlist_to_bank(sl: &Setlist, fw: Option<(u8, u8, u8)>) -> TonexSetlistBank {
    let meta = sl.ext.get("tonex-one");
    let colors: Vec<u8> = meta
        .and_then(|m| m.get("colors"))
        .and_then(|v| serde_json::from_value(v.clone()).ok())
        .unwrap_or_default();
    let empties: Vec<bool> = meta
        .and_then(|m| m.get("empties"))
        .and_then(|v| serde_json::from_value(v.clone()).ok())
        .unwrap_or_default();
    let slot_meta: Vec<SlotExtMeta> = meta
        .and_then(|m| m.get("slot_meta"))
        .and_then(|v| serde_json::from_value(v.clone()).ok())
        .unwrap_or_default();

    let mut slots = Vec::with_capacity(NUM_SLOTS);
    for i in 0..NUM_SLOTS {
        let mut s = if let Some(c) = sl.presets.get(i) {
            chain_to_slot(c, i, fw)
        } else {
            let mut b = base_slot(i, &format!("Preset {}", i + 1), (i % 8) as u8, fw);
            b.empty = true;
            b
        };
        if let Some(&c) = colors.get(i) {
            s.color_idx = c % 8;
            s.telem.color_idx = s.color_idx;
        }
        if let Some(&e) = empties.get(i) {
            s.empty = e;
        }
        if let Some(sm) = slot_meta.get(i) {
            s.asset_notes = sm.asset_notes.clone();
            s.nam_loudness_db = sm.nam_loudness_db.clone();
            s.nam_input_dbu = sm.nam_input_dbu.clone();
            s.auto_level_nam = sm.auto_level_nam;
            s.cab1_ir_long = sm.cab1_ir_long;
        }
        slots.push(s);
    }
    TonexSetlistBank {
        name: if sl.name.trim().is_empty() {
            "Setlist".into()
        } else {
            sl.name.clone()
        },
        slots,
    }
}

// --- Legacy ToneX One v1.4.x `.txpreset` / `.txsetlist` / `.txbackup` compatibility ---

#[derive(Deserialize)]
struct LegacyEqBand {
    #[serde(default)]
    freq_cc: u8,
    #[serde(default = "default_64")]
    gain_cc: u8,
    #[serde(default = "default_64")]
    q_cc: u8,
}

#[derive(Deserialize)]
struct LegacyEqExt {
    #[serde(default)]
    bands: Vec<LegacyEqBand>,
    #[serde(default = "default_64")]
    level_cc: u8,
    #[serde(default)]
    flags: u8,
    #[serde(default)]
    low_cut_cc: Option<u8>,
    #[serde(default)]
    high_cut_cc: Option<u8>,
}

#[derive(Deserialize)]
struct LegacyTonexPreset {
    #[serde(default)]
    name: String,
    #[serde(default)]
    capture_path: Option<String>,
    #[serde(default)]
    nam2_capture_path: Option<String>,
    #[serde(default)]
    nam2_name: String,
    #[serde(default)]
    nam1_meta_note: String,
    #[serde(default)]
    nam2_meta_note: String,
    #[serde(default)]
    nam1_loudness_db: Option<f32>,
    #[serde(default)]
    nam2_loudness_db: Option<f32>,
    #[serde(default)]
    cab1_ir_path: Option<String>,
    #[serde(default)]
    cab1_ir_name: String,
    #[serde(default)]
    cab2_ir_path: Option<String>,
    #[serde(default)]
    cab2_ir_name: String,
    #[serde(default)]
    cab1_ir_long: bool,
    #[serde(default)]
    auto_level_nam: Option<bool>,
    #[serde(default)]
    notes: String,
    #[serde(default)]
    color_idx: u8,
    #[serde(default)]
    route_mode: Option<u8>,
    #[serde(default = "default_64")]
    gain: u8,
    #[serde(default = "default_64")]
    bass: u8,
    #[serde(default = "default_64")]
    mid: u8,
    #[serde(default = "default_64")]
    treble: u8,
    #[serde(default = "default_86")]
    volume: u8,
    #[serde(default)]
    split: Option<serde_json::Value>,
    #[serde(default)]
    cab_mics: Option<serde_json::Value>,
    #[serde(default)]
    eq_ext: Option<serde_json::Value>,
    #[serde(default)]
    fx_tone: Option<serde_json::Value>,
    #[serde(default)]
    mtap: Option<serde_json::Value>,
    #[serde(default)]
    tempo: Option<serde_json::Value>,
    #[serde(default)]
    fx: Vec<TonexFxBlock>,
    #[serde(default)]
    chain_order: Vec<u8>,
    #[serde(default)]
    block_lane: Vec<u8>,
}

#[derive(Deserialize)]
struct LegacyTonexPresetsFile {
    #[serde(default)]
    slots: Vec<LegacyTonexPreset>,
    #[serde(default)]
    setlists: Vec<LegacyTonexSetlist>,
    #[serde(default)]
    active_setlist: usize,
}

fn default_64() -> u8 { 64 }
fn default_86() -> u8 { 86 }

#[derive(Deserialize)]
struct LegacyTonexSetlist {
    #[serde(default)]
    name: String,
    #[serde(default)]
    slots: Vec<LegacyTonexPreset>,
}

#[derive(Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
enum LegacyPayload {
    Preset { preset: LegacyTonexPreset },
    Setlist { setlist: LegacyTonexSetlist },
    FullBackup {
        setlists: Vec<LegacyTonexSetlist>,
        #[serde(default)]
        active_setlist: usize,
    },
}

#[derive(Deserialize)]
struct LegacyTonexBundle {
    format: String,
    #[serde(flatten)]
    payload: LegacyPayload,
}

fn legacy_preset_to_slot(lp: LegacyTonexPreset, idx: usize, fw: Option<(u8, u8, u8)>) -> SlotBackup {
    let is_empty = lp.name.trim().is_empty()
        && lp.capture_path.as_deref().is_none_or(|p| p.trim().is_empty())
        && lp.nam2_capture_path.as_deref().is_none_or(|p| p.trim().is_empty())
        && lp.cab1_ir_path.as_deref().is_none_or(|p| p.trim().is_empty())
        && lp.cab2_ir_path.as_deref().is_none_or(|p| p.trim().is_empty())
        && lp.nam2_name.trim().is_empty()
        && lp.cab1_ir_name.trim().is_empty()
        && lp.cab2_ir_name.trim().is_empty();
    let slot_name = if lp.name.trim().is_empty() {
        format!("Preset {}", idx + 1)
    } else {
        lp.name.trim().to_string()
    };
    let mut s = base_slot(idx, &slot_name, lp.color_idx % 8, fw);
    s.empty = is_empty;
    s.notes = lp.notes;
    s.telem.gain = lp.gain;
    s.telem.bass = lp.bass;
    s.telem.mid = lp.mid;
    s.telem.treble = lp.treble;
    s.telem.volume = lp.volume;
    if let Some(rm) = lp.route_mode {
        s.telem.route_mode = rm;
    }
    if let Some(sp) = lp.split.and_then(|v| serde_json::from_value::<TonexSplitCfg>(v).ok()) {
        s.fx.split = sp;
    }
    if let Some(cm) = lp.cab_mics.and_then(|v| serde_json::from_value::<[TonexCabMicCfg; 2]>(v).ok()) {
        s.fx.cab_mics = cm;
    }
    if let Some(eq) = lp.eq_ext.and_then(|v| serde_json::from_value::<LegacyEqExt>(v).ok()) {
        let mut raw = [0u8; 32];
        for (i, b) in eq.bands.iter().take(10).enumerate() {
            raw[i * 3] = b.freq_cc & 0x7F;
            raw[i * 3 + 1] = b.gain_cc & 0x7F;
            raw[i * 3 + 2] = b.q_cc & 0x7F;
        }
        raw[30] = eq.level_cc & 0x7F;
        raw[31] = eq.flags & 0x7F;
        s.fx.eq_ext = Some(raw);
        if let (Some(lo), Some(hi)) = (eq.low_cut_cc, eq.high_cut_cc) {
            s.fx.eq_cuts = Some([lo & 0x7F, hi & 0x7F]);
        }
    }
    if let Some(ft) = lp.fx_tone.and_then(|v| serde_json::from_value::<TonexFxToneCfg>(v).ok()) {
        s.fx.fx_tone = Some(ft);
    }
    if let Some(mt) = lp.mtap.and_then(|v| serde_json::from_value::<TonexMtapCfg>(v).ok()) {
        if !mt.is_empty() {
            s.fx.mtap = Some(mt);
        }
    }
    if let Some(tp) = lp.tempo.and_then(|v| serde_json::from_value::<TonexTempoCfg>(v).ok()) {
        if !tp.is_free() {
            s.fx.tempo = Some(TonexTempoState {
                bpm_x10: 1200,
                cfg: tp,
            });
        }
    }
    for (i, fb) in lp.fx.into_iter().take(FX_NUM_BLOCKS).enumerate() {
        s.fx.blocks[i] = fb;
    }
    if lp.chain_order.len() == FX_NUM_BLOCKS {
        for (i, b) in lp.chain_order.into_iter().enumerate() {
            s.fx.order[i] = b;
        }
    }
    if lp.block_lane.len() == FX_NUM_BLOCKS {
        for (i, l) in lp.block_lane.into_iter().enumerate() {
            s.fx.lanes[i] = l;
        }
    }
    // Restore NAM 1 / NAM 2 / Cab IR 1 / Cab IR 2 names, paths, loudness, and metadata notes.
    if let Some(p) = lp.capture_path.filter(|s| !s.trim().is_empty()) {
        let leaf = file_leaf(&p);
        if !leaf.is_empty() {
            s.asset_names.insert(FX_NAM1, leaf);
        }
        s.asset_paths.insert(FX_NAM1, p);
        s.fx.nam1_ready = true;
    }
    if let Some(p) = lp.nam2_capture_path.filter(|s| !s.trim().is_empty()) {
        let nm = if !lp.nam2_name.trim().is_empty() {
            lp.nam2_name.trim().to_string()
        } else {
            file_leaf(&p)
        };
        if !nm.is_empty() {
            s.asset_names.insert(FX_NAM2, nm);
        }
        s.asset_paths.insert(FX_NAM2, p);
        s.fx.nam2_ready = true;
    } else if !lp.nam2_name.trim().is_empty() {
        s.asset_names.insert(FX_NAM2, lp.nam2_name.trim().to_string());
        s.fx.nam2_ready = true;
    }
    if !lp.nam1_meta_note.trim().is_empty() {
        s.asset_notes.insert(FX_NAM1, lp.nam1_meta_note.trim().to_string());
    }
    if !lp.nam2_meta_note.trim().is_empty() {
        s.asset_notes.insert(FX_NAM2, lp.nam2_meta_note.trim().to_string());
    }
    if let Some(l) = lp.nam1_loudness_db {
        s.nam_loudness_db.insert(FX_NAM1, l);
    }
    if let Some(l) = lp.nam2_loudness_db {
        s.nam_loudness_db.insert(FX_NAM2, l);
    }
    if let Some(p) = lp.cab1_ir_path.filter(|s| !s.trim().is_empty()) {
        let nm = if !lp.cab1_ir_name.trim().is_empty() {
            lp.cab1_ir_name.trim().to_string()
        } else {
            file_leaf(&p)
        };
        if !nm.is_empty() {
            s.asset_names.insert(FX_CAB1, nm);
        }
        s.asset_paths.insert(FX_CAB1, p);
        s.fx.cab1_ir_ready = true;
    } else if !lp.cab1_ir_name.trim().is_empty() {
        s.asset_names.insert(FX_CAB1, lp.cab1_ir_name.trim().to_string());
        s.fx.cab1_ir_ready = true;
    }
    if let Some(p) = lp.cab2_ir_path.filter(|s| !s.trim().is_empty()) {
        let nm = if !lp.cab2_ir_name.trim().is_empty() {
            lp.cab2_ir_name.trim().to_string()
        } else {
            file_leaf(&p)
        };
        if !nm.is_empty() {
            s.asset_names.insert(FX_CAB2, nm);
        }
        s.asset_paths.insert(FX_CAB2, p);
        s.fx.cab2_ir_ready = true;
    } else if !lp.cab2_ir_name.trim().is_empty() {
        s.asset_names.insert(FX_CAB2, lp.cab2_ir_name.trim().to_string());
        s.fx.cab2_ir_ready = true;
    }
    s.auto_level_nam = lp.auto_level_nam;
    s.cab1_ir_long = lp.cab1_ir_long;
    s
}

fn legacy_setlist_to_bank(sl: LegacyTonexSetlist, fw: Option<(u8, u8, u8)>) -> TonexSetlistBank {
    let mut slots: Vec<SlotBackup> = sl
        .slots
        .into_iter()
        .take(NUM_SLOTS)
        .enumerate()
        .map(|(i, p)| legacy_preset_to_slot(p, i, fw))
        .collect();
    while slots.len() < NUM_SLOTS {
        let i = slots.len();
        let mut b = base_slot(i, &format!("Preset {}", i + 1), (i % 8) as u8, fw);
        b.empty = true;
        slots.push(b);
    }
    TonexSetlistBank {
        name: if sl.name.trim().is_empty() {
            "Setlist".into()
        } else {
            sl.name
        },
        slots,
    }
}

pub fn load_legacy_v1_presets(
    path: &Path,
    fw: Option<(u8, u8, u8)>,
) -> Option<(Vec<TonexSetlistBank>, usize)> {
    let text = std::fs::read_to_string(path).ok()?;
    let file: LegacyTonexPresetsFile = serde_json::from_str(&text).ok()?;
    let mut banks: Vec<TonexSetlistBank> = if !file.setlists.is_empty() {
        file.setlists
            .into_iter()
            .map(|sl| legacy_setlist_to_bank(sl, fw))
            .collect()
    } else if !file.slots.is_empty() {
        vec![legacy_setlist_to_bank(
            LegacyTonexSetlist {
                name: "Main Setlist".into(),
                slots: file.slots,
            },
            fw,
        )]
    } else {
        return None;
    };
    if banks.is_empty() {
        return None;
    }
    let active = file.active_setlist.min(banks.len() - 1);
    if !banks.iter().any(|b| b.name.eq_ignore_ascii_case("Showcase")) {
        banks.push(showcase_bank(fw));
    }
    Some((banks, active))
}

pub enum ImportedTonex {
    Preset(SlotBackup),
    Setlist(TonexSetlistBank),
    Backup {
        banks: Vec<TonexSetlistBank>,
        active: usize,
    },
}

pub fn import_file(
    path: &Path,
    data_dir: Option<&Path>,
    fw: Option<(u8, u8, u8)>,
) -> Result<ImportedTonex> {
    let text = std::fs::read_to_string(path)
        .with_context(|| format!("reading {}", path.display()))?;

    // 1. Universal OpenRig bundle (.orpreset / .orsetlist / .orbackup)
    if let Ok(mut bundle) = Bundle::from_json(&text) {
        if let Some(dir) = data_dir {
            let _ = bundle.unpack(&dir.join("imported"));
        }
        return Ok(match bundle.payload {
            Payload::Preset { preset } => ImportedTonex::Preset(chain_to_slot(&preset, 0, fw)),
            Payload::Setlist { setlist } => ImportedTonex::Setlist(setlist_to_bank(&setlist, fw)),
            Payload::Backup { backup } => {
                let banks = backup
                    .setlists
                    .iter()
                    .map(|sl| setlist_to_bank(sl, fw))
                    .collect();
                ImportedTonex::Backup {
                    banks,
                    active: backup.active_setlist,
                }
            }
        });
    }

    // 2. Legacy ToneX One v1.4.x bundle (.txpreset / .txsetlist / .txbackup)
    if let Ok(legacy) = serde_json::from_str::<LegacyTonexBundle>(&text) {
        if legacy.format == "tonex-one-open-bundle" {
            return Ok(match legacy.payload {
                LegacyPayload::Preset { preset } => {
                    ImportedTonex::Preset(legacy_preset_to_slot(preset, 0, fw))
                }
                LegacyPayload::Setlist { setlist } => {
                    let mut slots: Vec<SlotBackup> = setlist
                        .slots
                        .into_iter()
                        .take(NUM_SLOTS)
                        .enumerate()
                        .map(|(i, p)| legacy_preset_to_slot(p, i, fw))
                        .collect();
                    while slots.len() < NUM_SLOTS {
                        let i = slots.len();
                        let mut b = base_slot(i, &format!("Preset {}", i + 1), (i % 8) as u8, fw);
                        b.empty = true;
                        slots.push(b);
                    }
                    ImportedTonex::Setlist(TonexSetlistBank {
                        name: if setlist.name.trim().is_empty() {
                            "Imported Setlist".into()
                        } else {
                            setlist.name
                        },
                        slots,
                    })
                }
                LegacyPayload::FullBackup {
                    setlists,
                    active_setlist,
                } => {
                    let banks = setlists
                        .into_iter()
                        .map(|sl| {
                            let mut slots: Vec<SlotBackup> = sl
                                .slots
                                .into_iter()
                                .take(NUM_SLOTS)
                                .enumerate()
                                .map(|(i, p)| legacy_preset_to_slot(p, i, fw))
                                .collect();
                            while slots.len() < NUM_SLOTS {
                                let i = slots.len();
                                let mut b =
                                    base_slot(i, &format!("Preset {}", i + 1), (i % 8) as u8, fw);
                                b.empty = true;
                                slots.push(b);
                            }
                            TonexSetlistBank {
                                name: if sl.name.trim().is_empty() {
                                    "Setlist".into()
                                } else {
                                    sl.name
                                },
                                slots,
                            }
                        })
                        .collect();
                    ImportedTonex::Backup {
                        banks,
                        active: active_setlist,
                    }
                }
            });
        }
    }

    // 3. Bare openrig-chain JSON
    if let Ok(chain) = Chain::from_json(&text) {
        return Ok(ImportedTonex::Preset(chain_to_slot(&chain, 0, fw)));
    }

    Err(anyhow!(
        "Unrecognized preset or bundle format in {}",
        path.file_name().and_then(|s| s.to_str()).unwrap_or("file")
    ))
}

fn store_path(data_dir: &Path) -> PathBuf {
    data_dir.join("tonex_setlists.json")
}

fn find_legacy_v1_presets(data_dir: &Path) -> Option<PathBuf> {
    let mut candidates = vec![
        data_dir
            .join("drivers")
            .join("tonex-one")
            .join("tonex_presets.json"),
        data_dir.join("tonex-one").join("tonex_presets.json"),
    ];
    if let Some(parent) = data_dir.parent() {
        candidates.push(parent.join("pod-hd-open").join("tonex_presets.json"));
    }
    candidates.into_iter().find(|p| p.is_file())
}

fn banks_have_any_assets(banks: &[TonexSetlistBank]) -> bool {
    banks.iter().any(|b| {
        b.slots
            .iter()
            .any(|s| !s.asset_names.is_empty() || !s.asset_paths.is_empty())
    })
}

pub fn load_banks(data_dir: &Path, fw: Option<(u8, u8, u8)>) -> Option<(Vec<TonexSetlistBank>, usize)> {
    let legacy_path = find_legacy_v1_presets(data_dir);
    let existing = std::fs::read_to_string(store_path(data_dir))
        .ok()
        .and_then(|text| serde_json::from_str::<Backup>(&text).ok())
        .filter(|b| !b.setlists.is_empty());

    match existing {
        None => {
            let path = legacy_path?;
            let (banks, active) = load_legacy_v1_presets(&path, fw)?;
            let _ = save_banks_inner(data_dir, &banks, active, true);
            Some((banks, active))
        }
        Some(backup) => {
            let mut banks: Vec<TonexSetlistBank> = backup
                .setlists
                .iter()
                .map(|sl| setlist_to_bank(sl, fw))
                .collect();
            let mut active = backup.active_setlist.min(banks.len() - 1);
            let migrated = backup
                .settings
                .get("tonex_v1_migrated")
                .and_then(|v| v.as_bool())
                .unwrap_or(false);

            if !migrated {
                if let Some(path) = legacy_path {
                    if let Some((v1_banks, v1_active)) = load_legacy_v1_presets(&path, fw) {
                        if !banks_have_any_assets(&banks)
                            && banks.iter().all(|b| {
                                b.name.eq_ignore_ascii_case("My Pedal")
                                    || b.name.eq_ignore_ascii_case("Showcase")
                            })
                        {
                            banks = v1_banks;
                            active = v1_active.min(banks.len() - 1);
                        } else {
                            // Backfill missing per-slot capture/IR metadata into matching slots and
                            // append any v1 setlists that are not already present.
                            if let Some(v1_main) = v1_banks.get(v1_active) {
                                if let Some(cur) = banks.get_mut(active) {
                                    for (dst, src) in cur.slots.iter_mut().zip(v1_main.slots.iter()) {
                                        for (blk, nm) in &src.asset_names {
                                            dst.asset_names.entry(*blk).or_insert_with(|| nm.clone());
                                        }
                                        for (blk, p) in &src.asset_paths {
                                            dst.asset_paths.entry(*blk).or_insert_with(|| p.clone());
                                        }
                                        for (blk, nt) in &src.asset_notes {
                                            dst.asset_notes.entry(*blk).or_insert_with(|| nt.clone());
                                        }
                                        for (blk, l) in &src.nam_loudness_db {
                                            dst.nam_loudness_db.entry(*blk).or_insert(*l);
                                        }
                                    }
                                }
                            }
                            for vb in v1_banks {
                                if !banks.iter().any(|b| b.name.eq_ignore_ascii_case(&vb.name)) {
                                    banks.push(vb);
                                }
                            }
                        }
                        let _ = save_banks_inner(data_dir, &banks, active, true);
                    }
                }
            }
            Some((banks, active))
        }
    }
}

fn existing_v1_migrated_flag(data_dir: &Path) -> bool {
    std::fs::read_to_string(store_path(data_dir))
        .ok()
        .and_then(|t| serde_json::from_str::<Backup>(&t).ok())
        .and_then(|b| b.settings.get("tonex_v1_migrated").and_then(|v| v.as_bool()))
        .unwrap_or(false)
}

pub fn save_banks(
    data_dir: &Path,
    banks: &[TonexSetlistBank],
    active: usize,
) -> Result<()> {
    let migrated = existing_v1_migrated_flag(data_dir);
    save_banks_inner(data_dir, banks, active, migrated)
}

fn save_banks_inner(
    data_dir: &Path,
    banks: &[TonexSetlistBank],
    active: usize,
    v1_migrated: bool,
) -> Result<()> {
    std::fs::create_dir_all(data_dir)?;
    let setlists: Vec<Setlist> = banks.iter().map(bank_to_setlist).collect();
    let mut settings = serde_json::Map::new();
    if v1_migrated {
        settings.insert("tonex_v1_migrated".into(), serde_json::Value::Bool(true));
    }
    let backup = Backup {
        setlists,
        active_setlist: active.min(banks.len().saturating_sub(1)),
        favorites: Vec::new(),
        settings,
    };
    let json = serde_json::to_string_pretty(&backup)?;
    let target = store_path(data_dir);
    let tmp = target.with_extension("json.tmp");
    std::fs::write(&tmp, json.as_bytes())?;
    let _ = std::fs::rename(&tmp, &target).or_else(|_| {
        let _ = std::fs::remove_file(&target);
        std::fs::rename(&tmp, &target)
    });
    Ok(())
}

pub fn export_preset_file(
    slot: &SlotBackup,
    path: &Path,
) -> Result<usize> {
    let mut bundle = Bundle::new(
        format!("OpenRig {}", env!("CARGO_PKG_VERSION")),
        Payload::Preset {
            preset: slot_to_chain(slot),
        },
    );
    let report = bundle.embed(|p| std::fs::read(p));
    let json = bundle.to_json();
    std::fs::write(path, json.as_bytes())
        .with_context(|| format!("writing {}", path.display()))?;
    Ok(report.files)
}

pub fn export_setlist_file(
    bank: &TonexSetlistBank,
    path: &Path,
) -> Result<usize> {
    let mut bundle = Bundle::new(
        format!("OpenRig {}", env!("CARGO_PKG_VERSION")),
        Payload::Setlist {
            setlist: bank_to_setlist(bank),
        },
    );
    let report = bundle.embed(|p| std::fs::read(p));
    let json = bundle.to_json();
    std::fs::write(path, json.as_bytes())
        .with_context(|| format!("writing {}", path.display()))?;
    Ok(report.files)
}

pub fn export_backup_file(
    banks: &[TonexSetlistBank],
    active: usize,
    path: &Path,
) -> Result<usize> {
    let setlists: Vec<Setlist> = banks.iter().map(bank_to_setlist).collect();
    let mut bundle = Bundle::new(
        format!("OpenRig {}", env!("CARGO_PKG_VERSION")),
        Payload::Backup {
            backup: Backup {
                setlists,
                active_setlist: active,
                favorites: Vec::new(),
                settings: Default::default(),
            },
        },
    );
    let report = bundle.embed(|p| std::fs::read(p));
    let json = bundle.to_json();
    std::fs::write(path, json.as_bytes())
        .with_context(|| format!("writing {}", path.display()))?;
    Ok(report.files)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn per_slot_nam_and_ir_assets_round_trip_through_tonex_setlists() {
        let dir = std::env::temp_dir().join(format!(
            "openrig_tonex_setlists_rt_{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        let mut bank = showcase_bank(Some((1, 3, 57)));
        bank.name = "Main Setlist".into();
        bank.slots[0].fx.blocks[FX_NAM1].model = 0;
        bank.slots[0].fx.nam1_ready = true;
        bank.slots[0].asset_names.insert(FX_NAM1, "90s Dual CLN V30.nam".into());
        bank.slots[0].asset_paths.insert(FX_NAM1, "C:\\caps\\90s Dual CLN V30.nam".into());
        bank.slots[0].asset_notes.insert(FX_NAM1, "Loudness -28.5 dB · Auto-Match +9.0 dB".into());
        bank.slots[0].nam_loudness_db.insert(FX_NAM1, -28.5);
        bank.slots[0].fx.blocks[FX_NAM2].model = 0;
        bank.slots[0].fx.nam2_ready = true;
        bank.slots[0].asset_names.insert(FX_NAM2, "SOLDANO CLEAN".into());
        bank.slots[1].fx.blocks[FX_NAM1].model = 0;
        bank.slots[1].fx.nam1_ready = true;
        bank.slots[1].asset_names.insert(FX_NAM1, "MESA RHYTHM.nam".into());

        save_banks(&dir, &[bank], 0).unwrap();
        let (loaded, active) = load_banks(&dir, Some((1, 3, 57))).unwrap();
        assert_eq!(active, 0);
        assert_eq!(
            loaded[0].slots[0].asset_names.get(&FX_NAM1).map(String::as_str),
            Some("90s Dual CLN V30.nam")
        );
        assert_eq!(
            loaded[0].slots[0].asset_paths.get(&FX_NAM1).map(String::as_str),
            Some("C:\\caps\\90s Dual CLN V30.nam")
        );
        assert_eq!(
            loaded[0].slots[0].asset_notes.get(&FX_NAM1).map(String::as_str),
            Some("Loudness -28.5 dB · Auto-Match +9.0 dB")
        );
        assert_eq!(
            loaded[0].slots[0].asset_names.get(&FX_NAM2).map(String::as_str),
            Some("SOLDANO CLEAN")
        );
        assert_eq!(
            loaded[0].slots[1].asset_names.get(&FX_NAM1).map(String::as_str),
            Some("MESA RHYTHM.nam")
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn migrates_legacy_v1_tonex_presets_even_when_default_v2_file_exists() {
        let dir = std::env::temp_dir().join(format!(
            "openrig_tonex_v1_mig_{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("tonex-one")).unwrap();

        // Simulate an earlier v2 run that saved empty "My Pedal" + "Showcase".
        let mut my_pedal = showcase_bank(Some((1, 3, 57)));
        my_pedal.name = "My Pedal".into();
        save_banks(&dir, &[my_pedal, showcase_bank(Some((1, 3, 57)))], 0).unwrap();

        // Simulate v1.4.90 tonex_presets.json sitting next door.
        let v1_json = r#"{
            "active_setlist": 0,
            "setlists": [
                {
                    "name": "Main Setlist",
                    "slots": [
                        {
                            "name": "Clean",
                            "capture_path": "C:\\caps\\90s Dual CLN V30.nam",
                            "nam2_capture_path": "C:\\caps\\SOLDANO CLEAN.nam",
                            "nam2_name": "SOLDANO CLEAN",
                            "nam1_meta_note": "Loudness -28.5 dB · Auto-Match +9.0 dB",
                            "nam2_meta_note": "Loudness -20.3 dB · Auto-Match +2.3 dB",
                            "nam1_loudness_db": -28.5,
                            "nam2_loudness_db": -20.3
                        },
                        {
                            "name": "",
                            "capture_path": null
                        }
                    ]
                }
            ]
        }"#;
        std::fs::write(dir.join("tonex-one").join("tonex_presets.json"), v1_json).unwrap();

        let (banks, active) = load_banks(&dir, Some((1, 3, 57))).unwrap();
        assert_eq!(active, 0);
        assert_eq!(banks[0].name, "Main Setlist");
        assert_eq!(banks[0].slots[0].name, "Clean");
        assert!(!banks[0].slots[0].empty);
        assert!(banks[0].slots[1].empty);
        assert_eq!(
            banks[0].slots[0].asset_names.get(&FX_NAM1).map(String::as_str),
            Some("90s Dual CLN V30.nam")
        );
        assert_eq!(
            banks[0].slots[0].asset_names.get(&FX_NAM2).map(String::as_str),
            Some("SOLDANO CLEAN")
        );
        assert_eq!(
            banks[0].slots[0].asset_notes.get(&FX_NAM1).map(String::as_str),
            Some("Loudness -28.5 dB · Auto-Match +9.0 dB")
        );
        assert!(banks.iter().any(|b| b.name == "Showcase"));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
