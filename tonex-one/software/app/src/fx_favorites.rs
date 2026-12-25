//! Built-in curated studio FX presets + user-saved per-block favorites for ToneX One.
//! User favorites persist in `pod_store::data_dir()/tonex_fx_favorites.json`.

use pod_midi::tonex::{
    DELAY_TWIN,     FX_CAB1, FX_CAB2, FX_COMP, FX_DELAY, FX_DRIVE, FX_EQ, FX_FILTER, FX_DRIVE2, FX_FEEDBACK, FX_FREEZE, FX_GATE, FX_MOD,
    FX_MOD2, FX_NAM1, FX_NAM2, FX_PITCH, FX_REVERB,
};
use serde::{Deserialize, Serialize};
use std::path::PathBuf;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FxPresetEntry {
    pub block: usize,
    pub name: String,
    pub model: u8,
    pub p: [u8; 4],
    /// Settings beyond the knobs (#102). `None` in favourites saved before v1.5.16: those set
    /// type and knobs only, as they always did.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub extras: Option<crate::tonex::BlockExtras>,
}

pub struct FactoryFxPreset {
    pub name: &'static str,
    pub model: u8,
    pub p: [u8; 4],
}

pub fn factory_presets(block: usize) -> &'static [FactoryFxPreset] {
    match block {
        FX_GATE => &[
            FactoryFxPreset { name: "Sentry/Zuul Tight Expander", model: 2, p: [58, 92, 24, 18] },
            FactoryFxPreset { name: "Smooth Natural Expander",    model: 2, p: [46, 48, 64, 52] },
            FactoryFxPreset { name: "Tight Djent Chug",           model: 1, p: [62, 18, 12,  0] },
            FactoryFxPreset { name: "Classic Rock Gate",          model: 0, p: [42, 34, 24,  0] },
            FactoryFxPreset { name: "Gentle Clean Damp",          model: 0, p: [28, 52, 36, 32] },
        ],
        FX_COMP => &[
            FactoryFxPreset { name: "Nashville Chicken Pickin'", model: 2, p: [80, 52,  0, 64] },
            FactoryFxPreset { name: "Gilmour Lead Sustain",      model: 3, p: [96, 82, 20, 64] },
            FactoryFxPreset { name: "Funk Parallel Squash",      model: 4, p: [90, 45, 72, 64] },
            FactoryFxPreset { name: "Always-On Smooth Opto",     model: 0, p: [52, 48, 20, 64] },
            FactoryFxPreset { name: "CS-3 Country Tick",         model: 5, p: [72, 20, 76, 64] },
            FactoryFxPreset { name: "Cali76 Punch",              model: 6, p: [64, 30, 40, 64] },
            FactoryFxPreset { name: "All-Buttons Crush",         model: 6, p: [84, 127, 30, 64] },
            FactoryFxPreset { name: "Orange Squeezer Jangle",    model: 7, p: [72, 80, 0, 64] },
            FactoryFxPreset { name: "Studio VCA Leveller",       model: 1, p: [62, 52, 84, 64] },
            FactoryFxPreset { name: "Endless Lead Limiter",      model: 1, p: [92, 127, 30, 64] },
        ],
        FX_PITCH => &[
            FactoryFxPreset { name: "Thick Sub Bass (-1 Oct)", model: 0, p: [86, 110, 76, 52] },
            FactoryFxPreset { name: "12-String Shimmer (+1)",  model: 1, p: [62, 112, 98, 44] },
            FactoryFxPreset { name: "Cathedral Organ (-1/+1)", model: 2, p: [80,  76, 98, 86] },
            FactoryFxPreset { name: "80s Eventide Doubler",    model: 3, p: [34,  76, 64, 96] },
            FactoryFxPreset { name: "Drop Eb (-1 Semi)",        model: 5, p: [11, 32, 108, 127] },
            FactoryFxPreset { name: "Drop D Standard (-2 Semi)",model: 5, p: [21, 36, 108, 127] },
            FactoryFxPreset { name: "Drop C# (-3 Semi)",        model: 5, p: [32, 42, 104, 127] },
            FactoryFxPreset { name: "Drop C (-4 Semi)",         model: 5, p: [42, 48, 100, 127] },
            FactoryFxPreset { name: "5th Harmony (+7 Semi)",    model: 4, p: [101, 64, 92, 48] },
            FactoryFxPreset { name: "Glide: Octave Rise",       model: 7, p: [95, 34, 49, 127] },
            FactoryFxPreset { name: "Glide: Fifth Bend Up",     model: 7, p: [81, 52, 52, 127] },
            FactoryFxPreset { name: "Glide: Octave Dive",       model: 7, p: [32, 70, 24, 127] },
        ],
        FX_FILTER => &[
            FactoryFxPreset { name: "70s Funk Auto-Wah",       model: 0, p: [74, 84, 68, 112] },
            FactoryFxPreset { name: "Deep Funk Down-Wah",      model: 1, p: [78, 86, 64, 114] },
            FactoryFxPreset { name: "Cocked CryBaby Mid-Boost",model: 2, p: [62, 76, 58, 102] },
            FactoryFxPreset { name: "Q-Tron Quack Bandpass",   model: 3, p: [72, 92, 72, 118] },
            FactoryFxPreset { name: "Space LFO Filter Sweep",  model: 4, p: [26, 78, 76, 104] },
        ],
        FX_DRIVE => &[
            FactoryFxPreset { name: "Tight Metal TS808 Boost", model: 0, p: [14, 78, 96,  0] },
            FactoryFxPreset { name: "Blues TS808 Grit",        model: 0, p: [68, 64, 74, 14] },
            FactoryFxPreset { name: "Transparent Klon Edge",   model: 1, p: [36, 72, 86, 28] },
            FactoryFxPreset { name: "Classic ProCo RAT",       model: 2, p: [72, 58, 76,  0] },
            FactoryFxPreset { name: "Singing Big Muff Fuzz",   model: 3, p: [88, 62, 74,  0] },
            FactoryFxPreset { name: "Open Bluesbreaker",       model: 4, p: [48, 74, 82, 18] },
            FactoryFxPreset { name: "Classic Treble Boost",    model: 5, p: [64, 82, 92,  0] },
        ],
        FX_NAM1 | FX_NAM2 => &[
            FactoryFxPreset { name: "Fender '65 Twin Clean",      model: 1,  p: [34, 48, 68, 64] },
            FactoryFxPreset { name: "Fender '59 Bassman Blues",  model: 2,  p: [58, 72, 64, 64] },
            FactoryFxPreset { name: "Vox AC30 Chime Crunch",     model: 5,  p: [62, 74, 70, 64] },
            FactoryFxPreset { name: "Marshall Plexi Classic Rock",model: 6, p: [74, 82, 68, 64] },
            FactoryFxPreset { name: "Marshall JCM800 80s Lead",  model: 7,  p: [80, 68, 68, 64] },
            FactoryFxPreset { name: "Mesa Dual Rectifier Metal", model: 9,  p: [82, 62, 66, 64] },
            FactoryFxPreset { name: "Peavey 5150 Tight Djent",   model: 11, p: [78, 56, 72, 64] },
            FactoryFxPreset { name: "Soldano SLO-100 Singing",   model: 12, p: [84, 64, 68, 64] },
            FactoryFxPreset { name: "Ampeg SVT Classic Bass",    model: 15, p: [54, 72, 60, 66] },
        ],
        FX_EQ => &[
            FactoryFxPreset { name: "Flat Reference",     model: 0, p: [64, 64, 64, 64] },
            FactoryFxPreset { name: "Modern Metal Scoop", model: 1, p: [78, 38, 82, 78] },
            FactoryFxPreset { name: "Lead Mid-Cut Boost", model: 2, p: [58, 86, 70, 74] },
            FactoryFxPreset { name: "Studio Sparkle",     model: 3, p: [60, 62, 84, 88] },
        ],
        FX_MOD => &[
            FactoryFxPreset { name: "Lush 80s Tri-Chorus",    model: 1, p: [22, 62, 58, 36] },
            FactoryFxPreset { name: "Clean Jazz Chorus",      model: 0, p: [26, 48, 46, 18] },
            FactoryFxPreset { name: "Classic Electric Flanger",model: 2, p: [18, 68, 60, 72] },
            FactoryFxPreset { name: "70s Jet Flanger",        model: 3, p: [14, 82, 76, 86] },
            FactoryFxPreset { name: "Lo-Fi Pitch Vibrato",    model: 4, p: [46, 52, 118, 0] },
        ],
        FX_MOD2 => &[
            FactoryFxPreset { name: "Script Phase 90",       model: 0, p: [28, 74, 66, 58] },
            FactoryFxPreset { name: "Deep 8-Stage Swirl",    model: 1, p: [20, 84, 72, 76] },
            FactoryFxPreset { name: "Psychedelic Uni-Vibe",  model: 2, p: [36, 80, 74, 52] },
            FactoryFxPreset { name: "Twin Optical Tremolo",  model: 3, p: [44, 74, 86, 12] },
            FactoryFxPreset { name: "Brownface Harmonic Trem",model: 4, p: [38, 80, 92, 64] },
            FactoryFxPreset { name: "Slow Leslie Swirl",     model: 5, p: [18, 66, 84, 70] },
            FactoryFxPreset { name: "Fast Leslie Rotary",    model: 5, p: [84, 78, 88, 80] },
        ],
        FX_DELAY => &[
            FactoryFxPreset { name: "Warm Tape Echo",          model: 0, p: [96, 54, 42, 48] },
            FactoryFxPreset { name: "Dotted-8th Ping-Pong",    model: 1, p: [92, 58, 48, 74] },
            FactoryFxPreset { name: "Crisp Lead Digital",     model: 2, p: [88, 42, 34, 96] },
            FactoryFxPreset { name: "Dark Analog BBD",        model: 3, p: [76, 52, 44, 34] },
            FactoryFxPreset { name: "Ambient Modulated Echo", model: 4, p: [108, 68, 52, 72] },
            FactoryFxPreset { name: "Rockabilly Slapback",    model: 5, p: [64, 18, 54, 62] },
            FactoryFxPreset { name: "Backwards Swell",        model: 7, p: [74, 30, 70, 90] },
            FactoryFxPreset { name: "Long Reverse Wash",      model: 7, p: [127, 55, 80, 70] },
            FactoryFxPreset { name: "Blooming Lead",          model: DELAY_TWIN, p: [52, 64, 58, 48] },
        ],
        FX_REVERB => &[
            FactoryFxPreset { name: "Lush Concert Hall",        model: 0, p: [74, 48, 42, 98] },
            FactoryFxPreset { name: "Studio Gold Plate",        model: 1, p: [64, 34, 38, 90] },
            FactoryFxPreset { name: "Surf Drip Spring",         model: 2, p: [70, 38, 52, 72] },
            FactoryFxPreset { name: "Intimate Studio Room",     model: 3, p: [46, 56, 32, 76] },
            FactoryFxPreset { name: "Angelic Ambient Shimmer",  model: 4, p: [98, 36, 58, 86] },
            FactoryFxPreset { name: "Vocal Studio Plate",       model: 5, p: [64, 40, 44, 100] },
            FactoryFxPreset { name: "Short Bright Plate",       model: 5, p: [36, 18, 40, 110] },
            FactoryFxPreset { name: "Endless Cloud",            model: 6, p: [90, 50, 60, 127] },
            FactoryFxPreset { name: "Frozen Cloud Pad",         model: 6, p: [127, 40, 74, 127] },
            FactoryFxPreset { name: "Heavenly Shimmer Plate",   model: 7, p: [100, 36, 52, 84] },
            FactoryFxPreset { name: "Shimmer Swell",            model: 7, p: [127, 30, 60, 104] },
        ],
        FX_CAB1 | FX_CAB2 => &[
            FactoryFxPreset { name: "Mesa Boogie 4x12 (Celestion V30)",        model: 1,  p: [42, 92, 64, 0] },
            FactoryFxPreset { name: "Marshall 1960A 4x12 (Greenback G12M)",    model: 2,  p: [38, 86, 64, 0] },
            FactoryFxPreset { name: "Marshall 1960B 4x12 (Celestion G12T-75)", model: 3,  p: [40, 96, 64, 0] },
            FactoryFxPreset { name: "Orange PPC412 4x12 (Dark V30)",           model: 5,  p: [36, 80, 66, 0] },
            FactoryFxPreset { name: "Fender '65 Twin 2x12 (Jensen C12K)",      model: 8,  p: [28, 108, 64, 0] },
            FactoryFxPreset { name: "Vox AC30 2x12 (Celestion Alnico Blue)",   model: 9,  p: [32, 100, 64, 0] },
            FactoryFxPreset { name: "Ampeg SVT-810E 8x10 Fridge (Bass)",       model: 15, p: [12, 82, 66, 0] },
        ],
        FX_DRIVE2 => &[
            FactoryFxPreset { name: "RC Booster: Clean Lift",            model: 0, p: [40, 64, 64, 64] },
            FactoryFxPreset { name: "RC Booster: Bright Lead Push",      model: 0, p: [96, 84, 58, 56] },
            FactoryFxPreset { name: "Fuzz Face Ge: Hendrix Smooth",      model: 1, p: [110, 64, 60, 127] },
            FactoryFxPreset { name: "Fuzz Face Ge: Cleaned Up (Vol 7)",  model: 1, p: [120, 64, 72, 70] },
            FactoryFxPreset { name: "Fuzz Face Si: Gilmour Lead",        model: 2, p: [100, 70, 56, 127] },
            FactoryFxPreset { name: "Fuzz Face Si: Starved Sputter",     model: 2, p: [127, 12, 64, 127] },
        ],
        FX_FEEDBACK => &[
            FactoryFxPreset { name: "Cranked Stack Howl (Auto)",         model: 0, p: [96, 64, 90, 30] },
            FactoryFxPreset { name: "Octave Scream Lead (Auto)",         model: 1, p: [90, 50, 100, 40] },
            FactoryFxPreset { name: "Slow Bloom, Ambient Swell",         model: 0, p: [80, 110, 120, 70] },
            FactoryFxPreset { name: "Fifth Harmonic Sustainer",          model: 2, p: [84, 40, 110, 20] },
            FactoryFxPreset { name: "On-Demand Feedback (Hold)",         model: 4, p: [100, 10, 127, 25] },
            FactoryFxPreset { name: "Two-Octave Whistle (Hold)",         model: 7, p: [70, 20, 127, 50] },
        ],
        FX_FREEZE => &[
            FactoryFxPreset { name: "Ambient Organ Pad (Latch)", model: 0, p: [96, 42, 72, 74] },
            FactoryFxPreset { name: "Instant Chord Hold (Latch)", model: 0, p: [92, 14, 48, 96] },
            FactoryFxPreset { name: "Momentary Sustain Swell",   model: 1, p: [100, 32, 60, 82] },
        ],
        _ => &[],
    }
}

