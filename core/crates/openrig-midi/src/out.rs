//! Sends raw MIDI to any output port, by its stable name, from a background thread: for messages
//! an app sends to devices it doesn't read from (a controller's display, another unit's program
//! change). The UI thread only queues bytes; opening, sending and closing ports happen on the
//! worker, so a stalled USB MIDI driver can never freeze the window. Ports are listed again every
//! few seconds (hot-plug) and on [`MidiOut::refresh`].

use crate::backend::{Backend, OsBackend, OutputPort};
use crate::device::{assign_profiles, DeviceId, PortFilter};
use crate::service::Waker;
use std::collections::HashMap;
use std::sync::mpsc::{channel, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex};
use std::time::Duration;

/// How often the port list is read again while nothing else happens.
const RESCAN: Duration = Duration::from_secs(3);

enum Cmd {
    Send { profile: String, bytes: Vec<u8> },
    Refresh,
    Stop,
}

/// What the worker last saw.
#[derive(Debug, Clone, Default)]
pub struct OutState {
    /// The output ports present (filtered), in OS order.
    pub ports: Vec<DeviceId>,
    /// The last error per port profile (cleared by a send that works).
    pub errors: HashMap<String, String>,
}

/// The background sender. Dropping it stops the worker without waiting for it.
pub struct MidiOut {
    tx: Sender<Cmd>,
    state: Arc<Mutex<OutState>>,
}

impl MidiOut {
    /// Starts the worker. `filter` hides ports the app opens itself (e.g. its own device).
    pub fn start(client: &str, filter: PortFilter, waker: Waker) -> MidiOut {
        let client = client.to_string();
        Self::start_with(move || Box::new(OsBackend::new(&client)) as Box<dyn Backend>, filter, waker)
    }

    fn start_with(make: impl FnOnce() -> Box<dyn Backend> + Send + 'static, filter: PortFilter, waker: Waker) -> MidiOut {
        let (tx, rx) = channel::<Cmd>();
        let state = Arc::new(Mutex::new(OutState::default()));
        let shared = state.clone();
        let _ = std::thread::Builder::new().name("openrig-midi-out".into()).spawn(move || {
            let mut backend = make();
            let mut open: HashMap<String, Box<dyn OutputPort>> = HashMap::new();
            let scan = |backend: &mut Box<dyn Backend>| -> Vec<DeviceId> {
                assign_profiles(&backend.outputs()).into_iter().filter(|d| filter.allows(d.name())).collect()
            };
            let publish = |ports: Vec<DeviceId>| {
                let mut s = shared.lock().unwrap();
                let changed = s.ports.iter().map(DeviceId::profile).ne(ports.iter().map(DeviceId::profile));
                s.ports = ports;
                changed
            };
            let mut ports = scan(&mut backend);
            publish(ports.clone());
            waker();
            loop {
                match rx.recv_timeout(RESCAN) {
                    Ok(Cmd::Stop) | Err(RecvTimeoutError::Disconnected) => break,
                    Ok(Cmd::Refresh) | Err(RecvTimeoutError::Timeout) => {
                        ports = scan(&mut backend);
                        open.retain(|key, _| ports.iter().any(|p| p.key() == key));
                        if publish(ports.clone()) {
                            waker();
                        }
                    }
                    Ok(Cmd::Send { profile, bytes }) => {
                        if !ports.iter().any(|p| p.profile() == profile) {
                            ports = scan(&mut backend);
                            publish(ports.clone());
                        }
                        let result = match ports.iter().find(|p| p.profile() == profile) {
                            None => Err("not connected".to_string()),
                            Some(port) => {
                                let key = port.key().to_string();
                                if !open.contains_key(&key) {
                                    match backend.open_output(&key) {
                                        Ok(conn) => {
                                            open.insert(key.clone(), conn);
                                        }
                                        Err(e) => {
                                            set_error(&shared, &profile, Some(format!("couldn't open it: {e}")));
                                            waker();
                                            continue;
                                        }
                                    }
                                }
                                if open.get_mut(&key).is_some_and(|c| c.send(&bytes)) {
                                    Ok(())
                                } else {
                                    open.remove(&key); // reopened on the next send
                                    Err("the send failed".to_string())
                                }
                            }
                        };
                        if set_error(&shared, &profile, result.err()) {
                            waker();
                        }
                    }
                }
            }
            // Closing can block on a stalled driver: the thread just ends with it.
            drop(open);
        });
        MidiOut { tx, state }
    }

