//! Bluetooth LE MIDI controllers (core's `openrig_midi::bluetooth`), started on first use.
//!
//! On a computer, Bluetooth starts only when it can matter: at launch if controllers are
//! remembered, else when the user opens the Bluetooth section of the MIDI menu, so someone with a
//! USB controller alone never wakes the radio stack. On Android it starts at launch (that is how
//! the phone or tablet reaches its controllers). A connected controller becomes an ordinary port
//! of the MIDI service, opened like a USB one; its map is its own (profile = its name).
//!
//! Every call only queues a command on core's worker: nothing here blocks the UI thread.

use openrig_midi::bluetooth::{Bluetooth, BluetoothConfig, BluetoothEvent, Link};
use openrig_midi::Waker;
use std::collections::HashSet;
use std::path::{Path, PathBuf};

const STORE_FILE: &str = "bluetooth-controllers.json";

pub fn store_path(data_dir: &Path) -> PathBuf {
    data_dir.join("midi").join(STORE_FILE)
}

/// Whether the store names at least one remembered controller (a cheap look at a small file).
pub fn remembers_any(store: &Path) -> bool {
    std::fs::read_to_string(store)
        .ok()
        .and_then(|t| serde_json::from_str::<serde_json::Value>(&t).ok())
        .and_then(|v| v.get("controllers").and_then(|c| c.as_array().map(|a| !a.is_empty())))
        .unwrap_or(false)
}

/// The words for something Bluetooth reports, for the app's notice line (`None`: nothing to say).
/// `Failed` repeats while a controller keeps failing, so it is said once until it connects.
pub fn notice(ev: &BluetoothEvent, failed_before: &mut HashSet<String>) -> Option<String> {
    match ev {
        BluetoothEvent::Changed => None,
        BluetoothEvent::Connected { id, .. } => {
            failed_before.remove(id);
            None
        }
        BluetoothEvent::Lost { name, .. } => Some(format!("Bluetooth controller {name} dropped out: reconnecting.")),
        BluetoothEvent::Failed { id, name, error } => {
            failed_before.insert(id.clone()).then(|| format!("Bluetooth controller {name}: {error} (trying again)."))
        }
        BluetoothEvent::Error(e) => Some(format!("Bluetooth: {e}")),
    }
}

pub struct BluetoothControllers {
    bt: Option<Bluetooth>,
    store: PathBuf,
    waker: Waker,
    failed: HashSet<String>,
}

impl BluetoothControllers {
    /// Starts at once on Android, or where controllers are remembered; else waits for [`Self::start`].
    pub fn new(data_dir: &Path, waker: Waker) -> BluetoothControllers {
        let mut b = BluetoothControllers { bt: None, store: store_path(data_dir), waker, failed: HashSet::new() };
        if cfg!(target_os = "android") || remembers_any(&b.store) {
            b.start();
        }
        b
    }

    /// Starts Bluetooth (returns at once; does nothing if it runs).
    pub fn start(&mut self) {
        if self.bt.is_none() {
            let config = BluetoothConfig {
                store: Some(self.store.clone()),
                raw_gatt_profiles: vec![pod_midi::tonex::tonex_one_plus_raw_gatt_profile()],
                ..Default::default()
            };
            self.bt = Some(Bluetooth::start(config, self.waker.clone()));
        }
    }

    pub fn handle(&self) -> Option<&Bluetooth> {
        self.bt.as_ref()
    }

    /// The remembered controller that owns this MIDI port (a `DeviceId::key`), if any.
    pub fn link_for_port(&self, key: &str) -> Option<&Link> {
        self.bt.as_ref()?.link_for_port(key)
    }

    /// Resolves a stable Bluetooth `Link::id` to its currently connected OS MIDI port key.
    pub fn resolve_port_key(&self, link_id: &str) -> Option<String> {
        self.bt
            .as_ref()?
            .state()
            .links
            .iter()
            .find(|l| l.id == link_id && l.state == openrig_midi::bluetooth::LinkState::Connected)
            .and_then(|l| l.ports.first().cloned())
    }

