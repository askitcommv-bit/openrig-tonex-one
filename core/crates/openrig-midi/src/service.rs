//! `MidiService`: controller ports on a background thread, events to the UI through a channel.
//!
//! # Threading
//!
//! - **UI thread:** [`MidiService::start`] only spawns the worker and returns at once. Each frame
//!   the UI drains [`MidiService::poll`]; [`MidiService::show_lights`] and the other calls only
//!   queue a command. Nothing on the UI thread touches the OS MIDI API, so a stalled USB driver
//!   can never freeze the window.
//! - **Worker thread (`openrig-midi`):** lists ports every [`MidiConfig::poll_interval`]
//!   (hot-plug), opens new controllers, notices removed ones, and sends every output message.
//!   Opening can block for seconds on a stalled driver; then only the worker waits.
//! - **OS callback thread:** incoming bytes are parsed there and queued straight to the UI
//!   channel, then the waker runs (point it at `egui::Context::request_repaint`).
//! - **Close threads (`openrig-midi-close`):** a connection is never dropped on the worker: WinMM
//!   can block in `midiInClose`/`midiInReset` until the device is unplugged, so each close runs on
//!   its own short-lived thread and one stuck device holds up nothing else.
//! - **Shutdown:** dropping the service asks the worker to stop and waits at most
//!   [`SHUTDOWN_TIMEOUT`] (400 ms); a worker still stuck in the driver after that is left to
//!   finish on its own.

use crate::backend::{Backend, InputConnection, InputSink, OsBackend, OutputPort};
use crate::device::{assign_profiles, pair_output, DeviceId, PortFilter};
use crate::map::Control;
use crate::message::Message;
use std::collections::{HashMap, HashSet};
use std::sync::mpsc::{channel, Receiver, RecvTimeoutError, Sender};
use std::sync::Arc;
use std::thread::JoinHandle;
use std::time::{Duration, Instant, SystemTime};

/// Called after anything is queued for the UI (wake the UI so it drains the events).
pub type Waker = Arc<dyn Fn() + Send + Sync>;

/// The longest dropping a [`MidiService`] waits for its worker.
pub const SHUTDOWN_TIMEOUT: Duration = Duration::from_millis(400);

/// Wall-clock jump beyond `poll_interval` that indicates the host resumed from sleep/hibernate,
/// where WinMM / OS MIDI handles can remain listed yet stop delivering input callbacks.
const SLEEP_JUMP_MARGIN: Duration = Duration::from_secs(10);

fn is_ble_bridge_key(key: &str) -> bool {
    key.starts_with("ble:")
}

fn is_sleep_resume_jump(wall_elapsed: Duration, poll_interval: Duration) -> bool {
    wall_elapsed > poll_interval.saturating_add(SLEEP_JUMP_MARGIN)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MidiConfig {
    /// The OS client name the service opens ports as. Ports whose name starts with it (its own,
    /// listed by ALSA) are never opened.
    pub client_name: String,
    /// Which inputs are opened (all controllers by default).
    pub filter: PortFilter,
    /// How often ports are listed to notice controllers being plugged in or out.
    pub poll_interval: Duration,
    /// Also open each controller's output, for lights.
    pub open_outputs: bool,
    /// Opt-in: also hand over each System Exclusive message an input receives, whole, as
    /// [`MidiEvent::SysEx`] (e.g. the MIDI Machine Control commands some foot controllers send,
    /// see [`crate::mmc`]). Off by default: then SysEx is dropped as early as the OS allows
    /// (midir's `Ignore`). Clock and active sensing are always dropped.
    pub sysex: bool,
}

impl Default for MidiConfig {
    fn default() -> Self {
        MidiConfig {
            client_name: "openrig-midi".into(),
            filter: PortFilter::default(),
            poll_interval: Duration::from_secs(1),
            open_outputs: true,
            sysex: false,
        }
    }
}

/// What the worker reports to the UI.
#[derive(Debug, Clone, PartialEq)]
pub enum MidiEvent {
    /// The input ports present now, opened or not (for a device list). Sent at start and
    /// whenever the list changes.
    Ports(Vec<DeviceId>),
    /// A controller was opened. `output`: its output is open too, so it can show lights.
    Connected { device: DeviceId, output: bool },
    /// A controller went away (unplugged, excluded, or closed by [`MidiService::reconnect`]).
    Disconnected { device: DeviceId },
    /// A controller couldn't be opened (on Windows, often another program holding it). Reported
    /// once; tried again when it is plugged in again or on [`MidiService::rescan`] /
    /// [`MidiService::reconnect`].
    OpenFailed { device: DeviceId, error: String },
    /// A message from a controller. It may come just before that controller's `Connected`.
    Message { device: DeviceId, message: Message },
    /// A whole System Exclusive message (`F0` … `F7`) from a controller. Only with
    /// [`MidiConfig::sysex`] on.
    SysEx { device: DeviceId, bytes: Vec<u8> },
}

/// A controller that is open now.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConnectedDevice {
    pub id: DeviceId,
    /// Its output is open (lights can be sent).
    pub has_output: bool,
}

enum Command {
    Send { key: Arc<str>, messages: Vec<Vec<u8>> },
    /// The OS port list changed (a Bluetooth link): list now.
    PortsChanged,
    Rescan,
    Reconnect,
    SetFilter(PortFilter),
    Shutdown,
}

