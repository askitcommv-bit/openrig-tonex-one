//! Bridge ports: Bluetooth LE MIDI devices OpenRig speaks to over GATT itself (Windows, macOS,
//! Linux without BlueZ MIDI), offered to [`OsBackend`](crate::OsBackend) as ordinary ports.
//!
//! A platform connection [`register`]s a connected device with a [`GattWriter`] and feeds every
//! notification to [`notify`]; from then on the device has one input and one output port keyed
//! `ble:<id>`, named after the device, until [`unregister`]. The controller service opens them like
//! a USB controller's.

use super::packet::{encode, Decoder};
use crate::backend::{InputConnection, InputSink, OutputPort};
use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Instant;

/// Port keys of bridge devices start with this.
pub const KEY_PREFIX: &str = "ble:";

/// Writes BLE-MIDI packets to a connected device (write without response). Must not wait for the
/// radio: it's called from the controller service's worker.
pub trait GattWriter: Send + Sync {
    /// Queues one packet. `false` when the link is gone.
    fn write(&self, packet: &[u8]) -> bool;
    /// The most bytes one packet may carry (ATT MTU − 3).
    fn max_payload(&self) -> usize;
}

struct Device {
    name: String,
    writer: Arc<dyn GattWriter>,
    decoder: Mutex<Decoder>,
    sinks: Mutex<Vec<(u64, InputSink)>>,
    alive: AtomicBool,
    epoch: Instant,
}

fn devices() -> &'static Mutex<BTreeMap<String, Arc<Device>>> {
    static D: OnceLock<Mutex<BTreeMap<String, Arc<Device>>>> = OnceLock::new();
    D.get_or_init(Default::default)
}

static NEXT_SINK: AtomicU64 = AtomicU64::new(1);

/// The port key of device `id`.
pub fn key(id: &str) -> String {
    format!("{KEY_PREFIX}{id}")
}

/// Offers device `id` as a port pair. Replaces an earlier registration of the same id (its open
/// ports then report gone).
pub fn register(id: &str, name: &str, writer: Arc<dyn GattWriter>) {
    let dev = Arc::new(Device {
        name: name.to_string(),
        writer,
        decoder: Mutex::new(Decoder::new()),
        sinks: Mutex::new(Vec::new()),
        alive: AtomicBool::new(true),
        epoch: Instant::now(),
    });
    if let Ok(mut d) = devices().lock() {
        if let Some(old) = d.insert(id.to_string(), dev) {
            old.alive.store(false, Ordering::SeqCst);
        }
    }
    crate::backend::ports_changed();
}

/// Withdraws device `id`'s ports (link dropped or closed).
pub fn unregister(id: &str) {
    let gone = devices().lock().ok().and_then(|mut d| d.remove(id));
    if let Some(dev) = gone {
        dev.alive.store(false, Ordering::SeqCst);
        if let Ok(mut s) = dev.sinks.lock() {
            s.clear();
        }
        crate::backend::ports_changed();
    }
}

/// One notification from device `id` (on the platform's callback thread).
pub fn notify(id: &str, packet: &[u8]) {
    let Some(dev) = devices().lock().ok().and_then(|d| d.get(id).cloned()) else { return };
    let (Ok(mut decoder), Ok(mut sinks)) = (dev.decoder.lock(), dev.sinks.lock()) else { return };
    decoder.push(packet, |m| {
        for (_, sink) in sinks.iter_mut() {
            sink(m);
        }
    });
}

/// `(key, name)` of every bridge port (each device has one input and one output, same key).
pub fn ports() -> Vec<(String, String)> {
    devices().lock().map(|d| d.iter().map(|(id, dev)| (key(id), dev.name.clone())).collect()).unwrap_or_default()
}

fn find(port_key: &str) -> Result<Arc<Device>, String> {
    let id = port_key.strip_prefix(KEY_PREFIX).ok_or_else(|| format!("not a Bluetooth port: {port_key}"))?;
    devices().lock().ok().and_then(|d| d.get(id).cloned()).ok_or_else(|| "the Bluetooth device is gone".to_string())
}

struct BridgeInput {
    dev: Arc<Device>,
    token: u64,
}

impl Drop for BridgeInput {
    fn drop(&mut self) {
        if let Ok(mut s) = self.dev.sinks.lock() {
            s.retain(|(t, _)| *t != self.token);
        }
    }
}

pub fn open_input(port_key: &str, sink: InputSink) -> Result<InputConnection, String> {
    let dev = find(port_key)?;
    let token = NEXT_SINK.fetch_add(1, Ordering::Relaxed);
    dev.sinks.lock().map_err(|_| "poisoned".to_string())?.push((token, sink));
    Ok(Box::new(BridgeInput { dev, token }))
}

struct BridgeOutput(Arc<Device>);

impl OutputPort for BridgeOutput {
    fn send(&mut self, bytes: &[u8]) -> bool {
        let dev = &self.0;
        if !dev.alive.load(Ordering::SeqCst) {
            return false;
        }
        let ms = dev.epoch.elapsed().as_millis() as u32;
        encode(bytes, ms, dev.writer.max_payload()).iter().all(|p| dev.writer.write(p))
    }
}

pub fn open_output(port_key: &str) -> Result<Box<dyn OutputPort>, String> {
    Ok(Box::new(BridgeOutput(find(port_key)?)))
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Rec(Mutex<Vec<Vec<u8>>>, AtomicBool);
    impl GattWriter for Rec {
        fn write(&self, p: &[u8]) -> bool {
            self.0.lock().unwrap().push(p.to_vec());
            self.1.load(Ordering::SeqCst)
        }
        fn max_payload(&self) -> usize {
            20
        }
    }

    #[test]
    fn a_registered_device_is_a_port_pair_until_unregistered() {
        let w = Arc::new(Rec(Mutex::new(Vec::new()), AtomicBool::new(true)));
        register("TEST:BRIDGE:1", "Footswitch", w.clone());
        assert!(ports().contains(&(key("TEST:BRIDGE:1"), "Footswitch".into())));

        let got = Arc::new(Mutex::new(Vec::new()));
        let g = got.clone();
        let input = open_input(&key("TEST:BRIDGE:1"), Box::new(move |m| g.lock().unwrap().push(m.to_vec()))).unwrap();
        let mut out = open_output(&key("TEST:BRIDGE:1")).unwrap();

        notify("TEST:BRIDGE:1", &[0x80, 0x80, 0xB0, 20, 127, 0x81, 21, 0]);
        assert_eq!(*got.lock().unwrap(), vec![vec![0xB0, 20, 127], vec![0xB0, 21, 0]]);

        assert!(out.send(&[0x90, 56, 1]));
        let sent = w.0.lock().unwrap().clone();
        assert_eq!(sent.len(), 1);
        assert_eq!(&sent[0][2..], &[0x90, 56, 1]);

        drop(input);
        notify("TEST:BRIDGE:1", &[0x80, 0x80, 0xB0, 1, 1]);
        assert_eq!(got.lock().unwrap().len(), 2, "a closed input gets nothing");

        unregister("TEST:BRIDGE:1");
        assert!(!ports().iter().any(|(k, _)| k == &key("TEST:BRIDGE:1")));
        assert!(!out.send(&[0x90, 56, 0]), "the output reports the device gone");
        assert!(open_input(&key("TEST:BRIDGE:1"), Box::new(|_| {})).is_err());
    }
}
