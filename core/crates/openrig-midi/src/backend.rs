//! The OS MIDI port layer: midir on Windows / macOS / Linux, Android's MIDI API on Android
//! ([`android`](crate::android)), a fake in tests. On Windows / macOS / Linux it also lists the
//! Bluetooth LE MIDI devices OpenRig connects over GATT itself ([`bluetooth`](crate::bluetooth),
//! keys `ble:<id>`), so a Bluetooth controller opens like a USB one.
//!
//! [`MidiService`](crate::MidiService) runs on it, and so can an app's own device link (a pedal's
//! editor connection): open ports through [`OsBackend`] and the same code runs on every OS.
//!
//! Everything here can block on a stalled driver: call it from a worker thread (or a close
//! thread), never the UI thread.

#[cfg(not(target_os = "android"))]
use midir::{Ignore, MidiInput, MidiOutput, MidiOutputConnection};

/// Receives each incoming message whole (on the OS MIDI callback thread). Every backend hands
/// over complete messages, one per call, as midir does (Android's are put back together by
/// [`MidiFramer`](crate::framer::MidiFramer)).
pub type InputSink = Box<dyn FnMut(&[u8]) + Send + 'static>;

/// An open output port.
pub trait OutputPort: Send {
    /// `false` when the port is gone.
    fn send(&mut self, bytes: &[u8]) -> bool;
}

/// An open input port; dropping it closes the port (which can block on a stalled driver).
pub type InputConnection = Box<dyn Send>;

/// The OS port layer of this platform: midir plus Bluetooth bridge ports, or Android's MIDI API.
#[cfg(not(target_os = "android"))]
pub type OsBackend = Desktop;
/// The OS port layer of this platform: midir, or Android's MIDI API.
#[cfg(target_os = "android")]
pub type OsBackend = crate::android::AndroidMidi;

/// A MIDI port layer: lists ports and opens them.
pub trait Backend {
    /// `(key, name)` of every input port present now.
    fn inputs(&mut self) -> Vec<(String, String)>;
    /// `(key, name)` of every output port present now.
    fn outputs(&mut self) -> Vec<(String, String)>;
    fn open_input(&mut self, key: &str, sink: InputSink) -> Result<InputConnection, String>;
    fn open_output(&mut self, key: &str) -> Result<Box<dyn OutputPort>, String>;
    /// Whether inputs opened from now on pass System Exclusive messages on to their sink
    /// (off by default, see [`MidiConfig::sysex`](crate::MidiConfig::sysex)). A backend that
    /// can't drop them early passes them anyway; the service drops what it didn't ask for.
    fn receive_sysex(&mut self, _on: bool) {}
}

/// Windows / macOS / Linux: midir's ports, then the Bluetooth LE MIDI devices OpenRig bridges
/// over GATT ([`bluetooth`](crate::bluetooth); keys `ble:<id>`, listed only while connected).
/// midir's keys and names are exactly midir's, so USB controllers behave as with midir alone.
#[cfg(not(target_os = "android"))]
pub struct Desktop {
    midir: Midir,
}

#[cfg(not(target_os = "android"))]
impl Desktop {
    pub fn new(client: &str) -> Self {
        Desktop { midir: Midir::new(client) }
    }
}

#[cfg(not(target_os = "android"))]
fn is_bridge(key: &str) -> bool {
    key.starts_with(crate::bluetooth::bridge::KEY_PREFIX)
}

#[cfg(not(target_os = "android"))]
impl Backend for Desktop {
    fn inputs(&mut self) -> Vec<(String, String)> {
        let mut v = self.midir.inputs();
        v.extend(crate::bluetooth::bridge::ports());
        v
    }

    fn outputs(&mut self) -> Vec<(String, String)> {
        let mut v = self.midir.outputs();
        v.extend(crate::bluetooth::bridge::ports());
        v
    }