/// Every MIDI controller the computer has, opened and watched on a background thread.
pub struct MidiService {
    commands: Sender<Command>,
    events: Receiver<MidiEvent>,
    done: Receiver<()>,
    thread: Option<JoinHandle<()>>,
    ports: Vec<DeviceId>,
    connected: Vec<ConnectedDevice>,
    /// Last light value sent per control, per device key: only changes go out.
    lights_sent: HashMap<Arc<str>, HashMap<Control, u8>>,
    /// Registered with the backend's port-change hook while the service runs.
    _ports_listener: crate::backend::PortsListener,
}

impl MidiService {
    /// Starts the worker, which opens every controller `config` allows and keeps watching for
    /// more. Returns at once, without touching the OS MIDI API. Call [`crate::init_os_midi`] once
    /// on the main thread before this.
    pub fn start(config: MidiConfig, waker: Waker) -> MidiService {
        let client = config.client_name.clone();
        Self::start_with(config, waker, move || OsBackend::new(&client))
    }

    pub(crate) fn start_with<B: Backend + 'static>(config: MidiConfig, waker: Waker, make_backend: impl FnOnce() -> B + Send + 'static) -> MidiService {
        let (cmd_tx, cmd_rx) = channel();
        let (ev_tx, ev_rx) = channel();
        let poke = std::sync::Mutex::new(cmd_tx.clone());
        let ports_listener: crate::backend::PortsListener = Arc::new(move || {
            if let Ok(tx) = poke.lock() {
                let _ = tx.send(Command::PortsChanged);
            }
        });
        crate::backend::on_ports_changed(&ports_listener);
        let (done_tx, done_rx) = channel();
        let thread = std::thread::Builder::new()
            .name("openrig-midi".into())
            .spawn(move || {
                let mut backend = make_backend();
                backend.receive_sysex(config.sysex);
                let worker = Worker {
                    backend,
                    config,
                    events: ev_tx,
                    waker,
                    open: Vec::new(),
                    failed: HashSet::new(),
                    reopened_on_send_fail: HashSet::new(),
                    last_ports: None,
                };
                worker.run(cmd_rx);
                let _ = done_tx.send(());
            })
            .ok();
        MidiService {
            commands: cmd_tx,
            events: ev_rx,
            done: done_rx,
            thread,
            ports: Vec::new(),
            connected: Vec::new(),
            lights_sent: HashMap::new(),
            _ports_listener: ports_listener,
        }
    }

    /// The next event, if any (never blocks). Drain it every frame.
    pub fn poll(&mut self) -> Option<MidiEvent> {
        let ev = self.events.try_recv().ok()?;
        match &ev {
            MidiEvent::Ports(p) => self.ports = p.clone(),
            MidiEvent::Connected { device, output } => {
                self.connected.retain(|c| c.id.key() != device.key());
                self.connected.push(ConnectedDevice { id: device.clone(), has_output: *output });
                // A fresh connection shows nothing yet: send every light again.
                self.lights_sent.remove(device.key());
            }
            MidiEvent::Disconnected { device } => {
                self.connected.retain(|c| c.id.key() != device.key());
                self.lights_sent.remove(device.key());
            }
            MidiEvent::OpenFailed { .. } | MidiEvent::Message { .. } | MidiEvent::SysEx { .. } => {}
        }
        Some(ev)
    }

    /// Every event waiting now.
    pub fn drain(&mut self) -> impl Iterator<Item = MidiEvent> + '_ {
        std::iter::from_fn(|| self.poll())
    }

    /// The input ports present (as of the last [`MidiEvent::Ports`] drained).
    pub fn ports(&self) -> &[DeviceId] {
        &self.ports
    }

    /// The controllers open now (as of the events drained so far).
    pub fn connected(&self) -> &[ConnectedDevice] {
        &self.connected
    }

    /// The open controller with this profile.
    pub fn device(&self, profile: &str) -> Option<&ConnectedDevice> {
        self.connected.iter().find(|c| c.id.profile() == profile)
    }

    /// Lights `device`'s controls: `(control, value)` pairs, e.g. from
    /// [`crate::MidiMap::lights`]. Only values that changed since the last call go out, so
    /// calling it every frame is cheap. Program Change controls are skipped.
    pub fn show_lights(&mut self, device: &DeviceId, lights: &[(Control, u8)]) {
        if !self.connected.iter().any(|c| c.id.key() == device.key() && c.has_output) {
            return;
        }
        let sent = self.lights_sent.entry(device.key_arc()).or_default();
        let mut messages = Vec::new();
        for &(control, value) in lights {
            if sent.get(&control) == Some(&value) {
                continue;
            }
            if let Some(bytes) = control.light_message(value) {
                sent.insert(control, value);
                messages.push(bytes.to_vec());
            }
        }
        if !messages.is_empty() {
            let _ = self.commands.send(Command::Send { key: device.key_arc(), messages });
        }
    }

    /// Sends raw MIDI bytes to `device`'s output (dropped if it has none).
    pub fn send(&self, device: &DeviceId, bytes: &[u8]) {
        let _ = self.commands.send(Command::Send { key: device.key_arc(), messages: vec![bytes.to_vec()] });
    }

    /// Lists ports now instead of at the next poll, and tries failed controllers again.
    pub fn rescan(&self) {
        let _ = self.commands.send(Command::Rescan);
    }

    /// Closes every controller and opens them again (a "Reconnect" button).
    pub fn reconnect(&mut self) {
        let _ = self.commands.send(Command::Reconnect);
    }

    /// Changes which inputs are opened; controllers it now excludes are closed.
    pub fn set_filter(&self, filter: PortFilter) {
        let _ = self.commands.send(Command::SetFilter(filter));
    }
}

