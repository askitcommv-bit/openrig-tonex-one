//! Bluetooth LE MIDI controllers on every OS: scan, connect, remember, reconnect, several at once.
//!
//! [`Bluetooth`] is one handle like [`MidiService`](crate::MidiService): the UI owns it, a worker
//! does the Bluetooth work, the UI drains [`Bluetooth::poll`] each frame and draws from
//! [`Bluetooth::state`]. Once a device is connected its MIDI ports are in
//! [`OsBackend`](crate::OsBackend)'s lists, so the controller service opens it like a USB
//! controller (same `Connected` / `Message` / `Disconnected` events, map file named after the
//! device), with no Bluetooth special case.
//!
//! ```no_run
//! use openrig_midi::bluetooth::{Bluetooth, BluetoothConfig, BluetoothEvent};
//! # let data_dir = std::path::PathBuf::new();
//! let waker: openrig_midi::Waker = std::sync::Arc::new(|| { /* ctx.request_repaint() */ });
//! let mut bt = Bluetooth::start(BluetoothConfig { store: Some(data_dir.join("bluetooth-controllers.json")), ..Default::default() }, waker);
//! // Each frame:
//! while let Some(ev) = bt.poll() {
//!     if let BluetoothEvent::Connected { name, .. } = ev { /* "Bluetooth: {name} connected" */ }
//! }
//! let s = bt.state(); // adapter, permission, scanning, found, links
//! # let _ = s;
//! ```
//!
//! # How each OS does it
//!
//! | OS | scan / connect | ports ([`Route`]) |
//! |---|---|---|
//! | Android | `android::bluetooth` (`MidiManager.openBluetoothDevice`) | System |
//! | Windows 10 / 11 | WinRT advertisement watcher + GATT; no pairing in Settings | Bridge |
//! | macOS 10.15+ | CoreBluetooth | Bridge, or System when Apple's driver already has the device |
//! | Linux | BlueZ over D-Bus | System when BlueZ has its MIDI plugin (ALSA port), else Bridge (BlueZ 5.46+) |
//!
//! *Bridge*: OpenRig speaks BLE-MIDI over GATT itself ([`packet`]) and offers the device as ports
//! keyed `ble:<id>` ([`bridge`]). *System*: the OS MIDI stack carries it and [`Link::ports`]
//! names its ports. Never both for one device, so no message arrives twice.
//!
//! # Threading
//!
//! - **UI thread:** [`Bluetooth::start`] spawns the worker and returns; the other calls queue a
//!   command; [`Bluetooth::poll`] / [`Bluetooth::state`] read a channel and a snapshot. Nothing on
//!   the UI thread touches Bluetooth, JNI, WinRT, CoreBluetooth or D-Bus.
//! - **Worker (`openrig-bluetooth`):** adapter and permission checks, scanning, the auto-connect
//!   policy, the remembered-controllers file.
//! - **Connect threads:** each connect attempt runs on its own thread (or the OS's own queue) with
//!   a timeout, so one unreachable device never delays another.
//! - **Incoming MIDI** is decoded on the OS callback thread and handed straight to the port's
//!   sink, as midir does.
//! - **Shutdown:** dropping the handle stops the worker, waiting at most
//!   [`SHUTDOWN_TIMEOUT`](crate::SHUTDOWN_TIMEOUT).
//!
//! # Auto-connect
//!
//! [`Bluetooth::connect`] remembers a device (enabled). Enabled devices are connected at start and
//! kept connected: while one is missing a background scan watches for it (Android retries by
//! address), and it is connected when seen, by its id, or by its exact name when its id isn't
//! seen (phones advertise from a rotating random address). Two remembered devices with the same
//! name are never connected by name: [`Link::note`] says so. [`Bluetooth::disconnect`] keeps a
//! device remembered but disabled ([`LinkState::Idle`]), which frees it for another host.

pub mod bridge;
pub mod packet;
mod platform;
mod store;

#[cfg(all(feature = "bluetooth", target_os = "android"))]
mod android_platform;
#[cfg(all(feature = "bluetooth", windows))]
mod windows;

use crate::service::{Waker, SHUTDOWN_TIMEOUT};
use platform::{Platform, PlatformEvent, PlatformTx};
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::mpsc::{channel, Receiver, RecvTimeoutError, Sender};
use std::sync::Arc;
use std::thread::JoinHandle;
use std::time::{Duration, Instant};
use store::{Remembered, Store};

