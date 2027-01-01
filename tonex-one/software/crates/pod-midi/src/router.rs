//! Incoming MIDI -> ToneX One actions, MIDI Learn, and pad LED feedback.

use crate::map::{press_for, Control, Light, Mapping, MidiMap, Press, Target};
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
    BeatOne,
    ToggleSplit,
    SetSplitBlend(u8),
    FreezeTrigger(bool),
    ToggleDelayKillDry,
    ToggleDiRec,
    ToggleDiPlay,
    TogglePanel(String),
    SetCc { cc: u8, value: u8 },
    SetFxParam { block: usize, pidx: usize, value: u8 },
    /// A controller's `value` for a setting besides the four knobs ([`crate::tonex_extras`]).
    SetFxExtra { block: usize, idx: u8, value: u8 },
    /// Looper loop 0..2: select it and tap the stomp on it.
    LooperTap(u8),
    LooperStop(u8),
    LooperClear(u8),
    SetLooperLevel { index: u8, value: u8 },
    /// Loop `index`'s Bass / Mid / Treble (`band` 0..2) to `value` (64 = flat).
    SetLooperTone { index: u8, band: u8, value: u8 },
    /// Loop 0..2 (or all, 3): reverse / half speed flipped (all: on for every loop unless all have it).
    ToggleLooperReverse(u8),
    ToggleLooperHalf(u8),
    ToggleAutosave,
    /// The pedal's knob lock (Pedal Lock) flipped.
    ToggleKnobLock,
    /// Per-preset OUTPUT block 180 deg phase invert flipped.
    ToggleOutPhase,
    /// Select per-preset Scene 0..=3 (gapless snapshot).
    SelectScene(u8),
    /// Jump directly to preset `slot` (0..=149) on `scene` (0..=3) in one press.
    SelectSlotScene { slot: u8, scene: u8 },
    /// Cycle to next (`forward: true`) or previous (`forward: false`) scene in the active preset.
    StepScene { forward: bool },
    /// Switch a block to a type with its own settings (on/off stays).
    SetBlockType { block: usize, model: u8 },
    /// Step to the previous (`forward: false`) or next valid preset slot (matching firmware
    /// `MM_ACT_PREV_SLOT` / `MM_ACT_NEXT_SLOT` standalone behavior).
    StepPreset { forward: bool },
    /// Step backward (`forward: false`) or forward (`forward: true`) across preset banks (app-run).
    StepBank { forward: bool },
    /// Jump directly to 0-based preset bank `bank` (app-run).
    SelectBank { bank: u8 },
    /// An on/off function set to on or off (a mapping with "On/Off by value").
    SetSwitch(Switch, bool),
}

/// The on/off functions a mapping can set by value. "On" is what the mapping's light shows as
/// on ([`crate::tonex::target_is_on`]): for `Bypass`, the rig playing (not bypassed).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Switch {
    Bypass,
    Tuner,
    Trails,
    Block(usize),
    Split,
    DelayKillDry,
    Autosave,
    KnobLock,
    OutPhase,
    LoopReverse(u8),
    LoopHalf(u8),
}

/// The [`Switch`] behind an on/off target ([`Target::is_switch`]).
pub fn switch_of(target: &Target) -> Option<Switch> {
    Some(match target {
        Target::TonexBypass => Switch::Bypass,
        Target::TonexTuner => Switch::Tuner,
        Target::TonexTrails => Switch::Trails,
        Target::TonexToggleBlock { block } => Switch::Block(*block),
        Target::TonexSplitToggle => Switch::Split,
        Target::TonexDelayKillDry => Switch::DelayKillDry,
        Target::TonexAutosave => Switch::Autosave,
        Target::TonexKnobLock => Switch::KnobLock,
        Target::TonexOutPhase => Switch::OutPhase,
        Target::TonexLoopReverse { index } => Switch::LoopReverse(*index),
        Target::TonexLoopHalf { index } => Switch::LoopHalf(*index),
        _ => return None,
    })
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
        Target::TonexBeatOne => TonexAction::BeatOne,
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
        Target::TonexKnobLock => TonexAction::ToggleKnobLock,
        Target::TonexOutPhase => TonexAction::ToggleOutPhase,
        Target::TonexScene { scene } => TonexAction::SelectScene((*scene).min(3)),
        Target::TonexSlotScene { slot, scene } => TonexAction::SelectSlotScene { slot: *slot, scene: (*scene).min(3) },
        Target::TonexNextScene => TonexAction::StepScene { forward: true },
        Target::TonexPrevScene => TonexAction::StepScene { forward: false },
        Target::TonexLoopReverse { index } => TonexAction::ToggleLooperReverse(*index),
        Target::TonexLoopHalf { index } => TonexAction::ToggleLooperHalf(*index),
        Target::TonexSetBlockType { block, model } => TonexAction::SetBlockType { block: *block, model: *model },
        Target::TonexPreviousPreset => TonexAction::StepPreset { forward: false },
        Target::TonexNextPreset => TonexAction::StepPreset { forward: true },
        Target::TonexPreviousBank => TonexAction::StepBank { forward: false },
        Target::TonexNextBank => TonexAction::StepBank { forward: true },
        Target::TonexBank { bank } => TonexAction::SelectBank { bank: *bank },
        _ => return None,
    })
}

