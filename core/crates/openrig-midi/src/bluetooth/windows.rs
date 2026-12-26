//! Windows 10 / 11: Bluetooth LE MIDI through WinRT, bridged ([`Route::Bridge`]).
//!
//! WinMM (midir) never lists BLE MIDI devices, and Windows' own BLE MIDI driver (WinRT
//! `Windows.Devices.Midi`) needs the device paired in Settings and is known to drop and reconnect
//! slowly. So OpenRig does it itself:
//!
//! - **Scan:** a `BluetoothLEAdvertisementWatcher` (active, for names). No WinRT filter: the name
//!   arrives in the scan response, which doesn't repeat the service UUID, so the two are joined
//!   by address here.
//! - **Connect** (its own thread per attempt): `BluetoothLEDevice` from the address → GATT session
//!   (kept alive) → the MIDI service and I/O characteristic (cached first, then uncached) →
//!   notifications on. A device that insists on encryption is paired on the spot ("just works"
//!   confirmation, no PIN). With `low_latency`, Windows 11 is asked for its throughput-optimised
//!   connection parameters (7.5–15 ms interval instead of the default ~30 ms).
//! - **Ports:** the device is [`bridge::register`]ed; notifications go to [`bridge::notify`] on
//!   WinRT's thread pool; writes are "write without response" and never waited on.
//! - **Drop:** a `ConnectionStatusChanged` to disconnected withdraws the ports and closes the
//!   link (closing runs on its own thread; WinRT calls can stall on a dying link).
//!
//! Set `OPENRIG_BT_DEBUG=1` to print each connect step's timing and the connection interval.

use super::bridge::{self, GattWriter, WireMode};
use super::platform::{Platform, PlatformEvent, PlatformTx};
use super::{Adapter, RawGattProfile, Route};
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use windows::core::{GUID, HSTRING};
use windows::Devices::Bluetooth::Advertisement::{
    BluetoothLEAdvertisementReceivedEventArgs, BluetoothLEAdvertisementWatcher, BluetoothLEAdvertisementWatcherStoppedEventArgs, BluetoothLEScanningMode,
};
use windows::Devices::Bluetooth::GenericAttributeProfile::{
    GattCharacteristic, GattClientCharacteristicConfigurationDescriptorValue, GattCommunicationStatus, GattSession, GattValueChangedEventArgs, GattWriteOption,
};
use windows::Devices::Bluetooth::{
    BluetoothAdapter, BluetoothAddressType, BluetoothCacheMode, BluetoothConnectionStatus, BluetoothError, BluetoothLEDevice,
    BluetoothLEPreferredConnectionParameters, BluetoothLEPreferredConnectionParametersRequest,
};
use windows::Devices::Enumeration::{DeviceInformationCustomPairing, DevicePairingKinds, DevicePairingRequestedEventArgs, DevicePairingResultStatus};
use windows::Devices::Radios::{Radio, RadioAccessStatus, RadioState};
use windows::Foundation::{AsyncOperationCompletedHandler, EventRegistrationToken, TypedEventHandler};
use windows::Storage::Streams::{DataReader, DataWriter, IBuffer};

const MIDI_SERVICE: GUID = GUID::from_u128(0x03B80E5A_EDE8_4B33_A751_6CE34EC4C700);
const MIDI_IO: GUID = GUID::from_u128(0x7772E5DB_3868_4112_A1A9_F2669D106BF3);
const GAP_SERVICE: GUID = GUID::from_u128(0x00001800_0000_1000_8000_00805F9B34FB);
const GAP_DEVICE_NAME: GUID = GUID::from_u128(0x00002A00_0000_1000_8000_00805F9B34FB);

fn matching_raw_profile<'a>(profiles: &'a [RawGattProfile], name: &str) -> Option<&'a RawGattProfile> {
    profiles
        .iter()
        .find(|p| !p.adv_name_contains.is_empty() && name.contains(p.adv_name_contains.as_str()))
}

fn debug() -> bool {
    static D: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *D.get_or_init(|| std::env::var_os("OPENRIG_BT_DEBUG").is_some_and(|v| v != "0"))
}

