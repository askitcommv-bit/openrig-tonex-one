//! Incoming MIDI -> ToneX One actions, MIDI Learn, and pad LED feedback.

use crate::map::{Control, Light, Mapping, MidiMap, Target};
use crate::Message;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TonexAction {
    SelectSlot(u8),
    ToggleBypass,
    ToggleTuner,
    ToggleTrails,
    ToggleBlock(usize),
    SaveSlot,
    SetStompMode(u8),
    AbCompare,
    TapTempo,
    ToggleSplit,
    SetSplitBlend(u8),
    FreezeTrigger(bool),
    ToggleDelayKillDry,
    ToggleDiRec,
    ToggleDiPlay,
    TogglePanel(String),
    SetCc { cc: u8, value: u8 },
    SetFxParam { block: usize, pidx: usize, value: u8 },
    /// Looper loop 0..2: select it and tap the stomp on it.
    LooperTap(u8),
    LooperStop(u8),
    LooperClear(u8),
    SetLooperLevel { index: u8, value: u8 },
    /// Loop `index`'s Bass / Mid / Treble (`band` 0..2) to `value` (64 = flat).
    SetLooperTone { index: u8, band: u8, value: u8 },
    ToggleAutosave,
}

/// What pressing a key or a MIDI button mapped to `target` does. `None` for continuous targets
/// (they need a value) and for functions of OpenRig for POD HD Pro.
pub fn press_action(target: &Target) -> Option<TonexAction> {
    Some(match target {
        Target::TonexPreset { slot } => TonexAction::SelectSlot(*slot),
        Target::TonexBypass => TonexAction::ToggleBypass,
        Target::TonexTuner => TonexAction::ToggleTuner,
        Target::TonexTrails => TonexAction::ToggleTrails,
        Target::TonexToggleBlock { block } => TonexAction::ToggleBlock(*block),
        Target::TonexSave => TonexAction::SaveSlot,
        Target::TonexStompMode { mode } => TonexAction::SetStompMode(*mode),
        Target::TonexAbCompare => TonexAction::AbCompare,
        Target::TonexTapTempo => TonexAction::TapTempo,
        Target::TonexSplitToggle => TonexAction::ToggleSplit,
        Target::TonexFreezeTrigger => TonexAction::FreezeTrigger(true),
        Target::TonexDelayKillDry => TonexAction::ToggleDelayKillDry,
        Target::TonexDiRec => TonexAction::ToggleDiRec,
        Target::TonexDiPlay => TonexAction::ToggleDiPlay,
        Target::TonexTogglePanel { panel } => TonexAction::TogglePanel(panel.clone()),
        Target::TonexLoopTap { index } => TonexAction::LooperTap(*index),
        Target::TonexLoopStop { index } => TonexAction::LooperStop(*index),
        Target::TonexLoopClear { index } => TonexAction::LooperClear(*index),
        Target::TonexAutosave => TonexAction::ToggleAutosave,
        _ => return None,
    })
}

pub struct Router {
    map: MidiMap,
    learning: Option<Target>,
    changed: bool,
}

impl Router {
    pub fn new(map: MidiMap) -> Self {
        Router { map, learning: None, changed: false }
    }

    pub fn map(&self) -> &MidiMap {
        &self.map
    }

    pub fn learn(&mut self, target: Target) {
        self.learning = Some(target);
    }

    pub fn cancel_learn(&mut self) {
        self.learning = None;
    }

    pub fn learning(&self) -> Option<&Target> {
        self.learning.as_ref()
    }

    pub fn forget(&mut self, target: &Target) {
        self.map.forget_target(target);
        self.changed = true;
    }

    pub fn clear(&mut self) {
        self.map.clear();
        self.changed = true;
    }

    pub fn replace(&mut self, map: MidiMap) {
        self.map = map;
        self.learning = None;
        self.changed = true;
    }

    pub fn take_changed(&mut self) -> bool {
        std::mem::take(&mut self.changed)
    }

    pub fn handle_tonex(&mut self, msg: Message, allow_learn: bool) -> Option<TonexAction> {
        let pressed = match msg {
            Message::Note { velocity, .. } => velocity > 0,
            Message::Cc { value, .. } => value >= 64,
        };
        if allow_learn && self.learning.is_some() {
            let target = self.learning.take().unwrap();
            if pressed || matches!(msg, Message::Cc { .. }) {
                self.map.assign(msg.control(), target);
                self.changed = true;
            } else {
                self.learning = Some(target);
            }
            return None;
        }
        let target = self.map.target_of(msg.control())?;
        match (target, msg) {
            (Target::TonexParam { cc }, Message::Cc { value, .. }) => Some(TonexAction::SetCc { cc: *cc, value }),
            (Target::TonexFxParam { block, pidx }, Message::Cc { value, .. }) => {
                Some(TonexAction::SetFxParam { block: *block, pidx: *pidx, value })
            }
            (Target::TonexSplitBlend, Message::Cc { value, .. }) => Some(TonexAction::SetSplitBlend(value)),
            (Target::TonexLoopLevel { index }, Message::Cc { value, .. }) => {
                Some(TonexAction::SetLooperLevel { index: *index, value })
            }
            (Target::TonexLoopTone { index, band }, Message::Cc { value, .. }) => {
                Some(TonexAction::SetLooperTone { index: *index, band: *band, value })
            }
            (Target::TonexFreezeTrigger, _) => Some(TonexAction::FreezeTrigger(pressed)),
            (t, _) if pressed => press_action(t),
            _ => None,
        }
    }

