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
    TonexDiRec,
    TonexDiPlay,
    TonexParam { cc: u8 },
    TonexTogglePanel { panel: String },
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
                | Target::TonexDiRec
                | Target::TonexDiPlay
                | Target::TonexParam { .. }
                | Target::TonexTogglePanel { .. }
        )
    }

    pub fn is_key_mappable(&self) -> bool {
        !matches!(self, Target::Param { .. } | Target::TonexParam { .. } | Target::TonexSplitBlend)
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
                    _ => "Extended Cycle",
                };
                format!("ToneX mode: {nm}")
            }
            Target::TonexAbCompare => "ToneX A/B compare".into(),
            Target::TonexTapTempo => "ToneX tap tempo".into(),
            Target::TonexSplitToggle => "ToneX Split A/B on/off".into(),
            Target::TonexSplitBlend => "ToneX Split A/B blend".into(),
            Target::TonexDiRec => "ToneX DI loop record/stop".into(),
            Target::TonexDiPlay => "ToneX DI loop play/stop".into(),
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
                    _ => "Param",
                };
                format!("ToneX {nm}")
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
