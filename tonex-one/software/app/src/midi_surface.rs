//! External MIDI controller surface (e.g. Akai APC mini) driving ToneX One live with pad LED feedback.

use pod_midi::device::{Controller, Waker};
use pod_midi::map::MidiMap;
use pod_midi::router::{Router, TonexAction};
use std::path::PathBuf;

pub struct MidiSurface {
    controller: Controller,
    router: Router,
    map_path: PathBuf,
    /// The control last pressed or moved on the controller, and when.
    last_pressed: Option<(pod_midi::map::Control, std::time::Instant)>,
}

impl MidiSurface {
    pub fn connect(waker: Waker) -> Option<MidiSurface> {
        let controller = Controller::open_preferred(waker)?;
        let map_path = pod_store::midi_map_path(&pod_store::data_dir(), controller.name());
        let map = pod_store::read_text(&map_path).and_then(|t| MidiMap::from_json(&t)).unwrap_or_default();
        Some(MidiSurface { controller, router: Router::new(map), map_path, last_pressed: None })
    }

    pub fn name(&self) -> &str {
        self.controller.name()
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
        self.controller.lit_velocity()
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
        self.save_if_changed();
    }

    /// Reads the controller and lights its pads from `tonex_state` (when the pedal is connected).
    pub fn pump(&mut self, tonex_state: Option<&pod_midi::tonex::TonexLedState>) -> Vec<TonexAction> {
        let mut actions = Vec::new();
        while let Some(msg) = self.controller.poll() {
            let pressed = match msg {
                pod_midi::Message::Note { velocity, .. } => velocity > 0,
                pod_midi::Message::Cc { .. } => true,
            };
            if pressed {
                self.last_pressed = Some((msg.control(), std::time::Instant::now()));
            }
            if let Some(act) = self.router.handle_tonex(msg, true) {
                actions.push(act);
            }
        }
        self.save_if_changed();
        if let Some(state) = tonex_state {
            let leds = self.router.tonex_leds(state, self.controller.lit_velocity());
            if !leds.is_empty() {
                self.controller.show_leds(&leds);
            }
        }
        actions
    }

    fn save_if_changed(&mut self) {
        if self.router.take_changed() {
            let _ = pod_store::write_atomic(&self.map_path, self.router.map().to_json().as_bytes());
        }
    }
}
