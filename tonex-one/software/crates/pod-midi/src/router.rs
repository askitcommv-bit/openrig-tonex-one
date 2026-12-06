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
    ToggleDiRec,
    ToggleDiPlay,
    TogglePanel(String),
    SetCc { cc: u8, value: u8 },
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
            (Target::TonexPreset { slot }, _) if pressed => Some(TonexAction::SelectSlot(*slot)),
            (Target::TonexBypass, _) if pressed => Some(TonexAction::ToggleBypass),
            (Target::TonexTuner, _) if pressed => Some(TonexAction::ToggleTuner),
            (Target::TonexTrails, _) if pressed => Some(TonexAction::ToggleTrails),
            (Target::TonexToggleBlock { block }, _) if pressed => Some(TonexAction::ToggleBlock(*block)),
            (Target::TonexSave, _) if pressed => Some(TonexAction::SaveSlot),
            (Target::TonexStompMode { mode }, _) if pressed => Some(TonexAction::SetStompMode(*mode)),
            (Target::TonexAbCompare, _) if pressed => Some(TonexAction::AbCompare),
            (Target::TonexTapTempo, _) if pressed => Some(TonexAction::TapTempo),
            (Target::TonexSplitToggle, _) if pressed => Some(TonexAction::ToggleSplit),
            (Target::TonexSplitBlend, Message::Cc { value, .. }) => Some(TonexAction::SetSplitBlend(value)),
            (Target::TonexDiRec, _) if pressed => Some(TonexAction::ToggleDiRec),
            (Target::TonexDiPlay, _) if pressed => Some(TonexAction::ToggleDiPlay),
            (Target::TonexTogglePanel { panel }, _) if pressed => Some(TonexAction::TogglePanel(panel.clone())),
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
