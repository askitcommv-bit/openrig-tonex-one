//! Bridge ports: Bluetooth LE MIDI devices OpenRig speaks to over GATT itself (Windows, macOS,
//! Linux without BlueZ MIDI), offered to [`OsBackend`](crate::OsBackend) as ordinary ports.
//!
//! A platform connection [`register`]s a connected device with a [`GattWriter`] and feeds every
//! notification to [`notify`]; from then on the device has one input and one output port keyed
//! `ble:<id>`, named after the device, until [`unregister`]. The controller service opens them like
//! a USB controller's.

use super::packet::{encode, Decoder};
use crate::backend::{InputConnection, InputSink, OutputPort};
use crate::framer::MidiFramer;
use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Instant;

/// Port keys of bridge devices start with this.
pub const KEY_PREFIX: &str = "ble:";

/// Wire framing used over the GATT pipe.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WireMode {
    /// Standard BLE-MIDI GATT framing (header + timestamp bytes, `03B80E5A-...` / `7772E5DB-...`).
    BleMidi,
    /// Raw MIDI / SysEx byte stream over a transparent GATT UART pipe (e.g. ToneX One+ CYBT).
    RawMidi,
}

enum RxFraming {
    BleMidi(Decoder),
    RawMidi(MidiFramer),
}

/// Writes BLE-MIDI packets to a connected device (write without response). `write` must not wait
/// for the radio (it's called from the controller service's worker for small controller messages);
/// `write_paced` waits for the OS GATT stack to accept each packet so multi-packet SysEx streams
/// cannot overrun the OS write queue.
pub trait GattWriter: Send + Sync {
    /// Queues one packet without waiting. `false` when the link is gone.
    fn write(&self, packet: &[u8]) -> bool;
    /// Queues one packet and waits for the OS GATT stack to accept it. `false` on error or drop.
    fn write_paced(&self, packet: &[u8]) -> bool {
        self.write(packet)
    }
    /// The most bytes one packet may carry (ATT MTU − 3).
    fn max_payload(&self) -> usize;
}

