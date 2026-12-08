//! The OS MIDI layer behind the service: midir in the app, a fake in tests.
//!
//! Everything here runs on the service's worker thread (or a close thread), never the UI thread.

use midir::{Ignore, MidiInput, MidiOutput, MidiOutputConnection};

/// Receives the raw bytes of each incoming message (on the OS MIDI callback thread).
pub(crate) type InputSink = Box<dyn FnMut(&[u8]) + Send + 'static>;

/// An open output port.
pub(crate) trait OutputPort: Send {
    fn send(&mut self, bytes: &[u8]) -> bool;
}

/// An open input port; dropping it closes the port (which can block on a stalled driver).
pub(crate) type InputConnection = Box<dyn Send>;

pub(crate) trait Backend {
    /// `(key, name)` of every input port present now.
    fn inputs(&mut self) -> Vec<(String, String)>;
    /// `(key, name)` of every output port present now.
    fn outputs(&mut self) -> Vec<(String, String)>;
    fn open_input(&mut self, key: &str, sink: InputSink) -> Result<InputConnection, String>;
    fn open_output(&mut self, key: &str) -> Result<Box<dyn OutputPort>, String>;
}

/// midir: WinMM on Windows, CoreMIDI on macOS, ALSA on Linux.
pub(crate) struct Midir {
    client: String,
    /// Kept for listing ports, so hot-plug polling doesn't create an OS client every second.
    scan_in: Option<MidiInput>,
    scan_out: Option<MidiOutput>,
}

impl Midir {
    pub(crate) fn new(client: &str) -> Self {
        Midir { client: client.to_string(), scan_in: None, scan_out: None }
    }
}

/// Some drivers report no port id (Windows: no device interface). Such ports are keyed by name
/// instead, so two of them never share an empty key.
const NAME_KEY: &str = "name:";

fn port_key(id: String, name: &str) -> String {
    if id.is_empty() {
        format!("{NAME_KEY}{name}")
    } else {
        id
    }
}

/// The port `key` names: by OS id, or by name for a [`NAME_KEY`] key.
fn find<P: Clone>(ports: Vec<P>, key: &str, id: impl Fn(&P) -> String, name: impl Fn(&P) -> Option<String>) -> Option<P> {
    match key.strip_prefix(NAME_KEY) {
        Some(wanted) => ports.into_iter().find(|p| id(p).is_empty() && name(p).as_deref() == Some(wanted)),
        None => ports.into_iter().find(|p| id(p) == key),
    }
}

impl OutputPort for MidiOutputConnection {
    fn send(&mut self, bytes: &[u8]) -> bool {
        MidiOutputConnection::send(self, bytes).is_ok()
    }
}

impl Backend for Midir {
    fn inputs(&mut self) -> Vec<(String, String)> {
        if self.scan_in.is_none() {
            self.scan_in = MidiInput::new(&self.client).ok();
        }
        let Some(input) = self.scan_in.as_ref() else { return Vec::new() };
        input.ports()
            .iter()
            .filter_map(|p| {
                let name = input.port_name(p).ok()?;
                Some((port_key(p.id(), &name), name))
            })
            .collect()
    }

    fn outputs(&mut self) -> Vec<(String, String)> {
        if self.scan_out.is_none() {
            self.scan_out = MidiOutput::new(&self.client).ok();
        }
        let Some(output) = self.scan_out.as_ref() else { return Vec::new() };
        output.ports()
            .iter()
            .filter_map(|p| {
                let name = output.port_name(p).ok()?;
                Some((port_key(p.id(), &name), name))
            })
            .collect()
    }

    fn open_input(&mut self, key: &str, mut sink: InputSink) -> Result<InputConnection, String> {
        let mut input = MidiInput::new(&self.client).map_err(|e| e.to_string())?;
        input.ignore(Ignore::All);
        let port = find(input.ports(), key, |p| p.id(), |p| input.port_name(p).ok()).ok_or_else(|| "the port is gone".to_string())?;
        let conn = input
            .connect(&port, &format!("{}-in", self.client), move |_, bytes, _| sink(bytes), ())
            .map_err(|e| e.to_string())?;
        Ok(Box::new(conn))
    }

    fn open_output(&mut self, key: &str) -> Result<Box<dyn OutputPort>, String> {
        let output = MidiOutput::new(&self.client).map_err(|e| e.to_string())?;
        let port = find(output.ports(), key, |p| p.id(), |p| output.port_name(p).ok()).ok_or_else(|| "the port is gone".to_string())?;
        let conn = output.connect(&port, &format!("{}-out", self.client)).map_err(|e| e.to_string())?;
        Ok(Box::new(conn))
    }
}
