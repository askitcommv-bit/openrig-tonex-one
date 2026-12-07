//! Mappings: which controller control does what. Saved as JSON per controller.
//! Retains serde compatibility with shared controller mapping files.

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Control {
    Note { channel: u8, note: u8 },
    Cc { channel: u8, cc: u8 },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum Target {
    // Legacy POD variants kept for 100% JSON compatibility when loading existing controller maps
    Param { block: usize, param: u16, min: f32, max: f32 },
    ToggleBlock { block: usize },
    LoadPreset { set_list: u32, preset: u32 },
    NextPreset,
    PreviousPreset,
    NextSetList,
    PreviousSetList,
    SaveToPod,
    Undo,
    Redo,
    ToggleTuningLock,
    Tuning { name: String, strings: [i8; 6] },
    VariaxModel { model: u8 },

    // ToneX One targets
    TonexPreset { slot: u8 },
    TonexBypass,
    TonexTuner,
    TonexTrails,
    TonexToggleBlock { block: usize },
    TonexSave,
    TonexStompMode { mode: u8 },
    TonexAbCompare,
    TonexTapTempo,
    TonexSplitToggle,
    TonexSplitBlend,
    TonexFreezeTrigger,
    TonexDelayKillDry,
    TonexDiRec,
    TonexDiPlay,
    TonexParam { cc: u8 },
    TonexFxParam { block: usize, pidx: usize },
    TonexTogglePanel { panel: String },
    /// Looper loop `index` (0..2): select it and tap the stomp on it (record, play, mute, play).
    /// Index 3 in all four looper targets = every loop at once (tap: stop all / start all).
    TonexLoopTap { index: u8 },
    TonexLoopStop { index: u8 },
    TonexLoopClear { index: u8 },
    /// Looper loop `index`'s playback level (continuous).
    TonexLoopLevel { index: u8 },
    /// Looper loop `index`'s Bass / Mid / Treble (`band` 0 / 1 / 2, continuous, firmware v1.3.41+).
    TonexLoopTone { index: u8, band: u8 },
    /// The pedal's auto-save of edits made on it, on/off.
    TonexAutosave,
}

impl Target {
    /// A ToneX One function. The other variants belong to OpenRig for POD HD Pro, which shares the
    /// controller mapping files: this app keeps them in the file but doesn't show or run them.
    pub fn is_tonex(&self) -> bool {
        matches!(
            self,
            Target::TonexPreset { .. }
                | Target::TonexBypass
                | Target::TonexTuner
                | Target::TonexTrails
                | Target::TonexToggleBlock { .. }
                | Target::TonexSave
                | Target::TonexStompMode { .. }
                | Target::TonexAbCompare
                | Target::TonexTapTempo
                | Target::TonexSplitToggle
                | Target::TonexSplitBlend
                | Target::TonexFreezeTrigger
                | Target::TonexDelayKillDry
                | Target::TonexDiRec
                | Target::TonexDiPlay
                | Target::TonexParam { .. }
                | Target::TonexFxParam { .. }
                | Target::TonexTogglePanel { .. }
                | Target::TonexLoopTap { .. }
                | Target::TonexLoopStop { .. }
                | Target::TonexLoopClear { .. }
                | Target::TonexLoopLevel { .. }
                | Target::TonexLoopTone { .. }
                | Target::TonexAutosave
        )
    }

    pub fn is_key_mappable(&self) -> bool {
        !matches!(
            self,
            Target::Param { .. }
                | Target::TonexParam { .. }
                | Target::TonexFxParam { .. }
                | Target::TonexSplitBlend
                | Target::TonexLoopLevel { .. }
                | Target::TonexLoopTone { .. }
        )
    }

    pub fn label(&self) -> String {
        match self {
            Target::TonexPreset { slot } => format!("ToneX slot {}", slot + 1),
            Target::TonexBypass => "ToneX bypass on/off".into(),
            Target::TonexTuner => "ToneX tuner on/off".into(),
            Target::TonexTrails => "ToneX trails on/off".into(),
            Target::TonexToggleBlock { block } => {
                let nm = match *block {
                    crate::tonex::FX_GATE => "Noise Gate",
                    crate::tonex::FX_COMP => "Compressor",
                    crate::tonex::FX_DRIVE => "Overdrive",
                    crate::tonex::FX_NAM1 => "Amp / NAM 1",
                    crate::tonex::FX_NAM2 => "Amp / NAM 2",
                    crate::tonex::FX_EQ => "Tone Stack EQ",
                    crate::tonex::FX_MOD => "Modulation 1",
                    crate::tonex::FX_DELAY => "Stereo Delay",
                    crate::tonex::FX_REVERB => "Stereo Reverb",
                    crate::tonex::FX_PITCH => "Pitch / Octave",
                    crate::tonex::FX_FILTER => "Filter / Wah",
                    crate::tonex::FX_MOD2 => "Modulation 2",
                    crate::tonex::FX_CAB1 => "Cabinet & Mics 1",
                    crate::tonex::FX_CAB2 => "Cabinet & Mics 2",
                    _ => "FX Block",
                };
                format!("ToneX {nm} on/off")
            }
            Target::TonexSave => "ToneX save preset".into(),
            Target::TonexStompMode { mode } => {
                let nm = match *mode {
                    0 => "A/B Dual",
                    1 => "Stomp Bypass",
                    2 => "Extended Cycle",
                    3 => "Looper",
                    _ => "Pedalboard",
                };
                format!("ToneX mode: {nm}")
            }
            Target::TonexAbCompare => "ToneX A/B compare".into(),
            Target::TonexTapTempo => "ToneX tap tempo".into(),
            Target::TonexSplitToggle => "ToneX Split A/B on/off".into(),
            Target::TonexSplitBlend => "ToneX Split A/B blend".into(),
            Target::TonexFreezeTrigger => "ToneX Audio Freeze hold/latch".into(),
            Target::TonexDelayKillDry => "ToneX Delay Kill Dry on/off".into(),
            Target::TonexDiRec => "ToneX DI loop record/stop".into(),
            Target::TonexDiPlay => "ToneX DI loop play/stop".into(),
            Target::TonexLoopTap { index: 3.. } => "ToneX looper: all loops play/stop".into(),
            Target::TonexLoopStop { index: 3.. } => "ToneX looper: all loops stop".into(),
            Target::TonexLoopClear { index: 3.. } => "ToneX looper: all loops clear".into(),
            Target::TonexLoopLevel { index: 3.. } => "ToneX looper: all loops volume".into(),
            Target::TonexLoopTap { index } => format!("ToneX looper: loop {} record/play/mute", index + 1),
            Target::TonexLoopStop { index } => format!("ToneX looper: loop {} stop", index + 1),
            Target::TonexLoopClear { index } => format!("ToneX looper: loop {} clear", index + 1),
            Target::TonexLoopLevel { index } => format!("ToneX looper: loop {} volume", index + 1),
            Target::TonexLoopTone { index, band } => {
                let b = crate::tonex::LOOP_TONE_BANDS.get(*band as usize).copied().unwrap_or("tone");
                if *index >= 3 {
                    format!("ToneX looper: all loops {}", b.to_lowercase())
                } else {
                    format!("ToneX looper: loop {} {}", index + 1, b.to_lowercase())
                }
            }
            Target::TonexAutosave => "ToneX auto-save on/off".into(),
            Target::TonexTogglePanel { panel } => {
                let nm = match panel.as_str() {
                    "tonex_library" => "Setlists & Presets",
                    "tonex_toolbar" => "Rig Controls",
                    "tonex_flow" => "Signal Flow",
                    "tonex_inspector" => "Block Settings",
                    other => other,
                };
                format!("Panel: {nm} show/hide")
            }
            Target::TonexParam { cc } => {
                let nm = match *cc {
                    crate::tonex::CC_GAIN => "Gain",
                    crate::tonex::CC_BASS => "Bass",
                    crate::tonex::CC_MID => "Mid",
                    crate::tonex::CC_TREBLE => "Treble",
                    crate::tonex::CC_VOLUME => "Volume",
                    crate::tonex::CC_INPUT_TRIM => "Input Trim",
                    crate::tonex::CC_HP_BOOST => "Headphone Boost",
                    _ => "Param",
                };
                format!("ToneX {nm}")
            }
            Target::TonexFxParam { block, pidx } => {
                let nm = match *block {
                    crate::tonex::FX_GATE => "Noise Gate",
                    crate::tonex::FX_COMP => "Compressor",
                    crate::tonex::FX_DRIVE => "Overdrive",
                    crate::tonex::FX_NAM1 => "Amp / NAM 1",
                    crate::tonex::FX_NAM2 => "Amp / NAM 2",
                    crate::tonex::FX_EQ => "Equalizer",
                    crate::tonex::FX_MOD => "Modulation 1",
                    crate::tonex::FX_DELAY => "Stereo Delay",
                    crate::tonex::FX_REVERB => "Stereo Reverb",
                    crate::tonex::FX_PITCH => "Pitch / Octave",
                    crate::tonex::FX_FILTER => "Filter / Wah",
                    crate::tonex::FX_MOD2 => "Modulation 2",
                    crate::tonex::FX_CAB1 => "Cabinet & Mics 1",
                    crate::tonex::FX_CAB2 => "Cabinet & Mics 2",
                    _ => "FX Block",
                };
                format!("ToneX {nm} · param {}", pidx + 1)
            }
            _ => "External target".into(),
        }
    }
}

/// What a mapping sends back to light its control on the controller (pad colour or brightness):
/// `on` while the mapped function is on, `off` while it is off. `None` on a mapping = automatic
/// (the controller's usual "lit" value and 0).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Light {
    pub on: u8,
    pub off: u8,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Mapping {
    pub control: Control,
    pub target: Target,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub light: Option<Light>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct MidiMap {
    pub mappings: Vec<Mapping>,
    /// Light values for mappings without their own (`None` = the controller's usual "lit" value and 0).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_light: Option<Light>,
}

impl MidiMap {
    pub fn assign(&mut self, control: Control, target: Target) {
        self.mappings.retain(|m| m.control != control && m.target != target);
        self.mappings.push(Mapping { control, target, light: None });
    }

    /// The light values `m` uses: its own, else the map's default, else `lit` (the controller's
    /// usual "lit" value) and 0.
    pub fn light_for(&self, m: &Mapping, lit: u8) -> Light {
        m.light.or(self.default_light).unwrap_or(Light { on: lit, off: 0 })
    }

    /// Sets the light values of the mapping on `control` (`None` = follows the default).
    pub fn set_light(&mut self, control: Control, light: Option<Light>) -> bool {
        match self.mappings.iter_mut().find(|m| m.control == control) {
            Some(m) if m.light != light => {
                m.light = light;
                true
            }
            _ => false,
        }
    }

    pub fn forget_target(&mut self, target: &Target) {
        self.mappings.retain(|m| &m.target != target);
    }

    pub fn clear(&mut self) {
        self.mappings.clear();
    }

    pub fn target_of(&self, control: Control) -> Option<&Target> {
        self.mappings.iter().find(|m| m.control == control).map(|m| &m.target)
    }

    pub fn control_of(&self, target: &Target) -> Option<Control> {
        self.mappings.iter().find(|m| &m.target == target).map(|m| m.control)
    }

    pub fn to_json(&self) -> String {
        serde_json::to_string_pretty(self).expect("mappings serialize")
    }

    pub fn from_json(text: &str) -> Option<MidiMap> {
        serde_json::from_str(text).ok()
    }
}
