//! The neutral, versioned `"openrig-chain"` preset format.
//!
//! A chain is an ordered list of blocks, each a catalogue model with four 0..127 knobs, a lane
//! (for the two-path split) and its own settings. Every OpenRig app reads and writes it; device
//! specifics travel in namespaced `ext` objects that other apps carry along untouched.

use crate::block::{EqCut, EqExtCfg, Family, ToneCfg};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

pub const FORMAT: &str = "openrig-chain";
pub const VERSION: u32 = 1;

/// Where a block sits when the split is on (ignored in serial mode).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Lane {
    /// Shared chain before the split.
    #[default]
    Pre,
    /// Path A (top).
    A,
    /// Path B (bottom).
    B,
    /// Shared chain after the merge.
    Post,
}

/// Two-path split / merge (firmware `split_cfg_t`, same 0..127 codes).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct SplitCfg {
    pub enabled: bool,
    /// false = Y-split (full signal to both), true = crossover (lows → A, highs → B).
    pub crossover: bool,
    /// 0..127 → 80 .. 4000 Hz.
    pub xover_cc: u8,
    /// 0..127 path levels (96 = 0 dB, 127 = +2.4 dB, 0 = muted).
    pub level_a: u8,
    pub level_b: u8,
    /// 0 = hard left, 64 = centre, 127 = hard right.
    pub pan_a: u8,
    pub pan_b: u8,
    /// Path B polarity inverted.
    pub invert_b: bool,
    /// 0 = 100 % A, 64 = A + B, 127 = 100 % B.
    pub blend_cc: u8,
}

impl Default for SplitCfg {
    /// Firmware `init_default_split`.
    fn default() -> Self {
        Self {
            enabled: false,
            crossover: false,
            xover_cc: 44,
            level_a: 96,
            level_b: 96,
            pan_a: 64,
            pan_b: 64,
            invert_b: false,
            blend_cc: 64,
        }
    }
}

/// A file a block plays (a NAM capture, an impulse response). Bundles embed the file; a chain on
/// disk refers to it by content hash and keeps the original name for the UI.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct AssetRef {
    /// "nam", "ir", "ir2"
    pub role: String,
    /// Display name (original file name without extension).
    pub name: String,
    /// Lowercase hex SHA-256 of the file's bytes.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub sha256: String,
    /// Where the file was loaded from on this machine (not portable; bundles drop it).
    #[serde(skip_serializing_if = "String::is_empty")]
    pub path: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ChainBlock {
    /// Unique within the chain; stays the same across edits so the engine keeps the block's state.
    pub uid: u32,
    /// Catalogue model id (`"drive.sd1"`).
    pub model: String,
    #[serde(default = "yes")]
    pub enabled: bool,
    pub p: [u8; 4],
    #[serde(default)]
    pub lane: Lane,
    /// Delay / Reverb wet cuts, Kill Dry, Gate sidechain, EQ cut slopes.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tone: Option<ToneCfg>,
    /// Multi-band EQ bands (EQ models with the band panel).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub eq: Option<EqExtCfg>,
    /// EQ Low / High Cut.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub eq_cut: Option<EqCut>,
    /// 4-Tap Delay per-tap times, feedback shares, pans and levels (`None` = the original taps).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mtap: Option<crate::dsp::delay::MtapUnit>,
    /// Twin Echo Mod Rate, Saturation and Spacing (`None` = its defaults).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub twin: Option<crate::dsp::twin::TwinCfg>,
    /// Tempo sync of the model's tempo knob: a note value id (`"1/8d"`), `None` = free.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sync: Option<String>,
    /// Built-in cab microphones / dual-IR mix (`None` = the model's default setup).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cab_mic: Option<crate::dsp::cab::CabMic>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub assets: Vec<AssetRef>,
    /// Namespaced device / app extensions (`{"tonex": {...}}`), carried along untouched.
    #[serde(default, skip_serializing_if = "Map::is_empty")]
    pub ext: Map<String, Value>,
}

fn yes() -> bool {
    true
}

impl ChainBlock {
    pub fn new(uid: u32, model: impl Into<String>, p: [u8; 4]) -> Self {
        Self {
            uid,
            model: model.into(),
            enabled: true,
            p,
            lane: Lane::Pre,
            tone: None,
            eq: None,
            eq_cut: None,
            mtap: None,
            twin: None,
            sync: None,
            cab_mic: None,
            assets: Vec::new(),
            ext: Map::new(),
        }
    }

    /// The family from the model id's prefix (`"drive.sd1"` → Drive).
    pub fn family(&self) -> Option<Family> {
        Family::from_key(self.model.split('.').next()?)
    }

