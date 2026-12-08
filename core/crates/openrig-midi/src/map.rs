//! `MidiMap<T>`: which controller control drives which app target, how, and MIDI Learn.
//!
//! The app brings its own target type `T` (an enum of the things a controller can drive) and says
//! what kind each one is through [`MidiTarget`]. The map turns incoming [`Message`]s into
//! [`Action`]s. It keeps no on/off state of its own: the app's state can also change by mouse,
//! key or preset, so a latching mapping asks the app to *toggle* rather than to set a value the
//! map would have to track.
//!
//! # The on/off rule
//!
//! A message is a **press** when it's a Note On with velocity above 0, a CC at
//! [`PRESS_THRESHOLD`](crate::message::PRESS_THRESHOLD) (64) or more, or any Program Change. A Note Off, a Note On with velocity 0
//! and a CC below 64 are **releases**. For an on/off target:
//!
//! - [`Mode::Latching`] (the default) **flips the target on every press and ignores releases.**
//!   A footswitch that sends 127 on press and 0 on release flips once per press. A switch that
//!   itself latches (127 on one press, 0 on the next) needs two presses per flip, so set it to
//!   momentary or to send 127 each time, or use `Momentary` for it.
//! - [`Mode::Momentary`] **follows the value:** a press turns the target on, a release turns it
//!   off. Hold-to-use switches work this way, and so does a latching hardware switch (127 on,
//!   0 off), which then stays in step with the app. UIs can call it "Momentary (on/off by value)".
//!
//! This is the same rule as the OpenRig pedal firmware's own MIDI mappings, so a controller set
//! up for one OpenRig app behaves the same in the others.
//!
//! # File format
//!
//! The JSON layout is the one OpenRig controller mapping files already use
//! (`{"mappings":[{"control":{"Note":{"channel":0,"note":36}},"target":…,"light":{…}}],
//! "default_light":{…}}`). The fields added here (`mode`, `input_range`, `output_range`) and the
//! Program Change controls are left out when unset, so older files load unchanged and maps that
//! use none of the new parts are written exactly as before.

use crate::message::Message;
use serde::{Deserialize, Serialize};

/// A control on a controller: what a mapping is bound to. Channels are 0–15.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Control {
    Note { channel: u8, note: u8 },
    Cc { channel: u8, cc: u8 },
    /// One Program Change number.
    Program { channel: u8, program: u8 },
    /// Every Program Change on `channel` that has no mapping of its own; the program number is
    /// the value (e.g. "program n picks preset n").
    ProgramAny { channel: u8 },
}

impl Control {
    pub fn channel(self) -> u8 {
        match self {
            Control::Note { channel, .. } | Control::Cc { channel, .. } | Control::Program { channel, .. } | Control::ProgramAny { channel } => {
                channel
            }
        }
    }

    /// Short, for badges: `N 36`, `CC 20`, `PC 5`, `PC any` (`·2` added when the channel isn't 1).
    pub fn short_label(self) -> String {
        let ch = if self.channel() == 0 { String::new() } else { format!("·{}", self.channel() + 1) };
        match self {
            Control::Note { note, .. } => format!("N {note}{ch}"),
            Control::Cc { cc, .. } => format!("CC {cc}{ch}"),
            Control::Program { program, .. } => format!("PC {program}{ch}"),
            Control::ProgramAny { .. } => format!("PC any{ch}"),
        }
    }

    /// Spelled out, for menus and lists: `note 36 (ch 1)`, `control 20 (ch 1)`,
    /// `program 5 (ch 1)`, `any program (ch 1)`.
    pub fn describe(self) -> String {
        let ch = self.channel() + 1;
        match self {
            Control::Note { note, .. } => format!("note {note} (ch {ch})"),
            Control::Cc { cc, .. } => format!("control {cc} (ch {ch})"),
            Control::Program { program, .. } => format!("program {program} (ch {ch})"),
            Control::ProgramAny { .. } => format!("any program (ch {ch})"),
        }
    }
}

/// What a target is, which decides what a message does to it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum TargetKind {
    /// Fires on a press (load a preset, tap tempo, save). Releases do nothing.
    Trigger,
    /// Has an on/off state (bypass, an effect on/off, the tuner). See [`Mode`].
    OnOff,
    /// Takes a 0–127 value (a knob, volume, an expression pedal, a preset number).
    Continuous,
}

/// Implemented by the app's target type.
pub trait MidiTarget: Clone + PartialEq {
    fn kind(&self) -> TargetKind;