/// The BLE-MIDI service UUID.
pub const MIDI_SERVICE_UUID: &str = "03b80e5a-ede8-4b33-a751-6ce34ec4c700";
/// The BLE-MIDI I/O characteristic UUID.
pub const MIDI_IO_UUID: &str = "7772e5db-3868-4112-a1a9-f2669d106bf3";

/// Device-specific raw byte-stream GATT profile for hardware bridging raw MIDI/SysEx bytes over
/// a custom GATT service rather than standard BLE-MIDI.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RawGattProfile {
    /// 128-bit GATT service UUID.
    pub service_uuid: u128,
    /// 128-bit GATT write characteristic UUID (host -> device).
    pub write_uuid: u128,
    /// 128-bit GATT notify characteristic UUID (device -> host).
    pub notify_uuid: u128,
    /// Case-sensitive substring that must appear in the advertised local name.
    pub adv_name_contains: String,
    /// Case-sensitive substring that must appear in the uncached GAP Device Name (`0x2A00`).
    pub gap_name_contains: String,
    /// Error returned when the uncached GAP Device Name does not match `gap_name_contains`.
    pub incompatible_fw_error: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BluetoothConfig {
    /// JSON file of remembered controllers (written by the worker, only when it changes). `None`:
    /// remembered for this run only.
    pub store: Option<PathBuf>,
    /// Connect remembered controllers at start and whenever they come back in range.
    pub auto_connect: bool,
    /// How long [`Bluetooth::scan`] looks before stopping by itself.
    pub scan_time: Duration,
    /// Ask the OS for a short connection interval (MIDI timing) where it allows one (Windows 11).
    pub low_latency: bool,
    /// Optional raw byte-stream GATT profiles discovered alongside standard BLE-MIDI devices.
    pub raw_gatt_profiles: Vec<RawGattProfile>,
}

impl Default for BluetoothConfig {
    fn default() -> Self {
        BluetoothConfig {
            store: None,
            auto_connect: true,
            scan_time: Duration::from_secs(20),
            low_latency: true,
            raw_gatt_profiles: Vec::new(),
        }
    }
}

/// The Bluetooth radio.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Adapter {
    /// Not checked yet (the first moments after start).
    Unknown,
    /// This build or OS has no Bluetooth LE MIDI support (the `bluetooth` feature is off).
    Unsupported,
    /// No Bluetooth LE radio (or, on Linux, no BlueZ).
    Missing,
    Off,
    On,
}

/// Whether the app may use Bluetooth.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Permission {
    Granted,
    /// [`Bluetooth::request_permission`] shows the OS prompt (Android, macOS).
    NotAsked,
    /// Only the OS settings can change it now.
    Denied,
    /// Can never be asked, and why (macOS: the app's Info.plist lacks
    /// `NSBluetoothAlwaysUsageDescription`).
    Unavailable(String),
}

/// A device advertising the BLE-MIDI service.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Found {
    /// Opaque and stable on this computer: the address on Windows / Linux / Android, a
    /// CoreBluetooth UUID on macOS.
    pub id: String,
    /// Empty when it advertised none.
    pub name: String,
    pub rssi: i16,
    pub last_seen: Instant,
    /// One of the remembered controllers.
    pub remembered: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LinkState {
    Connecting,
    Connected,
    /// Enabled, not in range: watching for it.
    Waiting,
    /// Was connected and dropped: reconnecting.
    Lost,
    /// The last attempt failed (why); tried again while enabled.
    Failed(String),
    /// Remembered but disabled by the user ([`Bluetooth::disconnect`]).
    Idle,
}

/// Which MIDI stack carries a connected device (see the [module docs](self)).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Route {
    /// OpenRig speaks BLE-MIDI over GATT itself; ports keyed `ble:<id>`.
    Bridge,
    /// The OS MIDI stack (Android, BlueZ MIDI, Apple's driver).
    System,
}

/// A remembered controller.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Link {
    pub id: String,
    /// The device's own name once known.
    pub name: String,
    /// Auto-connected (`false` after [`Bluetooth::disconnect`]).
    pub enabled: bool,
    pub state: LinkState,
    /// When it entered this state.
    pub since: Instant,
    /// Meaningful while connected.
    pub route: Route,
    /// [`OsBackend`](crate::OsBackend) port keys of this device while connected (as
    /// [`DeviceId::key`](crate::DeviceId::key) gives them).
    pub ports: Vec<String>,
    /// Live BLE signal strength (dBm) while connected, if measured by the OS.
    pub rssi: Option<i16>,
    /// Something the user should know ("two remembered controllers are named …").
    pub note: Option<String>,
}

