//! Android: the cross-platform API on top of [`crate::android::bluetooth`] (verified there,
//! unchanged here). Android's MIDI service carries a connected device ([`Route::System`]): its
//! ports are [`AndroidMidi`](crate::android::AndroidMidi)'s `"<device id>:<port>"` ones.
//!
//! The Java helper is polled (it has no callbacks into Rust): links and sightings every
//! [`POLL`]. Phones rotate their BLE random address on restart, so [`Platform::connect_needs_sighting`]
//! stays `true`: the worker runs a hardware-filtered BLE-MIDI background scan while a remembered
//! controller is missing and reconnects by exact name whenever an address rotates.

use super::platform::{Platform, PlatformEvent, PlatformTx};
use super::{Adapter, Permission, Route};
use crate::android::bluetooth as bt;
use crate::android::AndroidMidi;
use crate::backend::Backend;
use std::collections::{HashMap, HashSet};
use std::time::{Duration, Instant};

const POLL: Duration = Duration::from_millis(250);
/// Scans run until the worker stops them; this is only Android's own safety stop.
const SCAN_MS: u32 = 10 * 60 * 1000;

pub(crate) struct AndroidBt {
    tx: PlatformTx,
    /// Addresses the worker asked to connect, with the state last reported for each.
    wanted: HashMap<String, Option<bt::LinkState>>,
    /// Connected but its ports weren't listed yet (Android lists them a moment later).
    pending_ports: HashSet<String>,
    /// Last RSSI emitted per connected address.
    last_rssi: HashMap<String, i16>,
    last_poll: Instant,
    /// A scan this platform started that Android hasn't ended.
    scan_started: bool,
}

impl AndroidBt {
    pub fn new(tx: PlatformTx) -> Self {
        AndroidBt {
            tx,
            wanted: HashMap::new(),
            pending_ports: HashSet::new(),
            last_rssi: HashMap::new(),
            last_poll: Instant::now() - POLL,
            scan_started: false,
        }
    }

    fn ports_of(link: &bt::Link) -> Vec<String> {
        let mut m = AndroidMidi::new("openrig-bluetooth");
        let mut keys: Vec<String> = m.inputs().into_iter().chain(m.outputs()).map(|(k, _)| k).filter(|k| link.owns_port(k)).collect();
        keys.sort();
        keys.dedup();
        keys
    }
}

impl Platform for AndroidBt {
    fn adapter(&mut self) -> Adapter {
        if crate::android::check().is_err() {
            return Adapter::Missing; // the Java helper isn't in the APK
        }
        match bt::adapter() {
            bt::Adapter::Missing => Adapter::Missing,
            bt::Adapter::Off => Adapter::Off,
            bt::Adapter::On => Adapter::On,
        }
    }

    fn permission(&mut self) -> Permission {
        if bt::missing_permissions().is_empty() {
            Permission::Granted
        } else {
            Permission::NotAsked
        }
    }

    fn request_permission(&mut self) -> Result<(), String> {
        bt::request_permissions()
    }

    fn turn_on(&mut self) -> Result<(), String> {
        bt::request_enable()
    }

    fn start_scan(&mut self) -> Result<(), String> {
        bt::start_scan(SCAN_MS)?;
        self.scan_started = true;
        Ok(())
    }

    fn stop_scan(&mut self) {
        self.scan_started = false;
        bt::stop_scan();
    }

    fn connect_needs_sighting(&self) -> bool {
        true
    }

    fn connect(&mut self, id: &str, name: &str, _low_latency: bool) {
        self.wanted.insert(id.to_string(), None);
        self.pending_ports.remove(id);
        self.last_rssi.remove(id);
        if let Err(error) = bt::connect(id, name) {
            self.wanted.remove(id);
            (self.tx)(PlatformEvent::Failed { id: id.into(), error });
        }
    }

    fn disconnect(&mut self, id: &str) {
        self.wanted.remove(id);
        self.pending_ports.remove(id);
        self.last_rssi.remove(id);
        bt::disconnect(id);
    }

    fn tick(&mut self) {
        if self.last_poll.elapsed() < POLL {
            return;
        }
        self.last_poll = Instant::now();

        let scanning = bt::scanning();
        if self.scan_started && !scanning {
            self.scan_started = false; // Android ended it (a scan error, or its safety stop)
            (self.tx)(PlatformEvent::ScanStopped(Some("Android stopped the scan".into())));
        }
        if scanning {
            for f in bt::found() {
                if f.age_ms <= POLL.as_millis() as u64 * 2 {
                    (self.tx)(PlatformEvent::Seen { id: f.address, name: f.name, rssi: f.rssi.clamp(i16::MIN as i32, i16::MAX as i32) as i16 });
                }
            }
        }

        if self.wanted.is_empty() {
            return;
        }
        let links = bt::links();
        for (id, last) in self.wanted.iter_mut() {
            let Some(link) = links.iter().find(|l| &l.address == id) else { continue };
            let now = Some(link.state);
            let fresh = *last != now;
            match link.state {
                bt::LinkState::Connected if fresh || self.pending_ports.contains(id) => {
                    let ports = Self::ports_of(link);
                    if ports.is_empty() {
                        self.pending_ports.insert(id.clone());
                    } else {
                        self.pending_ports.remove(id);
                        crate::backend::ports_changed();
                        (self.tx)(PlatformEvent::Connected { id: id.clone(), name: link.name.clone(), route: Route::System, ports });
                        if let Some(rssi) = link.rssi {
                            self.last_rssi.insert(id.clone(), rssi);
                            (self.tx)(PlatformEvent::Rssi { id: id.clone(), rssi });
                        }
                    }
                }
                bt::LinkState::Connected => {
                    if let Some(rssi) = link.rssi {
                        let emit = self.last_rssi.get(id).map_or(true, |&prev| (prev - rssi).abs() >= 2);
                        if emit {
                            self.last_rssi.insert(id.clone(), rssi);
                            (self.tx)(PlatformEvent::Rssi { id: id.clone(), rssi });
                        }
                    }
                }
                bt::LinkState::Lost if fresh && *last == Some(bt::LinkState::Connected) => {
                    self.last_rssi.remove(id);
                    crate::backend::ports_changed();
                    (self.tx)(PlatformEvent::Dropped { id: id.clone(), why: "out of range or switched off".into() });
                }
                bt::LinkState::Failed if fresh => {
                    self.last_rssi.remove(id);
                    (self.tx)(PlatformEvent::Failed { id: id.clone(), error: "Android couldn't open it".into() });
                }
                _ => {}
            }
            *last = now;
        }
    }

    fn shutdown(&mut self) {
        for id in self.wanted.keys() {
            bt::disconnect(id);
        }
        self.wanted.clear();
        self.last_rssi.clear();
    }
}