    /// The mode an on/off mapping of this target uses until the user picks one. Override it for a
    /// target that only makes sense held (e.g. a hold-to-sustain effect).
    fn default_mode(&self) -> Mode {
        Mode::Latching
    }
}

/// How an on/off mapping reads presses and releases (see the module docs for the rule).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
pub enum Mode {
    /// Every press flips the target; releases are ignored.
    #[default]
    Latching,
    /// A press turns it on, a release turns it off ("on/off by value").
    Momentary,
}

/// Two ends of a 0–127 span. `min` may be above `max`, which reverses the direction.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct Range {
    pub min: u8,
    pub max: u8,
}

impl Range {
    pub const FULL: Range = Range { min: 0, max: 127 };

    pub const fn new(min: u8, max: u8) -> Range {
        Range { min, max }
    }
}

/// Maps `raw` from `input` to `output`: `input.min` gives `output.min`, `input.max` gives
/// `output.max`, in between is linear and rounded, and values past either input end stay at that
/// end. Results are kept within 0–127.
pub fn scale(raw: u8, input: Range, output: Range) -> u8 {
    let (a, b) = (input.min as f32, input.max as f32);
    let t = if a == b {
        if raw as f32 >= a {
            1.0
        } else {
            0.0
        }
    } else {
        ((raw as f32 - a) / (b - a)).clamp(0.0, 1.0)
    };
    let (c, d) = (output.min.min(127) as f32, output.max.min(127) as f32);
    (c + (d - c) * t).round() as u8
}

/// What a mapping sends back to light its control (a pad colour or brightness): `on` while the
/// target is on, `off` while it's off.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct Light {
    pub on: u8,
    pub off: u8,
}

/// What the app should do for an incoming message.
#[derive(Debug, Clone, PartialEq)]
pub enum Action<T> {
    /// Fire a [`TargetKind::Trigger`].
    Trigger(T),
    /// Flip an on/off target ([`Mode::Latching`]).
    Toggle(T),
    /// Turn an on/off target on or off ([`Mode::Momentary`]).
    Set(T, bool),
    /// Set a continuous target to a 0–127 value, already scaled by the mapping's ranges.
    Value(T, u8),
}

impl<T> Action<T> {
    pub fn target(&self) -> &T {
        match self {
            Action::Trigger(t) | Action::Toggle(t) | Action::Set(t, _) | Action::Value(t, _) => t,
        }
    }
}

/// What [`MidiMap::handle`] did with a message.
#[derive(Debug, Clone, PartialEq)]
pub enum MapOutcome<T> {
    Action(Action<T>),
    /// MIDI Learn finished: `control` now drives `target`.
    Learned { control: Control, target: T },
}

/// One control → target binding and how it behaves.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Mapping<T> {
    pub control: Control,
    pub target: T,
    /// Its own light values (`None` = the map's default, else the controller's usual "lit" and 0).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub light: Option<Light>,
    /// On/off targets only (`None` = the target's [`MidiTarget::default_mode`]).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mode: Option<Mode>,
    /// Continuous targets only: the raw values that count as the bottom and top, to calibrate an
    /// expression pedal that never quite reaches 0 or 127 (`None` = 0–127).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub input_range: Option<Range>,
    /// Continuous targets only: the values sent to the target at the bottom and top of the input
    /// (`None` = 0–127; `min` above `max` reverses it).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub output_range: Option<Range>,
}

impl<T> Mapping<T> {
    pub fn new(control: Control, target: T) -> Self {
        Mapping { control, target, light: None, mode: None, input_range: None, output_range: None }
    }

    /// The value a continuous target gets for raw value `raw`.
    pub fn scale(&self, raw: u8) -> u8 {
        scale(raw, self.input_range.unwrap_or(Range::FULL), self.output_range.unwrap_or(Range::FULL))
    }
}

impl<T: MidiTarget> Mapping<T> {
    /// The mode this mapping uses (its own, else the target's default).
    pub fn mode(&self) -> Mode {
        self.mode.unwrap_or_else(|| self.target.default_mode())
    }

    /// What `msg` (already matched to this mapping) does.
    pub fn action(&self, msg: Message) -> Option<Action<T>> {
        let target = self.target.clone();
        match self.target.kind() {
            TargetKind::Continuous => Some(Action::Value(target, self.scale(msg.value()))),
            TargetKind::Trigger => msg.is_press().then_some(Action::Trigger(target)),
            TargetKind::OnOff => match self.mode() {
                Mode::Latching => msg.is_press().then_some(Action::Toggle(target)),
                Mode::Momentary => Some(Action::Set(target, msg.is_press())),
            },
        }
    }
}