/// Everything a Bluetooth panel draws. [`generation`](Self::generation) goes up on every change.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BluetoothState {
    pub adapter: Adapter,
    pub permission: Permission,
    /// A scan the user started is running.
    pub scanning: bool,
    /// Devices seen this run (cleared when a scan starts), strongest first.
    pub found: Vec<Found>,
    /// The remembered controllers, in the order they were added.
    pub links: Vec<Link>,
    pub generation: u64,
}

impl Default for BluetoothState {
    fn default() -> Self {
        BluetoothState { adapter: Adapter::Unknown, permission: Permission::NotAsked, scanning: false, found: Vec::new(), links: Vec::new(), generation: 0 }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BluetoothEvent {
    /// [`Bluetooth::state`] changed (redraw).
    Changed,
    Connected { id: String, name: String },
    Lost { id: String, name: String },
    Failed { id: String, name: String, error: String },
    /// Something asked for couldn't be done ("can't scan: Bluetooth is off").
    Error(String),
}

enum Command {
    Connect { id: String, name: String },
    Disconnect(String),
    Forget(String),
    Scan,
    StopScan,
    RequestPermission,
    TurnOn,
    Shutdown,
}

enum Msg {
    Cmd(Command),
    Platform(PlatformEvent),
}

enum Out {
    State(Box<BluetoothState>),
    Event(BluetoothEvent),
}

/// Bluetooth LE MIDI controllers, worked on a background thread. See the [module docs](self).
pub struct Bluetooth {
    tx: Sender<Msg>,
    rx: Receiver<Out>,
    done: Receiver<()>,
    thread: Option<JoinHandle<()>>,
    state: BluetoothState,
}

impl Bluetooth {
    /// Starts the worker (loads the remembered controllers and connects the enabled ones). Returns
    /// at once.
    pub fn start(config: BluetoothConfig, waker: Waker) -> Bluetooth {
        let profiles = config.raw_gatt_profiles.clone();
        Self::start_with(config, waker, move |tx| platform::make(tx, profiles))
    }

    pub(crate) fn start_with(config: BluetoothConfig, waker: Waker, make: impl FnOnce(PlatformTx) -> Box<dyn Platform> + Send + 'static) -> Bluetooth {
        let (tx, rx) = channel::<Msg>();
        let (out_tx, out_rx) = channel();
        let (done_tx, done_rx) = channel();
        let ptx = std::sync::Mutex::new(tx.clone());
        let thread = std::thread::Builder::new()
            .name("openrig-bluetooth".into())
            .spawn(move || {
                let platform_tx: PlatformTx = Arc::new(move |ev| {
                    if let Ok(tx) = ptx.lock() {
                        let _ = tx.send(Msg::Platform(ev));
                    }
                });
                let platform = make(platform_tx);
                Worker::new(config, platform, out_tx, waker).run(rx);
                let _ = done_tx.send(());
            })
            .ok();
        Bluetooth { tx, rx: out_rx, done: done_rx, thread, state: BluetoothState::default() }
    }

    /// The next event (never blocks). Drain it every frame.
    pub fn poll(&mut self) -> Option<BluetoothEvent> {
        match self.rx.try_recv().ok()? {
            Out::State(s) => {
                self.state = *s;
                Some(BluetoothEvent::Changed)
            }
            Out::Event(e) => Some(e),
        }
    }

    /// Every event waiting now.
    pub fn drain(&mut self) -> impl Iterator<Item = BluetoothEvent> + '_ {
        std::iter::from_fn(|| self.poll())
    }

    /// The state as of the events drained so far.
    pub fn state(&self) -> &BluetoothState {
        &self.state
    }

    /// The remembered controller that owns this port (a [`DeviceId::key`](crate::DeviceId::key)).
    pub fn link_for_port(&self, port_key: &str) -> Option<&Link> {
        self.state.links.iter().find(|l| l.ports.iter().any(|p| p == port_key))
    }

    fn send(&self, c: Command) {
        let _ = self.tx.send(Msg::Cmd(c));
    }

    /// Shows the OS permission prompt (Android: needs [`android::set_activity`](crate::android::set_activity);
    /// macOS: the first use of Bluetooth). Elsewhere nothing to ask.
    pub fn request_permission(&self) {
        self.send(Command::RequestPermission);
    }

    /// Turns the radio on where the OS lets an app (Windows, Linux; Android asks the user).
    /// Reports [`BluetoothEvent::Error`] where it can't (macOS).
    pub fn turn_on(&self) {
        self.send(Command::TurnOn);
    }

    /// Looks for BLE-MIDI devices for [`BluetoothConfig::scan_time`]; they build up in
    /// [`BluetoothState::found`].
    pub fn scan(&self) {
        self.send(Command::Scan);
    }

    pub fn stop_scan(&self) {
        self.send(Command::StopScan);
    }

    /// Remembers `id` (enabled) and connects it. Works for an id not seen this run.
    pub fn connect(&self, id: &str, name: &str) {
        self.send(Command::Connect { id: id.into(), name: name.into() });
    }

    /// Drops the link and keeps the device remembered but disabled (no auto-connect).
    pub fn disconnect(&self, id: &str) {
        self.send(Command::Disconnect(id.into()));
    }

    /// Drops the link and forgets the device.
    pub fn forget(&self, id: &str) {
        self.send(Command::Forget(id.into()));
    }
}

impl Drop for Bluetooth {
    fn drop(&mut self) {
        self.send(Command::Shutdown);
        if let Some(thread) = self.thread.take() {
            match self.done.recv_timeout(SHUTDOWN_TIMEOUT) {
                Ok(()) | Err(RecvTimeoutError::Disconnected) => {
                    let _ = thread.join();
                }
                Err(RecvTimeoutError::Timeout) => {}
            }
        }
    }
}

// ---------------------------------------------------------------------------------------------
// The worker: the policy, the same on every OS.

/// How often the worker wakes with nothing to do (adapter checks, timeouts, retries).
const TICK: Duration = Duration::from_millis(100);
/// How often the adapter and permission are checked.
const ADAPTER_EVERY: Duration = Duration::from_millis(500);
/// A connect attempt with no outcome after this is cancelled.
#[cfg(not(test))]
const CONNECT_TIMEOUT: Duration = Duration::from_secs(20);
#[cfg(test)]
const CONNECT_TIMEOUT: Duration = Duration::from_millis(600);
/// A sighting this recent counts as "in range" for a retry.
const SEEN_RECENTLY: Duration = Duration::from_secs(4);
/// Found entries not heard for this long leave the list.
const FOUND_KEEP: Duration = Duration::from_secs(60);
/// Snapshots go out at most this often (RSSI updates during a scan are frequent).
const PUBLISH_EVERY: Duration = Duration::from_millis(100);

/// Wait before retry number `failures` (1, 2, 5, 10, then every 20 s).
fn backoff(failures: u32) -> Duration {
    Duration::from_secs(match failures {
        0 | 1 => 1,
        2 => 2,
        3 => 5,
        4 => 10,
        _ => 20,
    })
}

struct Entry {
    id: String,
    name: String,
    enabled: bool,
    state: LinkState,
    since: Instant,
    route: Route,
    ports: Vec<String>,
    rssi: Option<i16>,
    /// When the current connect attempt began.
    attempt: Option<Instant>,
    next_try: Instant,
    failures: u32,
    /// The last failure reported as an event (report each new reason once).
    reported: Option<String>,
    note: Option<String>,
}

impl Entry {
    fn new(r: &Remembered, now: Instant) -> Entry {
        Entry {
            id: r.id.clone(),
            name: r.name.clone(),
            enabled: r.enabled,
            state: if r.enabled { LinkState::Waiting } else { LinkState::Idle },
            since: now,
            route: Route::Bridge,
            ports: Vec::new(),
            rssi: None,
            attempt: None,
            next_try: now,
            failures: 0,
            reported: None,
            note: None,
        }
    }

