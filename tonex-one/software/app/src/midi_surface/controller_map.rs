//! One controller's map: where its file is, what a controller with no file starts from, and the
//! tap / hold timing of its buttons. The file format is pod-midi's `MidiMap` JSON, unchanged.

use openrig_core::{PressTimer, Timed};
use openrig_midi::DeviceId;
use pod_midi::map::{Control, Mapping, MidiMap, Press, Target, ANY_CHANNEL};
use pod_midi::router::{Router, TonexAction};
use std::path::{Path, PathBuf};
use std::time::Instant;

/// The map's name before any controller was ever connected.
pub const NO_CONTROLLER_YET: &str = "MIDI controller";
/// Remembers which wired controller's map was used last.
const LAST_CONTROLLER_FILE: &str = "last_controller.txt";
/// Present while the map has edits made without a controller that the pedal hasn't received yet,
/// so they still go to the pedal after OpenRig restarts (an update, a firmware install).
const PEDAL_PENDING_FILE: &str = "pedal_sync_pending";
/// The companion phone app's Bluetooth name starts so ("OpenRig BT Midi · Moto").
const OPENRIG_BT_MIDI: &str = "OpenRig BT Midi";

pub fn last_controller_path(data_dir: &Path) -> PathBuf {
    data_dir.join("midi").join(LAST_CONTROLLER_FILE)
}

pub fn pedal_pending_path(data_dir: &Path) -> PathBuf {
    data_dir.join("midi").join(PEDAL_PENDING_FILE)
}

/// The wired controller whose map was used last, if any.
pub fn last_controller(data_dir: &Path) -> Option<String> {
    pod_store::read_text(&last_controller_path(data_dir)).map(|t| t.trim().to_string()).filter(|t| !t.is_empty())
}

/// A controller's saved map; an unreadable one is set aside (shown in the banner), never saved over.
pub fn read_map(path: &Path) -> Option<MidiMap> {
    openrig_core::store::read_json_or_set_aside(path).ok().flatten()
}

/// The name `device`'s map file goes by: its profile (the port name without the OS's `2- ` or
/// ALSA `client:port` decorations), unless only a file under its full port name exists (how
/// OpenRig named them before it ran on openrig-midi), which then stays in use.
pub fn map_name(data_dir: &Path, device: &DeviceId) -> String {
    let exists = |n: &str| pod_store::midi_map_path(data_dir, n).exists();
    if !exists(device.profile()) && device.name() != device.profile() && exists(device.name()) {
        device.name().to_string()
    } else {
        device.profile().to_string()
    }
}

/// The map a controller with no file of its own starts with when OpenRig knows it: OpenRig BT Midi
/// (the companion phone app) sends CC 20 / 21 / 22 / 23 from its four default switches (64 and up
/// = pressed) for previous preset / next preset / preset 1 / preset 2, on any channel.
pub fn default_map(name: &str) -> Option<MidiMap> {
    if !name.starts_with(OPENRIG_BT_MIDI) {
        return None;
    }
    let cc = |cc: u8, target: Target| Mapping::new(Control::Cc { channel: ANY_CHANNEL, cc }, target);
    Some(MidiMap {
        mappings: vec![
            cc(20, Target::TonexPreviousPreset),
            cc(21, Target::TonexNextPreset),
            cc(22, Target::TonexPreset { slot: 0 }),
            cc(23, Target::TonexPreset { slot: 1 }),
        ],
        default_light: None,
    })
}

/// One controller's map in use.
pub struct ControllerMap {
    /// The name its file goes by (and the one shown).
    pub name: String,
    pub router: Router,
    pub map_path: PathBuf,
    /// Buttons with tap or hold mappings, being timed (0.6 s, like the pedal's footswitch).
    presses: PressTimer<Control>,
}