/// The control MIDI Learn binds `target` to when `msg` arrives, or `None` to keep listening:
/// - a Note On binds, unless the target is continuous (a pad can't set a level); a Note Off never
///   binds (it is the end of a press);
/// - a CC binds whatever its value (a fader may sit at 0);
/// - a Program Change binds that program number, except for a continuous target, where it binds
///   [`Control::ProgramAny`] on its channel so the program number becomes the value.
pub fn learn_control<T: MidiTarget>(target: &T, msg: Message) -> Option<Control> {
    let continuous = target.kind() == TargetKind::Continuous;
    match msg {
        Message::Note { velocity, .. } if velocity > 0 && !continuous => Some(msg.control()),
        Message::Note { .. } => None,
        Message::Cc { .. } => Some(msg.control()),
        Message::Program { channel, .. } if continuous => Some(Control::ProgramAny { channel }),
        Message::Program { .. } => Some(msg.control()),
    }
}

/// One controller's mappings, plus MIDI Learn. One control drives one target and one target is
/// driven by one control: binding either again replaces the old mapping.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(bound(serialize = "T: Serialize", deserialize = "T: Deserialize<'de>"))]
pub struct MidiMap<T> {
    pub mappings: Vec<Mapping<T>>,
    /// Light values for mappings without their own.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_light: Option<Light>,
    #[serde(skip)]
    learning: Option<T>,
    #[serde(skip)]
    changed: bool,
}

impl<T> Default for MidiMap<T> {
    fn default() -> Self {
        MidiMap { mappings: Vec::new(), default_light: None, learning: None, changed: false }
    }
}

/// Equal when the saved parts are equal (learning in progress and the changed flag don't count).
impl<T: PartialEq> PartialEq for MidiMap<T> {
    fn eq(&self, other: &Self) -> bool {
        self.mappings == other.mappings && self.default_light == other.default_light
    }
}

impl<T: Clone + PartialEq> MidiMap<T> {
    /// Binds `control` to `target`, replacing whatever either was bound to. If `target` was bound
    /// before, its light, mode and ranges move with it to the new control.
    pub fn assign(&mut self, control: Control, target: T) {
        if self.mappings.iter().any(|m| m.control == control && m.target == target) {
            return;
        }
        let previous = self.mappings.iter().position(|m| m.target == target).map(|i| self.mappings.remove(i));
        self.mappings.retain(|m| m.control != control);
        let mut m = Mapping::new(control, target);
        if let Some(p) = previous {
            m.light = p.light;
            m.mode = p.mode;
            m.input_range = p.input_range;
            m.output_range = p.output_range;
        }
        self.mappings.push(m);
        self.changed = true;
    }

    pub fn forget(&mut self, target: &T) {
        let before = self.mappings.len();
        self.mappings.retain(|m| &m.target != target);
        self.changed |= self.mappings.len() != before;
    }

    pub fn forget_control(&mut self, control: Control) {
        let before = self.mappings.len();
        self.mappings.retain(|m| m.control != control);
        self.changed |= self.mappings.len() != before;
    }

    pub fn clear(&mut self) {
        self.changed |= !self.mappings.is_empty();
        self.mappings.clear();
        self.learning = None;
    }

    /// Replaces the whole map (an import), keeping the learn state cleared.
    pub fn replace(&mut self, other: MidiMap<T>) {
        if *self != other {
            self.mappings = other.mappings;
            self.default_light = other.default_light;
            self.changed = true;
        }
        self.learning = None;
    }

    pub fn mapping_of(&self, target: &T) -> Option<&Mapping<T>> {
        self.mappings.iter().find(|m| &m.target == target)
    }

    pub fn control_of(&self, target: &T) -> Option<Control> {
        self.mapping_of(target).map(|m| m.control)
    }

    pub fn target_of(&self, control: Control) -> Option<&T> {
        self.mappings.iter().find(|m| m.control == control).map(|m| &m.target)
    }

    /// The mapping `msg` belongs to. A Program Change with no mapping of its own falls back to its
    /// channel's [`Control::ProgramAny`].
    pub fn mapping_for(&self, msg: Message) -> Option<&Mapping<T>> {
        let exact = msg.control();
        self.mappings.iter().find(|m| m.control == exact).or_else(|| match msg {
            Message::Program { channel, .. } => self.mappings.iter().find(|m| m.control == Control::ProgramAny { channel }),
            _ => None,
        })
    }

    fn edit(&mut self, target: &T, f: impl FnOnce(&mut Mapping<T>)) -> bool {
        let Some(m) = self.mappings.iter_mut().find(|m| &m.target == target) else { return false };
        let before = m.clone();
        f(m);
        let changed = *m != before;
        self.changed |= changed;
        changed
    }

