//! External MIDI controller surface (e.g. Akai APC mini) driving ToneX One live with pad LED feedback.
//!
//! The mappings stay editable with no controller on the computer (assigned by hand, for a
//! controller plugged into the pedal or one that isn't here yet): the surface then edits the map of
//! the controller used last, and a controller with no map of its own starts from that one.
//!
//! Controllers are found on a background thread (`ControllerWatch`): the surface is ready at once
//! with the last controller's map, a controller plugged in later (or unplugged) is picked up within
//! two seconds, and the UI never waits on a USB MIDI driver opening a port.

use pod_midi::device::{Controller, ControllerEvent, ControllerWatch, Waker};
use openrig_core::{PressTimer, Timed};
use pod_midi::map::{Control, MidiMap, Press, Target};
use pod_midi::router::{Router, TonexAction};
use std::time::Instant;
use std::path::{Path, PathBuf};

/// The map's name before any controller was ever connected.
const NO_CONTROLLER_YET: &str = "MIDI controller";
/// Remembers which controller's map was used last.
const LAST_CONTROLLER_FILE: &str = "last_controller.txt";
/// Present while the map has edits made without a controller that the pedal hasn't received yet,
/// so they still go to the pedal after OpenRig restarts (an update, a firmware install).
const PEDAL_PENDING_FILE: &str = "pedal_sync_pending";

pub struct MidiSurface {
    controller: Option<Controller>,
    /// The controller whose map this is (the connected one, else the one used last).
    name: String,
    router: Router,
    map_path: PathBuf,
    /// The control last pressed or moved on the controller, and when.
    last_pressed: Option<(pod_midi::map::Control, std::time::Instant)>,
    /// The map was changed while no controller was connected and the pedal hasn't had it since
    /// (only then is it sent to the pedal without one: a pedal map set up elsewhere is never
    /// replaced unasked). Kept on disk ([`PEDAL_PENDING_FILE`]) until the pedal has it.
    edited_offline: bool,
    /// Something to tell the user (a learn, a controller plugged in or out), until [`MidiSurface::take_notice`].
    notice: Option<String>,
    data_dir: PathBuf,
    /// Finds controllers in the background (`None` in tests).
    watch: Option<ControllerWatch>,
    /// Buttons with tap or hold mappings, being timed (0.6 s, like the pedal's footswitch).
    presses: PressTimer<Control>,
}

fn last_controller_path(data_dir: &Path) -> PathBuf {
    data_dir.join("midi").join(LAST_CONTROLLER_FILE)
}

fn pedal_pending_path(data_dir: &Path) -> PathBuf {
    data_dir.join("midi").join(PEDAL_PENDING_FILE)
}

/// A controller's saved map; an unreadable one is set aside (shown in the banner), never saved over.
fn read_map(path: &Path) -> Option<MidiMap> {
    openrig_core::store::read_json_or_set_aside(path).ok().flatten()
}

impl MidiSurface {
    /// Ready at once on the last used controller's map; the preferred controller is opened in the
    /// background as soon as one is plugged in (see [`ControllerWatch`]).
    pub fn open(waker: Waker) -> MidiSurface {
        let mut s = Self::open_in(&pod_store::data_dir(), None);
        s.watch = Some(ControllerWatch::start(waker));
        s
    }

    /// "Look for a controller again": lets go of the controller and looks again now, in the background.
    pub fn rescan(&mut self) {
        self.controller = None; // its ports close on a thread
        if let Some(w) = self.watch.as_ref() {
            w.rescan();
        }
    }

    /// A controller found by the watch: its own map (or the last one, for a new controller) takes over.
    fn attach(&mut self, controller: Controller, at_start: bool) {
        self.save_if_changed();
        let name = controller.name().to_string();
        let mut fresh = Self::open_in(&self.data_dir, Some(controller));
        fresh.watch = self.watch.take();
        fresh.edited_offline = self.edited_offline;
        if !at_start {
            fresh.notice = Some(format!("MIDI controller connected: {name}."));
        }
        *self = fresh;
    }

    fn detach(&mut self, name: &str) {
        if self.controller.as_ref().is_some_and(|c| c.name() == name) {
            self.controller = None;
            self.notice = Some(format!("MIDI controller unplugged: {name}. Its mappings stored on the pedal keep working there."));
        }
    }

