//! `MidiMaps<T>`: one [`MidiMap`] per connected controller, with one MIDI Learn shared by all.

use crate::map::{learn_control, Control, MapOutcome, MidiMap, MidiTarget};
use crate::message::Message;
use std::collections::BTreeMap;

/// The maps of every controller, keyed by [`crate::DeviceId::profile`] (so a controller finds its
/// map again after a replug or on another USB socket).
///
/// MIDI Learn waits on all controllers at once and binds to whichever sends first. A target is
/// driven by one control across all controllers: learning it on one controller removes it from
/// the others, as within one map.
///
/// Loading and saving stay with the app: read a map when [`crate::MidiEvent::Connected`] names a
/// new profile, and save the profiles [`MidiMaps::take_changed`] returns.
#[derive(Debug, Clone)]
pub struct MidiMaps<T> {
    maps: BTreeMap<String, MidiMap<T>>,
    learning: Option<T>,
}

impl<T> Default for MidiMaps<T> {
    fn default() -> Self {
        MidiMaps { maps: BTreeMap::new(), learning: None }
    }
}

impl<T: MidiTarget> MidiMaps<T> {
    pub fn insert(&mut self, profile: impl Into<String>, map: MidiMap<T>) {
        self.maps.insert(profile.into(), map);
    }

    pub fn remove(&mut self, profile: &str) -> Option<MidiMap<T>> {
        self.maps.remove(profile)
    }

    pub fn contains(&self, profile: &str) -> bool {
        self.maps.contains_key(profile)
    }

    pub fn get(&self, profile: &str) -> Option<&MidiMap<T>> {
        self.maps.get(profile)
    }

    /// The map of `profile`, created empty if there is none yet.
    pub fn get_or_default(&mut self, profile: &str) -> &mut MidiMap<T> {
        self.maps.entry(profile.to_string()).or_default()
    }

    pub fn iter(&self) -> impl Iterator<Item = (&str, &MidiMap<T>)> {
        self.maps.iter().map(|(k, v)| (k.as_str(), v))
    }

    /// The controller and control driving `target`, if any.
    pub fn control_of(&self, target: &T) -> Option<(&str, Control)> {
        self.maps.iter().find_map(|(p, m)| m.control_of(target).map(|c| (p.as_str(), c)))
    }

    /// Removes `target`'s mapping on every controller.
    pub fn forget(&mut self, target: &T) {
        for m in self.maps.values_mut() {
            m.forget(target);
        }
    }

    pub fn start_learn(&mut self, target: T) {
        self.learning = Some(target);
    }

    pub fn cancel_learn(&mut self) {
        self.learning = None;
    }

    pub fn learning(&self) -> Option<&T> {
        self.learning.as_ref()
    }

    /// Handles a message from the controller with profile `profile`: finishes a waiting MIDI Learn
    /// (on that controller, removing the target from the others), else runs its mapping.
    pub fn handle(&mut self, profile: &str, msg: Message) -> Option<MapOutcome<T>> {
        if let Some(target) = self.learning.take() {
            let Some(control) = learn_control(&target, msg) else {
                self.learning = Some(target);
                return None;
            };
            for (p, m) in self.maps.iter_mut() {
                if p != profile {
                    m.forget(&target);
                }
            }
            self.get_or_default(profile).assign(control, target.clone());
            return Some(MapOutcome::Learned { control, target });
        }
        self.maps.get(profile)?.action_for(msg).map(MapOutcome::Action)
    }

    /// The profiles whose maps changed since the last call (save these).
    pub fn take_changed(&mut self) -> Vec<String> {
        self.maps.iter_mut().filter_map(|(p, m)| m.take_changed().then(|| p.clone())).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::map::{Action, TargetKind};

    #[derive(Debug, Clone, PartialEq)]
    enum T {
        Bypass,
        Volume,
    }
    impl MidiTarget for T {
        fn kind(&self) -> TargetKind {
            match self {
                T::Bypass => TargetKind::OnOff,
                T::Volume => TargetKind::Continuous,
            }
        }
    }

    const FOOT: &str = "Foot controller";
    const PADS: &str = "Pad grid";

    fn press(cc: u8) -> Message {
        Message::Cc { channel: 0, cc, value: 127 }
    }

    #[test]
    fn each_controller_has_its_own_map() {
        let mut maps = MidiMaps::<T>::default();
        let mut foot = MidiMap::default();
        foot.assign(Control::Cc { channel: 0, cc: 80 }, T::Bypass);
        maps.insert(FOOT, foot);
        maps.insert(PADS, MidiMap::default());
        assert_eq!(maps.handle(FOOT, press(80)), Some(MapOutcome::Action(Action::Toggle(T::Bypass))));
        assert_eq!(maps.handle(PADS, press(80)), None, "the same CC on another controller isn't mapped");
        assert_eq!(maps.handle("unknown", press(80)), None);
    }

    #[test]
    fn learn_binds_on_whichever_controller_sends_first_and_moves_the_target() {
        let mut maps = MidiMaps::<T>::default();
        maps.get_or_default(FOOT).assign(Control::Cc { channel: 0, cc: 80 }, T::Bypass);
        maps.take_changed();
        maps.start_learn(T::Bypass);
        assert_eq!(maps.handle(PADS, Message::Note { channel: 0, note: 1, velocity: 0 }), None, "a release doesn't bind");
        assert_eq!(
            maps.handle(PADS, Message::Note { channel: 0, note: 36, velocity: 99 }),
            Some(MapOutcome::Learned { control: Control::Note { channel: 0, note: 36 }, target: T::Bypass })
        );
        assert_eq!(maps.learning(), None);
        assert_eq!(maps.control_of(&T::Bypass), Some((PADS, Control::Note { channel: 0, note: 36 })));
        assert_eq!(maps.get(FOOT).unwrap().control_of(&T::Bypass), None, "removed from the foot controller");
        let mut changed = maps.take_changed();
        changed.sort();
        assert_eq!(changed, vec![FOOT.to_string(), PADS.to_string()]);
        assert!(maps.take_changed().is_empty());
    }

    #[test]
    fn forget_clears_a_target_everywhere() {
        let mut maps = MidiMaps::<T>::default();
        maps.get_or_default(FOOT).assign(Control::Cc { channel: 0, cc: 11 }, T::Volume);
        maps.forget(&T::Volume);
        assert_eq!(maps.control_of(&T::Volume), None);
    }
}
