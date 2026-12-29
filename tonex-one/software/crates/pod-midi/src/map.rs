//! Mappings: which controller control does what. Saved as JSON per controller.
//! Retains serde compatibility with shared controller mapping files.

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Control {
    Note { channel: u8, note: u8 },
    Cc { channel: u8, cc: u8 },
    /// Program Change: no release, every one acts like a press.
    Pc { channel: u8, program: u8 },
    /// A MIDI Machine Control transport command (`openrig_midi::mmc`: 0x02 Play, 0x01 Stop…). No
    /// channel: every device id is the same control (its channel reads as [`ANY_CHANNEL`]). Like a
    /// program change: no release, no light.
    Mmc { cmd: u8 },
}

/// A control's channel meaning "any channel" (omni), for mappings set up by hand. Real messages
/// carry 0..=15.
pub const ANY_CHANNEL: u8 = 16;

impl Control {
    pub fn channel(self) -> u8 {
        match self {
            Control::Note { channel, .. } | Control::Cc { channel, .. } | Control::Pc { channel, .. } => channel,
            Control::Mmc { .. } => ANY_CHANNEL,
        }
    }

    /// False for program changes and MMC commands: each one is a press, with no release, so they
    /// have no tap / hold and can't follow a value.
    pub fn has_release(self) -> bool {
        matches!(self, Control::Note { .. } | Control::Cc { .. })
    }

    /// The same control on `channel` (e.g. [`ANY_CHANNEL`]); an MMC command has none.
    pub fn with_channel(self, channel: u8) -> Control {
        match self {
            Control::Note { note, .. } => Control::Note { channel, note },
            Control::Cc { cc, .. } => Control::Cc { channel, cc },
            Control::Pc { program, .. } => Control::Pc { channel, program },
            Control::Mmc { cmd } => Control::Mmc { cmd },
        }
    }

    /// True when a message that runs one also runs the other: the same kind and number, on the same
    /// channel or with either set to [`ANY_CHANNEL`].
    pub fn overlaps(self, other: Control) -> bool {
        self.with_channel(0) == other.with_channel(0)
            && (self.channel() == other.channel() || self.channel() == ANY_CHANNEL || other.channel() == ANY_CHANNEL)
    }

    /// The message that lights this control with `value` (its note or CC); a program change or an
    /// MMC command has no light.
    pub fn light_message(self, value: u8) -> Option<[u8; 3]> {
        let ch = self.send_channel();
        match self {
            Control::Note { note, .. } => Some([0x90 | ch, note & 0x7f, value & 0x7f]),
            Control::Cc { cc, .. } => Some([0xB0 | ch, cc & 0x7f, value & 0x7f]),
            Control::Pc { .. } | Control::Mmc { .. } => None,
        }
    }

    /// The channel to send on (0..=15): "any channel" sends on channel 1, like the pedal does.
    pub fn send_channel(self) -> u8 {
        let c = self.channel();
        if c == ANY_CHANNEL { 0 } else { c & 0x0f }
    }
}

/// When a button mapping runs: on the press (default, and every older mapping), on a tap (let go
/// within 0.6 s, runs on the release) or on a hold (once held 0.6 s). One button can then do two
/// things, e.g. tap = tap tempo, hold = tuner. Same meaning as `openrig_core::Press` (the app
/// converts); the pedal keeps it in the entry's arg1 ([`crate::tonex::PEDAL_MAP_PRESS_SHIFT`]).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Press {
    #[default]
    Any,
    Tap,
    Hold,
}

impl Press {
    pub fn is_any(&self) -> bool {
        *self == Press::Any
    }

    /// The other half of a tap / hold pair.
    pub fn partner(self) -> Press {
        match self {
            Press::Tap => Press::Hold,
            Press::Hold => Press::Tap,
            Press::Any => Press::Any,
        }
    }