    fn set(&mut self, state: LinkState) -> bool {
        if self.state == state {
            return false;
        }
        self.state = state;
        self.since = Instant::now();
        true
    }

    /// Wants a connection attempt (enabled, not connected or connecting).
    fn wanting(&self) -> bool {
        self.enabled && matches!(self.state, LinkState::Waiting | LinkState::Lost | LinkState::Failed(_))
    }

    fn active(&self) -> bool {
        matches!(self.state, LinkState::Connecting | LinkState::Connected)
    }
}

struct Seen {
    name: String,
    rssi: i16,
    last_seen: Instant,
}

struct Worker {
    config: BluetoothConfig,
    platform: Box<dyn Platform>,
    out: Sender<Out>,
    waker: Waker,
    store: Store,
    entries: Vec<Entry>,
    found: HashMap<String, Seen>,
    /// Order devices were first seen in (ties in the found list).
    found_order: Vec<String>,
    adapter: Adapter,
    permission: Permission,
    user_scan_until: Option<Instant>,
    scan_on: bool,
    /// A failed scan start isn't retried before this.
    scan_retry: Instant,
    generation: u64,
    dirty: bool,
    last_publish: Instant,
    last_adapter_check: Option<Instant>,
}

impl Worker {
    fn new(config: BluetoothConfig, platform: Box<dyn Platform>, out: Sender<Out>, waker: Waker) -> Worker {
        let (store, list) = Store::open(config.store.clone());
        let now = Instant::now();
        let mut entries: Vec<Entry> = Vec::new();
        for r in &list {
            if !entries.iter().any(|e| e.id == r.id) {
                entries.push(Entry::new(r, now));
            }
        }
        Worker {
            config,
            platform,
            out,
            waker,
            store,
            entries,
            found: HashMap::new(),
            found_order: Vec::new(),
            adapter: Adapter::Unknown,
            permission: Permission::NotAsked,
            user_scan_until: None,
            scan_on: false,
            scan_retry: now,
            generation: 0,
            dirty: true,
            last_publish: now - PUBLISH_EVERY,
            last_adapter_check: None,
        }
    }