/// What one mapping does with `msg`. Tap and hold mappings do nothing here: they run when their
/// timing says so ([`Router::timed_actions`]).
fn action_for(mapping: &Mapping, msg: Message) -> Option<TonexAction> {
    if !mapping.press.is_any() {
        return None;
    }
    let pressed = msg.is_press();
    if mapping.by_value {
        if let Some(sw) = switch_of(&mapping.target) {
            return Some(TonexAction::SetSwitch(sw, pressed));
        }
    }
    match (&mapping.target, msg) {
        (Target::TonexParam { cc }, Message::Cc { value, .. }) => Some(TonexAction::SetCc { cc: *cc, value }),
        (Target::TonexFxParam { block, pidx }, Message::Cc { value, .. }) => {
            Some(TonexAction::SetFxParam { block: *block, pidx: *pidx, value })
        }
        (Target::TonexFxExtra { block, idx }, Message::Cc { value, .. }) => {
            Some(TonexAction::SetFxExtra { block: *block, idx: *idx, value })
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

/// What to do when a learn lands on a control that already runs other functions
/// ([`Router::pending_learn`], answered with [`Router::resolve_learn`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SharedChoice {
    /// The control runs only the new function (what learning did before a control could run several).
    Replace,
    /// The control runs the new function too: they all run.
    Add,
    /// A tap runs the new function, a 0.6 s hold the one it already ran ([`Router::tap_hold_partner`]).
    TapHold,
    /// Nothing changes.
    Cancel,
}

#[derive(Debug, Clone, Default)]
enum LearnState {
    #[default]
    Idle,
    /// The function being learned, when it will run, and its scope (`None` = Global, `Some(slot)` = per-preset).
    Listening(Target, Press, Option<u8>),
    /// A learned control that already runs other functions in the same scope, waiting for the user's [`SharedChoice`].
    PendingShared(Control, Target, Option<u8>),
}

pub struct Router {
    map: MidiMap,
    active_slot: Option<u8>,
    /// Per-channel MIDI Bank Select LSB (`CC 32`, `0..=127`) for Program Change slots `128..150`,
    /// matching firmware `midi_bank_on_cc` / `midi_bank_pc_slot` in `fw/midi_map.h` and `fw/main.c`.
    midi_bank_lsb: [u8; 16],
    learn_state: LearnState,
    changed: bool,
    /// The mapping a learn just made `(control, target, scope)`, until [`Router::take_learned`].
    learned: Option<(Control, Target, Option<u8>)>,
}

impl Router {
    pub fn new(map: MidiMap) -> Self {
        Router {
            map,
            active_slot: None,
            midi_bank_lsb: [0; 16],
            learn_state: LearnState::Idle,
            changed: false,
            learned: None,
        }
    }

    /// Sets the pedal's currently active 0-based hardware preset slot so per-preset overrides
    /// resolve against the live preset (falling back to Global on un-overridden controls).
    pub fn set_active_slot(&mut self, slot: Option<u8>) {
        self.active_slot = slot;
    }

    pub fn active_slot(&self) -> Option<u8> {
        self.active_slot
    }

    /// A learn that is waiting for the user: the control, the function being learned, and what the
    /// control already runs in the same scope (with " tap" / " hold" where it's timed).
    pub fn pending_learn(&self) -> Option<(Control, &Target, Vec<String>)> {
        let LearnState::PendingShared(control, target, scope) = &self.learn_state else {
            return None;
        };
        let others = self
            .map
            .others_on_in(*control, target, *scope)
            .into_iter()
            .map(|m| format!("{}{}", m.target.label(), m.press.suffix()))
            .collect();
        Some((*control, target, others))
    }

    /// The one function the pending learn's control runs on a press in the same scope, when
    /// "tap = the new one, hold = that one" makes sense (both act on a press and the control has a release).
    pub fn tap_hold_partner(&self) -> Option<&Target> {
        let LearnState::PendingShared(control, target, scope) = &self.learn_state else {
            return None;
        };
        let others = self.map.others_on_in(*control, target, *scope);
        match others.as_slice() {
            [m] if m.press.is_any()
                && press_for(m.control, &m.target, m.by_value, Press::Tap) == Press::Tap
                && press_for(*control, target, false, Press::Hold) == Press::Hold =>
            {
                Some(&m.target)
            }
            _ => None,
        }
    }

    /// Answers [`Router::pending_learn`].
    pub fn resolve_learn(&mut self, choice: SharedChoice) {
        if !matches!(self.learn_state, LearnState::PendingShared(..)) {
            return;
        }
        let partner = self.tap_hold_partner().cloned();
        let LearnState::PendingShared(control, target, scope) = std::mem::take(&mut self.learn_state) else {
            return;
        };
        match choice {
            SharedChoice::Cancel => return,
            SharedChoice::Replace => self.map.replace_with_scope(control, target.clone(), false, Press::Any, scope),
            SharedChoice::Add => self.map.assign_with_scope(control, target.clone(), false, Press::Any, scope),
            SharedChoice::TapHold => {
                self.map.assign_with_scope(control, target.clone(), false, Press::Tap, scope);
                if let Some(hold) = partner {
                    self.map.set_press_in(&hold, scope, Press::Hold);
                }
            }
        }
        self.learned = Some((control, target, scope));
        self.changed = true;
    }

    pub fn map(&self) -> &MidiMap {
        &self.map
    }

    /// Learns a Global mapping (`preset_slot = None`).
    pub fn learn(&mut self, target: Target) {
        self.learn_in(target, None);
    }

    /// Learns a mapping in `scope` (`None` = Global, `Some(slot)` = per-preset for `slot`).
    pub fn learn_in(&mut self, target: Target, scope: Option<u8>) {
        self.learn_state = LearnState::Listening(target, Press::Any, scope);
    }

    /// Learns a Global button that runs `target` when held 0.6 s.
    pub fn learn_hold(&mut self, target: Target) {
        self.learn_hold_in(target, None);
    }

    /// Learns a button in `scope` that runs `target` when held 0.6 s ([`MidiMap::assign_hold_in`]).
    pub fn learn_hold_in(&mut self, target: Target, scope: Option<u8>) {
        self.learn_state = LearnState::Listening(target, Press::Hold, scope);
    }

    pub fn cancel_learn(&mut self) {
        self.learn_state = LearnState::Idle;
    }

    pub fn learning(&self) -> Option<&Target> {
        match &self.learn_state {
            LearnState::Listening(t, _, _) => Some(t),
            LearnState::Idle | LearnState::PendingShared(..) => None,
        }
    }

    pub fn learning_press(&self) -> Option<Press> {
        match &self.learn_state {
            LearnState::Listening(_, p, _) => Some(*p),
            LearnState::Idle | LearnState::PendingShared(..) => None,
        }
    }

    pub fn learning_scope(&self) -> Option<u8> {
        match &self.learn_state {
            LearnState::Listening(_, _, scope) | LearnState::PendingShared(_, _, scope) => *scope,
            LearnState::Idle => None,
        }
    }

    /// Maps `control` to `target` by hand in Global scope; ends a learn.
    pub fn assign(&mut self, control: Control, target: Target, by_value: bool, press: Press) {
        self.assign_in(control, target, by_value, press, None);
    }

    /// Maps `control` to `target` by hand in `scope` (`None` = Global, `Some(slot)` = per-preset).
    pub fn assign_in(&mut self, control: Control, target: Target, by_value: bool, press: Press, scope: Option<u8>) {
        self.learn_state = LearnState::Idle;
        self.map.assign_with_scope(control, target, by_value, press, scope);
        self.changed = true;
    }

    /// [`Router::assign`], removing overlapping Global mappings on `control`.
    pub fn assign_replacing(&mut self, control: Control, target: Target, by_value: bool, press: Press) {
        self.assign_replacing_in(control, target, by_value, press, None);
    }

    /// [`Router::assign_in`], removing overlapping same-scope mappings on `control`.
    pub fn assign_replacing_in(
        &mut self,
        control: Control,
        target: Target,
        by_value: bool,
        press: Press,
        scope: Option<u8>,
    ) {
        self.learn_state = LearnState::Idle;
        self.map.replace_with_scope(control, target, by_value, press, scope);
        self.changed = true;
    }

    /// When the Global mapping for `target` runs (on the press, a tap or a hold).
    pub fn set_press(&mut self, target: &Target, press: Press) {
        self.set_press_in(target, None, press);
    }

    /// When the mapping for `(target, scope)` runs (on the press, a tap or a hold).
    pub fn set_press_in(&mut self, target: &Target, scope: Option<u8>, press: Press) {
        if self.map.set_press_in(target, scope, press) {
            self.changed = true;
        }
    }

    /// Moves the mapping for `(target, old_scope)` to `new_scope` (`None` = Global, `Some(slot)` =
    /// per-preset override) in place.
    pub fn set_scope_in(&mut self, target: &Target, old_scope: Option<u8>, new_scope: Option<u8>) {
        if self.map.set_scope_in(target, old_scope, new_scope) {
            self.changed = true;
        }
    }

    /// "Tap = this, hold = that" on one control, from the learn notice: `tap` and `hold` are two
    /// functions that share it.
    pub fn split_tap_hold(&mut self, tap: &Target, hold: &Target) {
        self.set_press(tap, Press::Tap);
        self.set_press(hold, Press::Hold);
    }

    /// True when a press of `control` has tap or hold mappings to time for the active preset.
    pub fn is_timed(&self, control: Control) -> bool {
        self.map.is_timed_in(control, self.active_slot)
    }

    /// What a tap (`Press::Tap`) or a hold (`Press::Hold`) of `control` runs for the active preset.
    pub fn timed_actions(&self, control: Control, press: Press) -> Vec<TonexAction> {
        self.map
            .mappings_for_in(control, self.active_slot)
            .into_iter()
            .filter(|m| m.press == press && !press.is_any())
            .filter_map(|m| press_action(&m.target))
            .collect()
    }

    pub fn forget(&mut self, target: &Target) {
        self.forget_in(target, None);
    }

    /// Removes `(target, scope)` and returns whether a mapping was removed.
    pub fn forget_in(&mut self, target: &Target, scope: Option<u8>) -> bool {
        if self.map.forget_target_in(target, scope) {
            self.changed = true;
            true
        } else {
            false
        }
    }

    pub fn clear(&mut self) {
        self.map.clear();
        self.midi_bank_lsb = [0; 16];
        self.changed = true;
    }

    pub fn replace(&mut self, map: MidiMap) {
        self.map = map;
        self.midi_bank_lsb = [0; 16];
        self.learn_state = LearnState::Idle;
        self.changed = true;
    }

    /// The control, function and scope a learn just mapped, once (to tell the user what it runs).
    pub fn take_learned_scoped(&mut self) -> Option<(Control, Target, Option<u8>)> {
        self.learned.take()
    }

    /// The control and function a learn just mapped, once (to tell the user what else it runs).
    pub fn take_learned(&mut self) -> Option<(Control, Target)> {
        self.learned.take().map(|(c, t, _)| (c, t))
    }

    pub fn take_changed(&mut self) -> bool {
        std::mem::take(&mut self.changed)
    }

    /// What `msg` does for the active preset: per-preset mappings on `active_slot` shadow Global
    /// mappings on the same control; un-overridden controls fall back to Global.
    pub fn handle_tonex(&mut self, msg: Message, allow_learn: bool) -> Vec<TonexAction> {
        if allow_learn && matches!(self.learn_state, LearnState::Listening(..)) {
            let LearnState::Listening(target, press, scope) = std::mem::take(&mut self.learn_state) else {
                unreachable!();
            };
            if msg.is_press() || (target.is_continuous() && matches!(msg, Message::Cc { .. })) {
                if press == Press::Hold {
                    self.map.assign_hold_in(msg.control(), target.clone(), scope);
                } else if !self.map.others_on_in(msg.control(), &target, scope).is_empty() {
                    self.learn_state = LearnState::PendingShared(msg.control(), target, scope);
                    return Vec::new();
                } else {
                    self.map.assign_with_scope(msg.control(), target.clone(), false, Press::Any, scope);
                }
                self.learned = Some((msg.control(), target, scope));
                self.changed = true;
            } else {
                self.learn_state = LearnState::Listening(target, press, scope);
            }
            return Vec::new();
        }
        if let Message::Cc { channel, cc: 32, value } = msg {
            self.midi_bank_lsb[(channel & 0x0F) as usize] = value & 0x7F;
        }
        let resolved = self.map.mappings_for_in(msg.control(), self.active_slot);
        let mut out = Vec::new();
        let mut bank_fired = false;
        if let Message::Pc { channel, program } = msg {
            let lsb = self.midi_bank_lsb[(channel & 0x0F) as usize];
            if lsb > 0 {
                let bank_slot = ((lsb as u16) << 7) | ((program & 0x7F) as u16);
                if bank_slot < crate::tonex::MAX_NUM_SLOTS as u16
                    && resolved
                        .iter()
                        .any(|m| m.press.is_any() && matches!(m.target, Target::TonexPreset { .. }))
                {
                    out.push(TonexAction::SelectSlot(bank_slot as u8));
                    bank_fired = true;
                }
            }
        }
        for m in resolved {
            if bank_fired && matches!(m.target, Target::TonexPreset { .. }) {
                continue;
            }
            if let Some(a) = action_for(m, msg) {
                out.push(a);
            }
        }
        out
    }

    /// Light value for every active mapping whose function has an on/off state. Per-preset
    /// overrides on `state.active_slot` drive their controls' LEDs instead of shadowed Global rows.
    /// Physical LED controls are normalized by `send_channel()` and deduplicated so shared
    /// controls (e.g. Tap + Hold, or omni + ch 1) prefer a lit (`on`) state over dark (`off`) and
    /// never emit conflicting duplicate wire messages.
    pub fn tonex_leds(&self, state: &crate::tonex::TonexLedState, lit: u8) -> Vec<(Control, u8)> {
        let cur = state.active_slot;
        let mut out: Vec<(Control, bool, u8)> = Vec::new();
        for m in &self.map.mappings {
            let active = match m.preset_slot {
                Some(s) => s == cur,
                None => !self
                    .map
                    .is_control_overridden_on(m.control.with_channel(m.control.send_channel()), cur),
            };
            if !active {
                continue;
            }
            let Some(on) = crate::tonex::target_is_on(&m.target, state) else {
                continue;
            };
            let phys = m.control.with_channel(m.control.send_channel());
            let l = self.map.light_for(m, lit);
            let val = if on { l.on } else { l.off };
            if let Some(existing) = out.iter_mut().find(|(c, _, _)| *c == phys) {
                if on && !existing.1 {
                    existing.1 = true;
                    existing.2 = val;
                }
            } else {
                out.push((phys, on, val));
            }
        }
        out.into_iter().map(|(c, _, v)| (c, v)).collect()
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

    /// "On/Off by value" on the Global mapping for `target`.
    pub fn set_by_value(&mut self, target: &Target, on: bool) {
        self.set_by_value_in(target, None, on);
    }

    /// "On/Off by value" on `(target, scope)` (see [`Mapping::by_value`]).
    pub fn set_by_value_in(&mut self, target: &Target, scope: Option<u8>, on: bool) {
        if self.map.set_by_value_in(target, scope, on) {
            self.changed = true;
        }
    }

    pub fn set_light(&mut self, target: &Target, light: Option<Light>) {
        self.set_light_in(target, None, light);
    }

    pub fn set_light_in(&mut self, target: &Target, scope: Option<u8>, light: Option<Light>) {
        if self.map.set_light_in(target, scope, light) {
            self.changed = true;
        }
    }

    /// Takes in mappings pulled or learned from the pedal itself, preserving their scope
    /// (`None` = Global, `Some(slot)` = per-preset override on FW v1.4.44+).
    pub fn import(&mut self, mappings: &[Mapping]) {
        for m in mappings {
            if matches!(m.target, Target::TonexPreset { .. }) {
                self.map.mappings.retain(|o| {
                    o.preset_slot != m.preset_slot
                        || o.control != m.control
                        || !matches!(o.target, Target::TonexPreset { .. })
                });
            }
            self.map.assign_with_scope(m.control, m.target.clone(), m.by_value, m.press, m.preset_slot);
            self.map.set_light_in(&m.target, m.preset_slot, m.light);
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
        assert_eq!(r.handle_tonex(pad(40, 100), false), vec![TonexAction::LooperTap(1)]);
        assert_eq!(r.handle_tonex(pad(40, 0), false), vec![], "a release does nothing");
        assert_eq!(r.handle_tonex(pad(41, 90), false), vec![TonexAction::LooperStop(2)]);
        assert_eq!(r.handle_tonex(pad(42, 90), false), vec![TonexAction::LooperClear(0)]);
        assert_eq!(r.handle_tonex(pad(43, 90), false), vec![TonexAction::ToggleAutosave]);
    }

    #[test]
    fn latching_switches_set_on_or_off_by_value() {
        let fx = Control::Cc { channel: 0, cc: 80 };
        let byp = Control::Note { channel: 0, note: 36 };
        let mut r = router_with(&[(fx, Target::TonexToggleBlock { block: 7 }), (byp, Target::TonexBypass)]);
        let cc = |value| Message::Cc { channel: 0, cc: 80, value };
        // Default: every press flips, the 0 of a latching switch does nothing (the "double tap").
        assert_eq!(r.handle_tonex(cc(127), false), vec![TonexAction::ToggleBlock(7)]);
        assert_eq!(r.handle_tonex(cc(0), false), vec![]);
        // By value: 127 = on, 0 = off, each one message.
        r.set_by_value(&Target::TonexToggleBlock { block: 7 }, true);
        assert!(r.take_changed());
        assert_eq!(r.handle_tonex(cc(127), false), vec![TonexAction::SetSwitch(Switch::Block(7), true)]);
        assert_eq!(r.handle_tonex(cc(0), false), vec![TonexAction::SetSwitch(Switch::Block(7), false)]);
        r.set_by_value(&Target::TonexBypass, true);
        assert_eq!(r.handle_tonex(pad(36, 100), false), vec![TonexAction::SetSwitch(Switch::Bypass, true)]);
        assert_eq!(r.handle_tonex(pad(36, 0), false), vec![TonexAction::SetSwitch(Switch::Bypass, false)]);
        // Only on/off targets take it.
        let save = Control::Cc { channel: 0, cc: 81 };
        r.replace({
            let mut m = r.map().clone();
            m.assign(save, Target::TonexSave);
            m
        });
        r.set_by_value(&Target::TonexSave, true);
        assert!(!r.map().mapping_for_target(&Target::TonexSave).unwrap().by_value);
        // Saved only when on; older files load as before.
        let json = r.map().to_json();
        assert_eq!(json.matches("by_value").count(), 2);
        let back = MidiMap::from_json(&json).unwrap();
        assert!(back.mappings_for(fx).next().unwrap().by_value);
        let old = r#"{"mappings":[{"control":{"Cc":{"channel":0,"cc":80}},"target":"TonexBypass"}]}"#;
        assert!(!MidiMap::from_json(old).unwrap().mappings[0].by_value);
    }

    #[test]
    fn a_fader_sets_a_loops_volume() {
        let mut r = router_with(&[(Control::Cc { channel: 0, cc: 21 }, Target::TonexLoopLevel { index: 2 })]);
        for value in [0u8, 63, 64, 127] {
            assert_eq!(
                r.handle_tonex(Message::Cc { channel: 0, cc: 21, value }, false),
                vec![TonexAction::SetLooperLevel { index: 2, value }]
            );
        }
    }

    #[test]
    fn a_knob_sets_a_loops_tone() {
        let mut r = router_with(&[(Control::Cc { channel: 0, cc: 22 }, Target::TonexLoopTone { index: 1, band: 2 })]);
        assert_eq!(
            r.handle_tonex(Message::Cc { channel: 0, cc: 22, value: 90 }, false),
            vec![TonexAction::SetLooperTone { index: 1, band: 2, value: 90 }]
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
            Target::TonexKnobLock,
            Target::TonexOutPhase,
            Target::TonexScene { scene: 2 },
            Target::TonexSlotScene { slot: 3, scene: 2 },
            Target::TonexNextScene,
            Target::TonexPrevScene,
            Target::TonexPreviousPreset,
            Target::TonexNextPreset,
            Target::TonexPreviousBank,
            Target::TonexNextBank,
            Target::TonexBank { bank: 3 },
        ];
        for (i, t) in targets.iter().enumerate() {
            assert!(t.is_key_mappable() && t.is_tonex(), "{t:?}");
            let key = press_action(t).unwrap_or_else(|| panic!("a key does nothing for {t:?}"));
            let mut r = router_with(&[(Control::Note { channel: 0, note: i as u8 }, t.clone())]);
            assert_eq!(r.handle_tonex(pad(i as u8, 127), false), vec![key], "{t:?}");
        }
        assert!(!Target::TonexLoopLevel { index: 0 }.is_key_mappable());
        assert_eq!(press_action(&Target::TonexLoopLevel { index: 0 }), None);
    }

    #[test]
    fn program_changes_press_and_any_channel_catches_every_channel() {
        use crate::map::ANY_CHANNEL;
        let mut r = Router::new(MidiMap::default());
        r.assign(Control::Pc { channel: ANY_CHANNEL, program: 5 }, Target::TonexPreset { slot: 2 }, false, Press::Any);
        r.assign(Control::Cc { channel: ANY_CHANNEL, cc: 80 }, Target::TonexBypass, true, Press::Any);
        assert!(r.take_changed());
        for ch in [0u8, 9, 15] {
            assert_eq!(r.handle_tonex(Message::Pc { channel: ch, program: 5 }, true), vec![TonexAction::SelectSlot(2)]);
            assert_eq!(r.handle_tonex(Message::Cc { channel: ch, cc: 80, value: 0 }, true), vec![TonexAction::SetSwitch(Switch::Bypass, false)]);
        }
        assert_eq!(r.handle_tonex(Message::Pc { channel: 0, program: 6 }, true), vec![]);
        // A mapping on the exact channel runs along with the "any channel" one (the pedal does the same).
        r.assign(Control::Pc { channel: 3, program: 5 }, Target::TonexTuner, false, Press::Any);
        assert_eq!(
            r.handle_tonex(Message::Pc { channel: 3, program: 5 }, true),
            vec![TonexAction::SelectSlot(2), TonexAction::ToggleTuner]
        );
        assert_eq!(r.handle_tonex(Message::Pc { channel: 4, program: 5 }, true), vec![TonexAction::SelectSlot(2)]);
        // Learn takes program changes.
        r.learn(Target::TonexTapTempo);
        assert_eq!(r.handle_tonex(Message::Pc { channel: 1, program: 9 }, true), vec![]);
        assert_eq!(r.map().control_of(&Target::TonexTapTempo), Some(Control::Pc { channel: 1, program: 9 }));
    }

    #[test]
    fn a_manual_assignment_keeps_lights_and_drops_by_value_where_it_means_nothing() {
        let mut r = Router::new(MidiMap::default());
        let c = Control::Cc { channel: 0, cc: 70 };
        r.assign(c, Target::TonexToggleBlock { block: 3 }, false, Press::Any);
        r.set_light(&Target::TonexToggleBlock { block: 3 }, Some(Light { on: 5, off: 1 }));
        r.assign(c, Target::TonexToggleBlock { block: 3 }, true, Press::Any);
        let m = r.map().mapping_for_target(&Target::TonexToggleBlock { block: 3 }).unwrap();
        assert!(m.by_value);
        assert_eq!(m.light, Some(Light { on: 5, off: 1 }), "re-assigning the same pair keeps its light");
        r.assign(Control::Pc { channel: 0, program: 1 }, Target::TonexBypass, true, Press::Any);
        assert!(!r.map().mapping_for_target(&Target::TonexBypass).unwrap().by_value, "a program change has no release");
        r.assign(Control::Cc { channel: 0, cc: 71 }, Target::TonexTapTempo, true, Press::Any);
        assert!(!r.map().mapping_for_target(&Target::TonexTapTempo).unwrap().by_value, "tap tempo isn't on/off");
        assert!(r.map().control_of(&Target::TonexBypass).is_some());
        assert_eq!(r.map().mappings.len(), 3);
    }

    #[test]
    fn a_control_runs_every_function_mapped_to_it_until_one_replaces_the_others() {
        use crate::map::ANY_CHANNEL;
        let mut r = Router::new(MidiMap::default());
        let c20 = Control::Cc { channel: 0, cc: 20 };
        r.assign(c20, Target::TonexTuner, false, Press::Any);
        r.assign(c20, Target::TonexBypass, false, Press::Any);
        let press = Message::Cc { channel: 0, cc: 20, value: 127 };
        assert_eq!(r.handle_tonex(press, false), vec![TonexAction::ToggleTuner, TonexAction::ToggleBypass]);

        // The warning names what else would run, whichever side is "any channel".
        let any20 = c20.with_channel(ANY_CHANNEL);
        let names = |r: &Router, c: Control, t: &Target| -> Vec<Target> {
            r.map().others_on(c, t).into_iter().map(|m| m.target.clone()).collect()
        };
        assert_eq!(names(&r, any20, &Target::TonexTrails), vec![Target::TonexTuner, Target::TonexBypass]);
        assert_eq!(names(&r, c20.with_channel(5), &Target::TonexTrails), Vec::<Target>::new(), "another channel is another control");
        r.assign(any20, Target::TonexTrails, false, Press::Any);
        assert_eq!(names(&r, c20.with_channel(5), &Target::TonexSave), vec![Target::TonexTrails], "and vice versa");
        assert_eq!(names(&r, c20, &Target::TonexTuner), vec![Target::TonexBypass, Target::TonexTrails], "itself isn't named");
        assert_eq!(r.handle_tonex(press, false).len(), 3);

        // A function lives on one control: mapping it elsewhere moves it.
        r.assign(Control::Note { channel: 0, note: 60 }, Target::TonexTuner, false, Press::Any);
        assert_eq!(r.handle_tonex(press, false), vec![TonexAction::ToggleBypass, TonexAction::ToggleTrails]);

        // "Replace it instead": everything that would run with the control goes, other controls stay.
        r.assign_replacing(c20, Target::TonexSave, false, Press::Any);
        assert_eq!(r.handle_tonex(press, false), vec![TonexAction::SaveSlot]);
        assert_eq!(r.map().mappings.len(), 2, "the note 60 tuner stays");
    }

    #[test]
    fn a_preset_learned_on_the_pedal_retargets_only_that_buttons_preset() {
        let mut r = Router::new(MidiMap::default());
        let pad7 = Control::Note { channel: 0, note: 7 };
        r.assign(pad7, Target::TonexPreset { slot: 1 }, false, Press::Any);
        r.assign(pad7, Target::TonexTuner, false, Press::Any);
        r.import(&[Mapping::new(pad7, Target::TonexPreset { slot: 4 })]);
        let did = r.handle_tonex(pad(7, 100), false);
        assert_eq!(did.len(), 2);
        assert!(did.contains(&TonexAction::SelectSlot(4)) && did.contains(&TonexAction::ToggleTuner), "{did:?}");
    }


    #[test]
    fn an_fbv_mkii_transport_button_parses_learns_and_runs_like_a_program_change() {
        use crate::map::ANY_CHANNEL;
        // Out of the box the FBV Shortboard MkII sends B = Play, C = Stop, D = Rewind, Tap = Fast Forward.
        for (cmd, name) in [(0x01, "Stop"), (0x02, "Play"), (0x03, "Deferred Play"), (0x04, "Fast Forward"), (0x05, "Rewind"), (0x06, "Record"), (0x07, "Record Exit"), (0x09, "Pause")] {
            for device in [0x7F, 0x00, 0x15] {
                let m = Message::parse(&[0xF0, 0x7F, device, 0x06, cmd, 0xF7]);
                assert_eq!(m, Some(Message::Mmc { cmd }), "{name}, device {device:#x}");
                assert_eq!(m.unwrap().control(), Control::Mmc { cmd }, "every device id is the same control");
                assert!(m.unwrap().is_press());
            }
        }
        assert_eq!(Message::parse(&[0xF0, 0x7D, 0x4E, 0x32, 0x36, 0x00, 0xF7]), None, "other SysEx stays out");

        let play = Message::Mmc { cmd: 0x02 };
        let mut r = Router::new(MidiMap::default());
        r.learn(Target::TonexPreset { slot: 1 });
        assert!(r.handle_tonex(play, true).is_empty());
        assert_eq!(r.map().control_of(&Target::TonexPreset { slot: 1 }), Some(Control::Mmc { cmd: 0x02 }));
        assert_eq!(r.handle_tonex(play, false), vec![TonexAction::SelectSlot(1)]);
        assert!(r.handle_tonex(Message::Mmc { cmd: 0x01 }, false).is_empty(), "Stop isn't Play");

        // No release: no tap / hold, no following the value, no light; a hold learn maps it as a press.
        let c = Control::Mmc { cmd: 0x05 };
        assert!(!c.has_release() && c.light_message(127).is_none() && c.channel() == ANY_CHANNEL);
        assert!(c.overlaps(c) && !c.overlaps(Control::Mmc { cmd: 0x04 }) && !c.overlaps(Control::Pc { channel: ANY_CHANNEL, program: 5 }));
        r.assign(c, Target::TonexBypass, true, Press::Hold);
        let m = r.map().mapping_for_target(&Target::TonexBypass).unwrap();
        assert!(!m.by_value && m.press == Press::Any);
        r.learn_hold(Target::TonexTuner);
        r.handle_tonex(Message::Mmc { cmd: 0x05 }, true);
        assert_eq!(r.map().mapping_for_target(&Target::TonexTuner).unwrap().press, Press::Any);

        // Saved and loaded like any other control; older files still load.
        let back = MidiMap::from_json(&r.map().to_json()).unwrap();
        assert_eq!(back.control_of(&Target::TonexPreset { slot: 1 }), Some(Control::Mmc { cmd: 0x02 }));
    }

    #[test]
    fn one_button_taps_one_function_and_holds_another() {
        // The user's example: a stomp box button, tap = tap tempo, hold = tuner.
        let stomp = Control::Cc { channel: 0, cc: 80 };
        let mut r = Router::new(MidiMap::default());
        r.learn(Target::TonexTapTempo);
        r.handle_tonex(Message::Cc { channel: 0, cc: 80, value: 127 }, true);
        r.learn_hold(Target::TonexTuner);
        assert_eq!(r.learning_press(), Some(Press::Hold));
        r.handle_tonex(Message::Cc { channel: 0, cc: 80, value: 127 }, true);
        assert_eq!(r.map().mapping_for_target(&Target::TonexTapTempo).unwrap().press, Press::Tap, "the press mapping became the tap");
        assert_eq!(r.map().mapping_for_target(&Target::TonexTuner).unwrap().press, Press::Hold);
        assert!(r.is_timed(stomp));
        assert!(r.handle_tonex(Message::Cc { channel: 0, cc: 80, value: 127 }, false).is_empty(), "nothing on the press itself");
        assert_eq!(r.timed_actions(stomp, Press::Tap), vec![TonexAction::TapTempo]);
        assert_eq!(r.timed_actions(stomp, Press::Hold), vec![TonexAction::ToggleTuner]);
        assert!(r.timed_actions(Control::Cc { channel: 0, cc: 81 }, Press::Tap).is_empty());
        // the same button on "any channel" is the same button
        assert!(r.is_timed(Control::Cc { channel: 0, cc: 80 }));
    }

    #[test]
    fn tap_and_hold_only_where_they_mean_something() {
        let mut r = Router::new(MidiMap::default());
        r.assign(Control::Pc { channel: 0, program: 3 }, Target::TonexTuner, false, Press::Hold);
        assert_eq!(r.map().mapping_for_target(&Target::TonexTuner).unwrap().press, Press::Any, "a program change has no release");
        r.assign(Control::Cc { channel: 0, cc: 7 }, Target::TonexParam { cc: 18 }, false, Press::Tap);
        assert_eq!(r.map().mapping_for_target(&Target::TonexParam { cc: 18 }).unwrap().press, Press::Any, "a knob has no tap");
        r.assign(Control::Note { channel: 0, note: 1 }, Target::TonexBypass, true, Press::Hold);
        assert_eq!(r.map().mapping_for_target(&Target::TonexBypass).unwrap().press, Press::Any, "follow the value runs on press and release");
        r.assign(Control::Note { channel: 0, note: 2 }, Target::TonexFreezeTrigger, false, Press::Tap);
        assert_eq!(r.map().mapping_for_target(&Target::TonexFreezeTrigger).unwrap().press, Press::Any, "Freeze follows the press itself");
        r.assign(Control::Note { channel: 0, note: 3 }, Target::TonexTrails, false, Press::Hold);
        r.set_by_value(&Target::TonexTrails, true);
        assert_eq!(r.map().mapping_for_target(&Target::TonexTrails).unwrap().press, Press::Any, "switching to by value drops the hold");
        // learning a hold on a program change maps it as a press, and leaves the others alone
        r.assign(Control::Pc { channel: 0, program: 9 }, Target::TonexSave, false, Press::Any);
        r.learn_hold(Target::TonexTapTempo);
        r.handle_tonex(Message::Pc { channel: 0, program: 9 }, true);
        assert_eq!(r.map().mapping_for_target(&Target::TonexSave).unwrap().press, Press::Any);
        assert_eq!(r.map().mapping_for_target(&Target::TonexTapTempo).unwrap().press, Press::Any);
    }

    #[test]
    fn tap_and_hold_survive_the_file_and_the_learn_notice_split() {
        let stomp = Control::Note { channel: 2, note: 50 };
        let mut r = Router::new(MidiMap::default());
        r.assign(stomp, Target::TonexTapTempo, false, Press::Any);
        r.assign(stomp, Target::TonexTuner, false, Press::Any);
        r.split_tap_hold(&Target::TonexTapTempo, &Target::TonexTuner);
        let json = r.map().to_json();
        assert_eq!(json.matches("\"press\"").count(), 2, "{json}");
        let back = MidiMap::from_json(&json).unwrap();
        assert_eq!(back.mapping_for_target(&Target::TonexTuner).unwrap().press, Press::Hold);
        let old = r#"{"mappings":[{"control":{"Cc":{"channel":0,"cc":1}},"target":"TonexBypass"}]}"#;
        assert_eq!(MidiMap::from_json(old).unwrap().mappings[0].press, Press::Any, "older files run on the press");
    }
    #[test]
    fn learning_a_control_that_already_runs_something_asks_add_replace_or_tap_hold() {
        let press = Message::Cc { channel: 0, cc: 64, value: 127 };
        let c64 = Control::Cc { channel: 0, cc: 64 };
        let fresh = || {
            let mut r = Router::new(MidiMap::default());
            r.assign(c64, Target::TonexPreset { slot: 1 }, false, Press::Any);
            r.take_changed();
            r.learn(Target::TonexPreset { slot: 2 });
            assert!(r.handle_tonex(press, true).is_empty());
            r
        };

        // The learn waits: nothing changed yet, and it names what the control runs.
        let mut r = fresh();
        let (control, target, others) = r.pending_learn().unwrap();
        assert_eq!((control, target.clone(), others), (c64, Target::TonexPreset { slot: 2 }, vec![Target::TonexPreset { slot: 1 }.label()]));
        assert!(!r.take_changed() && r.take_learned().is_none() && r.learning().is_none());
        assert!(r.tap_hold_partner().is_some(), "two presses on one button can split tap / hold");
        r.resolve_learn(SharedChoice::Replace);
        assert_eq!(r.handle_tonex(press, false), vec![TonexAction::SelectSlot(2)]);
        assert!(r.take_changed() && r.take_learned() == Some((c64, Target::TonexPreset { slot: 2 })) && r.pending_learn().is_none());

        let mut r = fresh();
        r.resolve_learn(SharedChoice::Add);
        assert_eq!(r.handle_tonex(press, false), vec![TonexAction::SelectSlot(1), TonexAction::SelectSlot(2)]);

        let mut r = fresh();
        r.resolve_learn(SharedChoice::TapHold);
        assert!(r.handle_tonex(press, false).is_empty());
        assert_eq!(r.timed_actions(c64, Press::Tap), vec![TonexAction::SelectSlot(2)], "tap = the new one");
        assert_eq!(r.timed_actions(c64, Press::Hold), vec![TonexAction::SelectSlot(1)], "hold = the one it ran");

        let mut r = fresh();
        r.resolve_learn(SharedChoice::Cancel);
        assert_eq!(r.handle_tonex(press, false), vec![TonexAction::SelectSlot(1)]);
        assert!(!r.take_changed());

        // A new learn (or cancelling it) drops the question; a free control or a hold learn never asks.
        let mut r = fresh();
        r.cancel_learn();
        assert!(r.pending_learn().is_none());
        r.learn(Target::TonexTuner);
        r.handle_tonex(Message::Cc { channel: 0, cc: 65, value: 127 }, true);
        assert!(r.pending_learn().is_none() && r.take_learned().is_some());
        r.learn_hold(Target::TonexBypass);
        r.handle_tonex(press, true);
        assert!(r.pending_learn().is_none(), "Learn MIDI for Hold makes the others a tap, it doesn't ask");

        // No tap / hold offer when the control already runs two functions, or a knob.
        let mut r = fresh();
        r.resolve_learn(SharedChoice::Add);
        r.learn(Target::TonexTuner);
        r.handle_tonex(press, true);
        assert!(r.pending_learn().is_some() && r.tap_hold_partner().is_none());
    }

    #[test]
    fn discrete_targets_ignore_cc_release_during_learn_while_continuous_targets_accept_it() {
        let mut r = Router::new(MidiMap::default());
        r.learn(Target::TonexFreezeTrigger);
        assert!(r.handle_tonex(Message::Cc { channel: 0, cc: 33, value: 0 }, true).is_empty());
        assert_eq!(r.learning(), Some(&Target::TonexFreezeTrigger), "CC value 0 release must not learn discrete trigger");
        assert_eq!(r.map().control_of(&Target::TonexFreezeTrigger), None);
        assert!(!r.take_changed());

        assert!(r.handle_tonex(Message::Cc { channel: 0, cc: 33, value: 63 }, true).is_empty());
        assert_eq!(r.learning(), Some(&Target::TonexFreezeTrigger));

        assert!(r.handle_tonex(Message::Cc { channel: 0, cc: 33, value: 127 }, true).is_empty());
        assert_eq!(r.learning(), None);
        assert_eq!(r.map().control_of(&Target::TonexFreezeTrigger), Some(Control::Cc { channel: 0, cc: 33 }));
        assert!(r.take_changed());

        // Once mapped, FreezeTrigger still receives both press (127) and release (0).
        assert_eq!(r.handle_tonex(Message::Cc { channel: 0, cc: 33, value: 127 }, false), vec![TonexAction::FreezeTrigger(true)]);
        assert_eq!(r.handle_tonex(Message::Cc { channel: 0, cc: 33, value: 0 }, false), vec![TonexAction::FreezeTrigger(false)]);

        // Other discrete toggle/button targets also ignore CC release during learn.
        r.learn(Target::TonexBypass);
        r.handle_tonex(Message::Cc { channel: 0, cc: 80, value: 0 }, true);
        assert_eq!(r.learning(), Some(&Target::TonexBypass));
        r.handle_tonex(Message::Cc { channel: 0, cc: 80, value: 127 }, true);
        assert_eq!(r.map().control_of(&Target::TonexBypass), Some(Control::Cc { channel: 0, cc: 80 }));

        // Continuous parameter targets still learn CC even at value 0.
        r.learn(Target::TonexParam { cc: 18 });
        r.handle_tonex(Message::Cc { channel: 0, cc: 7, value: 0 }, true);
        assert_eq!(r.learning(), None);
        assert_eq!(r.map().control_of(&Target::TonexParam { cc: 18 }), Some(Control::Cc { channel: 0, cc: 7 }));
    }

    #[test]
    fn bank_targets_route_and_label_correctly() {
        let prev = Target::TonexPreviousBank;
        let next = Target::TonexNextBank;
        let bank3 = Target::TonexBank { bank: 2 };

        for t in [&prev, &next, &bank3] {
            assert!(t.is_tonex());
            assert!(!t.is_continuous());
            assert!(t.is_key_mappable());
        }
        assert_eq!(prev.label(), "ToneX previous bank");
        assert_eq!(next.label(), "ToneX next bank");
        assert_eq!(bank3.label(), "ToneX Bank 03");

        assert_eq!(press_action(&prev), Some(TonexAction::StepBank { forward: false }));
        assert_eq!(press_action(&next), Some(TonexAction::StepBank { forward: true }));
        assert_eq!(press_action(&bank3), Some(TonexAction::SelectBank { bank: 2 }));
    }

    #[test]
    fn per_preset_midi_overrides_global_with_fallback_leds_taphold_and_json_compat() {
        let exp = Control::Cc { channel: 0, cc: 11 };
        let stomp = Control::Cc { channel: 0, cc: 20 };
        let global_vol = Target::TonexParam { cc: 20 };
        let wah_pos = Target::TonexFxParam { block: 10, pidx: 0 };
        let delay_mix = Target::TonexFxParam { block: 7, pidx: 2 };
        let drive_tog = Target::TonexToggleBlock { block: 2 };
        let rev_tog = Target::TonexToggleBlock { block: 8 };

        let mut r = router_with(&[
            (exp, global_vol.clone()),
            (stomp, drive_tog.clone()),
        ]);

        // Learn CC 11 for Preset 0 (Wah) does NOT conflict with Global CC 11 (Volume).
        r.set_active_slot(Some(0));
        r.learn_in(wah_pos.clone(), Some(0));
        assert!(r.handle_tonex(Message::Cc { channel: 0, cc: 11, value: 64 }, true).is_empty());
        assert_eq!(r.pending_learn(), None, "per-preset override must not prompt against Global");
        assert_eq!(r.take_learned_scoped(), Some((exp, wah_pos.clone(), Some(0))));

        // Assign CC 11 on Preset 1 (Delay Mix) and CC 20 on Preset 1 (Reverb toggle).
        r.assign_in(exp, delay_mix.clone(), false, Press::Any, Some(1));
        r.assign_in(stomp, rev_tog.clone(), false, Press::Any, Some(1));

        // Preset 0: CC 11 -> Wah ONLY (never Global Vol); CC 20 -> Global Drive fallback!
        r.set_active_slot(Some(0));
        assert_eq!(
            r.handle_tonex(Message::Cc { channel: 0, cc: 11, value: 90 }, false),
            vec![TonexAction::SetFxParam { block: 10, pidx: 0, value: 90 }]
        );
        assert_eq!(
            r.handle_tonex(Message::Cc { channel: 0, cc: 20, value: 127 }, false),
            vec![TonexAction::ToggleBlock(2)]
        );

        // Preset 1: CC 11 -> Delay Mix ONLY; CC 20 -> Reverb ONLY (never Drive)!
        r.set_active_slot(Some(1));
        assert_eq!(
            r.handle_tonex(Message::Cc { channel: 0, cc: 11, value: 42 }, false),
            vec![TonexAction::SetFxParam { block: 7, pidx: 2, value: 42 }]
        );
        assert_eq!(
            r.handle_tonex(Message::Cc { channel: 0, cc: 20, value: 127 }, false),
            vec![TonexAction::ToggleBlock(8)]
        );

        // Preset 2 (no overrides): both controls fall back to Global!
        r.set_active_slot(Some(2));
        assert_eq!(
            r.handle_tonex(Message::Cc { channel: 0, cc: 11, value: 100 }, false),
            vec![TonexAction::SetCc { cc: 20, value: 100 }]
        );
        assert_eq!(
            r.handle_tonex(Message::Cc { channel: 0, cc: 20, value: 127 }, false),
            vec![TonexAction::ToggleBlock(2)]
        );

        // LEDs: Preset 0 shows Global Drive (ON -> 127); Preset 1 shows Reverb override (OFF -> 0).
        let mut led_st = crate::tonex::TonexLedState::default();
        led_st.fx_enabled[2] = true;  // Drive ON
        led_st.fx_enabled[8] = false; // Reverb OFF
        led_st.active_slot = 0;
        assert_eq!(r.tonex_leds(&led_st, 127), vec![(stomp, 127)]);
        led_st.active_slot = 1;
        assert_eq!(r.tonex_leds(&led_st, 127), vec![(stomp, 0)]);

        // Shared control (Tap = Drive ON, Hold = Tuner OFF) deduplicates and prefers lit (ON).
        let shared = Control::Cc { channel: crate::map::ANY_CHANNEL, cc: 25 };
        r.assign_in(shared, drive_tog.clone(), false, Press::Tap, Some(3));
        r.assign_in(Control::Cc { channel: 0, cc: 25 }, Target::TonexTuner, false, Press::Hold, Some(3));
        led_st.active_slot = 3;
        led_st.tuner = false;
        let leds_3 = r.tonex_leds(&led_st, 127);
        let cc25_leds: Vec<_> = leds_3.iter().filter(|(c, _)| matches!(c, Control::Cc { cc: 25, .. })).collect();
        assert_eq!(cc25_leds, vec![&(Control::Cc { channel: 0, cc: 25 }, 127)]);
        assert!(r.forget_in(&drive_tog, Some(3)));
        assert!(r.forget_in(&Target::TonexTuner, Some(3)));

        // Learning a second target on CC 11 inside the SAME Preset 0 DOES prompt shared conflict.
        r.set_active_slot(Some(0));
        r.learn_in(delay_mix.clone(), Some(0));
        r.handle_tonex(Message::Cc { channel: 0, cc: 11, value: 50 }, true);
        assert!(r.pending_learn().is_some(), "same-preset conflict must prompt");
        r.resolve_learn(SharedChoice::Cancel);

        // Pedal standalone table stores per-preset mappings on v1.4.44+, never on older firmware.
        let stored_v2 = crate::tonex::pedal_stored(r.map(), crate::tonex::PedalFw::CURRENT);
        let stored_old = crate::tonex::pedal_stored(r.map(), crate::tonex::PedalFw(Some((1, 4, 43))));
        for ((m, &ok_v2), &ok_old) in r.map().mappings.iter().zip(&stored_v2).zip(&stored_old) {
            if m.preset_slot.is_some() {
                assert!(ok_v2, "v1.4.44+ stores per-preset mapping in scoped pedal table");
                assert!(!ok_old, "pre-v1.4.44 firmware must not store per-preset mapping in legacy global table");
            }
        }

        // Tap / Hold respects per-preset override without firing shadowed Global tap/hold.
        let hold_btn = Control::Cc { channel: 0, cc: 30 };
        r.assign_in(hold_btn, Target::TonexTuner, false, Press::Hold, None);
        r.assign_in(hold_btn, Target::TonexTrails, false, Press::Hold, Some(0));
        r.set_active_slot(Some(0));
        assert!(r.is_timed(hold_btn));
        assert_eq!(r.timed_actions(hold_btn, Press::Hold), vec![TonexAction::ToggleTrails]);
        r.set_active_slot(Some(2));
        assert_eq!(r.timed_actions(hold_btn, Press::Hold), vec![TonexAction::ToggleTuner]);

        // JSON round-trip preserves preset_slot and omits it for Global mappings.
        let json = r.map().to_json();
        assert_eq!(json.matches("preset_slot").count(), 4);
        let back = MidiMap::from_json(&json).unwrap();
        assert_eq!(back, *r.map());

        // Forgetting Preset 0 Wah leaves Global Volume and Preset 1 Delay Mix intact.
        assert!(r.forget_in(&wah_pos, Some(0)));
        r.set_active_slot(Some(0));
        assert_eq!(
            r.handle_tonex(Message::Cc { channel: 0, cc: 11, value: 77 }, false),
            vec![TonexAction::SetCc { cc: 20, value: 77 }]
        );

        // set_scope_in moves a Global mapping to Preset 2 in place without disturbing other rows,
        // and moving a per-preset mapping to a scope that already has the same target deduplicates cleanly.
        let mut s = Router::new(MidiMap::default());
        let p0 = Control::Note { channel: 0, note: 56 };
        let sc1 = Control::Note { channel: 0, note: 57 };
        let sc2 = Control::Note { channel: 0, note: 58 };
        s.assign_in(p0, Target::TonexPreset { slot: 0 }, false, Press::Any, None);
        s.assign_in(sc1, Target::TonexScene { scene: 0 }, false, Press::Any, None);
        s.assign_in(sc2, Target::TonexScene { scene: 1 }, false, Press::Any, None);
        s.set_scope_in(&Target::TonexScene { scene: 0 }, None, Some(2));
        // Order preserved (Scene 1 stays at index 1) and scoped to Preset 03 (slot 2).
        assert_eq!(s.map().mappings[1].target, Target::TonexScene { scene: 0 });
        assert_eq!(s.map().mappings[1].preset_slot, Some(2));
        s.set_active_slot(Some(0));
        assert!(s.handle_tonex(Message::Note { channel: 0, note: 57, velocity: 127 }, true).is_empty());
        s.set_active_slot(Some(2));
        assert_eq!(
            s.handle_tonex(Message::Note { channel: 0, note: 57, velocity: 127 }, true),
            vec![TonexAction::SelectScene(0)]
        );
        // Add a second Global mapping for Scene 1, then move the Preset 2 one back to Global -> deduplicates.
        s.assign_in(Control::Note { channel: 0, note: 60 }, Target::TonexScene { scene: 0 }, false, Press::Any, None);
        s.set_scope_in(&Target::TonexScene { scene: 0 }, Some(2), None);
        let sc1_rows: Vec<_> = s.map().mappings.iter().filter(|m| m.target == Target::TonexScene { scene: 0 }).collect();
        assert_eq!(sc1_rows.len(), 1);
        assert_eq!(sc1_rows[0].control, sc1);
        assert_eq!(sc1_rows[0].preset_slot, None);

        // No-op set_scope_in does not mark changed; Preset A -> Preset B & Press::Hold stay intact and app-only.
        let _ = s.take_changed();
        s.set_scope_in(&Target::TonexScene { scene: 0 }, None, None);
        assert!(!s.take_changed());
        s.set_press_in(&Target::TonexScene { scene: 1 }, None, Press::Hold);
        let _ = s.take_changed();
        s.set_scope_in(&Target::TonexScene { scene: 1 }, None, Some(1));
        assert!(s.take_changed());
        s.set_scope_in(&Target::TonexScene { scene: 1 }, Some(1), Some(4));
        assert!(s.take_changed());
        let moved = s.map().mapping_for_target_exact(&Target::TonexScene { scene: 1 }, Some(4)).unwrap();
        assert_eq!(moved.press, Press::Hold);
        assert!(crate::tonex::pedal_can_store(moved, crate::tonex::PedalFw::CURRENT));
        assert!(!crate::tonex::pedal_can_store(moved, crate::tonex::PedalFw(Some((1, 4, 43)))));

        // Router::import preserves per-preset scope and Global scope independently.
        let mut r2 = Router::new(MidiMap::default());
        let mut g_m = Mapping::new(Control::Cc { channel: 0, cc: 20 }, Target::TonexBypass);
        g_m.light = Some(Light { on: 10, off: 2 });
        let mut p_m = Mapping::new(Control::Cc { channel: 0, cc: 20 }, Target::TonexTuner);
        p_m.preset_slot = Some(7);
        p_m.light = Some(Light { on: 21, off: 0 });
        r2.import(&[g_m, p_m]);
        let g_got = r2.map().mapping_for_target_exact(&Target::TonexBypass, None).unwrap();
        let p_got = r2.map().mapping_for_target_exact(&Target::TonexTuner, Some(7)).unwrap();
        assert_eq!(g_got.light, Some(Light { on: 10, off: 2 }));
        assert_eq!(p_got.preset_slot, Some(7));
        assert_eq!(p_got.light, Some(Light { on: 21, off: 0 }));
    }

    #[test]
    fn midi_bank_select_cc32_addresses_slots_128_to_149_in_parity_with_firmware() {
        let mut r = Router::new(MidiMap::default());
        for pc in 0..128u8 {
            r.assign(Control::Pc { channel: 0, program: pc }, Target::TonexPreset { slot: pc }, false, Press::Any);
        }
        // Bank 0 (default): PC 0 -> slot 0, PC 21 -> slot 21.
        assert_eq!(r.handle_tonex(Message::Pc { channel: 0, program: 0 }, false), vec![TonexAction::SelectSlot(0)]);
        assert_eq!(r.handle_tonex(Message::Pc { channel: 0, program: 21 }, false), vec![TonexAction::SelectSlot(21)]);

        // Bank Select LSB (CC 32 = 1) on ch 1: PC 0..21 -> slots 128..149.
        assert_eq!(r.handle_tonex(Message::Cc { channel: 0, cc: 32, value: 1 }, false), vec![]);
        assert_eq!(r.handle_tonex(Message::Pc { channel: 0, program: 0 }, false), vec![TonexAction::SelectSlot(128)]);
        assert_eq!(r.handle_tonex(Message::Pc { channel: 0, program: 21 }, false), vec![TonexAction::SelectSlot(149)]);

        // Out-of-range bank slot (128 + 22 = 150 >= MAX_NUM_SLOTS) falls through to PC 22 (matches fw/main.c).
        assert_eq!(r.handle_tonex(Message::Pc { channel: 0, program: 22 }, false), vec![TonexAction::SelectSlot(22)]);

        // Channel isolation: CC 32 = 0 on ch 2 does not clear ch 1's bank LSB.
        assert_eq!(r.handle_tonex(Message::Cc { channel: 1, cc: 32, value: 0 }, false), vec![]);
        assert_eq!(r.handle_tonex(Message::Pc { channel: 0, program: 5 }, false), vec![TonexAction::SelectSlot(133)]);

        // Shared non-preset target on the same PC still fires alongside SelectSlot(128) without duplicating SelectSlot.
        r.assign(Control::Pc { channel: 0, program: 0 }, Target::TonexTuner, false, Press::Any);
        assert_eq!(
            r.handle_tonex(Message::Pc { channel: 0, program: 0 }, false),
            vec![TonexAction::SelectSlot(128), TonexAction::ToggleTuner]
        );

        // Per-preset override shadowing PC 0 to a non-preset action prevents bank jump (matches fw/main.c).
        r.assign_in(Control::Pc { channel: 0, program: 0 }, Target::TonexBypass, false, Press::Any, Some(4));
        r.set_active_slot(Some(4));
        assert_eq!(
            r.handle_tonex(Message::Pc { channel: 0, program: 0 }, false),
            vec![TonexAction::ToggleBypass]
        );

        // Resetting CC 32 = 0 on ch 1 returns to Bank 0 (slots 0..127).
        r.set_active_slot(Some(0));
        assert_eq!(r.handle_tonex(Message::Cc { channel: 0, cc: 32, value: 0 }, false), vec![]);
        assert_eq!(
            r.handle_tonex(Message::Pc { channel: 0, program: 0 }, false),
            vec![TonexAction::SelectSlot(0), TonexAction::ToggleTuner]
        );

        // Learning CC 32 does not latch midi_bank_lsb.
        r.learn(Target::TonexBypass);
        assert_eq!(r.handle_tonex(Message::Cc { channel: 0, cc: 32, value: 1 }, true), vec![]);
        assert_eq!(
            r.handle_tonex(Message::Pc { channel: 0, program: 0 }, false),
            vec![TonexAction::SelectSlot(0), TonexAction::ToggleTuner]
        );
    }
}