    /// Queues `bytes` for the output port whose profile is `profile` (opened on first use).
    pub fn send(&self, profile: &str, bytes: Vec<u8>) {
        let _ = self.tx.send(Cmd::Send { profile: profile.to_string(), bytes });
    }

    /// Lists the ports again now (a "Refresh" button).
    pub fn refresh(&self) {
        let _ = self.tx.send(Cmd::Refresh);
    }

    /// What the worker last saw.
    pub fn state(&self) -> OutState {
        self.state.lock().unwrap().clone()
    }
}

/// Sets or clears `profile`'s error; true when it changed.
fn set_error(shared: &Arc<Mutex<OutState>>, profile: &str, err: Option<String>) -> bool {
    let mut s = shared.lock().unwrap();
    match err {
        Some(e) => s.errors.insert(profile.to_string(), e.clone()).as_deref() != Some(e.as_str()),
        None => s.errors.remove(profile).is_some(),
    }
}

impl Drop for MidiOut {
    fn drop(&mut self) {
        let _ = self.tx.send(Cmd::Stop);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::backend::{InputConnection, InputSink};
    use std::time::Instant;

    type Sent = Arc<Mutex<Vec<(String, Vec<u8>)>>>;
    struct Fake(Vec<(String, String)>, Sent);
    struct FakeOut(String, Sent);
    impl OutputPort for FakeOut {
        fn send(&mut self, bytes: &[u8]) -> bool {
            self.1.lock().unwrap().push((self.0.clone(), bytes.to_vec()));
            true
        }
    }
    impl Backend for Fake {
        fn inputs(&mut self) -> Vec<(String, String)> {
            Vec::new()
        }
        fn outputs(&mut self) -> Vec<(String, String)> {
            self.0.clone()
        }
        fn open_input(&mut self, _: &str, _: InputSink) -> Result<InputConnection, String> {
            Err("no".into())
        }
        fn open_output(&mut self, key: &str) -> Result<Box<dyn OutputPort>, String> {
            Ok(Box::new(FakeOut(key.to_string(), self.1.clone())))
        }
    }

    fn wait(mut done: impl FnMut() -> bool) {
        let t = Instant::now();
        while !done() && t.elapsed() < Duration::from_secs(2) {
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    #[test]
    fn bytes_go_to_the_named_port_off_the_calling_thread() {
        let sent: Sent = Arc::default();
        let ports = vec![("k1".to_string(), "Board A".to_string()), ("k2".to_string(), "My Pedal".to_string())];
        let s2 = sent.clone();
        let out = MidiOut::start_with(move || Box::new(Fake(ports, s2)), PortFilter::default().exclude_containing("pedal"), Arc::new(|| {}));
        wait(|| !out.state().ports.is_empty());
        assert_eq!(out.state().ports.iter().map(|p| p.profile().to_string()).collect::<Vec<_>>(), vec!["Board A"], "the app's own device is hidden");
        out.send("Board A", vec![0xC0, 3]);
        out.send("Nowhere", vec![0xC0, 4]);
        wait(|| !sent.lock().unwrap().is_empty() && out.state().errors.contains_key("Nowhere"));
        assert_eq!(*sent.lock().unwrap(), vec![("k1".to_string(), vec![0xC0, 3])]);
        assert_eq!(out.state().errors.get("Nowhere").map(String::as_str), Some("not connected"));
    }
}