impl Drop for MidiService {
    fn drop(&mut self) {
        let _ = self.commands.send(Command::Shutdown);
        if let Some(thread) = self.thread.take() {
            match self.done.recv_timeout(SHUTDOWN_TIMEOUT) {
                // Finished (or panicked): joining returns at once.
                Ok(()) | Err(RecvTimeoutError::Disconnected) => {
                    let _ = thread.join();
                }
                // Stuck in the driver: leave it to finish on its own.
                Err(RecvTimeoutError::Timeout) => {}
            }
        }
    }
}

/// Lists the input ports now. Blocks on the OS MIDI API: for tools and background threads,
/// never the UI thread.
pub fn list_inputs(client_name: &str) -> Vec<DeviceId> {
    assign_profiles(&OsBackend::new(client_name).inputs())
}

/// Lists the output ports now. Blocks like [`list_inputs`].
pub fn list_outputs(client_name: &str) -> Vec<DeviceId> {
    assign_profiles(&OsBackend::new(client_name).outputs())
}

struct Open {
    id: DeviceId,
    input: Option<InputConnection>,
    output: Option<Box<dyn OutputPort>>,
}

/// How long we wait for a detached WinMM/OS close thread before immediately reopening on
/// sleep-resume, send-failure recovery, or explicit reconnect (prevents `MMSYSERR_ALLOCATED`
/// races on Windows while still never blocking indefinitely on a wedged driver).
const REOPEN_CLOSE_WAIT: Duration = Duration::from_millis(200);

/// Closes `open` on its own thread (see the module docs).
fn close_detached(open: Open) {
    let Open { input, output, .. } = open;
    let _ = std::thread::Builder::new().name("openrig-midi-close".into()).spawn(move || {
        drop(output);
        drop(input);
    });
}

/// Closes `open` on a detached thread and waits up to `timeout` for the OS handle release to
/// finish before returning, so an immediate reopen does not race exclusive WinMM handles.
fn close_detached_wait(open: Open, timeout: Duration) {
    let Open { input, output, .. } = open;
    let (tx, rx) = channel();
    if std::thread::Builder::new()
        .name("openrig-midi-close".into())
        .spawn(move || {
            drop(output);
            drop(input);
            let _ = tx.send(());
        })
        .is_ok()
    {
        let _ = rx.recv_timeout(timeout);
    }
}

/// Drops a single output port on a detached close thread so a broken driver never stalls the worker.
fn close_output_detached(output: Box<dyn OutputPort>) {
    let _ = std::thread::Builder::new().name("openrig-midi-close".into()).spawn(move || {
        drop(output);
    });
}

fn device_identity(id: &DeviceId) -> (Arc<str>, Arc<str>) {
    (id.key_arc(), id.name().into())
}

struct Worker<B> {
    backend: B,
    config: MidiConfig,
    events: Sender<MidiEvent>,
    waker: Waker,
    open: Vec<Open>,
    /// `(key, name)` pairs that failed to open, not retried until they go away or a rescan.
    failed: HashSet<(Arc<str>, Arc<str>)>,
    /// `(key, name)` pairs already reopened once after a failed output send (prevents loops).
    reopened_on_send_fail: HashSet<(Arc<str>, Arc<str>)>,
    last_ports: Option<Vec<DeviceId>>,
}

impl<B: Backend> Worker<B> {
    fn run(mut self, commands: Receiver<Command>) {
        let mut next_scan = Instant::now();
        loop {
            if Instant::now() >= next_scan {
                self.scan();
                next_scan = Instant::now() + self.config.poll_interval;
            }
            let wait = next_scan.saturating_duration_since(Instant::now());
            let wall_before_wait = SystemTime::now();
            let recv = commands.recv_timeout(wait);
            if matches!(recv, Ok(Command::Shutdown) | Err(RecvTimeoutError::Disconnected)) {
                break;
            }
            if let Ok(wall_elapsed) = SystemTime::now().duration_since(wall_before_wait) {
                if is_sleep_resume_jump(wall_elapsed, wait) {
                    let (keep, stale): (Vec<Open>, Vec<Open>) = std::mem::take(&mut self.open)
                        .into_iter()
                        .partition(|o| is_ble_bridge_key(o.id.key()));
                    self.open = keep;
                    for o in stale {
                        self.emit(MidiEvent::Disconnected { device: o.id.clone() });
                        close_detached_wait(o, REOPEN_CLOSE_WAIT);
                    }
                    self.failed.clear();
                    self.reopened_on_send_fail.clear();
                    next_scan = Instant::now();
                }
            }
            match recv {
                Ok(Command::Shutdown) | Err(RecvTimeoutError::Disconnected) => break,
                Ok(Command::Send { key, messages }) => {
                    if self.send(&key, &messages) {
                        next_scan = Instant::now();
                    }
                }
                Ok(Command::PortsChanged) => next_scan = Instant::now(),
                Ok(Command::Rescan) => {
                    self.failed.clear();
                    self.reopened_on_send_fail.clear();
                    next_scan = Instant::now();
                }
                Ok(Command::Reconnect) => {
                    for o in std::mem::take(&mut self.open) {
                        self.emit(MidiEvent::Disconnected { device: o.id.clone() });
                        close_detached_wait(o, REOPEN_CLOSE_WAIT);
                    }
                    self.failed.clear();
                    self.reopened_on_send_fail.clear();
                    next_scan = Instant::now();
                }
                Ok(Command::SetFilter(filter)) => {
                    self.config.filter = filter;
                    self.failed.clear();
                    self.reopened_on_send_fail.clear();
                    next_scan = Instant::now();
                }
                Err(RecvTimeoutError::Timeout) => {}
            }
        }
        for o in self.open.drain(..) {
            close_detached(o);
        }
    }