    fn open_in(data_dir: &Path, controller: Option<Controller>) -> MidiSurface {
        let last_file = last_controller_path(data_dir);
        let last = pod_store::read_text(&last_file).map(|t| t.trim().to_string()).filter(|t| !t.is_empty());
        let last_map = || read_map(&pod_store::midi_map_path(data_dir, last.as_deref().unwrap_or(NO_CONTROLLER_YET)));
        let (name, map, inherited) = match controller.as_ref().map(|c| c.name().to_string()) {
            Some(name) => {
                let path = pod_store::midi_map_path(data_dir, &name);
                match read_map(&path) {
                    Some(map) => (name, map, false),
                    // A new controller starts from the mappings set up last (by hand or on another one).
                    None => match last_map() {
                        Some(map) => (name, map, true),
                        None => (name, MidiMap::default(), false),
                    },
                }
            }
            None => (last.clone().unwrap_or_else(|| NO_CONTROLLER_YET.to_string()), last_map().unwrap_or_default(), false),
        };
        if controller.is_some() && last.as_deref() != Some(name.as_str()) {
            let _ = pod_store::write_atomic(&last_file, name.as_bytes());
        }
        let mut router = Router::new(map.clone());
        if inherited {
            router.replace(map); // saved under the new controller's name at the next pump
        }
        let map_path = pod_store::midi_map_path(data_dir, &name);
        MidiSurface {
            controller,
            name,
            router,
            map_path,
            last_pressed: None,
            edited_offline: pedal_pending_path(data_dir).exists(),
            notice: None,
            data_dir: data_dir.to_path_buf(),
            watch: None,
            presses: PressTimer::default(),
        }
    }

    /// The controller whose map this is (connected or not, see [`MidiSurface::is_connected`]).
    pub fn name(&self) -> &str {
        &self.name
    }

    /// A controller is connected to the computer (MIDI Learn and lights need one).
    pub fn is_connected(&self) -> bool {
        self.controller.is_some()
    }

    /// The map should go to the pedal: a controller is connected, or it was edited without one
    /// (also before OpenRig was last closed) and the pedal hasn't had it since.
    pub fn syncs_to_pedal(&self) -> bool {
        self.is_connected() || self.edited_offline
    }

    /// The pedal has the map now: edits made without a controller are no longer waiting for it.
    pub fn synced_to_pedal(&mut self) {
        if self.edited_offline {
            self.edited_offline = false;
            let _ = std::fs::remove_file(pedal_pending_path(&self.data_dir));
        }
    }

    /// Does the map hold anything the pedal can run by itself?
    pub fn has_pedal_mappings(&self, fw: pod_midi::tonex::PedalFw) -> bool {
        pod_midi::tonex::pedal_stored(self.router.map(), fw).contains(&true)
    }

    /// Takes in mappings made on the pedal (ALT + controller button). That is the pedal's own map,
    /// not an edit for it, so it doesn't make the map go to the pedal by itself.
    pub fn take_in_from_pedal(&mut self, learned: &[pod_midi::map::Mapping]) {
        self.router.import(learned);
        self.presses.clear();
        self.save_changes(false);
    }

    pub fn router(&self) -> &Router {
        &self.router
    }

    /// The control pressed or moved on the controller within the last 2 seconds.
    pub fn just_pressed(&self) -> Option<pod_midi::map::Control> {
        self.last_pressed.filter(|(_, t)| t.elapsed() < std::time::Duration::from_secs(2)).map(|(c, _)| c)
    }

    /// The value this controller expects for a lit pad.
    pub fn lit_velocity(&self) -> u8 {
        pod_midi::device::lit_velocity(&self.name)
    }

    pub fn export(&self, path: &std::path::Path) -> std::io::Result<()> {
        pod_store::write_atomic(path, self.router.map().to_json().as_bytes())
    }

    pub fn import(&mut self, path: &std::path::Path) -> Result<(), String> {
        let text = std::fs::read_to_string(path).map_err(|e| format!("Couldn't read {}: {e}", path.display()))?;
        let map = MidiMap::from_json(&text).ok_or_else(|| format!("{} isn't a MIDI mapping file", path.display()))?;
        self.edit(|r| r.replace(map));
        Ok(())
    }

    pub fn edit(&mut self, f: impl FnOnce(&mut Router)) {
        f(&mut self.router);
        self.presses.clear();
        self.save_if_changed();
    }