    fn run(mut self, rx: Receiver<Msg>) {
        loop {
            self.tick();
            match rx.recv_timeout(TICK) {
                Ok(Msg::Cmd(Command::Shutdown)) | Err(RecvTimeoutError::Disconnected) => break,
                Ok(Msg::Cmd(c)) => self.command(c),
                Ok(Msg::Platform(ev)) => self.platform_event(ev),
                Err(RecvTimeoutError::Timeout) => {}
            }
            // Take everything already queued before doing the periodic work again.
            while let Ok(m) = rx.try_recv() {
                match m {
                    Msg::Cmd(Command::Shutdown) => {
                        self.platform.shutdown();
                        return;
                    }
                    Msg::Cmd(c) => self.command(c),
                    Msg::Platform(ev) => self.platform_event(ev),
                }
            }
        }
        self.platform.shutdown();
    }

    fn emit(&self, ev: BluetoothEvent) {
        if self.out.send(Out::Event(ev)).is_ok() {
            (self.waker)();
        }
    }

    fn publish(&mut self, force: bool) {
        if !self.dirty || (!force && self.last_publish.elapsed() < PUBLISH_EVERY) {
            return;
        }
        self.dirty = false;
        self.last_publish = Instant::now();
        self.generation += 1;
        let state = self.snapshot();
        if self.out.send(Out::State(Box::new(state))).is_ok() {
            (self.waker)();
        }
    }

    fn snapshot(&self) -> BluetoothState {
        let mut found: Vec<Found> = self
            .found_order
            .iter()
            .filter_map(|id| self.found.get(id).map(|s| (id, s)))
            .filter(|(_, s)| s.last_seen.elapsed() < FOUND_KEEP)
            .map(|(id, s)| Found {
                id: id.clone(),
                name: s.name.clone(),
                rssi: s.rssi,
                last_seen: s.last_seen,
                remembered: self.entries.iter().any(|e| &e.id == id),
            })
            .collect();
        found.sort_by(|a, b| b.rssi.cmp(&a.rssi)); // stable: first seen first among equals
        BluetoothState {
            adapter: self.adapter,
            permission: self.permission.clone(),
            scanning: self.user_scan_until.is_some(),
            found,
            links: self
                .entries
                .iter()
                .map(|e| Link {
                    id: e.id.clone(),
                    name: e.name.clone(),
                    enabled: e.enabled,
                    state: e.state.clone(),
                    since: e.since,
                    route: e.route,
                    ports: e.ports.clone(),
                    rssi: e.rssi,
                    note: e.note.clone(),
                })
                .collect(),
            generation: self.generation,
        }
    }

    fn save(&mut self) {
        let list: Vec<Remembered> = self.entries.iter().map(|e| Remembered { id: e.id.clone(), name: e.name.clone(), enabled: e.enabled }).collect();
        if let Err(e) = self.store.save(&list) {
            self.emit(BluetoothEvent::Error(e));
        }
    }

    fn ready(&self) -> bool {
        self.adapter == Adapter::On && self.permission == Permission::Granted
    }

    /// Why scanning or connecting can't happen now, for an error message.
    fn blocked_reason(&self) -> Option<String> {
        match (&self.adapter, &self.permission) {
            (Adapter::Unsupported, _) => Some("Bluetooth MIDI isn't supported in this build".into()),
            (Adapter::Missing, _) => Some("this computer has no Bluetooth LE".into()),
            (Adapter::Off, _) => Some("Bluetooth is off".into()),
            (_, Permission::NotAsked) => Some("Bluetooth permission not granted yet".into()),
            (_, Permission::Denied) => Some("Bluetooth permission was refused (change it in the system settings)".into()),
            (_, Permission::Unavailable(why)) => Some(why.clone()),
            (Adapter::Unknown, _) => Some("Bluetooth isn't ready yet".into()),
            _ => None,
        }
    }