impl ControllerMap {
    /// `name`'s map: its own file, else the map OpenRig knows for it ([`default_map`]), else
    /// `start_from` (the mappings set up last), else empty. A map it didn't have is saved under its
    /// own name at the next [`ControllerMap::save_if_changed`].
    pub fn load(data_dir: &Path, name: &str, start_from: impl FnOnce() -> Option<MidiMap>) -> ControllerMap {
        let map_path = pod_store::midi_map_path(data_dir, name);
        let (map, fresh) = match read_map(&map_path) {
            Some(map) => (map, false),
            None => match default_map(name).or_else(start_from) {
                Some(map) => (map, true),
                None => (MidiMap::default(), false),
            },
        };
        let mut router = Router::new(map.clone());
        if fresh {
            router.replace(map);
        }
        ControllerMap { name: name.to_string(), router, map_path, presses: PressTimer::default() }
    }

    /// The map as it is on disk (or empty): what a map shown without a controller edits.
    pub fn offline(data_dir: &Path, name: &str) -> ControllerMap {
        ControllerMap::load(data_dir, name, || None)
    }

    pub fn set_active_slot(&mut self, slot: Option<u8>) {
        if self.router.active_slot() != slot {
            self.router.set_active_slot(slot);
            self.presses.clear();
        }
    }

    pub fn edit(&mut self, f: impl FnOnce(&mut Router)) {
        f(&mut self.router);
        self.presses.clear();
    }

    /// Runs one message through the map (learning, if a learn is waiting): what to do now.
    pub fn handle(&mut self, msg: pod_midi::Message, now: Instant) -> Vec<TonexAction> {
        let mut actions = self.router.handle_tonex(msg, true);
        let control = msg.control();
        if self.router.is_timed(control) {
            if msg.is_press() {
                self.presses.press(control, now);
            } else if let Some(Timed::Tap(c)) = self.presses.release(&control, now) {
                actions.extend(self.router.timed_actions(c, Press::Tap));
            }
        } else if !msg.is_press() {
            // Clear any in-flight press if a preset switch replaced a timed button mid-hold.
            let _ = self.presses.release(&control, now);
        }
        actions
    }

    /// Buttons held long enough: their hold actions, and when to look again.
    pub fn holds(&mut self, now: Instant) -> (Vec<TonexAction>, Option<Instant>) {
        let mut actions = Vec::new();
        for t in self.presses.tick(now) {
            if let Timed::Hold(c) = t {
                actions.extend(self.router.timed_actions(c, Press::Hold));
            }
        }
        (actions, self.presses.next_deadline())
    }