    /// Sets `target`'s on/off mode (`None` = its default). Returns whether anything changed.
    pub fn set_mode(&mut self, target: &T, mode: Option<Mode>) -> bool {
        self.edit(target, |m| m.mode = mode)
    }

    /// Sets `target`'s input calibration range (`None` = 0–127).
    pub fn set_input_range(&mut self, target: &T, range: Option<Range>) -> bool {
        self.edit(target, |m| m.input_range = range)
    }

    /// Sets `target`'s output range (`None` = 0–127).
    pub fn set_output_range(&mut self, target: &T, range: Option<Range>) -> bool {
        self.edit(target, |m| m.output_range = range)
    }

    /// Sets the light values of the mapping on `control` (`None` = follows the default).
    pub fn set_light(&mut self, control: Control, light: Option<Light>) -> bool {
        match self.mappings.iter_mut().find(|m| m.control == control) {
            Some(m) if m.light != light => {
                m.light = light;
                self.changed = true;
                true
            }
            _ => false,
        }
    }

    pub fn set_default_light(&mut self, light: Option<Light>) {
        if self.default_light != light {
            self.default_light = light;
            self.changed = true;
        }
    }

    /// Every mapping goes back to the default light.
    pub fn reset_lights(&mut self) {
        for m in &mut self.mappings {
            self.changed |= m.light.take().is_some();
        }
    }

    /// The light values `m` uses: its own, else the map's default, else `lit` (the controller's
    /// usual "lit" value, see [`crate::device::known_lit_value`]) and 0.
    pub fn light_for(&self, m: &Mapping<T>, lit: u8) -> Light {
        m.light.or(self.default_light).unwrap_or(Light { on: lit, off: 0 })
    }

    /// The light value for every mapping whose target has an on/off state right now (`is_on`
    /// returns `None` for targets without one) and whose control can be lit. Hand the result to
    /// [`crate::MidiService::show_lights`].
    pub fn lights(&self, is_on: impl Fn(&T) -> Option<bool>, lit: u8) -> Vec<(Control, u8)> {
        self.mappings
            .iter()
            .filter(|m| m.control.light_message(0).is_some())
            .filter_map(|m| {
                let on = is_on(&m.target)?;
                let l = self.light_for(m, lit);
                Some((m.control, if on { l.on } else { l.off }))
            })
            .collect()
    }

    /// MIDI Learn: the next message that can drive `target` binds to it (see [`learn_control`]).
    pub fn start_learn(&mut self, target: T) {
        self.learning = Some(target);
    }

    pub fn cancel_learn(&mut self) {
        self.learning = None;
    }

    pub fn learning(&self) -> Option<&T> {
        self.learning.as_ref()
    }

    /// Whether the map changed since the last call (to save it only then).
    pub fn take_changed(&mut self) -> bool {
        std::mem::take(&mut self.changed)
    }

    pub fn to_json(&self) -> String
    where
        T: Serialize,
    {
        serde_json::to_string_pretty(self).expect("MIDI mappings serialize")
    }

    pub fn from_json(text: &str) -> serde_json::Result<Self>
    where
        T: serde::de::DeserializeOwned,
    {
        serde_json::from_str(text)
    }
}

impl<T: MidiTarget> MidiMap<T> {
    /// What `msg` does, ignoring MIDI Learn.
    pub fn action_for(&self, msg: Message) -> Option<Action<T>> {
        self.mapping_for(msg)?.action(msg)
    }