macro_rules! dbg_bt {
    ($($t:tt)*) => { if debug() { eprintln!("[openrig-bluetooth] {}", format!($($t)*)); } };
}

/// `AA:BB:CC:DD:EE:FF` for a 48-bit address.
fn fmt_addr(a: u64) -> String {
    let b = a.to_be_bytes();
    format!("{:02X}:{:02X}:{:02X}:{:02X}:{:02X}:{:02X}", b[2], b[3], b[4], b[5], b[6], b[7])
}

fn parse_addr(id: &str) -> Option<u64> {
    let hex: String = id.chars().filter(|c| c.is_ascii_hexdigit()).collect();
    (hex.len() == 12).then(|| u64::from_str_radix(&hex, 16).ok()).flatten()
}

fn bytes_of(buf: &IBuffer) -> windows::core::Result<Vec<u8>> {
    let reader = DataReader::FromBuffer(buf)?;
    let mut v = vec![0u8; reader.UnconsumedBufferLength()? as usize];
    reader.ReadBytes(&mut v)?;
    Ok(v)
}

/// What advertisements told us about one address (name and service come in separate packets).
#[derive(Default)]
struct Heard {
    name: String,
    midi: bool,
    raw_profile: Option<RawGattProfile>,
    random: Option<bool>,
}

/// One connect attempt / connection, shared with its thread and its event handlers.
struct Slot {
    cancelled: AtomicBool,
    conn: Mutex<Option<Conn>>,
}

/// An open connection's WinRT objects.
struct Conn {
    device: BluetoothLEDevice,
    session: Option<GattSession>,
    ch: GattCharacteristic,
    value_token: EventRegistrationToken,
    status_token: EventRegistrationToken,
    pdu_token: Option<EventRegistrationToken>,
    params: Option<BluetoothLEPreferredConnectionParametersRequest>,
    alive: Arc<AtomicBool>,
}

impl Conn {
    /// Releases everything (may stall on a dying link: call on a close thread).
    fn close(self) {
        self.alive.store(false, Ordering::SeqCst);
        let _ = self.ch.RemoveValueChanged(self.value_token);
        let _ = self.device.RemoveConnectionStatusChanged(self.status_token);
        if let (Some(s), Some(t)) = (&self.session, self.pdu_token) {
            let _ = s.RemoveMaxPduSizeChanged(t);
        }
        if let Some(p) = self.params {
            let _ = p.Close();
        }
        if let Some(s) = self.session {
            let _ = s.SetMaintainConnection(false);
            let _ = s.Close();
        }
        let _ = self.device.Close();
    }
}

fn close_detached(conn: Conn) {
    let _ = std::thread::Builder::new().name("openrig-bluetooth-close".into()).spawn(move || conn.close());
}

struct Writer {
    ch: GattCharacteristic,
    payload: Arc<AtomicUsize>,
    alive: Arc<AtomicBool>,
}

impl GattWriter for Writer {
    fn write(&self, packet: &[u8]) -> bool {
        if !self.alive.load(Ordering::SeqCst) {
            return false;
        }
        let r = (|| -> windows::core::Result<()> {
            let w = DataWriter::new()?;
            w.WriteBytes(packet)?;
            let buf = w.DetachBuffer()?;
            // Queued in order by the GATT stack; never waited on for single controller packets.
            let _op = self.ch.WriteValueWithOptionAsync(&buf, GattWriteOption::WriteWithoutResponse)?;
            Ok(())
        })();
        r.is_ok()
    }