    fn emit(&self, ev: MidiEvent) {
        if self.events.send(ev).is_ok() {
            (self.waker)();
        }
    }

    fn allowed(&self, id: &DeviceId) -> bool {
        !id.name().starts_with(&self.config.client_name) && self.config.filter.allows(id.name())
    }

    fn scan(&mut self) {
        let ports = assign_profiles(&self.backend.inputs());
        if self.last_ports.as_ref() != Some(&ports) {
            self.last_ports = Some(ports.clone());
            self.emit(MidiEvent::Ports(ports.clone()));
        }

        let present_id = |k: &str, name: &str| ports.iter().any(|p| p.key() == k && p.name() == name);
        let (keep, gone): (Vec<Open>, Vec<Open>) = std::mem::take(&mut self.open)
            .into_iter()
            .partition(|o| present_id(o.id.key(), o.id.name()) && self.allowed(&o.id));
        self.open = keep;
        for o in gone {
            let key_reused = ports.iter().any(|p| p.key() == o.id.key());
            self.emit(MidiEvent::Disconnected { device: o.id.clone() });
            if key_reused {
                close_detached_wait(o, REOPEN_CLOSE_WAIT);
            } else {
                close_detached(o);
            }
        }
        self.failed.retain(|(k, n)| present_id(k, n));
        self.reopened_on_send_fail.retain(|(k, n)| present_id(k, n));

        let wanted: Vec<DeviceId> = ports
            .iter()
            .filter(|p| {
                self.allowed(p)
                    && !self.failed.contains(&device_identity(p))
                    && !self.open.iter().any(|o| o.id.key() == p.key())
            })
            .cloned()
            .collect();
        if wanted.is_empty() {
            return;
        }
        let outputs = if self.config.open_outputs { assign_profiles(&self.backend.outputs()) } else { Vec::new() };
        for id in wanted {
            self.open_device(id, &outputs);
        }
    }

    fn open_device(&mut self, id: DeviceId, outputs: &[DeviceId]) {
        let tx = self.events.clone();
        let waker = self.waker.clone();
        let device = id.clone();
        let sysex = self.config.sysex;
        let sink: InputSink = Box::new(move |bytes| {
            if sysex && bytes.first() == Some(&0xF0) {
                if tx.send(MidiEvent::SysEx { device: device.clone(), bytes: bytes.to_vec() }).is_ok() {
                    waker();
                }
            } else if let Some(message) = Message::parse(bytes) {
                if tx.send(MidiEvent::Message { device: device.clone(), message }).is_ok() {
                    waker();
                }
            }
        });
        match self.backend.open_input(id.key(), sink) {
            Ok(input) => {
                let output = pair_output(&id, outputs).and_then(|o| self.backend.open_output(o.key()).ok());
                self.emit(MidiEvent::Connected { device: id.clone(), output: output.is_some() });
                self.open.push(Open { id, input: Some(input), output });
            }
            Err(error) => {
                self.failed.insert(device_identity(&id));
                self.emit(MidiEvent::OpenFailed { device: id, error });
            }
        }
    }