    /// Handles one message: finishes MIDI Learn if one is waiting (the message then does nothing
    /// else), otherwise returns the action of the mapping it belongs to.
    pub fn handle(&mut self, msg: Message) -> Option<MapOutcome<T>> {
        if let Some(target) = self.learning.take() {
            return match learn_control(&target, msg) {
                Some(control) => {
                    self.assign(control, target.clone());
                    Some(MapOutcome::Learned { control, target })
                }
                None => {
                    self.learning = Some(target);
                    None
                }
            };
        }
        self.action_for(msg).map(MapOutcome::Action)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A stand-in for an app's target enum.
    #[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
    enum T {
        Preset { slot: u8 },
        Bypass,
        Block { block: usize },
        Hold,
        Volume,
        PresetNumber,
    }

    impl MidiTarget for T {
        fn kind(&self) -> TargetKind {
            match self {
                T::Preset { .. } => TargetKind::Trigger,
                T::Bypass | T::Block { .. } | T::Hold => TargetKind::OnOff,
                T::Volume | T::PresetNumber => TargetKind::Continuous,
            }
        }
        fn default_mode(&self) -> Mode {
            if *self == T::Hold {
                Mode::Momentary
            } else {
                Mode::Latching
            }
        }
    }

    const PAD: Control = Control::Note { channel: 0, note: 36 };
    const SWITCH: Control = Control::Cc { channel: 0, cc: 80 };
    const PEDAL: Control = Control::Cc { channel: 0, cc: 11 };

    fn cc(cc: u8, value: u8) -> Message {
        Message::Cc { channel: 0, cc, value }
    }
    fn note(note: u8, velocity: u8) -> Message {
        Message::Note { channel: 0, note, velocity }
    }
    fn pc(channel: u8, program: u8) -> Message {
        Message::Program { channel, program }
    }
    fn act(map: &mut MidiMap<T>, msg: Message) -> Option<Action<T>> {
        match map.handle(msg) {
            Some(MapOutcome::Action(a)) => Some(a),
            Some(MapOutcome::Learned { .. }) => panic!("unexpected learn"),
            None => None,
        }
    }
    fn map_with(pairs: &[(Control, T)]) -> MidiMap<T> {
        let mut m = MidiMap::default();
        for (c, t) in pairs {
            m.assign(*c, t.clone());
        }
        m.take_changed();
        m
    }

    // ---- the latching rule ----

    #[test]
    fn latching_flips_on_every_value_of_64_or_more_and_ignores_the_rest() {
        let mut m = map_with(&[(SWITCH, T::Bypass)]);
        assert_eq!(m.mapping_of(&T::Bypass).unwrap().mode(), Mode::Latching, "latching is the default");
        for v in [64, 100, 127] {
            assert_eq!(act(&mut m, cc(80, v)), Some(Action::Toggle(T::Bypass)), "value {v}");
        }
        for v in [0, 1, 63] {
            assert_eq!(act(&mut m, cc(80, v)), None, "value {v} is a release and is ignored");
        }
    }

    #[test]
    fn a_latching_hardware_switch_needs_two_presses_per_flip_in_latching_mode() {
        // The switch alternates 127 and 0 on successive presses.
        let mut m = map_with(&[(SWITCH, T::Bypass)]);
        let flips = [127, 0, 127, 0].iter().filter(|&&v| act(&mut m, cc(80, v)).is_some()).count();
        assert_eq!(flips, 2, "four presses, two flips");
    }

    #[test]
    fn momentary_follows_the_value_and_suits_latching_switches() {
        let mut m = map_with(&[(SWITCH, T::Bypass)]);
        assert!(m.set_mode(&T::Bypass, Some(Mode::Momentary)));
        assert_eq!(act(&mut m, cc(80, 127)), Some(Action::Set(T::Bypass, true)));
        assert_eq!(act(&mut m, cc(80, 0)), Some(Action::Set(T::Bypass, false)));
        assert_eq!(act(&mut m, cc(80, 64)), Some(Action::Set(T::Bypass, true)));
        assert_eq!(act(&mut m, cc(80, 63)), Some(Action::Set(T::Bypass, false)));
    }

    #[test]
    fn notes_press_on_velocity_and_release_on_note_off() {
        let mut m = map_with(&[(PAD, T::Block { block: 2 })]);
        assert_eq!(act(&mut m, note(36, 1)), Some(Action::Toggle(T::Block { block: 2 })), "any velocity above 0 presses");
        assert_eq!(act(&mut m, note(36, 0)), None);
        assert_eq!(act(&mut m, Message::parse(&[0x80, 36, 64]).unwrap()), None, "Note Off is a release");
        m.set_mode(&T::Block { block: 2 }, Some(Mode::Momentary));
        assert_eq!(act(&mut m, note(36, 90)), Some(Action::Set(T::Block { block: 2 }, true)));
        assert_eq!(act(&mut m, note(36, 0)), Some(Action::Set(T::Block { block: 2 }, false)));
    }

    #[test]
    fn a_target_can_default_to_momentary() {
        let mut m = map_with(&[(PAD, T::Hold)]);
        assert_eq!(act(&mut m, note(36, 100)), Some(Action::Set(T::Hold, true)));
        assert_eq!(act(&mut m, note(36, 0)), Some(Action::Set(T::Hold, false)));
        m.set_mode(&T::Hold, Some(Mode::Latching));
        assert_eq!(act(&mut m, note(36, 100)), Some(Action::Toggle(T::Hold)));
    }

    #[test]
    fn triggers_fire_on_press_only() {
        let mut m = map_with(&[(PAD, T::Preset { slot: 3 }), (SWITCH, T::Preset { slot: 4 })]);
        assert_eq!(act(&mut m, note(36, 127)), Some(Action::Trigger(T::Preset { slot: 3 })));
        assert_eq!(act(&mut m, note(36, 0)), None);
        assert_eq!(act(&mut m, cc(80, 127)), Some(Action::Trigger(T::Preset { slot: 4 })));
        assert_eq!(act(&mut m, cc(80, 0)), None);
    }

    // ---- lookups, Program Change ----

    #[test]
    fn lookups_match_channel_and_number() {
        let m = map_with(&[(PAD, T::Bypass), (PEDAL, T::Volume)]);
        assert_eq!(m.target_of(PAD), Some(&T::Bypass));
        assert_eq!(m.control_of(&T::Volume), Some(PEDAL));
        assert_eq!(m.target_of(Control::Note { channel: 1, note: 36 }), None, "other channel");
        assert_eq!(m.target_of(Control::Cc { channel: 0, cc: 36 }), None, "a CC isn't a note");
        assert_eq!(m.action_for(Message::Note { channel: 1, note: 36, velocity: 127 }), None);
    }

    #[test]
    fn program_changes_trigger_their_own_mapping_before_the_catch_all() {
        let mut m = map_with(&[
            (Control::Program { channel: 0, program: 5 }, T::Preset { slot: 0 }),
            (Control::ProgramAny { channel: 0 }, T::PresetNumber),
            (Control::Program { channel: 1, program: 7 }, T::Bypass),
        ]);
        assert_eq!(act(&mut m, pc(0, 5)), Some(Action::Trigger(T::Preset { slot: 0 })), "exact mapping wins");
        assert_eq!(act(&mut m, pc(0, 0)), Some(Action::Value(T::PresetNumber, 0)));
        assert_eq!(act(&mut m, pc(0, 42)), Some(Action::Value(T::PresetNumber, 42)), "the number is the value");
        assert_eq!(act(&mut m, pc(1, 7)), Some(Action::Toggle(T::Bypass)), "a program change is a press");
        assert_eq!(act(&mut m, pc(1, 8)), None, "no catch-all on channel 2");
        assert_eq!(act(&mut m, pc(2, 42)), None);
    }

    // ---- scaling ----

    #[test]
    fn continuous_values_pass_through_unscaled_by_default() {
        let mut m = map_with(&[(PEDAL, T::Volume)]);
        for v in [0, 1, 63, 64, 126, 127] {
            assert_eq!(act(&mut m, cc(11, v)), Some(Action::Value(T::Volume, v)));
        }
    }

    #[test]
    fn output_range_scales_and_can_reverse() {
        let r = |a, b| Range::new(a, b);
        assert_eq!(scale(0, Range::FULL, r(20, 100)), 20);
        assert_eq!(scale(127, Range::FULL, r(20, 100)), 100);
        assert_eq!(scale(64, Range::FULL, r(20, 100)), 60);
        assert_eq!(scale(0, Range::FULL, r(127, 0)), 127);
        assert_eq!(scale(127, Range::FULL, r(127, 0)), 0);
        assert_eq!(scale(100, Range::FULL, r(127, 0)), 27);
        assert_eq!(scale(50, Range::FULL, r(200, 255)), 127, "outputs stay within 0..127");
    }

    #[test]
    fn input_range_calibrates_an_expression_pedal() {
        let mut m = map_with(&[(PEDAL, T::Volume)]);
        m.set_input_range(&T::Volume, Some(Range::new(3, 124)));
        assert_eq!(act(&mut m, cc(11, 3)), Some(Action::Value(T::Volume, 0)), "heel reaches the bottom");
        assert_eq!(act(&mut m, cc(11, 124)), Some(Action::Value(T::Volume, 127)), "toe reaches the top");
        assert_eq!(act(&mut m, cc(11, 0)), Some(Action::Value(T::Volume, 0)), "below the range stays at the bottom");
        assert_eq!(act(&mut m, cc(11, 127)), Some(Action::Value(T::Volume, 127)));
        m.set_output_range(&T::Volume, Some(Range::new(10, 90)));
        assert_eq!(act(&mut m, cc(11, 3)), Some(Action::Value(T::Volume, 10)));
        assert_eq!(act(&mut m, cc(11, 124)), Some(Action::Value(T::Volume, 90)));
        // A pedal wired backwards: reverse the input range.
        m.set_input_range(&T::Volume, Some(Range::new(124, 3)));
        assert_eq!(act(&mut m, cc(11, 124)), Some(Action::Value(T::Volume, 10)));
        // A degenerate range acts as a threshold.
        assert_eq!(scale(70, Range::new(64, 64), Range::FULL), 127);
        assert_eq!(scale(10, Range::new(64, 64), Range::FULL), 0);
    }

    // ---- learn ----

    #[test]
    fn learn_binds_the_next_message_and_consumes_it() {
        let mut m = MidiMap::<T>::default();
        m.start_learn(T::Bypass);
        assert_eq!(m.learning(), Some(&T::Bypass));
        assert_eq!(m.handle(note(36, 0)), None, "a release doesn't bind");
        assert_eq!(m.learning(), Some(&T::Bypass), "still listening");
        assert_eq!(m.handle(note(36, 100)), Some(MapOutcome::Learned { control: PAD, target: T::Bypass }));
        assert_eq!(m.learning(), None);
        assert!(m.take_changed());
        assert_eq!(act(&mut m, note(36, 100)), Some(Action::Toggle(T::Bypass)), "now mapped");
    }

    #[test]
    fn learn_takes_ccs_at_any_value_and_programs() {
        let mut m = MidiMap::<T>::default();
        m.start_learn(T::Volume);
        assert_eq!(m.handle(cc(11, 0)), Some(MapOutcome::Learned { control: PEDAL, target: T::Volume }), "a fader at 0 binds");
        m.start_learn(T::Preset { slot: 1 });
        assert_eq!(
            m.handle(pc(2, 9)),
            Some(MapOutcome::Learned { control: Control::Program { channel: 2, program: 9 }, target: T::Preset { slot: 1 } })
        );
    }

    #[test]
    fn learning_a_continuous_target_skips_notes_and_turns_a_program_change_into_the_catch_all() {
        let mut m = MidiMap::<T>::default();
        m.start_learn(T::PresetNumber);
        assert_eq!(m.handle(note(36, 127)), None, "a pad can't set a level");
        assert_eq!(
            m.handle(pc(3, 17)),
            Some(MapOutcome::Learned { control: Control::ProgramAny { channel: 3 }, target: T::PresetNumber })
        );
        assert_eq!(act(&mut m, pc(3, 99)), Some(Action::Value(T::PresetNumber, 99)));
    }

    #[test]
    fn learn_and_assign_are_one_to_one_and_keep_the_targets_settings() {
        let mut m = map_with(&[(PAD, T::Bypass), (SWITCH, T::Block { block: 1 })]);
        m.set_mode(&T::Bypass, Some(Mode::Momentary));
        m.set_light(PAD, Some(Light { on: 5, off: 3 }));
        m.start_learn(T::Bypass);
        m.handle(cc(80, 127));
        assert_eq!(m.target_of(SWITCH), Some(&T::Bypass), "the switch now drives bypass");
        assert_eq!(m.control_of(&T::Block { block: 1 }), None, "the block lost its control");
        assert_eq!(m.target_of(PAD), None, "bypass left the pad");
        assert_eq!(m.mappings.len(), 1);
        let b = m.mapping_of(&T::Bypass).unwrap();
        assert_eq!(b.mode, Some(Mode::Momentary));
        assert_eq!(b.light, Some(Light { on: 5, off: 3 }));
    }

    #[test]
    fn cancel_learn_and_mapped_messages_while_learning() {
        let mut m = map_with(&[(PAD, T::Bypass)]);
        m.start_learn(T::Volume);
        m.cancel_learn();
        assert_eq!(act(&mut m, note(36, 100)), Some(Action::Toggle(T::Bypass)), "after cancel, mappings run again");
        m.start_learn(T::Preset { slot: 2 });
        assert!(matches!(m.handle(note(36, 100)), Some(MapOutcome::Learned { .. })), "while learning, a mapped control is re-bound, not run");
        assert_eq!(m.target_of(PAD), Some(&T::Preset { slot: 2 }));
    }

    #[test]
    fn edits_report_changes_only_when_something_changed() {
        let mut m = map_with(&[(PAD, T::Bypass)]);
        m.assign(PAD, T::Bypass);
        assert!(!m.take_changed(), "re-assigning the same pair is no change");
        assert!(!m.set_mode(&T::Volume, Some(Mode::Momentary)), "unmapped target");
        assert!(m.set_mode(&T::Bypass, Some(Mode::Momentary)));
        assert!(!m.set_mode(&T::Bypass, Some(Mode::Momentary)));
        assert!(m.take_changed());
        m.forget(&T::Volume);
        assert!(!m.take_changed());
        m.forget(&T::Bypass);
        assert!(m.take_changed());
        assert!(m.mappings.is_empty());
    }

    // ---- lights ----

    #[test]
    fn lights_follow_state_and_fall_back_to_default_then_lit() {
        let mut m = map_with(&[
            (PAD, T::Bypass),
            (Control::Note { channel: 0, note: 37 }, T::Block { block: 0 }),
            (PEDAL, T::Volume),
            (Control::Program { channel: 0, program: 1 }, T::Hold),
        ]);
        m.set_light(PAD, Some(Light { on: 5, off: 3 }));
        let state = |t: &T| match t {
            T::Bypass => Some(true),
            T::Block { .. } => Some(false),
            T::Hold => Some(true),
            _ => None,
        };
        assert_eq!(m.lights(state, 127), vec![(PAD, 5), (Control::Note { channel: 0, note: 37 }, 0)], "program changes can't light");
        m.set_default_light(Some(Light { on: 21, off: 1 }));
        assert_eq!(m.lights(state, 127)[1], (Control::Note { channel: 0, note: 37 }, 1));
        m.reset_lights();
        assert_eq!(m.lights(state, 127)[0], (PAD, 21));
    }

    // ---- serde ----

    #[test]
    fn round_trips_through_json_with_every_field() {
        let mut m = map_with(&[(PAD, T::Bypass), (PEDAL, T::Volume), (Control::ProgramAny { channel: 4 }, T::PresetNumber)]);
        m.set_mode(&T::Bypass, Some(Mode::Momentary));
        m.set_input_range(&T::Volume, Some(Range::new(3, 124)));
        m.set_output_range(&T::Volume, Some(Range::new(127, 0)));
        m.set_light(PAD, Some(Light { on: 1, off: 0 }));
        m.set_default_light(Some(Light { on: 21, off: 0 }));
        m.start_learn(T::Hold);
        let back = MidiMap::<T>::from_json(&m.to_json()).unwrap();
        assert_eq!(back, m);
        assert_eq!(back.learning(), None, "learning isn't saved");
    }

    /// The layout OpenRig controller mapping files already use loads unchanged, and a map that
    /// uses none of the new fields is written back without them.
    #[test]
    fn existing_controller_files_load_and_write_back_unchanged() {
        let file = r#"{
  "mappings": [
    {
      "control": {
        "Note": {
          "channel": 0,
          "note": 56
        }
      },
      "target": "Bypass",
      "light": {
        "on": 5,
        "off": 3
      }
    },
    {
      "control": {
        "Cc": {
          "channel": 1,
          "cc": 48
        }
      },
      "target": {
        "Block": {
          "block": 2
        }
      }
    }
  ],
  "default_light": {
    "on": 21,
    "off": 0
  }
}"#;
        let m = MidiMap::<T>::from_json(file).unwrap();
        assert_eq!(m.mappings.len(), 2);
        assert_eq!(m.target_of(Control::Cc { channel: 1, cc: 48 }), Some(&T::Block { block: 2 }));
        assert_eq!(m.mappings[1].mode, None);
        assert_eq!(m.to_json(), file, "written back byte for byte");
        // Without default_light it is optional too.
        let bare = r#"{"mappings":[]}"#;
        assert!(MidiMap::<T>::from_json(bare).unwrap().mappings.is_empty());
    }