    /// Returns an already-connected native BLE pedal `(link_id, name)` not in `suppressed`
    /// (for fallback after USB unplug when the BLE link was already connected).
    pub fn connected_ble_pedal(&self, suppressed: &HashSet<String>) -> Option<(String, String)> {
        self.bt
            .as_ref()?
            .state()
            .links
            .iter()
            .find(|l| {
                l.state == openrig_midi::bluetooth::LinkState::Connected
                    && !suppressed.contains(&l.id)
                    && pod_midi::tonex::pedal_of_port(&l.name) == Some(pod_midi::tonex::Board::ToneXOnePlus)
            })
            .map(|l| (l.id.clone(), l.name.clone()))
    }

    /// Whether this MIDI port (key, name) is a Bluetooth controller's: one of a link's ports, a
    /// port of the bridge OpenRig runs itself on a computer (keyed `ble:`), or named as a
    /// remembered controller (the OS's own port can be listed a moment before its link says it
    /// is up: it must never be taken for the wired controller).
    pub fn is_bluetooth_port(&self, key: &str, name: &str) -> bool {
        key.starts_with(openrig_midi::bluetooth::bridge::KEY_PREFIX)
            || self.link_for_port(key).is_some()
            || self.bt.as_ref().is_some_and(|bt| bt.state().links.iter().any(|l| !l.name.is_empty() && l.name == name))
    }

    /// Drains the events: what to tell the user, whether the state changed (`generation`), and any
    /// newly connected native BLE pedal (e.g. ToneX One+) so the app can switch to it in one click.
    pub fn poll(&mut self) -> (Vec<String>, bool, Option<(String, String)>) {
        let Some(bt) = self.bt.as_mut() else { return (Vec::new(), false, None) };
        let before = bt.state().generation;
        let mut notes = Vec::new();
        let mut connected_pedal = None;
        while let Some(ev) = bt.poll() {
            if let BluetoothEvent::Connected { id, name } = &ev {
                if pod_midi::tonex::pedal_of_port(name) == Some(pod_midi::tonex::Board::ToneXOnePlus) {
                    connected_pedal = Some((id.clone(), name.clone()));
                }
            }
            if let Some(n) = notice(&ev, &mut self.failed) {
                notes.push(n);
            }
        }
        (notes, bt.state().generation != before, connected_pedal)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_failing_controller_is_reported_once_until_it_connects() {
        let mut failed = HashSet::new();
        let fail = BluetoothEvent::Failed { id: "A".into(), name: "M-VAVE Chocolate".into(), error: "out of range".into() };
        assert_eq!(notice(&fail, &mut failed).as_deref(), Some("Bluetooth controller M-VAVE Chocolate: out of range (trying again)."));
        assert_eq!(notice(&fail, &mut failed), None, "the retries say nothing more");
        let up = BluetoothEvent::Connected { id: "A".into(), name: "M-VAVE Chocolate".into() };
        assert_eq!(notice(&up, &mut failed), None);
        assert!(notice(&fail, &mut failed).is_some(), "a new failure after it was up is news again");
        assert_eq!(notice(&BluetoothEvent::Changed, &mut failed), None);
        assert!(notice(&BluetoothEvent::Lost { id: "A".into(), name: "M-VAVE Chocolate".into() }, &mut failed).unwrap().contains("reconnecting"));
    }

    #[test]
    fn bluetooth_starts_at_launch_only_when_controllers_are_remembered() {
        let dir = std::env::temp_dir().join(format!("openrig-bt-store-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("midi")).unwrap();
        let store = store_path(&dir);
        assert!(store.ends_with("midi/bluetooth-controllers.json") || store.ends_with("midi\\bluetooth-controllers.json"));
        assert!(!remembers_any(&store), "no file");
        std::fs::write(&store, r#"{"version":1,"controllers":[]}"#).unwrap();
        assert!(!remembers_any(&store), "none remembered");
        std::fs::write(&store, r#"{"version":1,"controllers":[{"id":"A","name":"M-VAVE Chocolate","enabled":true}]}"#).unwrap();
        assert!(remembers_any(&store));
        std::fs::write(&store, "not json").unwrap();
        assert!(!remembers_any(&store));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