    /// Light value for every mapping whose function has an on/off state (see
    /// [`crate::tonex::target_is_on`]), the same as the pedal sends when the controller is plugged
    /// into it. `lit` = the controller's usual "lit" value, for mappings without their own light.
    pub fn tonex_leds(&self, state: &crate::tonex::TonexLedState, lit: u8) -> Vec<(Control, u8)> {
        self.map
            .mappings
            .iter()
            .filter_map(|m| {
                let on = crate::tonex::target_is_on(&m.target, state)?;
                let l = self.map.light_for(m, lit);
                Some((m.control, if on { l.on } else { l.off }))
            })
            .collect()
    }

    /// Sets the default light (for mappings without their own values).
    pub fn set_default_light(&mut self, light: Option<Light>) {
        if self.map.default_light != light {
            self.map.default_light = light;
            self.changed = true;
        }
    }

    /// Every mapping goes back to the default light.
    pub fn reset_lights(&mut self) {
        for m in &mut self.map.mappings {
            if m.light.take().is_some() {
                self.changed = true;
            }
        }
    }

    pub fn set_light(&mut self, control: Control, light: Option<Light>) {
        if self.map.set_light(control, light) {
            self.changed = true;
        }
    }

    /// Takes in mappings made on the pedal itself (ALT + controller button): each replaces whatever
    /// its control or target did before, like learning it here.
    pub fn import(&mut self, mappings: &[Mapping]) {
        for m in mappings {
            self.map.assign(m.control, m.target.clone());
            self.map.set_light(m.control, m.light);
            self.changed = true;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn router_with(pairs: &[(Control, Target)]) -> Router {
        let mut map = MidiMap::default();
        for (c, t) in pairs {
            map.assign(*c, t.clone());
        }
        Router::new(map)
    }

    fn pad(note: u8, velocity: u8) -> Message {
        Message::Note { channel: 0, note, velocity }
    }

    #[test]
    fn looper_pads_tap_their_loop_and_ignore_the_release() {
        let mut r = router_with(&[
            (Control::Note { channel: 0, note: 40 }, Target::TonexLoopTap { index: 1 }),
            (Control::Note { channel: 0, note: 41 }, Target::TonexLoopStop { index: 2 }),
            (Control::Note { channel: 0, note: 42 }, Target::TonexLoopClear { index: 0 }),
            (Control::Note { channel: 0, note: 43 }, Target::TonexAutosave),
        ]);
        assert_eq!(r.handle_tonex(pad(40, 100), false), Some(TonexAction::LooperTap(1)));
        assert_eq!(r.handle_tonex(pad(40, 0), false), None, "a release does nothing");
        assert_eq!(r.handle_tonex(pad(41, 90), false), Some(TonexAction::LooperStop(2)));
        assert_eq!(r.handle_tonex(pad(42, 90), false), Some(TonexAction::LooperClear(0)));
        assert_eq!(r.handle_tonex(pad(43, 90), false), Some(TonexAction::ToggleAutosave));
    }

    #[test]
    fn a_fader_sets_a_loops_volume() {
        let mut r = router_with(&[(Control::Cc { channel: 0, cc: 21 }, Target::TonexLoopLevel { index: 2 })]);
        for value in [0u8, 63, 64, 127] {
            assert_eq!(
                r.handle_tonex(Message::Cc { channel: 0, cc: 21, value }, false),
                Some(TonexAction::SetLooperLevel { index: 2, value })
            );
        }
    }

    #[test]
    fn a_knob_sets_a_loops_tone() {
        let mut r = router_with(&[(Control::Cc { channel: 0, cc: 22 }, Target::TonexLoopTone { index: 1, band: 2 })]);
        assert_eq!(
            r.handle_tonex(Message::Cc { channel: 0, cc: 22, value: 90 }, false),
            Some(TonexAction::SetLooperTone { index: 1, band: 2, value: 90 })
        );
        assert!(!Target::TonexLoopTone { index: 0, band: 0 }.is_key_mappable());
        assert_eq!(press_action(&Target::TonexLoopTone { index: 0, band: 0 }), None);
    }

    /// Keys and MIDI buttons share [`press_action`]: every function a key can be mapped to does
    /// the same when a MIDI button mapped to it is pressed.
    #[test]
    fn keys_and_midi_buttons_do_the_same() {
        let targets = [
            Target::TonexPreset { slot: 3 },
            Target::TonexBypass,
            Target::TonexTuner,
            Target::TonexTrails,
            Target::TonexToggleBlock { block: 2 },
            Target::TonexSave,
            Target::TonexStompMode { mode: 3 },
            Target::TonexAbCompare,
            Target::TonexTapTempo,
            Target::TonexSplitToggle,
            Target::TonexFreezeTrigger,
            Target::TonexDelayKillDry,
            Target::TonexDiRec,
            Target::TonexDiPlay,
            Target::TonexTogglePanel { panel: "tonex_flow".into() },
            Target::TonexLoopTap { index: 0 },
            Target::TonexLoopStop { index: 1 },
            Target::TonexLoopClear { index: 2 },
            Target::TonexAutosave,
        ];
        for (i, t) in targets.iter().enumerate() {
            assert!(t.is_key_mappable() && t.is_tonex(), "{t:?}");
            let key = press_action(t).unwrap_or_else(|| panic!("a key does nothing for {t:?}"));
            let mut r = router_with(&[(Control::Note { channel: 0, note: i as u8 }, t.clone())]);
            assert_eq!(r.handle_tonex(pad(i as u8, 127), false), Some(key), "{t:?}");
        }
        assert!(!Target::TonexLoopLevel { index: 0 }.is_key_mappable());
        assert_eq!(press_action(&Target::TonexLoopLevel { index: 0 }), None);
    }
}
