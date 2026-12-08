//! "Send to controller displays": the preset name, its number and on/off states sent to MIDI
//! controllers with a display or lights, on any MIDI output (core's `controller_display` does the
//! templates, the change tracking and the window; this module feeds it what's playing and sends).
//!
//! Sending never blocks the UI: other outputs go through `openrig_midi::MidiOut`, started only
//! once an output is set up, and the controller this app already reads from gets its bytes on its
//! own open output (on Windows a port opens for one program at a time).

use openrig_core::controller_display::{display_window, DisplayFeed, DisplaySend, DisplaySettings, DisplayVars};
use openrig_midi::device::base_name;
use openrig_midi::{MidiOut, PortFilter, Waker};
use std::path::PathBuf;

const FILE: &str = "controller_displays.json";

/// The controller this app reads from, if one is connected: its name and how to send on its own
/// output (bytes for it go there, not through a second connection).
pub type ControllerOut<'a> = Option<(&'a str, &'a mut dyn FnMut(&[u8]) -> bool)>;

/// Runs `f` with `midi`'s controller as a [`ControllerOut`].
pub fn with_controller<R>(midi: &mut Option<crate::midi_surface::MidiSurface>, f: impl FnOnce(ControllerOut) -> R) -> R {
    match midi.as_mut() {
        Some(m) => match m.controller_name().map(str::to_string) {
            Some(name) => {
                let mut send = |b: &[u8]| m.send_raw(b);
                f(Some((name.as_str(), &mut send)))
            }
            None => f(None),
        },
        None => f(None),
    }
}

pub struct Displays {
    settings: DisplaySettings,
    path: PathBuf,
    feed: DisplayFeed,
    /// Started on first use (no MIDI client until an output is set up).
    out: Option<MidiOut>,
    waker: Waker,
    /// The ports the worker listed last, to send everything again when one comes back.
    seen_ports: Vec<String>,
    /// Screenshot scenes: these ports instead of the machine's, and nothing sent.
    demo_ports: Option<Vec<String>>,
}

impl Displays {
    pub fn load(waker: Waker) -> Displays {
        let path = pod_store::data_dir().join(FILE);
        let settings = openrig_core::store::read_json_or_set_aside(&path).ok().flatten().unwrap_or_default();
        Displays { settings, path, feed: DisplayFeed::default(), out: None, waker, seen_ports: Vec::new(), demo_ports: None }
    }

    /// Screenshot scenes: an example setup and stand-in ports, in memory only.
    pub fn show_demo(&mut self) {
        use openrig_core::controller_display::{DisplayMessage, DisplayOutput, When};
        self.demo_ports = Some(vec![crate::demo_scenes::DEMO_MIDI_NAME.to_string(), "Floor Board Display".to_string()]);
        self.settings = DisplaySettings {
            outputs: vec![DisplayOutput {
                label: "Board display".into(),
                port: "Floor Board Display".into(),
                enabled: true,
                messages: vec![
                    DisplayMessage { when: When::Preset, template: "F0 7D 01 {name:16} F7".into() },
                    DisplayMessage { when: When::Preset, template: "C0 {num}".into() },
                    DisplayMessage { when: When::Setlist, template: "F0 7D 02 {setlist:12} F7".into() },
                ],
                lights: true,
            }],
        };
    }

    fn out(&mut self) -> &MidiOut {
        let waker = self.waker.clone();
        // The pedal's own port belongs to the app's pedal connection.
        self.out.get_or_insert_with(|| MidiOut::start("openrig-displays", PortFilter::default().exclude_containing("ToneX One"), waker))
    }

    /// Whether any output wants the mapped buttons' lights (so the caller only builds them then).
    pub fn wants_lights(&self) -> bool {
        self.settings.outputs.iter().any(|o| o.enabled && o.lights)
    }

    /// Sends what changed. `controller`: the controller this app reads from (name, and how to send
    /// on its own output).
    pub fn update(&mut self, vars: &DisplayVars, lights: &[[u8; 3]], controller: ControllerOut) {
        if self.demo_ports.is_some() || !self.settings.outputs.iter().any(|o| o.enabled && !o.port.is_empty()) {
            return;
        }
        let ports: Vec<String> = self.out().state().ports.iter().map(|p| p.profile().to_string()).collect();
        if ports != self.seen_ports {
            self.seen_ports = ports;
            self.feed.resend(); // a display plugged in (again) gets the current name
        }
        let sends = self.feed.update(&self.settings, vars, lights);
        self.send(sends, controller);
    }

    fn send(&mut self, sends: Vec<DisplaySend>, mut controller: ControllerOut) {
        for s in sends {
            match controller.as_mut() {
                Some((name, send)) if base_name(name) == base_name(&s.port) => {
                    send(&s.bytes);
                }
                _ => self.out().send(&s.port, s.bytes),
            }
        }
    }

    /// The window, while `open`.
    pub fn window(&mut self, ctx: &eframe::egui::Context, open: &mut bool, vars: &DisplayVars, controller: ControllerOut) {
        if !*open {
            return;
        }
        let (ports, errors) = match &self.demo_ports {
            Some(p) => (p.clone(), Default::default()),
            None => {
                let state = self.out().state();
                (state.ports.iter().map(|p| p.profile().to_string()).collect(), state.errors)
            }
        };
        let act = display_window(ctx, open, &mut self.settings, &ports, &errors, vars);
        if self.demo_ports.is_some() {
            return;
        }
        if act.refresh {
            self.out().refresh();
        }
        if act.changed {
            if let Ok(json) = serde_json::to_string_pretty(&self.settings) {
                let _ = pod_store::write_atomic(&self.path, json.as_bytes());
            }
            self.feed.resend();
        }
        if let Some(i) = act.test {
            let sends = DisplayFeed::test(&self.settings, i, vars);
            self.send(sends, controller);
        }
    }
}