    /// Sends `messages` to `key`. Returns `true` when a stale OS handle was detached and should
    /// be rescanned immediately.
    fn send(&mut self, key: &str, messages: &[Vec<u8>]) -> bool {
        let Some(pos) = self.open.iter().position(|o| o.id.key() == key) else {
            return false;
        };
        let mut failed = false;
        if let Some(out) = self.open[pos].output.as_mut() {
            for m in messages {
                if !out.send(m) {
                    failed = true;
                    break;
                }
            }
        }
        if !failed || is_ble_bridge_key(key) {
            return false;
        }
        let ident = device_identity(&self.open[pos].id);
        if self.reopened_on_send_fail.insert(ident) {
            let stale = self.open.remove(pos);
            self.emit(MidiEvent::Disconnected { device: stale.id.clone() });
            close_detached_wait(stale, REOPEN_CLOSE_WAIT);
            return true;
        }
        if let Some(dead_out) = self.open[pos].output.take() {
            close_output_detached(dead_out);
        }
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Mutex;

    #[derive(Default)]
    struct FakeState {
        inputs: Vec<(String, String)>,
        outputs: Vec<(String, String)>,
        sinks: HashMap<String, InputSink>,
        sent: Vec<(String, Vec<u8>)>,
        refuse: HashSet<String>,
        fail_send: HashSet<String>,
        open_attempts: usize,
        open_delay: Duration,
        close_delay: Duration,
    }

    type Shared = Arc<Mutex<FakeState>>;

    struct FakeBackend(Shared);
    struct FakeInput(Shared, String);
    struct FakeOutput(Shared, String);

    impl Drop for FakeInput {
        fn drop(&mut self) {
            let delay = self.0.lock().unwrap().close_delay;
            std::thread::sleep(delay); // a stalled driver
            self.0.lock().unwrap().sinks.remove(&self.1);
        }
    }

    impl OutputPort for FakeOutput {
        fn send(&mut self, bytes: &[u8]) -> bool {
            let mut s = self.0.lock().unwrap();
            if s.fail_send.contains(&self.1) {
                return false;
            }
            s.sent.push((self.1.clone(), bytes.to_vec()));
            true
        }
    }

    impl Backend for FakeBackend {
        fn inputs(&mut self) -> Vec<(String, String)> {
            self.0.lock().unwrap().inputs.clone()
        }
        fn outputs(&mut self) -> Vec<(String, String)> {
            self.0.lock().unwrap().outputs.clone()
        }
        fn open_input(&mut self, key: &str, sink: InputSink) -> Result<InputConnection, String> {
            let delay = {
                let mut s = self.0.lock().unwrap();
                s.open_attempts += 1;
                if s.refuse.contains(key) {
                    return Err("in use by another program".into());
                }
                s.open_delay
            };
            std::thread::sleep(delay);
            self.0.lock().unwrap().sinks.insert(key.to_string(), sink);
            Ok(Box::new(FakeInput(self.0.clone(), key.to_string())))
        }
        fn open_output(&mut self, key: &str) -> Result<Box<dyn OutputPort>, String> {
            Ok(Box::new(FakeOutput(self.0.clone(), key.to_string())))
        }
    }

    fn config() -> MidiConfig {
        MidiConfig {
            client_name: "test-app".into(),
            filter: PortFilter::default().exclude_containing("My Pedal"),
            poll_interval: Duration::from_millis(10),
            open_outputs: true,
            sysex: false,
        }
    }

    fn start(state: &Shared) -> (MidiService, Arc<AtomicUsize>) {
        start_with_config(state, config())
    }

    fn start_with_config(state: &Shared, config: MidiConfig) -> (MidiService, Arc<AtomicUsize>) {
        let wakes = Arc::new(AtomicUsize::new(0));
        let w = wakes.clone();
        let s = state.clone();
        let svc = MidiService::start_with(config, Arc::new(move || {
            w.fetch_add(1, Ordering::SeqCst);
        }), move || FakeBackend(s));
        (svc, wakes)
    }

    fn port(key: &str, name: &str) -> (String, String) {
        (key.to_string(), name.to_string())
    }

    /// Drains events until one matches `want` (or panics after 2 s), returning it.
    fn wait_for(svc: &mut MidiService, what: &str, want: impl Fn(&MidiEvent) -> bool) -> MidiEvent {
        let end = Instant::now() + Duration::from_secs(2);
        while Instant::now() < end {
            while let Some(ev) = svc.poll() {
                if want(&ev) {
                    return ev;
                }
            }
            std::thread::sleep(Duration::from_millis(2));
        }
        panic!("timed out waiting for {what}");
    }

    fn drain_for(svc: &mut MidiService, time: Duration) -> Vec<MidiEvent> {
        let end = Instant::now() + time;
        let mut out = Vec::new();
        while Instant::now() < end {
            out.extend(svc.drain());
            std::thread::sleep(Duration::from_millis(2));
        }
        out
    }

    #[test]
    fn opens_controllers_but_not_loopbacks_exclusions_or_its_own_ports() {
        let state: Shared = Default::default();
        {
            let mut s = state.lock().unwrap();
            s.inputs = vec![
                port("14:0", "Midi Through:Midi Through Port-0 14:0"),
                port("p", "My Pedal MIDI 1"),
                port("own", "test-app:test-app-in 130:0"),
                port("fcb", "FCB1010"),
            ];
            s.outputs = vec![port("fcb-out", "FCB1010")];
        }
        let (mut svc, _) = start(&state);
        let ports = wait_for(&mut svc, "ports", |e| matches!(e, MidiEvent::Ports(_)));
        assert!(matches!(&ports, MidiEvent::Ports(p) if p.len() == 4), "every port is listed: {ports:?}");
        let ev = wait_for(&mut svc, "connect", |e| matches!(e, MidiEvent::Connected { .. }));
        let MidiEvent::Connected { device, output } = ev else { unreachable!() };
        assert_eq!(device.profile(), "FCB1010");
        assert!(output, "its output opened too");
        let rest = drain_for(&mut svc, Duration::from_millis(60));
        assert!(!rest.iter().any(|e| matches!(e, MidiEvent::Connected { .. })), "nothing else opened: {rest:?}");
        assert_eq!(svc.connected().len(), 1);
        assert_eq!(svc.ports().len(), 4);
        assert_eq!(state.lock().unwrap().open_attempts, 1);
    }

    #[test]
    fn messages_arrive_tagged_with_their_device_and_wake_the_ui() {
        let state: Shared = Default::default();
        state.lock().unwrap().inputs = vec![port("a", "Foot controller"), port("b", "Pads")];
        let (mut svc, wakes) = start(&state);
        for _ in 0..2 {
            wait_for(&mut svc, "connect", |e| matches!(e, MidiEvent::Connected { .. }));
        }
        let before = wakes.load(Ordering::SeqCst);
        {
            let mut s = state.lock().unwrap();
            (s.sinks.get_mut("b").unwrap())(&[0xc0, 7]);
            (s.sinks.get_mut("b").unwrap())(&[0xf8]); // clock: dropped
            (s.sinks.get_mut("a").unwrap())(&[0xb0, 80, 127]);
        }
        let ev = wait_for(&mut svc, "message", |e| matches!(e, MidiEvent::Message { .. }));
        assert_eq!(ev, MidiEvent::Message { device: svc.device("Pads").unwrap().id.clone(), message: Message::Program { channel: 0, program: 7 } });
        let ev = wait_for(&mut svc, "message", |e| matches!(e, MidiEvent::Message { .. }));
        let MidiEvent::Message { device, message } = ev else { unreachable!() };
        assert_eq!(device.profile(), "Foot controller");
        assert_eq!(message, Message::Cc { channel: 0, cc: 80, value: 127 });
        assert!(wakes.load(Ordering::SeqCst) >= before + 2);
    }

    #[test]
    fn hot_plug_connects_disconnects_and_reconnects_with_the_same_profile() {
        let state: Shared = Default::default();
        let (mut svc, _) = start(&state);
        wait_for(&mut svc, "empty port list", |e| matches!(e, MidiEvent::Ports(p) if p.is_empty()));

        state.lock().unwrap().inputs = vec![port("24:0", "nanoKONTROL2:nanoKONTROL2 MIDI 1 24:0")];
        let first = wait_for(&mut svc, "plug", |e| matches!(e, MidiEvent::Connected { .. }));

        state.lock().unwrap().inputs.clear();
        let gone = wait_for(&mut svc, "unplug", |e| matches!(e, MidiEvent::Disconnected { .. }));
        assert!(svc.connected().is_empty());

        // Linux gives it a new client number on replug.
        state.lock().unwrap().inputs = vec![port("28:0", "nanoKONTROL2:nanoKONTROL2 MIDI 1 28:0")];
        let again = wait_for(&mut svc, "replug", |e| matches!(e, MidiEvent::Connected { .. }));
        let (MidiEvent::Connected { device: a, .. }, MidiEvent::Disconnected { device: g }, MidiEvent::Connected { device: b, .. }) = (first, gone, again)
        else {
            unreachable!()
        };
        assert_eq!(a, g);
        assert_ne!(a.key(), b.key());
        assert_eq!(a.profile(), b.profile(), "the same mappings file is found again");
    }

    #[test]
    fn a_controller_that_wont_open_is_reported_once_and_retried_on_rescan() {
        let state: Shared = Default::default();
        {
            let mut s = state.lock().unwrap();
            s.inputs = vec![port("x", "Busy controller")];
            s.refuse.insert("x".into());
        }
        let (mut svc, _) = start(&state);
        wait_for(&mut svc, "failure", |e| matches!(e, MidiEvent::OpenFailed { error, .. } if error.contains("another program")));
        let later = drain_for(&mut svc, Duration::from_millis(80));
        assert!(!later.iter().any(|e| matches!(e, MidiEvent::OpenFailed { .. })), "reported once");
        assert_eq!(state.lock().unwrap().open_attempts, 1, "not hammered every poll");
        state.lock().unwrap().refuse.clear();
        svc.rescan();
        wait_for(&mut svc, "connect after rescan", |e| matches!(e, MidiEvent::Connected { .. }));
    }

    #[test]
    fn lights_send_only_changes_and_everything_again_after_a_reconnect() {
        let state: Shared = Default::default();
        {
            let mut s = state.lock().unwrap();
            s.inputs = vec![port("i", "APC mini")];
            s.outputs = vec![port("o", "APC mini")];
        }
        let (mut svc, _) = start(&state);
        wait_for(&mut svc, "connect", |e| matches!(e, MidiEvent::Connected { output: true, .. }));
        let dev = svc.connected()[0].id.clone();
        let pad = Control::Note { channel: 0, note: 56 };
        let fader = Control::Cc { channel: 0, cc: 48 };
        let pc = Control::Program { channel: 0, program: 1 };
        svc.show_lights(&dev, &[(pad, 1), (fader, 127), (pc, 1)]);
        svc.show_lights(&dev, &[(pad, 1), (fader, 127)]);
        svc.show_lights(&dev, &[(pad, 3), (fader, 127)]);
        let wait_sent = |n: usize| {
            let end = Instant::now() + Duration::from_secs(2);
            while state.lock().unwrap().sent.len() < n && Instant::now() < end {
                std::thread::sleep(Duration::from_millis(2));
            }
            std::thread::sleep(Duration::from_millis(30));
            state.lock().unwrap().sent.clone()
        };
        let sent = wait_sent(3);
        assert_eq!(
            sent,
            vec![("o".into(), vec![0x90, 56, 1]), ("o".into(), vec![0xb0, 48, 127]), ("o".into(), vec![0x90, 56, 3])],
            "repeats and program changes don't go out"
        );
        svc.reconnect();
        wait_for(&mut svc, "disconnect", |e| matches!(e, MidiEvent::Disconnected { .. }));
        wait_for(&mut svc, "reconnect", |e| matches!(e, MidiEvent::Connected { .. }));
        svc.show_lights(&dev, &[(pad, 3), (fader, 127)]);
        assert_eq!(wait_sent(5).len(), 5, "a fresh connection gets every light again");
    }

    #[test]
    fn a_new_filter_closes_controllers_it_excludes() {
        let state: Shared = Default::default();
        state.lock().unwrap().inputs = vec![port("a", "Keyboard"), port("b", "Footswitch")];
        let (mut svc, _) = start(&state);
        for _ in 0..2 {
            wait_for(&mut svc, "connect", |e| matches!(e, MidiEvent::Connected { .. }));
        }
        svc.set_filter(PortFilter::default().exclude_containing("keyboard"));
        let ev = wait_for(&mut svc, "disconnect", |e| matches!(e, MidiEvent::Disconnected { .. }));
        assert!(matches!(ev, MidiEvent::Disconnected { device } if device.name() == "Keyboard"));
        assert_eq!(svc.connected().len(), 1);
    }

    #[test]
    fn an_allow_list_opens_only_the_picked_controller_and_follows_a_new_pick() {
        let state: Shared = Default::default();
        state.lock().unwrap().inputs = vec![port("a", "Keyboard"), port("b", "APC MINI")];
        let mut cfg = config();
        cfg.filter = cfg.filter.only(["APC MINI"]);
        let (mut svc, _) = start_with_config(&state, cfg);
        let ev = wait_for(&mut svc, "connect", |e| matches!(e, MidiEvent::Connected { .. }));
        assert!(matches!(ev, MidiEvent::Connected { device, .. } if device.name() == "APC MINI"));
        let later = drain_for(&mut svc, Duration::from_millis(60));
        assert!(!later.iter().any(|e| matches!(e, MidiEvent::Connected { .. })), "the keyboard stays closed: {later:?}");
        assert_eq!(svc.ports().len(), 2, "the port list still names every input, for the app's pick");

        svc.set_filter(PortFilter::default().exclude_containing("My Pedal").only(["Keyboard"]));
        wait_for(&mut svc, "the APC closed", |e| matches!(e, MidiEvent::Disconnected { device } if device.name() == "APC MINI"));
        wait_for(&mut svc, "the keyboard opened", |e| matches!(e, MidiEvent::Connected { device, .. } if device.name() == "Keyboard"));
    }

    #[test]
    fn sysex_comes_through_only_when_asked_for() {
        let mmc_play = [0xF0, 0x7F, 0x7F, 0x06, 0x02, 0xF7];
        for sysex in [false, true] {
            let state: Shared = Default::default();
            state.lock().unwrap().inputs = vec![port("f", "FBV Shortboard")];
            let mut cfg = config();
            cfg.sysex = sysex;
            let (mut svc, _) = start_with_config(&state, cfg);
            wait_for(&mut svc, "connect", |e| matches!(e, MidiEvent::Connected { .. }));
            {
                let mut s = state.lock().unwrap();
                let sink = s.sinks.get_mut("f").unwrap();
                sink(&mmc_play);
                sink(&[0xB0, 20, 127]);
            }
            let evs = drain_for(&mut svc, Duration::from_millis(40));
            let got: Vec<&Vec<u8>> = evs.iter().filter_map(|e| if let MidiEvent::SysEx { bytes, .. } = e { Some(bytes) } else { None }).collect();
            if sysex {
                assert_eq!(got, vec![&mmc_play.to_vec()]);
            } else {
                assert!(got.is_empty(), "off by default: {evs:?}");
            }
            assert!(evs.iter().any(|e| matches!(e, MidiEvent::Message { message: Message::Cc { cc: 20, .. }, .. })), "channel messages either way");
        }
    }

    #[test]
    fn a_close_that_blocks_never_holds_up_the_ui_or_shutdown() {
        let state: Shared = Default::default();
        {
            let mut s = state.lock().unwrap();
            s.inputs = vec![port("a", "Stalled controller"), port("b", "Healthy controller")];
            s.close_delay = Duration::from_secs(3);
        }
        let (mut svc, _) = start(&state);
        for _ in 0..2 {
            wait_for(&mut svc, "connect", |e| matches!(e, MidiEvent::Connected { .. }));
        }
        // Unplug the stalled one: its close blocks for 3 s on its own thread...
        state.lock().unwrap().inputs.retain(|(k, _)| k == "b");
        wait_for(&mut svc, "disconnect", |e| matches!(e, MidiEvent::Disconnected { .. }));
        // ...while the worker keeps serving the healthy one.
        let t = Instant::now();
        (state.lock().unwrap().sinks.get_mut("b").unwrap())(&[0x90, 1, 1]);
        wait_for(&mut svc, "message", |e| matches!(e, MidiEvent::Message { .. }));
        state.lock().unwrap().inputs.push(port("c", "New controller"));
        wait_for(&mut svc, "connect", |e| matches!(e, MidiEvent::Connected { .. }));
        assert!(t.elapsed() < Duration::from_secs(1), "the worker wasn't blocked by the close");
        // Dropping the service with a connection whose close blocks returns at once.
        let t = Instant::now();
        drop(svc);
        assert!(t.elapsed() <= SHUTDOWN_TIMEOUT + Duration::from_millis(600), "shutdown took {:?}", t.elapsed());
    }

    #[test]
    fn shutdown_is_bounded_even_while_an_open_is_stuck_in_the_driver() {
        let state: Shared = Default::default();
        {
            let mut s = state.lock().unwrap();
            s.inputs = vec![port("a", "Wedged controller")];
            s.open_delay = Duration::from_secs(3);
        }
        let (svc, _) = start(&state);
        let end = Instant::now() + Duration::from_secs(2);
        while state.lock().unwrap().open_attempts == 0 && Instant::now() < end {
            std::thread::sleep(Duration::from_millis(2));
        }
        let t = Instant::now();
        drop(svc);
        let took = t.elapsed();
        assert!(took >= SHUTDOWN_TIMEOUT - Duration::from_millis(50), "it did wait for the worker: {took:?}");
        assert!(took <= SHUTDOWN_TIMEOUT + Duration::from_millis(600), "shutdown took {took:?}");
    }

    #[test]
    fn start_returns_at_once_and_shutdown_is_quick_when_idle() {
        let state: Shared = Default::default();
        state.lock().unwrap().open_delay = Duration::from_secs(3);
        state.lock().unwrap().inputs = vec![port("a", "Slow")];
        let t = Instant::now();
        let (svc, _) = start(&state);
        assert!(t.elapsed() < Duration::from_millis(50), "start doesn't wait for the driver");
        drop(svc);
        let state: Shared = Default::default();
        let (svc, _) = start(&state);
        std::thread::sleep(Duration::from_millis(30));
        let t = Instant::now();
        drop(svc);
        assert!(t.elapsed() < Duration::from_millis(100), "an idle worker stops at once");
    }

    #[test]
    fn sleep_jump_and_renamed_port_key_reopen_cleanly() {
        assert!(!is_sleep_resume_jump(Duration::from_secs(1), Duration::from_secs(1)));
        assert!(!is_sleep_resume_jump(Duration::from_secs(11), Duration::from_secs(1)));
        assert!(is_sleep_resume_jump(Duration::from_secs(12), Duration::from_secs(1)));

        let state: Shared = Default::default();
        state.lock().unwrap().inputs = vec![port("24:0", "Old Controller")];
        let (mut svc, _) = start(&state);
        wait_for(&mut svc, "initial connect", |e| {
            matches!(e, MidiEvent::Connected { device, .. } if device.name() == "Old Controller")
        });
        // Same OS key now belongs to a different device name: old handle must close and new open.
        state.lock().unwrap().inputs = vec![port("24:0", "New Controller")];
        wait_for(&mut svc, "disconnect old", |e| {
            matches!(e, MidiEvent::Disconnected { device } if device.name() == "Old Controller")
        });
        wait_for(&mut svc, "connect new", |e| {
            matches!(e, MidiEvent::Connected { device, .. } if device.name() == "New Controller")
        });
    }

    #[test]
    fn failed_output_send_reopens_once_without_looping() {
        let state: Shared = Default::default();
        {
            let mut s = state.lock().unwrap();
            s.inputs = vec![port("u0", "APC MINI")];
            s.outputs = vec![port("u0-out", "APC MINI")];
            s.fail_send.insert("u0-out".into());
        }
        let (mut svc, _) = start(&state);
        let MidiEvent::Connected { device, output } =
            wait_for(&mut svc, "initial connect", |e| matches!(e, MidiEvent::Connected { .. }))
        else {
            unreachable!()
        };
        assert!(output);

        // First failed send detaches and reopens the controller once.
        svc.send(&device, &[0x90, 56, 1]);
        wait_for(&mut svc, "disconnect on send fail", |e| matches!(e, MidiEvent::Disconnected { .. }));
        wait_for(&mut svc, "reopen after send fail", |e| matches!(e, MidiEvent::Connected { .. }));
        assert_eq!(state.lock().unwrap().open_attempts, 2);

        // A second failed send on the reopened handle drops only the output and does not loop.
        svc.send(&device, &[0x90, 56, 1]);
        let rest = drain_for(&mut svc, Duration::from_millis(80));
        assert!(
            !rest.iter().any(|e| matches!(e, MidiEvent::Disconnected { .. })),
            "must not enter reconnect loop on persistent output failure: {rest:?}"
        );
        assert_eq!(state.lock().unwrap().open_attempts, 2);
    }

    #[test]
    fn ble_bridge_transient_send_failure_keeps_output_alive() {
        let state: Shared = Default::default();
        {
            let mut s = state.lock().unwrap();
            s.inputs = vec![port("ble:choc", "M-VAVE Chocolate")];
            s.outputs = vec![port("ble:choc", "M-VAVE Chocolate")];
            s.fail_send.insert("ble:choc".into());
        }
        let (mut svc, _) = start(&state);
        let MidiEvent::Connected { device, output } =
            wait_for(&mut svc, "ble connect", |e| matches!(e, MidiEvent::Connected { .. }))
        else {
            unreachable!()
        };
        assert!(output);

        // Transient GATT failure must neither disconnect nor destroy the output port.
        svc.send(&device, &[0x90, 56, 1]);
        let rest = drain_for(&mut svc, Duration::from_millis(60));
        assert!(
            !rest.iter().any(|e| matches!(e, MidiEvent::Disconnected { .. })),
            "BLE bridge must not disconnect on transient send failure: {rest:?}"
        );

        // Subsequent send succeeds once the transient failure clears.
        state.lock().unwrap().fail_send.remove("ble:choc");
        svc.send(&device, &[0x90, 56, 2]);
        let end = Instant::now() + Duration::from_secs(1);
        while Instant::now() < end {
            if state.lock().unwrap().sent.iter().any(|(k, b)| k == "ble:choc" && b == &[0x90, 56, 2]) {
                return;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        panic!("BLE bridge output was dropped after a transient send failure");
    }
}