    /// What `msg` does at `now`: the on-press mappings at once; a button with tap or hold mappings
    /// is timed, its tap runs on a quick release.
    fn handle(&mut self, msg: pod_midi::Message, now: Instant) -> Vec<TonexAction> {
        let mut actions = self.router.handle_tonex(msg, true);
        let control = msg.control();
        if self.router.is_timed(control) {
            if msg.is_press() {
                self.presses.press(control, now);
            } else if let Some(Timed::Tap(c)) = self.presses.release(&control, now) {
                actions.extend(self.router.timed_actions(c, Press::Tap));
            }
        }
        actions
    }

    /// The holds due at `now` (a button down 0.6 s), and when the next one is due.
    fn holds(&mut self, now: Instant) -> (Vec<TonexAction>, Option<Instant>) {
        let mut actions = Vec::new();
        for t in self.presses.tick(now) {
            if let Timed::Hold(c) = t {
                actions.extend(self.router.timed_actions(c, Press::Hold));
            }
        }
        (actions, self.presses.next_deadline())
    }

    /// The connected controller's name, when it has an output to send to.
    pub fn controller_name(&self) -> Option<&str> {
        self.controller.as_ref().map(|c| c.name())
    }

    /// Sends raw bytes on the connected controller's own output (its display, say).
    pub fn send_raw(&mut self, bytes: &[u8]) -> bool {
        self.controller.as_mut().is_some_and(|c| c.send_raw(bytes))
    }

    /// The light messages of every mapped on/off function now (for displays that mirror them).
    pub fn light_messages(&self, state: &pod_midi::tonex::TonexLedState) -> Vec<[u8; 3]> {
        self.router.tonex_leds(state, self.lit_velocity()).into_iter().filter_map(|(c, v)| c.light_message(v)).collect()
    }

    /// Reads the controller and lights its pads from `tonex_state` (when the pedal is connected).
    /// Returns the actions to run and, while a button is timed for tap / hold, when to come back.
    pub fn pump(&mut self, tonex_state: Option<&pod_midi::tonex::TonexLedState>) -> (Vec<TonexAction>, Option<Instant>) {
        while let Some(event) = self.watch.as_ref().and_then(ControllerWatch::poll) {
            match event {
                ControllerEvent::Connected { controller, at_start } => self.attach(controller, at_start),
                ControllerEvent::Disconnected(name) => self.detach(&name),
            }
        }
        let mut actions = Vec::new();
        while let Some(msg) = self.controller.as_ref().and_then(Controller::poll) {
            let touched = match msg {
                pod_midi::Message::Note { velocity, .. } => velocity > 0,
                pod_midi::Message::Cc { .. } | pod_midi::Message::Pc { .. } | pod_midi::Message::Mmc { .. } => true,
            };
            if touched {
                self.last_pressed = Some((msg.control(), std::time::Instant::now()));
            }
            actions.extend(self.handle(msg, Instant::now()));
        }
        if let Some(note) = self.take_learn_notice() {
            self.notice = Some(note);
        }
        let (holds, due) = self.holds(Instant::now());
        actions.extend(holds);
        self.save_if_changed();
        if let (Some(state), Some(controller)) = (tonex_state, self.controller.as_mut()) {
            let leds = self.router.tonex_leds(state, controller.lit_velocity());
            if !leds.is_empty() {
                controller.show_leds(&leds);
            }
        }
        (actions, due)
    }

    /// What to tell the user about the mapping a learn just made, if anything (once).
    pub fn take_learn_notice(&mut self) -> Option<String> {
        let (control, target) = self.router.take_learned()?;
        learn_notice(self.router.map(), control, &target)
    }

    /// What to tell the user after the last learn (once): what else the learned control runs.
    pub fn take_notice(&mut self) -> Option<String> {
        self.notice.take()
    }

    fn save_if_changed(&mut self) {
        self.save_changes(true);
    }

    /// Saves the map when it changed; `for_pedal`: a change the pedal should get (the user's own).
    fn save_changes(&mut self, for_pedal: bool) {
        if self.router.take_changed() {
            if for_pedal && self.controller.is_none() && !self.edited_offline {
                self.edited_offline = true;
                let _ = pod_store::write_atomic(&pedal_pending_path(&self.data_dir), b"1");
            }
            let _ = pod_store::write_atomic(&self.map_path, self.router.map().to_json().as_bytes());
        }
    }
}

