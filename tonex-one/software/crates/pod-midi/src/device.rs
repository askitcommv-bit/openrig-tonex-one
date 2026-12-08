//! MIDI controller ports through `midir` (Windows MIDI on Windows). Input arrives on a background
//! thread and is queued; output is used for pad LEDs.

use crate::map::Control;
use crate::Message;
use anyhow::{anyhow, Context};
use midir::{MidiInput, MidiInputConnection, MidiOutput, MidiOutputConnection};
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{channel, Receiver};
use std::sync::{Arc, Mutex};
use std::time::Duration;

pub type Waker = Arc<dyn Fn() + Send + Sync>;

const CLIENT: &str = "pod-hd-open";

/// Names of the MIDI inputs currently available.
pub fn input_names() -> Vec<String> {
    let Ok(input) = MidiInput::new(CLIENT) else { return Vec::new() };
    input.ports().iter().filter_map(|p| input.port_name(p).ok()).collect()
}

/// Whether a MIDI input can be a controller: not the pedal, not the Linux "Midi Through"
/// loopback (which the ALSA sequencer lists first) and not this app's own ports, which ALSA lists
/// too ("pod-tonex-out" talks to the pedal).
pub fn is_controller_port(name: &str) -> bool {
    !name.contains(crate::tonex::PORT_MATCH)
        && !name.starts_with("Midi Through")
        && !name.starts_with(crate::tonex::MIDI_IN_CLIENT)
        && !name.starts_with(crate::tonex::MIDI_OUT_CLIENT)
        && !name.starts_with(CLIENT)
}

/// Pad LED velocity for a lit pad. Akai APC mini (mk1) uses 1 for green; the mk2 uses a colour
/// palette where 21 is green; generic controllers use 127. Inferred from Akai's documentation,
/// to be confirmed on the owner's APC mini.
pub fn lit_velocity(name: &str) -> u8 {
    let n = name.to_ascii_lowercase();
    if n.contains("apc mini mk2") {
        21
    } else if n.contains("apc mini") {
        1
    } else {
        127
    }
}

pub struct Controller {
    name: String,
    input: Option<MidiInputConnection<()>>,
    output: Option<MidiOutputConnection>,
    messages: Receiver<Message>,
    lit_velocity: u8,
    /// Last LED value sent per control, so only changes go out.
    leds: HashMap<Control, u8>,
}

impl Drop for Controller {
    fn drop(&mut self) {
        let input = self.input.take();
        let output = self.output.take();
        if input.is_some() || output.is_some() {
            let _ = std::thread::Builder::new()
                .name("midi-ctrl-close".into())
                .spawn(move || {
                    drop(input);
                    drop(output);
                });
        }
    }
}

impl Controller {
    /// Opens the input called `name` and, if there is one, the output of the same name.
    pub fn open(name: &str, waker: Waker) -> anyhow::Result<Controller> {
        let input = MidiInput::new(CLIENT)?;
        let port = input.ports().into_iter().find(|p| input.port_name(p).is_ok_and(|n| n == name)).with_context(|| format!("MIDI input {name:?} not found"))?;
        let (tx, rx) = channel();
        let conn = input
            .connect(&port, "pod-hd-open-in", move |_, bytes, _| {
                if let Some(m) = Message::parse(bytes) {
                    if tx.send(m).is_ok() {
                        waker();
                    }
                }
            }, ())
            .map_err(|e| anyhow!("opening {name:?}: {e}"))?;
        let output = MidiOutput::new(CLIENT).ok().and_then(|out| {
            let port = out.ports().into_iter().find(|p| out.port_name(p).is_ok_and(|n| n == name))?;
            out.connect(&port, "pod-hd-open-out").ok()
        });
        Ok(Controller { name: name.to_string(), input: Some(conn), output, messages: rx, lit_velocity: lit_velocity(name), leds: HashMap::new() })
    }


    pub fn name(&self) -> &str {
        &self.name
    }

    /// Sends raw bytes on the controller's own output (e.g. text for its display), if it has one.
    /// Its output is open already, and on Windows a port opens for one program at a time, so
    /// anything else for this controller goes through here.
    pub fn send_raw(&mut self, bytes: &[u8]) -> bool {
        self.output.as_mut().is_some_and(|o| o.send(bytes).is_ok())
    }

    pub fn poll(&self) -> Option<Message> {
        self.messages.try_recv().ok()
    }

    /// Sends LED changes for pads (`Note` controls); faders have no LEDs.
    /// The value this controller expects for a lit pad (see [`lit_velocity`]).
    pub fn lit_velocity(&self) -> u8 {
        self.lit_velocity
    }

    /// Sends each control's light value (a note's velocity, or a CC's value), only when it changed.
    pub fn show_leds(&mut self, leds: &[(Control, u8)]) {
        let Some(out) = self.output.as_mut() else { return };
        for &(control, value) in leds {
            if self.leds.get(&control) == Some(&value) {
                continue;
            }
            let Some(msg) = control.light_message(value) else { continue }; // a program change has no light
            if out.send(&msg).is_ok() {
                self.leds.insert(control, value);
            }
        }
    }
}

/// The input to open among `names`: the first that looks like an APC mini, else the first other
/// MIDI input that can be a controller (see [`is_controller_port`]).
pub fn preferred_controller(names: &[String]) -> Option<&String> {
    names
        .iter()
        .filter(|n| is_controller_port(n))
        .find(|n| n.to_ascii_lowercase().contains("apc"))
        .or_else(|| names.iter().find(|n| is_controller_port(n)))
}