    /// Writes the map if it changed since the last call; `true` if it had.
    pub fn save_if_changed(&mut self) -> bool {
        let changed = self.router.take_changed();
        if changed {
            let _ = pod_store::write_atomic(&self.map_path, self.router.map().to_json().as_bytes());
        }
        changed
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("openrig-controller-map-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("midi")).unwrap();
        dir
    }

    fn device(key: &str, name: &str) -> DeviceId {
        openrig_midi::device::assign_profiles(&[(key.to_string(), name.to_string())]).remove(0)
    }

    /// A map file as OpenRig wrote it before (pod-midi JSON, a POD target kept for the POD app,
    /// a light, by-value, a hold): it loads exactly, and saving it back changes nothing.
    #[test]
    fn existing_map_files_load_unchanged() {
        let dir = temp_dir("legacy");
        let json = r#"{
  "mappings": [
    { "control": { "Note": { "channel": 0, "note": 56 } }, "target": { "TonexPreset": { "slot": 0 } }, "light": { "on": 1, "off": 0 } },
    { "control": { "Cc": { "channel": 0, "cc": 64 } }, "target": "TonexBypass", "by_value": true },
    { "control": { "Cc": { "channel": 16, "cc": 80 } }, "target": "TonexTuner", "press": "Hold" },
    { "control": { "Mmc": { "cmd": 2 } }, "target": "TonexTapTempo" },
    { "control": { "Pc": { "channel": 0, "program": 3 } }, "target": "NextPreset" }
  ],
  "default_light": { "on": 3, "off": 0 }
}"#;
        let before = MidiMap::from_json(json).expect("today's format parses");
        let path = pod_store::midi_map_path(&dir, "APC MINI");
        std::fs::write(&path, json).unwrap();
        let mut m = ControllerMap::load(&dir, "APC MINI", || panic!("has its own file: nothing to start from"));
        assert_eq!(m.router.map(), &before);
        assert_eq!(m.router.map().mappings.len(), 5, "the POD target stays in the file");
        assert!(!m.save_if_changed(), "loading doesn't rewrite it");
        assert_eq!(std::fs::read_to_string(&path).unwrap(), json, "the file is untouched");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_map_file_under_the_old_full_port_name_stays_in_use() {
        let dir = temp_dir("names");
        let linux = device("24:0", "APC mini mk2:APC mini mk2 MIDI 1 24:0");
        assert_eq!(linux.profile(), "APC mini mk2:APC mini mk2 MIDI 1");
        assert_eq!(map_name(&dir, &linux), linux.profile(), "no file yet: the profile, which survives a replug");
        std::fs::write(pod_store::midi_map_path(&dir, linux.name()), "{\"mappings\":[]}").unwrap();
        assert_eq!(map_name(&dir, &linux), linux.name(), "only the old name has a file: keep using it");
        std::fs::write(pod_store::midi_map_path(&dir, linux.profile()), "{\"mappings\":[]}").unwrap();
        assert_eq!(map_name(&dir, &linux), linux.profile(), "the profile's own file wins");

        let windows = device("2", "APC MINI");
        assert_eq!(map_name(&dir, &windows), "APC MINI", "Windows and macOS: the name is the profile, as before");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn openrig_bt_midi_starts_with_its_four_switches_and_other_controllers_start_from_the_last_map() {
        let dir = temp_dir("defaults");
        let last = MidiMap { mappings: vec![Mapping::new(Control::Note { channel: 0, note: 56 }, Target::TonexBypass)], default_light: None };

        let mut phone = ControllerMap::load(&dir, "OpenRig BT Midi · Moto", || Some(last.clone()));
        let want = [
            (20, Target::TonexPreviousPreset),
            (21, Target::TonexNextPreset),
            (22, Target::TonexPreset { slot: 0 }),
            (23, Target::TonexPreset { slot: 1 }),
        ];
        for (cc, target) in &want {
            assert_eq!(phone.router.map().control_of(target), Some(Control::Cc { channel: ANY_CHANNEL, cc: *cc }), "{target:?}");
        }
        assert_eq!(phone.router.map().mappings.len(), 4, "the default, not the last map");
        let t0 = Instant::now();
        let cc = |cc: u8, value: u8| pod_midi::Message::Cc { channel: 0, cc, value };
        assert_eq!(phone.handle(cc(21, 127), t0), vec![TonexAction::StepPreset { forward: true }]);
        assert!(phone.handle(cc(21, 0), t0).is_empty(), "the release does nothing");
        assert!(phone.handle(cc(20, 63), t0).is_empty(), "below 64 isn't a press");
        assert_eq!(phone.handle(cc(20, 64), t0), vec![TonexAction::StepPreset { forward: false }]);
        assert_eq!(phone.handle(pod_midi::Message::Cc { channel: 5, cc: 22, value: 127 }, t0), vec![TonexAction::SelectSlot(0)], "any channel");
        assert_eq!(phone.handle(cc(23, 127), t0), vec![TonexAction::SelectSlot(1)]);
        assert!(phone.save_if_changed(), "saved under its own name");
        assert!(pod_store::midi_map_path(&dir, "OpenRig BT Midi · Moto").exists());

        let reloaded = ControllerMap::load(&dir, "OpenRig BT Midi · Moto", || None);
        assert_eq!(reloaded.router.map(), phone.router.map(), "its own file from then on");

        assert!(default_map("M-VAVE Chocolate").is_none(), "no factory messages known for it: learn maps it");
        let mut choc = ControllerMap::load(&dir, "M-VAVE Chocolate", || Some(last.clone()));
        assert_eq!(choc.router.map(), &last, "a new controller starts from the mappings set up last");
        assert!(choc.save_if_changed());
        let empty = ControllerMap::load(&dir, "FCB1010", || None);
        assert!(empty.router.map().mappings.is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