    fn write_paced(&self, packet: &[u8]) -> bool {
        if !self.alive.load(Ordering::SeqCst) {
            return false;
        }
        let r = (|| -> windows::core::Result<GattCommunicationStatus> {
            let w = DataWriter::new()?;
            w.WriteBytes(packet)?;
            let buf = w.DetachBuffer()?;
            let op = self.ch.WriteValueWithOptionAsync(&buf, GattWriteOption::WriteWithoutResponse)?;
            let (tx, rx) = std::sync::mpsc::sync_channel(1);
            op.SetCompleted(&AsyncOperationCompletedHandler::new(move |info, _| {
                let res = info.as_ref().ok_or_else(windows::core::Error::empty).and_then(|o| o.GetResults());
                let _ = tx.try_send(res);
                Ok(())
            }))?;
            match rx.recv_timeout(Duration::from_secs(3)) {
                Ok(res) => res,
                Err(_) => {
                    let _ = op.Cancel();
                    Ok(GattCommunicationStatus::Unreachable)
                }
            }
        })();
        matches!(r, Ok(GattCommunicationStatus::Success))
    }

    fn max_payload(&self) -> usize {
        self.payload.load(Ordering::Relaxed)
    }
}

pub(crate) struct WinRt {
    tx: PlatformTx,
    raw_profiles: Arc<[RawGattProfile]>,
    adapter: Option<BluetoothAdapter>,
    radio: Option<Radio>,
    next_adapter_lookup: Instant,
    watcher: Option<BluetoothLEAdvertisementWatcher>,
    stopping: Arc<AtomicBool>,
    heard: Arc<Mutex<HashMap<u64, Heard>>>,
    slots: HashMap<String, Arc<Slot>>,
}

impl WinRt {
    pub fn new(tx: PlatformTx, raw_profiles: Vec<RawGattProfile>) -> Self {
        WinRt {
            tx,
            raw_profiles: raw_profiles.into(),
            adapter: None,
            radio: None,
            next_adapter_lookup: Instant::now(),
            watcher: None,
            stopping: Arc::new(AtomicBool::new(false)),
            heard: Default::default(),
            slots: HashMap::new(),
        }
    }

    fn lookup_adapter(&mut self) {
        if self.adapter.is_some() || Instant::now() < self.next_adapter_lookup {
            return;
        }
        self.next_adapter_lookup = Instant::now() + Duration::from_secs(5);
        let Ok(a) = BluetoothAdapter::GetDefaultAsync().and_then(|op| op.get()) else { return };
        let le = a.IsLowEnergySupported().unwrap_or(false) && a.IsCentralRoleSupported().unwrap_or(false);
        if !le {
            return;
        }
        self.radio = a.GetRadioAsync().and_then(|op| op.get()).ok();
        self.adapter = Some(a);
    }

    fn cancel(&mut self, id: &str) {
        if let Some(slot) = self.slots.remove(id) {
            slot.cancelled.store(true, Ordering::SeqCst);
            let conn = slot.conn.lock().ok().and_then(|mut c| c.take());
            if let Some(conn) = conn {
                conn.alive.store(false, Ordering::SeqCst);
                bridge::unregister(id);
                close_detached(conn);
            }
        }
    }
}

impl Platform for WinRt {
    fn adapter(&mut self) -> Adapter {
        self.lookup_adapter();
        if self.adapter.is_none() {
            return Adapter::Missing;
        }
        match self.radio.as_ref().map(|r| r.State()) {
            Some(Ok(RadioState::On)) => Adapter::On,
            Some(Ok(_)) => Adapter::Off,
            // No radio object (some drivers): assume it works; scanning will say otherwise.
            _ => Adapter::On,
        }
    }

    fn turn_on(&mut self) -> Result<(), String> {
        let radio = self.radio.clone().ok_or("no Bluetooth radio")?;
        let access = Radio::RequestAccessAsync().and_then(|op| op.get()).map_err(|e| e.message().to_string())?;
        if access != RadioAccessStatus::Allowed {
            return Err("Windows doesn't let apps switch the radio (Settings › Privacy › Radios)".into());
        }
        match radio.SetStateAsync(RadioState::On).and_then(|op| op.get()) {
            Ok(RadioAccessStatus::Allowed) => Ok(()),
            Ok(_) => Err("Windows refused (airplane mode?)".into()),
            Err(e) => Err(e.message().to_string()),
        }
    }

