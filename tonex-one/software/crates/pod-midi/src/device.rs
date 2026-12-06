//! MIDI controller ports through `midir` (Windows MIDI on Windows). Input arrives on a background
//! thread and is queued; output is used for pad LEDs.

use crate::map::Control;
use crate::Message;
use anyhow::{anyhow, Context};
use midir::{MidiInput, MidiInputConnection, MidiOutput, MidiOutputConnection};
use std::collections::HashMap;
use std::sync::mpsc::{channel, Receiver};
use std::sync::Arc;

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

    /// Opens the first controller that looks like an APC mini, else the first other MIDI input
    /// that can be a controller (see [`is_controller_port`]).
    pub fn open_preferred(waker: Waker) -> Option<Controller> {
        let names = input_names();
        let pick = names
            .iter()
            .filter(|n| is_controller_port(n))
            .find(|n| n.to_ascii_lowercase().contains("apc"))
            .or_else(|| names.iter().find(|n| is_controller_port(n)))?;
        Controller::open(pick, waker).ok()
    }

    pub fn name(&self) -> &str {
        &self.name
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
            let msg = match control {
                Control::Note { channel, note } => [0x90 | (channel & 0x0f), note & 0x7f, value & 0x7f],
                Control::Cc { channel, cc } => [0xB0 | (channel & 0x0f), cc & 0x7f, value & 0x7f],
            };
            if out.send(&msg).is_ok() {
                self.leds.insert(control, value);
            }
        }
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
}