    /// Added to a control's name in badges and lists: "" / " tap" / " hold".
    pub fn suffix(self) -> &'static str {
        match self {
            Press::Any => "",
            Press::Tap => " tap",
            Press::Hold => " hold",
        }
    }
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
    TonexBeatOne,
    TonexSplitToggle,
    TonexSplitBlend,
    TonexFreezeTrigger,
    TonexDelayKillDry,
    TonexDiRec,
    TonexDiPlay,
    TonexParam { cc: u8 },
    TonexFxParam { block: usize, pidx: usize },
    /// A block's setting besides its type's four knobs: Output Level, a wet cut, the Tape's Hiss... (`idx`,
    /// [`crate::tonex_extras`]; continuous, firmware v1.4.15+, pedal MIDI map action 28).
    TonexFxExtra { block: usize, idx: u8 },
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
    /// Looper loop `index` plays backwards, on/off (firmware v1.3.46+).
    TonexLoopReverse { index: u8 },
    /// Looper loop `index` plays at half speed, on/off (firmware v1.3.46+).
    TonexLoopHalf { index: u8 },
    /// The pedal's auto-save of edits made on it, on/off.
    TonexAutosave,
    /// The pedal's knob lock (Pedal Lock) on/off: the 4 knobs do nothing (Firmware v1.3.74+).
    TonexKnobLock,
    /// Per-preset OUTPUT block 180 deg phase invert on/off (anti-feedback, Firmware v1.4.37+).
    TonexOutPhase,
    /// Select per-preset Scene 0..=3 (UI "Scene 1..4", Firmware v1.4.40+, pedal MIDI map action 30).
    TonexScene { scene: u8 },
    /// Jump directly to preset `slot` (0..=149) on `scene` (0..=3) in one press (Firmware v1.4.41+, action 33).
    TonexSlotScene { slot: u8, scene: u8 },
    /// Advance to the next scene in the active preset, wrapping around (Firmware v1.4.40+, action 31).
    TonexNextScene,
    /// Step back to the previous scene in the active preset, wrapping around (Firmware v1.4.40+, action 32).
    TonexPrevScene,
    /// Switch `block` to the type `model` (its model byte), with that type's own settings in the
    /// preset; on/off stays as it was (firmware v1.3.55+, pedal MIDI map action 25).
    TonexSetBlockType { block: usize, model: u8 },
    /// The previous / next preset, in the order the footswitch steps through them (Stage view's
    /// ◀ / ▶). Run by the app: the pedal's own mapping table has no such function.
    TonexPreviousPreset,
    TonexNextPreset,
    /// Step backward/forward across 15-slot preset banks (150-slot firmware). Run by the app.
    TonexPreviousBank,
    TonexNextBank,
    /// Jump directly to 0-based preset bank `bank` (0..=9 for 150-slot firmware). Run by the app.
    TonexBank { bank: u8 },
}

/// A block slot's name in mapping labels (the block it holds in the default chain).
fn block_name(block: usize) -> &'static str {
    match block {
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
    }
}