    fn start_scan(&mut self) -> Result<(), String> {
        if self.watcher.is_some() {
            return Ok(());
        }
        let err = |e: windows::core::Error| e.message().to_string();
        let w = BluetoothLEAdvertisementWatcher::new().map_err(err)?;
        w.SetScanningMode(BluetoothLEScanningMode::Active).map_err(err)?;
        let heard = self.heard.clone();
        let tx = self.tx.clone();
        let profiles = self.raw_profiles.clone();
        w.Received(&TypedEventHandler::new(move |_, args: &Option<BluetoothLEAdvertisementReceivedEventArgs>| {
            let Some(args) = args.as_ref() else { return Ok(()) };
            let addr = args.BluetoothAddress()?;
            let ad = args.Advertisement()?;
            let midi = ad.ServiceUuids().map(|u| u.into_iter().any(|g| g == MIDI_SERVICE)).unwrap_or(false);
            let name = ad.LocalName().map(|n| n.to_string()).unwrap_or_default();
            let random = args.BluetoothAddressType().ok().map(|t| t == BluetoothAddressType::Random);
            let rssi = args.RawSignalStrengthInDBm().unwrap_or(0);
            let report = {
                let Ok(mut h) = heard.lock() else { return Ok(()) };
                let e = h.entry(addr).or_default();
                let has_name = !name.is_empty();
                if has_name {
                    e.name = name;
                    e.raw_profile = matching_raw_profile(&profiles, &e.name).cloned();
                }
                e.midi |= midi;
                if random.is_some() {
                    e.random = random;
                }
                (e.midi || (e.raw_profile.is_some() && has_name)).then(|| e.name.clone())
            };
            if let Some(name) = report {
                tx(PlatformEvent::Seen { id: fmt_addr(addr), name, rssi });
            }
            Ok(())
        }))
        .map_err(err)?;
        let tx = self.tx.clone();
        let stopping = self.stopping.clone();
        w.Stopped(&TypedEventHandler::new(move |_, args: &Option<BluetoothLEAdvertisementWatcherStoppedEventArgs>| {
            if stopping.load(Ordering::SeqCst) {
                return Ok(());
            }
            let why = match args.as_ref().and_then(|a| a.Error().ok()) {
                Some(BluetoothError::RadioNotAvailable) => "Bluetooth is off".to_string(),
                Some(BluetoothError::DisabledByPolicy) | Some(BluetoothError::DisabledByUser) => "Bluetooth is disabled".to_string(),
                Some(BluetoothError::Success) | None => "stopped".to_string(),
                Some(e) => format!("Bluetooth error {}", e.0),
            };
            tx(PlatformEvent::ScanStopped(Some(why)));
            Ok(())
        }))
        .map_err(err)?;
        self.stopping.store(false, Ordering::SeqCst);
        w.Start().map_err(err)?;
        self.watcher = Some(w);
        Ok(())
    }

    fn stop_scan(&mut self) {
        if let Some(w) = self.watcher.take() {
            self.stopping.store(true, Ordering::SeqCst);
            let _ = w.Stop();
        }
    }