    #[test]
    fn new_fields_and_controls_have_readable_json() {
        let mut m = map_with(&[(Control::ProgramAny { channel: 0 }, T::PresetNumber), (SWITCH, T::Bypass)]);
        m.set_mode(&T::Bypass, Some(Mode::Momentary));
        m.set_output_range(&T::PresetNumber, Some(Range::new(0, 63)));
        let v: serde_json::Value = serde_json::from_str(&m.to_json()).unwrap();
        assert_eq!(v["mappings"][0]["control"], serde_json::json!({"ProgramAny": {"channel": 0}}));
        assert_eq!(v["mappings"][0]["output_range"], serde_json::json!({"min": 0, "max": 63}));
        assert_eq!(v["mappings"][1]["mode"], serde_json::json!("Momentary"));
        assert!(v["mappings"][1].get("input_range").is_none());
    }

    #[test]
    fn control_labels() {
        assert_eq!(PAD.short_label(), "N 36");
        assert_eq!(Control::Cc { channel: 1, cc: 20 }.short_label(), "CC 20·2");
        assert_eq!(Control::Program { channel: 0, program: 5 }.short_label(), "PC 5");
        assert_eq!(Control::ProgramAny { channel: 15 }.short_label(), "PC any·16");
        assert_eq!(SWITCH.describe(), "control 80 (ch 1)");
        assert_eq!(Control::ProgramAny { channel: 2 }.describe(), "any program (ch 3)");
    }
}