    fn open_input(&mut self, key: &str, sink: InputSink) -> Result<InputConnection, String> {
        if is_bridge(key) {
            crate::bluetooth::bridge::open_input(key, sink)
        } else {
            self.midir.open_input(key, sink)
        }
    }

    fn open_output(&mut self, key: &str) -> Result<Box<dyn OutputPort>, String> {
        if is_bridge(key) {
            crate::bluetooth::bridge::open_output(key)
        } else {
            self.midir.open_output(key)
        }
    }

    fn receive_sysex(&mut self, on: bool) {
        self.midir.receive_sysex(on);
    }
}

/// Something that wants to hear when the OS port list changed outside its own polling (a
/// Bluetooth link came up or dropped). Kept weakly: dropping the `Arc` unregisters it.
pub(crate) type PortsListener = std::sync::Arc<dyn Fn() + Send + Sync>;

fn listeners() -> &'static std::sync::Mutex<Vec<std::sync::Weak<dyn Fn() + Send + Sync>>> {
    static L: std::sync::OnceLock<std::sync::Mutex<Vec<std::sync::Weak<dyn Fn() + Send + Sync>>>> = std::sync::OnceLock::new();
    L.get_or_init(Default::default)
}

/// Registers `f` to run whenever [`ports_changed`] is called (until `f` is dropped).
pub(crate) fn on_ports_changed(f: &PortsListener) {
    if let Ok(mut l) = listeners().lock() {
        l.retain(|w| w.strong_count() > 0);
        l.push(std::sync::Arc::downgrade(f));
    }
}

/// Tells every listener (each running `MidiService`) to list ports now rather than at its next
/// poll, so a Bluetooth controller is usable the moment its link is up.
pub(crate) fn ports_changed() {
    let live: Vec<PortsListener> = listeners().lock().map(|l| l.iter().filter_map(|w| w.upgrade()).collect()).unwrap_or_default();
    for f in live {
        f();
    }
}

/// midir: WinMM on Windows, CoreMIDI on macOS, ALSA on Linux. Ignores clock and active sensing,
/// and SysEx unless [`Backend::receive_sysex`] asked for it.
#[cfg(not(target_os = "android"))]
pub struct Midir {
    client: String,
    sysex: bool,
    /// Kept for listing ports, so hot-plug polling doesn't create an OS client every second.
    scan_in: Option<MidiInput>,
    scan_out: Option<MidiOutput>,
}

#[cfg(not(target_os = "android"))]
impl Midir {
    pub fn new(client: &str) -> Self {
        Midir { client: client.to_string(), sysex: false, scan_in: None, scan_out: None }
    }
}

#[cfg(not(target_os = "android"))]
/// Some drivers report no port id (Windows: no device interface). Such ports are keyed by name
/// instead, so two of them never share an empty key.
const NAME_KEY: &str = "name:";

#[cfg(not(target_os = "android"))]
fn port_key(id: String, name: &str) -> String {
    if id.is_empty() {
        format!("{NAME_KEY}{name}")
    } else {
        id
    }
}

#[cfg(not(target_os = "android"))]
/// The port `key` names: by OS id, or by name for a [`NAME_KEY`] key.
fn find<P: Clone>(ports: Vec<P>, key: &str, id: impl Fn(&P) -> String, name: impl Fn(&P) -> Option<String>) -> Option<P> {
    match key.strip_prefix(NAME_KEY) {
        Some(wanted) => ports.into_iter().find(|p| id(p).is_empty() && name(p).as_deref() == Some(wanted)),
        None => ports.into_iter().find(|p| id(p) == key),
    }
}

#[cfg(not(target_os = "android"))]
impl OutputPort for MidiOutputConnection {
    fn send(&mut self, bytes: &[u8]) -> bool {
        MidiOutputConnection::send(self, bytes).is_ok()
    }
}

#[cfg(not(target_os = "android"))]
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
        input.ignore(if self.sysex { Ignore::TimeAndActiveSense } else { Ignore::All });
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

    fn receive_sysex(&mut self, on: bool) {
        self.sysex = on;
    }
}