    fn connect(&mut self, id: &str, name: &str, low_latency: bool) {
        self.cancel(id);
        let Some(addr) = parse_addr(id) else {
            (self.tx)(PlatformEvent::Failed { id: id.into(), error: "not a Bluetooth address".into() });
            return;
        };
        let (random, heard_raw) = self
            .heard
            .lock()
            .ok()
            .and_then(|h| h.get(&addr).map(|e| (e.random, e.raw_profile.clone())))
            .unwrap_or((None, None));
        let raw_profile = heard_raw.or_else(|| matching_raw_profile(&self.raw_profiles, name).cloned());
        let slot = Arc::new(Slot { cancelled: AtomicBool::new(false), conn: Mutex::new(None) });
        self.slots.insert(id.to_string(), slot.clone());
        let (id_t, name, tx, heard) = (id.to_string(), name.to_string(), self.tx.clone(), self.heard.clone());
        let spawned = std::thread::Builder::new().name("openrig-bluetooth-connect".into()).spawn(move || {
            let id = id_t;
            let t0 = Instant::now();
            match open(&id, addr, random, raw_profile.as_ref(), low_latency, &slot, &tx, &heard) {
                Ok((conn, writer, wire_mode, dev_name)) => {
                    let name = if dev_name.is_empty() || (dev_name.starts_with("Bluetooth ") && !name.is_empty()) {
                        name
                    } else {
                        dev_name
                    };
                    let mut guard = slot.conn.lock().unwrap_or_else(|e| e.into_inner());
                    if slot.cancelled.load(Ordering::SeqCst) {
                        drop(guard);
                        conn.close();
                        return;
                    }
                    *guard = Some(conn);
                    drop(guard);
                    bridge::register_with_mode(&id, &name, Arc::new(writer), wire_mode);
                    dbg_bt!("{id}: connected ({wire_mode:?}) as \"{name}\" in {} ms", t0.elapsed().as_millis());
                    tx(PlatformEvent::Connected { id: id.clone(), name, route: Route::Bridge, ports: vec![bridge::key(&id)] });
                }
                Err(error) => {
                    dbg_bt!("{id}: failed after {} ms: {error}", t0.elapsed().as_millis());
                    if !slot.cancelled.load(Ordering::SeqCst) {
                        tx(PlatformEvent::Failed { id, error });
                    }
                }
            }
        });
        if spawned.is_err() {
            (self.tx)(PlatformEvent::Failed { id: id.to_string(), error: "can't start a thread".into() });
        }
    }

    fn disconnect(&mut self, id: &str) {
        self.cancel(id);
        if let Some(addr) = parse_addr(id) {
            if let Ok(mut h) = self.heard.lock() {
                h.remove(&addr);
            }
        }
    }

    fn shutdown(&mut self) {
        self.stop_scan();
        let ids: Vec<String> = self.slots.keys().cloned().collect();
        for id in ids {
            self.cancel(&id);
        }
    }
}

fn status_err(what: &str, s: GattCommunicationStatus) -> String {
    match s {
        GattCommunicationStatus::Unreachable => "out of range or switched off".to_string(),
        GattCommunicationStatus::AccessDenied => format!("{what}: access denied"),
        GattCommunicationStatus::ProtocolError => format!("{what}: refused by the device (needs pairing?)"),
        _ => format!("{what}: error {}", s.0),
    }
}

/// Pairs `device` with "just works" confirmation (no PIN), for devices whose MIDI characteristic
/// needs an encrypted link.
fn pair(device: &BluetoothLEDevice) -> Result<(), String> {
    let e = |e: windows::core::Error| e.message().to_string();
    let pairing = device.DeviceInformation().and_then(|d| d.Pairing()).map_err(e)?;
    if pairing.IsPaired().unwrap_or(false) {
        return Ok(());
    }
    let custom: DeviceInformationCustomPairing = pairing.Custom().map_err(e)?;
    let token = custom
        .PairingRequested(&TypedEventHandler::new(|_, args: &Option<DevicePairingRequestedEventArgs>| {
            if let Some(a) = args.as_ref() {
                a.Accept()?;
            }
            Ok(())
        }))
        .map_err(e)?;
    let result = custom.PairAsync(DevicePairingKinds::ConfirmOnly).and_then(|op| op.get());
    let _ = custom.RemovePairingRequested(token);
    match result.and_then(|r| r.Status()).map_err(e)? {
        DevicePairingResultStatus::Paired | DevicePairingResultStatus::AlreadyPaired => Ok(()),
        s => Err(format!("pairing failed ({})", s.0)),
    }
}