pub struct FxFavorites {
    path: PathBuf,
    pub items: Vec<FxPresetEntry>,
}

impl FxFavorites {
    pub fn load() -> Self {
        let path = pod_store::data_dir().join("tonex_fx_favorites.json");
        // An unreadable file is set aside (shown in the banner at start-up), never saved over.
        let items = openrig_core::store::read_json_or_set_aside::<Vec<FxPresetEntry>>(&path).ok().flatten().unwrap_or_default();
        Self { path, items }
    }

    fn save(&self) {
        if let Ok(json) = serde_json::to_string_pretty(&self.items) {
            let _ = pod_store::write_atomic(&self.path, json.as_bytes());
        }
    }

    pub fn add(&mut self, block: usize, name: String, model: u8, p: [u8; 4], extras: Option<crate::tonex::BlockExtras>) {
        let trimmed = name.trim();
        if trimmed.is_empty() {
            return;
        }
        self.items.retain(|e| !(e.block == block && e.name.eq_ignore_ascii_case(trimmed)));
        self.items.push(FxPresetEntry {
            block,
            name: trimmed.chars().take(32).collect(),
            model: model & 0x7F,
            p,
            extras,
        });
        self.save();
    }

    pub fn remove(&mut self, block: usize, name: &str) {
        let before = self.items.len();
        self.items.retain(|e| !(e.block == block && e.name == name));
        if self.items.len() != before {
            self.save();
        }
    }
}