    pub fn asset(&self, role: &str) -> Option<&AssetRef> {
        self.assets.iter().find(|a| a.role == role)
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Chain {
    #[serde(default = "format_name")]
    pub format: String,
    #[serde(default = "version")]
    pub version: u32,
    #[serde(default)]
    pub name: String,
    /// Optional player notes for this preset (song, capo, pickup, stage cues).
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub notes: String,
    pub blocks: Vec<ChainBlock>,
    #[serde(default)]
    pub split: SplitCfg,
    /// Preset volume 0..127 (64 = unity; the pedal's master volume curve, 127 = +6 dB).
    #[serde(default = "unity")]
    pub volume: u8,
    /// Tempo for tempo-synced knobs, if the preset stores one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bpm: Option<f32>,
    #[serde(default, skip_serializing_if = "Map::is_empty")]
    pub ext: Map<String, Value>,
}

fn format_name() -> String {
    FORMAT.into()
}
fn version() -> u32 {
    VERSION
}
fn unity() -> u8 {
    64
}

impl Default for Chain {
    fn default() -> Self {
        Self {
            format: FORMAT.into(),
            version: VERSION,
            name: String::new(),
            notes: String::new(),
            blocks: Vec::new(),
            split: SplitCfg::default(),
            volume: 64,
            bpm: None,
            ext: Map::new(),
        }
    }
}

impl Chain {
    pub fn to_json(&self) -> String {
        serde_json::to_string_pretty(self).expect("chain serialises")
    }

    /// Parses a chain; rejects other formats and versions newer than this build understands.
    pub fn from_json(s: &str) -> Result<Self, String> {
        let c: Chain = serde_json::from_str(s).map_err(|e| e.to_string())?;
        if c.format != FORMAT {
            return Err(format!("not an openrig chain (format \"{}\")", c.format));
        }
        if c.version > VERSION {
            return Err(format!("made by a newer OpenRig (chain version {})", c.version));
        }
        Ok(c)
    }

    pub fn block(&self, uid: u32) -> Option<&ChainBlock> {
        self.blocks.iter().find(|b| b.uid == uid)
    }

    pub fn block_mut(&mut self, uid: u32) -> Option<&mut ChainBlock> {
        self.blocks.iter_mut().find(|b| b.uid == uid)
    }

    /// A uid no block uses yet.
    pub fn next_uid(&self) -> u32 {
        self.blocks.iter().map(|b| b.uid).max().map_or(1, |m| m + 1)
    }

    /// Blocks in processing order: all of them in serial mode; PRE, A, B, POST with the split.
    pub fn processing_order(&self) -> Vec<&ChainBlock> {
        if !self.split.enabled {
            return self.blocks.iter().collect();
        }
        let mut v = Vec::with_capacity(self.blocks.len());
        for lane in [Lane::Pre, Lane::A, Lane::B, Lane::Post] {
            v.extend(self.blocks.iter().filter(|b| b.lane == lane));
        }
        v
    }

    /// Firmware `volume_before_time_fx`: the preset volume can be applied just before the first
    /// Delay / Reverb when every enabled block from there on is level-independent, so tails keep
    /// the volume of the preset that made them across a switch.
    pub fn volume_before_time_fx(&self) -> bool {
        let mut seen_time = false;
        for b in self.processing_order() {
            let Some(f) = b.family() else { continue };
            if f.is_time() {
                seen_time = true;
            } else if seen_time && b.enabled && !f.is_linear() {
                return false;
            }
        }
        seen_time
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trip_and_unknown_fields() {
        let mut c = Chain { name: "Test".into(), ..Chain::default() };
        let mut b = ChainBlock::new(1, "drive.sd1", [10, 20, 30, 40]);
        b.ext.insert("tonex".into(), serde_json::json!({"slot": 2}));
        c.blocks.push(b);
        c.blocks.push(ChainBlock::new(2, "delay.tape", [1, 2, 3, 4]));
        let j = c.to_json();
        let back = Chain::from_json(&j).unwrap();
        assert_eq!(back, c);
        assert_eq!(back.blocks[0].family(), Some(Family::Drive));
        assert!(Chain::from_json(r#"{"format":"x","blocks":[]}"#).is_err());
        assert!(Chain::from_json(r#"{"format":"openrig-chain","version":99,"blocks":[]}"#).is_err());
    }

    #[test]
    fn volume_before_time_rule() {
        let mut c = Chain::default();
        c.blocks.push(ChainBlock::new(1, "drive.ts808", [0; 4]));
        c.blocks.push(ChainBlock::new(2, "delay.tape", [0; 4]));
        c.blocks.push(ChainBlock::new(3, "eq.three_band", [0; 4]));
        assert!(c.volume_before_time_fx());
        c.blocks.push(ChainBlock::new(4, "comp.opto", [0; 4]));
        assert!(!c.volume_before_time_fx());
        c.blocks[3].enabled = false;
        assert!(c.volume_before_time_fx());
    }
}