fn find_gatt_chars(
    device: &BluetoothLEDevice,
    raw_profile: Option<&RawGattProfile>,
    mode: BluetoothCacheMode,
) -> Result<Option<(GattCharacteristic, GattCharacteristic, WireMode)>, (String, bool)> {
    let e = |e: windows::core::Error| (e.message().to_string(), false);
    // Strict protocol match: never fall back to a raw GATT profile unless the device matched it.
    let svc_uuid = match raw_profile {
        Some(p) => GUID::from_u128(p.service_uuid),
        None => MIDI_SERVICE,
    };
    let r = device.GetGattServicesForUuidWithCacheModeAsync(svc_uuid, mode).and_then(|op| op.get()).map_err(e)?;
    let status = r.Status().map_err(e)?;
    if status != GattCommunicationStatus::Success {
        let unreachable = status == GattCommunicationStatus::Unreachable;
        return Err((status_err("services", status), unreachable));
    }
    let Some(service) = r.Services().ok().and_then(|s| s.into_iter().next()) else {
        let msg = if raw_profile.is_some() { "it has no matching raw BLE service" } else { "it has no MIDI service" };
        return Err((msg.into(), false));
    };
    let Some(profile) = raw_profile else {
        let c = service.GetCharacteristicsForUuidWithCacheModeAsync(MIDI_IO, mode).and_then(|op| op.get()).map_err(e)?;
        match c.Status().map_err(e)? {
            GattCommunicationStatus::Success => {}
            s => return Err((status_err("characteristics", s), s == GattCommunicationStatus::Unreachable)),
        }
        if let Some(ch) = c.Characteristics().ok().and_then(|v| v.into_iter().next()) {
            return Ok(Some((ch.clone(), ch, WireMode::BleMidi)));
        }
        return Err(("it has no MIDI I/O characteristic".into(), false));
    };
    let cw = service
        .GetCharacteristicsForUuidWithCacheModeAsync(GUID::from_u128(profile.write_uuid), mode)
        .and_then(|op| op.get())
        .map_err(e)?;
    match cw.Status().map_err(e)? {
        GattCommunicationStatus::Success => {}
        s => return Err((status_err("write characteristic", s), s == GattCommunicationStatus::Unreachable)),
    }
    let cn = service
        .GetCharacteristicsForUuidWithCacheModeAsync(GUID::from_u128(profile.notify_uuid), mode)
        .and_then(|op| op.get())
        .map_err(e)?;
    match cn.Status().map_err(e)? {
        GattCommunicationStatus::Success => {}
        s => return Err((status_err("notify characteristic", s), s == GattCommunicationStatus::Unreachable)),
    }
    if let (Some(w), Some(n)) = (
        cw.Characteristics().ok().and_then(|v| v.into_iter().next()),
        cn.Characteristics().ok().and_then(|v| v.into_iter().next()),
    ) {
        return Ok(Some((w, n, WireMode::RawMidi)));
    }
    Err(("it has no raw BLE write/notify characteristics".into(), false))
}

/// Reads the live GAP Device Name (`0x1800` / `0x2A00`) bypassing Windows' BLE name cache.
fn read_gap_device_name(device: &BluetoothLEDevice) -> Option<String> {
    let svcs = device
        .GetGattServicesForUuidWithCacheModeAsync(GAP_SERVICE, BluetoothCacheMode::Uncached)
        .and_then(|op| op.get())
        .ok()?;
    if svcs.Status().ok()? != GattCommunicationStatus::Success {
        return None;
    }
    let svc = svcs.Services().ok()?.into_iter().next()?;
    let chars = svc
        .GetCharacteristicsForUuidWithCacheModeAsync(GAP_DEVICE_NAME, BluetoothCacheMode::Uncached)
        .and_then(|op| op.get())
        .ok()?;
    if chars.Status().ok()? != GattCommunicationStatus::Success {
        return None;
    }
    let ch = chars.Characteristics().ok()?.into_iter().next()?;
    let res = ch
        .ReadValueWithCacheModeAsync(BluetoothCacheMode::Uncached)
        .and_then(|op| op.get())
        .ok()?;
    if res.Status().ok()? != GattCommunicationStatus::Success {
        return None;
    }
    let bytes = bytes_of(&res.Value().ok()?).ok()?;
    let name = String::from_utf8_lossy(&bytes).trim_end_matches('\0').trim().to_string();
    (!name.is_empty()).then_some(name)
}