    fn command(&mut self, c: Command) {
        match c {
            Command::Connect { id, name } => {
                let now = Instant::now();
                let resolved_name = if name.is_empty() {
                    self.found.get(&id).map(|s| s.name.clone()).unwrap_or_default()
                } else {
                    name
                };
                let i = match self.entries.iter().position(|e| e.id == id) {
                    Some(i) => i,
                    None => {
                        // Phones rotate BLE random addresses: reuse an existing non-connected
                        // remembered entry with the same name whose old address isn't active.
                        let rotated = (!resolved_name.is_empty())
                            .then(|| {
                                self.entries.iter().position(|e| {
                                    e.name == resolved_name
                                        && e.state != LinkState::Connected
                                        && !self.found.get(&e.id).is_some_and(|s| {
                                            now.duration_since(s.last_seen) < Duration::from_secs(5)
                                        })
                                })
                            })
                            .flatten();
                        if let Some(idx) = rotated {
                            let old_id = self.entries[idx].id.clone();
                            if self.entries[idx].active() {
                                self.platform.disconnect(&old_id);
                            }
                            self.entries[idx].id = id.clone();
                            idx
                        } else {
                            self.entries.push(Entry::new(
                                &Remembered {
                                    id: id.clone(),
                                    name: resolved_name,
                                    enabled: true,
                                },
                                now,
                            ));
                            self.entries.len() - 1
                        }
                    }
                };
                let e = &mut self.entries[i];
                e.enabled = true;
                e.note = None;
                e.failures = 0;
                e.next_try = now;
                if !e.active() {
                    e.set(LinkState::Waiting);
                }
                self.dirty = true;
                self.save();
                // The user asked for this one: try now, seen or not (the OS may still reach it).
                if self.ready() {
                    self.start_connect(i);
                } else if let Some(why) = self.blocked_reason() {
                    self.emit(BluetoothEvent::Error(format!("can't connect: {why}")));
                }
            }
            Command::Disconnect(id) => {
                if let Some(e) = self.entries.iter_mut().find(|e| e.id == id) {
                    let was_active = e.active();
                    e.enabled = false;
                    e.attempt = None;
                    e.ports.clear();
                    e.rssi = None;
                    e.set(LinkState::Idle);
                    if was_active {
                        self.platform.disconnect(&id);
                    }
                    self.dirty = true;
                    self.save();
                }
            }
            Command::Forget(id) => {
                if let Some(i) = self.entries.iter().position(|e| e.id == id) {
                    let e = self.entries.remove(i);
                    if e.active() {
                        self.platform.disconnect(&id);
                    }
                    self.dirty = true;
                    self.save();
                }
            }
            Command::Scan => {
                if let Some(why) = self.blocked_reason() {
                    self.emit(BluetoothEvent::Error(format!("can't scan: {why}")));
                    return;
                }
                self.found.clear();
                self.found_order.clear();
                self.user_scan_until = Some(Instant::now() + self.config.scan_time);
                self.scan_retry = Instant::now();
                self.dirty = true;
                self.update_scan();
            }
            Command::StopScan => {
                self.user_scan_until = None;
                self.dirty = true;
                self.update_scan();
            }
            Command::RequestPermission => {
                if let Err(e) = self.platform.request_permission() {
                    self.emit(BluetoothEvent::Error(format!("can't ask for the Bluetooth permission: {e}")));
                }
                self.last_adapter_check = None;
            }
            Command::TurnOn => {
                if let Err(e) = self.platform.turn_on() {
                    self.emit(BluetoothEvent::Error(format!("can't turn Bluetooth on: {e}")));
                }
                self.last_adapter_check = None;
            }
            Command::Shutdown => {}
        }
    }

    fn start_connect(&mut self, i: usize) {
        let low_latency = self.config.low_latency;
        let e = &mut self.entries[i];
        e.attempt = Some(Instant::now());
        e.set(LinkState::Connecting);
        let (id, name) = (e.id.clone(), e.name.clone());
        self.dirty = true;
        self.platform.connect(&id, &name, low_latency);
    }