struct Device {
    name: String,
    writer: Arc<dyn GattWriter>,
    wire_mode: WireMode,
    decoder: Mutex<RxFraming>,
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

/// Offers device `id` as a BLE-MIDI port pair. Replaces an earlier registration of the same id
/// (its open ports then report gone).
pub fn register(id: &str, name: &str, writer: Arc<dyn GattWriter>) {
    register_with_mode(id, name, writer, WireMode::BleMidi);
}

/// Offers device `id` as a port pair with explicit GATT [`WireMode`] framing.
pub fn register_with_mode(id: &str, name: &str, writer: Arc<dyn GattWriter>, wire_mode: WireMode) {
    let decoder = match wire_mode {
        WireMode::BleMidi => RxFraming::BleMidi(Decoder::new()),
        WireMode::RawMidi => RxFraming::RawMidi(MidiFramer::new()),
    };
    let dev = Arc::new(Device {
        name: name.to_string(),
        writer,
        wire_mode,
        decoder: Mutex::new(decoder),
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
    let deliver = |m: &[u8]| {
        for (_, sink) in sinks.iter_mut() {
            sink(m);
        }
    };
    match &mut *decoder {
        RxFraming::BleMidi(d) => d.push(packet, deliver),
        RxFraming::RawMidi(f) => f.push(packet, deliver),
    }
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
        match dev.wire_mode {
            WireMode::BleMidi => {
                let ms = dev.epoch.elapsed().as_millis() as u32;
                let pkts = encode(bytes, ms, dev.writer.max_payload());
                pkts.iter().all(|p| dev.alive.load(Ordering::SeqCst) && dev.writer.write(p))
            }
            WireMode::RawMidi => {
                let max_chunk = dev.writer.max_payload().max(20);
                bytes.chunks(max_chunk).all(|chunk| dev.alive.load(Ordering::SeqCst) && dev.writer.write_paced(chunk))
            }
        }
    }
}

pub fn open_output(port_key: &str) -> Result<Box<dyn OutputPort>, String> {
    Ok(Box::new(BridgeOutput(find(port_key)?)))
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Rec {
        fast: Mutex<Vec<Vec<u8>>>,
        paced: Mutex<Vec<Vec<u8>>>,
        ok: AtomicBool,
        fail_after: Mutex<Option<usize>>,
    }
    impl Rec {
        fn new(ok: bool) -> Self {
            Self {
                fast: Mutex::new(Vec::new()),
                paced: Mutex::new(Vec::new()),
                ok: AtomicBool::new(ok),
                fail_after: Mutex::new(None),
            }
        }
    }
    impl GattWriter for Rec {
        fn write(&self, p: &[u8]) -> bool {
            self.fast.lock().unwrap().push(p.to_vec());
            self.ok.load(Ordering::SeqCst)
        }
        fn write_paced(&self, p: &[u8]) -> bool {
            let mut paced = self.paced.lock().unwrap();
            if let Some(limit) = *self.fail_after.lock().unwrap() {
                if paced.len() >= limit {
                    return false;
                }
            }
            paced.push(p.to_vec());
            self.ok.load(Ordering::SeqCst)
        }
        fn max_payload(&self) -> usize {
            20
        }
    }

    #[test]
    fn a_registered_device_is_a_port_pair_until_unregistered() {
        let w = Arc::new(Rec::new(true));
        register("TEST:BRIDGE:1", "Footswitch", w.clone());
        assert!(ports().contains(&(key("TEST:BRIDGE:1"), "Footswitch".into())));

        let got = Arc::new(Mutex::new(Vec::new()));
        let g = got.clone();
        let input = open_input(&key("TEST:BRIDGE:1"), Box::new(move |m| g.lock().unwrap().push(m.to_vec()))).unwrap();
        let mut out = open_output(&key("TEST:BRIDGE:1")).unwrap();

        notify("TEST:BRIDGE:1", &[0x80, 0x80, 0xB0, 20, 127, 0x81, 21, 0]);
        assert_eq!(*got.lock().unwrap(), vec![vec![0xB0, 20, 127], vec![0xB0, 21, 0]]);

        assert!(out.send(&[0x90, 56, 1]));
        let sent = w.fast.lock().unwrap().clone();
        assert_eq!(sent.len(), 1);
        assert_eq!(&sent[0][2..], &[0x90, 56, 1]);
        assert!(w.paced.lock().unwrap().is_empty(), "single BLE-MIDI packets use non-blocking write");

        drop(input);
        notify("TEST:BRIDGE:1", &[0x80, 0x80, 0xB0, 1, 1]);
        assert_eq!(got.lock().unwrap().len(), 2, "a closed input gets nothing");

        unregister("TEST:BRIDGE:1");
        assert!(!ports().iter().any(|(k, _)| k == &key("TEST:BRIDGE:1")));
        assert!(!out.send(&[0x90, 56, 0]), "the output reports the device gone");
        assert!(open_input(&key("TEST:BRIDGE:1"), Box::new(|_| {})).is_err());
    }

    #[test]
    fn raw_midi_bridge_reassembles_sysex_and_chunks_writes_to_mtu() {
        let w = Arc::new(Rec::new(true));
        register_with_mode("TEST:RAW:1", "ToneX One+ 0624 (Data)", w.clone(), WireMode::RawMidi);
        let k = key("TEST:RAW:1");
        assert!(ports().contains(&(k.clone(), "ToneX One+ 0624 (Data)".into())));

        let got = Arc::new(Mutex::new(Vec::new()));
        let g = got.clone();
        let _input = open_input(&k, Box::new(move |m| g.lock().unwrap().push(m.to_vec()))).unwrap();
        let mut out = open_output(&k).unwrap();

        // Split one 30-byte OpenRig SysEx across 3 BLE notifications + a second message in the last chunk.
        notify("TEST:RAW:1", &[0xF0, 0x7D, 0x4E, 0x32, 0x41, 1, 2, 3]);
        notify("TEST:RAW:1", &[4, 5, 6, 7, 8]);
        notify("TEST:RAW:1", &[9, 0xF7, 0xF0, 0x7D, 0x4E, 0x32, 0x5D, 14, 91, 0xF7]);
        assert_eq!(
            *got.lock().unwrap(),
            vec![
                vec![0xF0, 0x7D, 0x4E, 0x32, 0x41, 1, 2, 3, 4, 5, 6, 7, 8, 9, 0xF7],
                vec![0xF0, 0x7D, 0x4E, 0x32, 0x5D, 14, 91, 0xF7],
            ]
        );

        // Write a 45-byte raw SysEx with max_payload() == 20 -> 3 paced raw chunks (20 + 20 + 5), zero BLE-MIDI headers.
        let mut syx = vec![0xF0, 0x7D, 0x4E, 0x32, 0x26];
        syx.extend((0u8..39u8).map(|i| i & 0x7F));
        syx.push(0xF7);
        assert!(out.send(&syx));
        assert!(w.fast.lock().unwrap().is_empty(), "RawMidi uses paced writes");
        let sent = w.paced.lock().unwrap().clone();
        assert_eq!(sent.len(), 3);
        assert_eq!(sent[0].len(), 20);
        assert_eq!(sent[1].len(), 20);
        assert_eq!(sent[2].len(), 5);
        let flat: Vec<u8> = sent.into_iter().flatten().collect();
        assert_eq!(flat, syx);

        // If a chunk fails mid-frame, send() stops immediately and returns false.
        w.paced.lock().unwrap().clear();
        *w.fail_after.lock().unwrap() = Some(1);
        assert!(!out.send(&syx));
        assert_eq!(w.paced.lock().unwrap().len(), 1);

        unregister("TEST:RAW:1");
    }
}