/// "CC 20 (ch 1) → ToneX bypass on/off. Also runs ToneX tuner on/off: both will run." when a learn
/// added a function to a control that already runs others (the user picked "Add").
/// After "Learn MIDI for Hold": "CC 80 (ch 1) hold → ToneX tuner on/off. A tap runs ToneX tap tempo."
fn learn_notice(map: &MidiMap, control: Control, target: &Target) -> Option<String> {
    let place = crate::views::midi_menu::describe(control);
    if map.mapping_for_target(target).is_some_and(|m| m.press == Press::Hold) {
        let taps: Vec<String> = map.others_on(control, target).into_iter().filter(|m| m.press == Press::Tap).map(|m| m.target.label()).collect();
        return Some(match taps.as_slice() {
            [] => format!("{place} hold → {}. Hold the button 0.6 s; a tap does nothing yet (map one to it).", target.label()),
            t => format!("{place} hold → {}. A tap runs {}.", target.label(), t.join(", ")),
        });
    }
    if map.mapping_for_target(target).is_some_and(|m| m.press == Press::Tap) {
        let holds: Vec<String> = map.others_on(control, target).into_iter().filter(|m| m.press == Press::Hold).map(|m| m.target.label()).collect();
        if !holds.is_empty() {
            return Some(format!("{place} tap → {}. Holding it 0.6 s runs {}.", target.label(), holds.join(", ")));
        }
    }
    let others: Vec<String> = map.others_on(control, target).into_iter().map(|m| format!("{}{}", m.target.label(), m.press.suffix())).collect();
    let also = openrig_core::mapping::also_runs_text(&others)?;
    Some(format!("{place} → {}. {also}", target.label()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use pod_midi::map::{Control, Target};

    #[test]
    fn mappings_set_up_without_a_controller_carry_over_to_the_next_one() {
        let dir = std::env::temp_dir().join(format!("openrig-midi-surface-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);

        let mut s = MidiSurface::open_in(&dir, None);
        assert!(!s.is_connected());
        assert!(!s.syncs_to_pedal(), "an untouched map never replaces the pedal's");
        let c = Control::Pc { channel: 0, program: 3 };
        s.edit(|r| r.assign(c, Target::TonexBypass, false, Press::Any));
        assert!(s.syncs_to_pedal(), "edited without a controller: goes to the pedal");

        // Reopened later: the same map.
        let s = MidiSurface::open_in(&dir, None);
        assert_eq!(s.router().map().control_of(&Target::TonexBypass), Some(c));

        // The last controller's map is the one edited offline.
        std::fs::create_dir_all(dir.join("midi")).unwrap();
        std::fs::write(last_controller_path(&dir), "FCB1010").unwrap();
        let mut s = MidiSurface::open_in(&dir, None);
        assert_eq!(s.name(), "FCB1010");
        assert!(s.router().map().mappings.is_empty(), "the FCB1010 has no map yet");
        s.edit(|r| r.assign(c, Target::TonexTuner, false, Press::Any));
        assert!(dir.join("midi").join("FCB1010.json").exists());
        s.edit(|r| r.assign(c, Target::TonexTrails, false, Press::Any));
        let note = learn_notice(s.router().map(), c, &Target::TonexTrails).expect("shares the control");
        assert!(note.contains("Also runs ToneX tuner on/off: both will run."), "{note}");
        assert_eq!(learn_notice(s.router().map(), Control::Note { channel: 0, note: 1 }, &Target::TonexSave), None);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// GitHub #25: Quick setup with the controller plugged into the pedal, then OpenRig restarted
    /// (an update, a firmware install) before the pedal was connected: the mappings must still go.
    #[test]
    fn edits_made_without_a_controller_still_reach_the_pedal_after_a_restart() {
        let dir = std::env::temp_dir().join(format!("openrig-midi-pending-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let fw = pod_midi::tonex::PedalFw::CURRENT;

        let mut s = MidiSurface::open_in(&dir, None);
        assert!(!s.has_pedal_mappings(fw));
        for program in 0..16u8 {
            s.edit(|r| r.assign(Control::Pc { channel: 0, program }, Target::TonexPreset { slot: program }, false, Press::Any));
        }
        assert!(s.has_pedal_mappings(fw), "presets on Program Change run on the pedal");

        let mut s = MidiSurface::open_in(&dir, None); // OpenRig restarted
        assert!(s.syncs_to_pedal(), "still waiting for the pedal after a restart");
        s.synced_to_pedal();
        assert!(!s.syncs_to_pedal());
        let mut s = MidiSurface::open_in(&dir, None);
        assert!(!s.syncs_to_pedal(), "once the pedal has them, a restart doesn't send them again unasked");

        // Mappings made on the pedal (ALT + button) are its own map: taking them in sends nothing.
        let learned = pod_midi::map::Mapping {
            control: Control::Cc { channel: 0, cc: 70 },
            target: Target::TonexBypass,
            ..s.router().map().mappings[0].clone()
        };
        s.take_in_from_pedal(&[learned]);
        assert_eq!(s.router().map().control_of(&Target::TonexBypass), Some(Control::Cc { channel: 0, cc: 70 }));
        assert!(!s.syncs_to_pedal());
        assert!(!MidiSurface::open_in(&dir, None).syncs_to_pedal());

        // The next edit of the user's own goes to the pedal again.
        s.edit(|r| r.assign(Control::Cc { channel: 0, cc: 71 }, Target::TonexTuner, false, Press::Any));
        assert!(s.syncs_to_pedal() && MidiSurface::open_in(&dir, None).syncs_to_pedal());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_controller_button_taps_and_holds() {
        use pod_midi::Message;
        let dir = std::env::temp_dir().join(format!("openrig-midi-taphold-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let mut s = MidiSurface::open_in(&dir, None);
        let stomp = Control::Cc { channel: 0, cc: 80 };
        s.edit(|r| r.assign(stomp, Target::TonexTapTempo, false, Press::Any));
        s.edit(|r| r.learn_hold(Target::TonexTuner));
        let down = Message::Cc { channel: 0, cc: 80, value: 127 };
        let up = Message::Cc { channel: 0, cc: 80, value: 0 };
        let t0 = Instant::now();
        assert!(s.handle(down, t0).is_empty(), "the press learns the hold");
        let note = s.router.take_learned().map(|(c, t)| learn_notice(s.router.map(), c, &t).unwrap()).unwrap();
        assert!(note.contains("hold → ToneX tuner on/off. A tap runs ToneX tap tempo."), "{note}");
        let ms = std::time::Duration::from_millis;

        assert!(s.handle(down, t0).is_empty(), "a tap / hold button waits");
        assert_eq!(s.holds(t0 + ms(100)).1, Some(t0 + openrig_core::press::HOLD), "and asks to be woken for the hold");
        assert_eq!(s.handle(up, t0 + ms(200)), vec![TonexAction::TapTempo], "quick release = tap");

        assert!(s.handle(down, t0 + ms(1000)).is_empty());
        let (held, due) = s.holds(t0 + ms(1000) + openrig_core::press::HOLD);
        assert_eq!(held, vec![TonexAction::ToggleTuner], "held 0.6 s = tuner, while still down");
        assert_eq!(due, None);
        assert!(s.handle(up, t0 + ms(3000)).is_empty(), "no tap after the hold");
        let _ = std::fs::remove_dir_all(&dir);
    }
    #[test]
    fn learning_an_assigned_control_waits_for_replace_add_or_tap_hold() {
        use pod_midi::router::SharedChoice;
        use pod_midi::Message;
        let dir = std::env::temp_dir().join(format!("openrig-midi-shared-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let mut s = MidiSurface::open_in(&dir, None);
        let c64 = Control::Cc { channel: 0, cc: 64 };
        s.edit(|r| r.assign(c64, Target::TonexPreset { slot: 0 }, false, Press::Any));
        s.edit(|r| r.learn(Target::TonexPreset { slot: 1 }));
        assert!(s.handle(Message::Cc { channel: 0, cc: 64, value: 127 }, Instant::now()).is_empty());
        assert!(s.take_learn_notice().is_none(), "nothing changed yet: the prompt asks first");
        assert!(s.router().pending_learn().is_some());
        s.edit(|r| r.resolve_learn(SharedChoice::TapHold));
        let note = s.take_learn_notice().unwrap();
        assert!(note.contains("tap → ToneX slot 2. Holding it 0.6 s runs ToneX slot 1."), "{note}");
        let saved = MidiMap::from_json(&std::fs::read_to_string(&s.map_path).unwrap()).unwrap();
        assert_eq!(saved.mapping_for_target(&Target::TonexPreset { slot: 0 }).unwrap().press, Press::Hold, "and it's saved");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