    fn platform_event(&mut self, ev: PlatformEvent) {
        match ev {
            PlatformEvent::Seen { id, name, rssi } => self.seen(id, name, rssi),
            PlatformEvent::Connected { id, name, route, ports } => {
                let seen_rssi = self.found.get(&id).map(|s| s.rssi);
                let Some(e) = self.entries.iter_mut().find(|e| e.id == id) else {
                    self.platform.disconnect(&id); // forgotten meanwhile
                    return;
                };
                if !e.enabled {
                    self.platform.disconnect(&id); // disabled meanwhile
                    return;
                }
                let renamed = !name.is_empty() && name != e.name;
                if renamed {
                    e.name = name;
                }
                e.route = route;
                e.ports = ports;
                e.rssi = seen_rssi;
                e.attempt = None;
                e.failures = 0;
                e.reported = None;
                e.note = None;
                e.set(LinkState::Connected);
                let (id, name) = (e.id.clone(), e.name.clone());
                self.dirty = true;
                if renamed {
                    self.save();
                }
                self.update_scan();
                self.publish(true);
                self.emit(BluetoothEvent::Connected { id, name });
            }
            PlatformEvent::Dropped { id, why: _ } => {
                let Some(e) = self.entries.iter_mut().find(|e| e.id == id) else { return };
                let was_connected = e.state == LinkState::Connected;
                e.ports.clear();
                e.rssi = None;
                e.attempt = None;
                if !e.enabled {
                    e.set(LinkState::Idle);
                } else if was_connected {
                    e.set(LinkState::Lost);
                    e.next_try = Instant::now();
                } else {
                    return;
                }
                let (id, name) = (e.id.clone(), e.name.clone());
                self.dirty = true;
                self.update_scan();
                self.publish(true);
                if was_connected {
                    self.emit(BluetoothEvent::Lost { id, name });
                }
            }
            PlatformEvent::Failed { id, error } => {
                let Some(e) = self.entries.iter_mut().find(|e| e.id == id) else { return };
                if e.state != LinkState::Connecting {
                    return; // a late answer to a cancelled attempt
                }
                e.attempt = None;
                e.ports.clear();
                e.rssi = None;
                e.failures += 1;
                e.next_try = Instant::now() + backoff(e.failures);
                e.set(LinkState::Failed(error.clone()));
                let report = e.reported.as_deref() != Some(error.as_str());
                e.reported = Some(error.clone());
                let (id, name) = (e.id.clone(), e.name.clone());
                self.dirty = true;
                self.update_scan();
                if report {
                    self.publish(true);
                    self.emit(BluetoothEvent::Failed { id, name, error });
                }
            }
            PlatformEvent::Rssi { id, rssi } => {
                if let Some(e) = self.entries.iter_mut().find(|e| e.id == id && e.state == LinkState::Connected) {
                    let changed = e.rssi.map_or(true, |prev| (prev - rssi).abs() >= 2);
                    if changed {
                        e.rssi = Some(rssi);
                        self.dirty = true;
                    }
                }
            }
            PlatformEvent::ScanStopped(why) => {
                self.scan_on = false;
                self.scan_retry = Instant::now() + Duration::from_secs(5);
                if let Some(why) = why {
                    if self.user_scan_until.take().is_some() {
                        self.dirty = true;
                        self.emit(BluetoothEvent::Error(format!("scan stopped: {why}")));
                    }
                }
            }
        }
    }

    fn seen(&mut self, id: String, name: String, rssi: i16) {
        let now = Instant::now();
        // Drop stale entries for the same device name under an older rotated BLE address.
        if !name.is_empty() {
            let stale: Vec<String> = self
                .found
                .iter()
                .filter(|(k, s)| {
                    *k != &id
                        && s.name == name
                        && now.duration_since(s.last_seen) > Duration::from_secs(5)
                })
                .map(|(k, _)| k.clone())
                .collect();
            for old_id in stale {
                self.found.remove(&old_id);
                self.found_order.retain(|k| k != &old_id);
                self.dirty = true;
            }
        }
        match self.found.get_mut(&id) {
            Some(s) => {
                if (!name.is_empty() && s.name != name) || (s.rssi - rssi).abs() >= 4 {
                    self.dirty = true;
                }
                if !name.is_empty() {
                    s.name = name.clone();
                }
                s.rssi = rssi;
                s.last_seen = now;
            }
            None => {
                self.found.insert(id.clone(), Seen { name: name.clone(), rssi, last_seen: now });
                self.found_order.push(id.clone());
                self.dirty = true;
            }
        }
        if !self.config.auto_connect || !self.ready() {
            return;
        }
        let name = self.found.get(&id).map(|s| s.name.clone()).unwrap_or_default();
        if let Some(i) = self.entries.iter().position(|e| e.id == id) {
            if self.entries[i].wanting() && self.entries[i].next_try <= now {
                self.start_connect(i);
            }
            return;
        }
        // Not a remembered id: maybe a remembered device under a new address (phones rotate it).
        if name.is_empty() {
            return;
        }
        let same_name: Vec<usize> = (0..self.entries.len()).filter(|&i| self.entries[i].name == name).collect();
        match same_name.as_slice() {
            [] => {}
            [i] => {
                let i = *i;
                let e = &self.entries[i];
                let own_id_seen = self.found.get(&e.id).is_some_and(|s| s.last_seen.elapsed() < SEEN_RECENTLY);
                let pivot_connecting = e.enabled && e.state == LinkState::Connecting && !own_id_seen;
                if ((e.wanting() && e.next_try <= now) || pivot_connecting) && !own_id_seen {
                    if pivot_connecting {
                        let old_id = self.entries[i].id.clone();
                        self.platform.disconnect(&old_id);
                    }
                    self.entries[i].id = id;
                    self.dirty = true;
                    self.save();
                    self.start_connect(i);
                }
            }
            several => {
                let note = format!("Several remembered controllers are named “{name}”: connect it from the scan list");
                for &i in several {
                    if self.entries[i].wanting() && self.entries[i].note.as_deref() != Some(note.as_str()) {
                        self.entries[i].note = Some(note.clone());
                        self.dirty = true;
                    }
                }
            }
        }
    }