/// Connects and subscribes. Blocks (its own thread).
#[allow(clippy::too_many_arguments)]
fn open(
    id: &str,
    addr: u64,
    random: Option<bool>,
    raw_profile: Option<&RawGattProfile>,
    low_latency: bool,
    slot: &Arc<Slot>,
    tx: &PlatformTx,
    heard: &Arc<Mutex<HashMap<u64, Heard>>>,
) -> Result<(Conn, Writer, WireMode, String), String> {
    let e = |e: windows::core::Error| e.message().to_string();
    let t0 = Instant::now();
    let device = match random {
        Some(r) => BluetoothLEDevice::FromBluetoothAddressWithBluetoothAddressTypeAsync(addr, if r { BluetoothAddressType::Random } else { BluetoothAddressType::Public }),
        None => BluetoothLEDevice::FromBluetoothAddressAsync(addr),
    }
    .and_then(|op| op.get())
    .map_err(|_| "Windows doesn't know this device (scan for it first)".to_string())?;
    dbg_bt!("{id}: device object {} ms", t0.elapsed().as_millis());

    // Keeps the link up while it's in use, and gives the MTU.
    let session = device.BluetoothDeviceId().and_then(|d| GattSession::FromDeviceIdAsync(&d)).and_then(|op| op.get()).ok();
    if let Some(s) = &session {
        let _ = s.SetMaintainConnection(true);
    }
    let params = if low_latency {
        BluetoothLEPreferredConnectionParameters::ThroughputOptimized().and_then(|p| device.RequestPreferredConnectionParameters(&p)).ok()
    } else {
        None
    };

    let mut paired = false;
    let (write_ch, notify_ch, wire_mode, verified_gap_name) = loop {
        let mut last = String::new();
        let mut found = None;
        for mode in [BluetoothCacheMode::Cached, BluetoothCacheMode::Uncached] {
            if slot.cancelled.load(Ordering::SeqCst) {
                return Err("cancelled".into());
            }
            match find_gatt_chars(&device, raw_profile, mode) {
                Ok(Some(triple)) => {
                    dbg_bt!("{id}: {:?} GATT ready ({mode:?}) {} ms", triple.2, t0.elapsed().as_millis());
                    found = Some(triple);
                    break;
                }
                Ok(None) => {
                    last = "no supported MIDI or raw BLE GATT service".into();
                }
                Err((msg, unreachable)) => {
                    last = msg;
                    if unreachable {
                        break; // uncached would only wait again
                    }
                }
            }
        }
        let Some((write_ch, notify_ch, wire_mode)) = found else { return Err(last) };

        let verified_gap_name = if let Some(profile) = raw_profile.filter(|_| wire_mode == WireMode::RawMidi) {
            let gap_name = read_gap_device_name(&device);
            dbg_bt!("{id}: RawMidi uncached GAP 0x2A00 name={gap_name:?}");
            match gap_name {
                Some(name)
                    if !profile.gap_name_contains.is_empty()
                        && name.contains(profile.gap_name_contains.as_str()) =>
                {
                    Some(name)
                }
                other => {
                    if let Some(p) = &params {
                        let _ = p.Close();
                    }
                    if let Some(s) = &session {
                        let _ = s.SetMaintainConnection(false);
                        let _ = s.Close();
                    }
                    let _ = device.Close();
                    let msg = if other.is_some() {
                        profile.incompatible_fw_error.clone()
                    } else {
                        "could not verify Bluetooth device name (try again)".into()
                    };
                    return Err(msg);
                }
            }
        } else {
            None
        };

        // Notifications on (pair once if the device wants an encrypted link).
        let status = notify_ch
            .WriteClientCharacteristicConfigurationDescriptorAsync(GattClientCharacteristicConfigurationDescriptorValue::Notify)
            .and_then(|op| op.get())
            .map_err(e)?;
        match status {
            GattCommunicationStatus::Success => break (write_ch, notify_ch, wire_mode, verified_gap_name),
            GattCommunicationStatus::ProtocolError | GattCommunicationStatus::AccessDenied if !paired => {
                dbg_bt!("{id}: needs pairing");
                pair(&device)?;
                paired = true;
            }
            s => return Err(status_err("notifications", s)),
        }
    };
    dbg_bt!("{id}: notifications on {} ms", t0.elapsed().as_millis());

    let id_owned = id.to_string();
    let value_token = notify_ch
        .ValueChanged(&TypedEventHandler::new(move |_, args: &Option<GattValueChangedEventArgs>| {
            if let Some(a) = args.as_ref() {
                if let Ok(bytes) = a.CharacteristicValue().and_then(|b| bytes_of(&b)) {
                    bridge::notify(&id_owned, &bytes);
                }
            }
            Ok(())
        }))
        .map_err(e)?;

    let payload = Arc::new(AtomicUsize::new(session.as_ref().and_then(|s| s.MaxPduSize().ok()).map_or(20, |p| (p as usize).saturating_sub(3).max(20))));
    let pdu_token = session.as_ref().and_then(|s| {
        let p = payload.clone();
        s.MaxPduSizeChanged(&TypedEventHandler::new(move |s: &Option<GattSession>, _| {
            if let Some(n) = s.as_ref().and_then(|s| s.MaxPduSize().ok()) {
                p.store((n as usize).saturating_sub(3).max(20), Ordering::Relaxed);
            }
            Ok(())
        }))
        .ok()
    });

    let alive = Arc::new(AtomicBool::new(true));
    let (id_s, tx_s, slot_w, alive_s, heard_s) = (id.to_string(), tx.clone(), Arc::downgrade(slot), alive.clone(), heard.clone());
    let status_token = device
        .ConnectionStatusChanged(&TypedEventHandler::new(move |d: &Option<BluetoothLEDevice>, _| {
            let down = d.as_ref().and_then(|d| d.ConnectionStatus().ok()) == Some(BluetoothConnectionStatus::Disconnected);
            if down && alive_s.swap(false, Ordering::SeqCst) {
                if let Ok(mut h) = heard_s.lock() {
                    h.remove(&addr);
                }
                bridge::unregister(&id_s);
                if let Some(conn) = slot_w.upgrade().and_then(|s| s.conn.lock().ok().and_then(|mut c| c.take())) {
                    close_detached(conn);
                }
                dbg_bt!("{id_s}: link dropped");
                tx_s(PlatformEvent::Dropped { id: id_s.clone(), why: "link dropped".into() });
            }
            Ok(())
        }))
        .map_err(e)?;

    if debug() {
        if let Ok(p) = device.GetConnectionParameters() {
            dbg_bt!(
                "{id}: connection interval {:.2} ms, latency {}, payload {} B, preferred-params request {}",
                p.ConnectionInterval().unwrap_or(0) as f64 * 1.25,
                p.ConnectionLatency().unwrap_or(0),
                payload.load(Ordering::Relaxed),
                if params.is_some() { "made" } else { "not available" }
            );
        }
    }
    let name = verified_gap_name
        .unwrap_or_else(|| device.Name().map(|n: HSTRING| n.to_string()).unwrap_or_default());
    let writer = Writer { ch: write_ch, payload, alive: alive.clone() };
    Ok((Conn { device, session, ch: notify_ch, value_token, status_token, pdu_token, params, alive }, writer, wire_mode, name))
}

#[cfg(test)]
mod tests {
    use super::{matching_raw_profile, RawGattProfile};

    #[test]
    fn raw_profile_matches_case_sensitive_adv_name_only() {
        let profiles = [RawGattProfile {
            service_uuid: 1,
            write_uuid: 2,
            notify_uuid: 3,
            adv_name_contains: "OpenRig Bridge".into(),
            gap_name_contains: "OpenRig Bridge".into(),
            incompatible_fw_error: "stock firmware detected".into(),
        }];
        assert!(matching_raw_profile(&profiles, "OpenRig Bridge 0624 (Data)").is_some());
        assert!(matching_raw_profile(&profiles, "OpenRig Bridge").is_some());
        assert!(matching_raw_profile(&profiles, "OPENRIG BRIDGE 0624 (Data)").is_none());
        assert!(matching_raw_profile(&profiles, "M-VAVE Chocolate").is_none());
        assert!(matching_raw_profile(&profiles, "").is_none());
    }
}