impl Target {
    /// Something that is on or off (bypass, tuner, an effect...): a mapping to it can follow the
    /// controller's value instead of flipping it on every press ([`Mapping::by_value`]).
    pub fn is_switch(&self) -> bool {
        matches!(
            self,
            Target::TonexBypass
                | Target::TonexTuner
                | Target::TonexTrails
                | Target::TonexToggleBlock { .. }
                | Target::TonexSplitToggle
                | Target::TonexDelayKillDry
                | Target::TonexAutosave
                | Target::TonexKnobLock
                | Target::TonexOutPhase
                | Target::TonexLoopReverse { .. }
                | Target::TonexLoopHalf { .. }
        )
    }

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
                | Target::TonexBeatOne
                | Target::TonexSplitToggle
                | Target::TonexSplitBlend
                | Target::TonexFreezeTrigger
                | Target::TonexDelayKillDry
                | Target::TonexDiRec
                | Target::TonexDiPlay
                | Target::TonexParam { .. }
                | Target::TonexFxParam { .. }
                | Target::TonexFxExtra { .. }
                | Target::TonexTogglePanel { .. }
                | Target::TonexLoopTap { .. }
                | Target::TonexLoopStop { .. }
                | Target::TonexLoopClear { .. }
                | Target::TonexLoopLevel { .. }
                | Target::TonexLoopTone { .. }
                | Target::TonexLoopReverse { .. }
                | Target::TonexLoopHalf { .. }
                | Target::TonexAutosave
                | Target::TonexKnobLock
                | Target::TonexOutPhase
                | Target::TonexScene { .. }
                | Target::TonexSlotScene { .. }
                | Target::TonexNextScene
                | Target::TonexPrevScene
                | Target::TonexSetBlockType { .. }
                | Target::TonexPreviousPreset
                | Target::TonexNextPreset
                | Target::TonexPreviousBank
                | Target::TonexNextBank
                | Target::TonexBank { .. }
        )
    }

    /// A button function that can run on a tap or a hold ([`Press`]): not a knob, and not the
    /// Freeze trigger (it follows the press and the release itself).
    pub fn takes_press(&self) -> bool {
        self.is_tonex() && self.is_key_mappable() && !matches!(self, Target::TonexFreezeTrigger)
    }

    /// Continuous parameter targets (knobs, faders, expression pedals) that follow CC values
    /// 0..=127 rather than firing on button presses.
    pub fn is_continuous(&self) -> bool {
        matches!(
            self,
            Target::Param { .. }
                | Target::TonexParam { .. }
                | Target::TonexFxParam { .. }
                | Target::TonexFxExtra { .. }
                | Target::TonexSplitBlend
                | Target::TonexLoopLevel { .. }
                | Target::TonexLoopTone { .. }
        )
    }

    pub fn is_key_mappable(&self) -> bool {
        !self.is_continuous()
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
            Target::TonexBeatOne => "ToneX beat one".into(),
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
            Target::TonexLoopReverse { index: 3.. } => "ToneX looper: all loops reverse on/off".into(),
            Target::TonexLoopHalf { index: 3.. } => "ToneX looper: all loops half speed on/off".into(),
            Target::TonexLoopReverse { index } => format!("ToneX looper: loop {} reverse on/off", index + 1),
            Target::TonexLoopHalf { index } => format!("ToneX looper: loop {} half speed on/off", index + 1),
            Target::TonexAutosave => "ToneX auto-save on/off".into(),
            Target::TonexKnobLock => "ToneX knob lock on/off".into(),
            Target::TonexOutPhase => "ToneX output phase 180° on/off".into(),
            Target::TonexScene { scene } => format!("ToneX Scene {}", scene + 1),
            Target::TonexSlotScene { slot, scene } => format!("ToneX slot {} · Scene {}", slot + 1, scene + 1),
            Target::TonexNextScene => "ToneX next scene".into(),
            Target::TonexPrevScene => "ToneX previous scene".into(),
            Target::TonexSetBlockType { block, model } => {
                format!("ToneX {} slot → {}", block_name(*block), crate::tonex_models::type_name(*block, *model))
            }
            Target::TonexPreviousPreset => "ToneX previous preset".into(),
            Target::TonexNextPreset => "ToneX next preset".into(),
            Target::TonexPreviousBank => "ToneX previous bank".into(),
            Target::TonexNextBank => "ToneX next bank".into(),
            Target::TonexBank { bank } => format!("ToneX Bank {:02}", bank + 1),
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
            Target::TonexParam { cc } => match crate::tonex::param_name(*cc) {
                Some((nm, _)) => format!("ToneX {nm}"),
                None => format!("ToneX param {cc}"),
            },
            Target::TonexFxParam { block, pidx } => format!("ToneX {} · param {}", block_name(*block), pidx + 1),
            Target::TonexFxExtra { block, idx } => {
                let name = crate::tonex_extras::shared_name(*idx).map_or_else(|| format!("extra {}", idx + 1), str::to_string);
                format!("ToneX {} · {name}", block_name(*block))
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

/// Pad LED velocity for a lit pad on the controller called `name`. Akai APC mini (mk1) uses 1 for green; the mk2 uses a colour
/// palette where 21 is green; generic controllers use 127. Inferred from Akai's documentation,
/// to be confirmed on the owner's APC mini.
pub fn lit_velocity(name: &str) -> u8 {
    let n = name.to_ascii_lowercase();
    if n.contains("apc mini mk2") {
        21
    } else if n.contains("apc mini") {
        1
    } else {
        127
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Mapping {
    pub control: Control,
    pub target: Target,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub light: Option<Light>,
    /// On/off targets ([`Target::is_switch`]): the value says on or off (127 / Note On = on,
    /// 0 / Note Off = off), for latching switches. Off: every press flips it.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub by_value: bool,
    /// When it runs ([`Press`]). Only for button functions on a control that has a release (not a
    /// program change), and not with `by_value`.
    #[serde(default, skip_serializing_if = "Press::is_any")]
    pub press: Press,
}

impl Mapping {
    pub fn new(control: Control, target: Target) -> Mapping {
        Mapping { control, target, light: None, by_value: false, press: Press::Any }
    }
}

/// What `press` can be for `target` on `control` with `by_value`: [`Press::Any`] where a tap or a
/// hold means nothing.
pub fn press_for(control: Control, target: &Target, by_value: bool, press: Press) -> Press {
    if !control.has_release() || by_value || !target.takes_press() {
        Press::Any
    } else {
        press
    }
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
        self.assign_with(control, target, false, Press::Any);
    }

    /// Maps `control` to `target`, with "On/Off by value" (kept only for on/off targets and controls
    /// that have a release: not program changes or MMC commands). A function lives on one control, so `target`
    /// moves here from any other; a control may run several functions, so whatever else `control`
    /// does stays and runs too ([`MidiMap::others_on`] names them, for the warning). The mapping
    /// keeps its light values when it already was on `control` for `target`. `press`: when it runs
    /// ([`press_for`] drops it where it means nothing).
    pub fn assign_with(&mut self, control: Control, target: Target, by_value: bool, press: Press) {
        let light = self.mappings.iter().find(|m| m.control == control && m.target == target).and_then(|m| m.light);
        let by_value = by_value && target.is_switch() && control.has_release();
        let press = press_for(control, &target, by_value, press);
        self.mappings.retain(|m| m.target != target);
        self.mappings.push(Mapping { control, target, light, by_value, press });
    }

    /// "Learn MIDI for Hold": `target` runs when `control` is held 0.6 s, and the button functions
    /// `control` ran on the press now run on a tap, so a hold never also runs them (the user's
    /// "tap = tap tempo, hold = tuner"). A program change has no hold: it maps as a press.
    pub fn assign_hold(&mut self, control: Control, target: Target) {
        self.assign_with(control, target.clone(), false, Press::Hold);
        if self.mapping_for_target(&target).is_some_and(|m| m.press == Press::Hold) {
            for m in self.mappings.iter_mut() {
                if m.target != target && m.control.overlaps(control) && m.press.is_any() && press_for(m.control, &m.target, m.by_value, Press::Tap) == Press::Tap {
                    m.press = Press::Tap;
                }
            }
        }
    }

    /// Sets when the mapping for `target` runs (dropped to [`Press::Any`] where it means nothing).
    pub fn set_press(&mut self, target: &Target, press: Press) -> bool {
        match self.mappings.iter_mut().find(|m| &m.target == target) {
            Some(m) => {
                let p = press_for(m.control, &m.target, m.by_value, press);
                let changed = m.press != p;
                m.press = p;
                changed
            }
            None => false,
        }
    }

    /// True when a press of `control` has tap or hold mappings to time.
    pub fn is_timed(&self, control: Control) -> bool {
        self.mappings_for(control).any(|m| !m.press.is_any())
    }

    /// [`MidiMap::assign_with`], and `control` stops doing anything else: every mapping that would
    /// run along with it (the same control, or the same one on its exact channel / any channel) goes.
    pub fn replace_with(&mut self, control: Control, target: Target, by_value: bool, press: Press) {
        self.mappings.retain(|m| m.target == target || !m.control.overlaps(control));
        self.assign_with(control, target, by_value, press);
    }

    /// The light values `m` uses: its own, else the map's default, else `lit` (the controller's
    /// usual "lit" value) and 0.
    pub fn light_for(&self, m: &Mapping, lit: u8) -> Light {
        m.light.or(self.default_light).unwrap_or(Light { on: lit, off: 0 })
    }

    /// Sets the light values of the mapping for `target` (`None` = follows the default).
    pub fn set_light(&mut self, target: &Target, light: Option<Light>) -> bool {
        match self.mappings.iter_mut().find(|m| &m.target == target) {
            Some(m) if m.light != light => {
                m.light = light;
                true
            }
            _ => false,
        }
    }

    /// Sets "On/Off by value" on the mapping for `target` (only on/off targets take it).
    pub fn set_by_value(&mut self, target: &Target, on: bool) -> bool {
        match self.mappings.iter_mut().find(|m| &m.target == target) {
            Some(m) if m.target.is_switch() && m.by_value != on && m.control.has_release() => {
                m.by_value = on;
                if on {
                    m.press = Press::Any; // following the value runs on the press and the release
                }
                true
            }
            _ => false,
        }
    }

    /// Every mapping a message from `control` runs, in map order: those on its exact channel and
    /// those set to [`ANY_CHANNEL`] (the pedal runs the same ones).
    pub fn mappings_for(&self, control: Control) -> impl Iterator<Item = &Mapping> {
        let any = control.with_channel(ANY_CHANNEL);
        self.mappings.iter().filter(move |m| m.control == control || m.control == any)
    }

    /// The mappings other than `target`'s that would run along with `control`: what a new mapping
    /// on `control` for `target` shares its control with.
    pub fn others_on(&self, control: Control, target: &Target) -> Vec<&Mapping> {
        self.mappings.iter().filter(|m| &m.target != target && m.control.overlaps(control)).collect()
    }

    /// The mapping for `target`, if it has one.
    pub fn mapping_for_target(&self, target: &Target) -> Option<&Mapping> {
        self.mappings.iter().find(|m| &m.target == target)
    }

    pub fn forget_target(&mut self, target: &Target) {
        self.mappings.retain(|m| &m.target != target);
    }

    pub fn clear(&mut self) {
        self.mappings.clear();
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