    /// Starts or stops the platform scan: on for a user scan, or in the background while an
    /// enabled controller is missing (where connecting needs a sighting).
    fn update_scan(&mut self) {
        let now = Instant::now();
        if self.user_scan_until.is_some_and(|t| now >= t) {
            self.user_scan_until = None;
            self.dirty = true;
        }
        let background = self.config.auto_connect && self.platform.connect_needs_sighting() && self.entries.iter().any(|e| e.wanting());
        let want = self.ready() && (self.user_scan_until.is_some() || background);
        if want && !self.scan_on && now >= self.scan_retry {
            match self.platform.start_scan() {
                Ok(()) => self.scan_on = true,
                Err(e) => {
                    self.scan_retry = now + Duration::from_secs(5);
                    if self.user_scan_until.take().is_some() {
                        self.dirty = true;
                        self.emit(BluetoothEvent::Error(format!("can't scan: {e}")));
                    }
                }
            }
        } else if !want && self.scan_on {
            self.platform.stop_scan();
            self.scan_on = false;
        }
    }

    fn tick(&mut self) {
        let now = Instant::now();
        self.platform.tick();
        if self.last_adapter_check.is_none_or(|t| now.duration_since(t) >= ADAPTER_EVERY) {
            self.last_adapter_check = Some(now);
            let adapter = self.platform.adapter();
            let permission = if matches!(adapter, Adapter::Unsupported) { Permission::Unavailable("not supported in this build".into()) } else { self.platform.permission() };
            if adapter != self.adapter || permission != self.permission {
                let was_ready = self.ready();
                self.adapter = adapter;
                self.permission = permission;
                self.dirty = true;
                if was_ready && !self.ready() {
                    // The radio went off: every link is gone; the platform reports drops too.
                    self.scan_on = false;
                    self.user_scan_until = None;
                }
            }
        }
        // Timeouts and retries.
        let ready = self.ready();
        let direct = !self.platform.connect_needs_sighting();
        let timed_out: Vec<String> = self
            .entries
            .iter()
            .filter(|e| e.state == LinkState::Connecting && e.attempt.is_some_and(|t| now.duration_since(t) >= CONNECT_TIMEOUT))
            .map(|e| e.id.clone())
            .collect();
        for id in timed_out {
            self.platform.disconnect(&id);
            self.platform_event(PlatformEvent::Failed { id, error: "timed out (out of range or switched off?)".into() });
        }
        if ready && self.config.auto_connect {
            let due: Vec<usize> = (0..self.entries.len())
                .filter(|&i| {
                    let e = &self.entries[i];
                    let in_range = self.found.get(&e.id).is_some_and(|s| now.duration_since(s.last_seen) < SEEN_RECENTLY);
                    e.wanting() && e.next_try <= now && (direct || in_range)
                })
                .collect();
            for i in due {
                self.start_connect(i);
            }
        }
        // Failed / Lost entries the platform can't reach directly fall back to Waiting once their
        // retry is due and they aren't in sight.
        if !direct {
            for e in &mut self.entries {
                if matches!(e.state, LinkState::Lost | LinkState::Failed(_)) && e.enabled && e.next_try <= now && now.duration_since(e.since) > Duration::from_secs(30) {
                    if e.set(LinkState::Waiting) {
                        self.dirty = true;
                    }
                }
            }
        }
        self.update_scan();
        self.publish(false);
    }
}

#[cfg(test)]
mod tests;