/// What [`ControllerWatch`] does after listing the MIDI inputs.
#[derive(Debug, PartialEq, Eq)]
enum WatchStep {
    Keep,
    /// The attached controller is no longer listed: it was unplugged.
    Lost(String),
    /// Nothing attached and this controller is listed: open it.
    Open(String),
}

fn watch_step(names: &[String], current: Option<&str>) -> WatchStep {
    match current {
        Some(c) if names.iter().any(|n| n == c) => WatchStep::Keep,
        Some(c) => WatchStep::Lost(c.to_string()),
        None => preferred_controller(names).map_or(WatchStep::Keep, |n| WatchStep::Open(n.clone())),
    }
}

/// A controller plugged in or unplugged, from [`ControllerWatch::poll`].
pub enum ControllerEvent {
    /// Opened and ready. `at_start`: found by the first look, when the app opened.
    Connected { controller: Controller, at_start: bool },
    /// The controller of this name was unplugged (drop it: the ports close on a thread).
    Disconnected(String),
}

struct WatchShared {
    /// The controller handed out and not lost since.
    current: Mutex<Option<String>>,
    rescan: AtomicBool,
    stop: AtomicBool,
}

/// Finds MIDI controllers on a background thread, so the UI never waits on a USB MIDI driver
/// (opening a port can block on Windows): it opens the preferred one as soon as it is plugged in,
/// and says when it is unplugged. It looks every [`ControllerWatch::EVERY`], and at once on
/// [`ControllerWatch::rescan`].
pub struct ControllerWatch {
    events: Receiver<ControllerEvent>,
    shared: Arc<WatchShared>,
}

impl ControllerWatch {
    pub const EVERY: Duration = Duration::from_secs(2);

    pub fn start(waker: Waker) -> ControllerWatch {
        let (tx, events) = channel();
        let shared = Arc::new(WatchShared { current: Mutex::new(None), rescan: AtomicBool::new(true), stop: AtomicBool::new(false) });
        let bg = Arc::clone(&shared);
        let _ = std::thread::Builder::new().name("midi-ctrl-watch".into()).spawn(move || {
            let mut first = true;
            let mut waited = Duration::ZERO;
            let tick = Duration::from_millis(100);
            while !bg.stop.load(Ordering::Relaxed) {
                if !bg.rescan.swap(false, Ordering::Relaxed) && waited < Self::EVERY {
                    std::thread::sleep(tick);
                    waited += tick;
                    continue;
                }
                waited = Duration::ZERO;
                let names = input_names();
                let current = bg.current.lock().map(|c| c.clone()).unwrap_or(None);
                let event = match watch_step(&names, current.as_deref()) {
                    WatchStep::Keep => None,
                    WatchStep::Lost(name) => {
                        if let Ok(mut c) = bg.current.lock() {
                            *c = None;
                        }
                        Some(ControllerEvent::Disconnected(name))
                    }
                    WatchStep::Open(name) => Controller::open(&name, Arc::clone(&waker)).ok().map(|controller| {
                        if let Ok(mut c) = bg.current.lock() {
                            *c = Some(name);
                        }
                        ControllerEvent::Connected { controller, at_start: first }
                    }),
                };
                first = false;
                if let Some(e) = event {
                    if tx.send(e).is_err() {
                        return;
                    }
                    waker();
                }
            }
        });
        ControllerWatch { events, shared }
    }

    pub fn poll(&self) -> Option<ControllerEvent> {
        self.events.try_recv().ok()
    }

    /// The attached controller was dropped ("look for a controller again"): look now, from scratch.
    pub fn rescan(&self) {
        if let Ok(mut c) = self.shared.current.lock() {
            *c = None;
        }
        self.shared.rescan.store(true, Ordering::Relaxed);
    }
}

impl Drop for ControllerWatch {
    fn drop(&mut self) {
        self.shared.stop.store(true, Ordering::Relaxed);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn controller_ports_skip_loopbacks_and_our_own() {
        // Port names as midir lists them on Linux (ALSA sequencer "client:port c:p").
        assert!(!is_controller_port("Midi Through:Midi Through Port-0 14:0"));
        assert!(!is_controller_port("ToneX One:ToneX One MIDI 1 32:0"));
        assert!(!is_controller_port(&format!("{}:tonex-a2-out 129:0", crate::tonex::MIDI_OUT_CLIENT)));
        assert!(!is_controller_port(&format!("{}:tonex-a2-in 128:0", crate::tonex::MIDI_IN_CLIENT)));
        assert!(!is_controller_port(&format!("{CLIENT}:pod-hd-open-out 131:0")));
        assert!(is_controller_port("APC mini mk2:APC mini mk2 MIDI 1 24:0"));
        assert!(is_controller_port("nanoKONTROL2"));
    }

    #[test]
    fn the_watch_opens_a_plugged_controller_and_notices_the_unplug() {
        let names = |v: &[&str]| v.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        let pedal = "ToneX One:ToneX One MIDI 1 32:0";
        assert_eq!(watch_step(&names(&[pedal]), None), WatchStep::Keep, "the pedal is not a controller");
        assert_eq!(watch_step(&names(&[pedal, "nanoKONTROL2", "APC mini mk2"]), None), WatchStep::Open("APC mini mk2".into()));
        assert_eq!(watch_step(&names(&[pedal, "nanoKONTROL2"]), Some("nanoKONTROL2")), WatchStep::Keep);
        assert_eq!(watch_step(&names(&[pedal]), Some("nanoKONTROL2")), WatchStep::Lost("nanoKONTROL2".into()));
        assert_eq!(
            watch_step(&names(&["nanoKONTROL2", "APC mini mk2"]), Some("nanoKONTROL2")),
            WatchStep::Keep,
            "a controller in use isn't swapped for a better one"
        );
    }
}
