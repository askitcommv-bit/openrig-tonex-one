//! Incoming MIDI -> ToneX One actions, MIDI Learn, and pad LED feedback.

use crate::map::{Control, MidiMap, Target};
use crate::Message;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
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
            _ => None,
        }
    }

    pub fn tonex_leds(&self, active_slot: u8, bypass: bool) -> Vec<(Control, bool)> {
        self.map
            .mappings
            .iter()
            .filter(|m| matches!(m.control, Control::Note { .. }))
            .filter_map(|m| match &m.target {
                Target::TonexPreset { slot } => Some((m.control, *slot == active_slot)),
                Target::TonexBypass => Some((m.control, !bypass)),
                _ => None,
            })
            .collect()
    }
}
