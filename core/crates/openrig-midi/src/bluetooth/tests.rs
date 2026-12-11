//! The worker's policy against a fake platform.

use super::platform::{Platform, PlatformEvent, PlatformTx};
use super::*;
use std::sync::Mutex;

#[derive(Default)]
struct FakeState {
    adapter: Option<Adapter>,
    needs_sighting: bool,
    scanning: bool,
    scans_started: usize,
    connects: Vec<String>,
    disconnects: Vec<String>,
    tx: Option<PlatformTx>,
    shutdown_delay: Duration,
}

type Shared = Arc<Mutex<FakeState>>;

struct Fake(Shared);

impl Platform for Fake {
    fn adapter(&mut self) -> Adapter {
        self.0.lock().unwrap().adapter.unwrap_or(Adapter::On)
    }
    fn turn_on(&mut self) -> Result<(), String> {
        self.0.lock().unwrap().adapter = Some(Adapter::On);
        Ok(())
    }
    fn start_scan(&mut self) -> Result<(), String> {
        let mut s = self.0.lock().unwrap();
        s.scanning = true;
        s.scans_started += 1;
        Ok(())
    }
    fn stop_scan(&mut self) {
        self.0.lock().unwrap().scanning = false;
    }
    fn connect_needs_sighting(&self) -> bool {
        self.0.lock().unwrap().needs_sighting
    }
    fn connect(&mut self, id: &str, _: &str, _: bool) {
        self.0.lock().unwrap().connects.push(id.to_string());
    }
    fn disconnect(&mut self, id: &str) {
        self.0.lock().unwrap().disconnects.push(id.to_string());
    }
    fn shutdown(&mut self) {
        let d = self.0.lock().unwrap().shutdown_delay;
        std::thread::sleep(d);
    }
}

fn shared(needs_sighting: bool) -> Shared {
    Arc::new(Mutex::new(FakeState { needs_sighting, ..Default::default() }))
}

fn start(state: &Shared, config: BluetoothConfig) -> Bluetooth {
    let s = state.clone();
    Bluetooth::start_with(config, Arc::new(|| {}), move |tx| {
        s.lock().unwrap().tx = Some(tx);
        Box::new(Fake(s))
    })
}

fn fire(state: &Shared, ev: PlatformEvent) {
    let tx = state.lock().unwrap().tx.clone().expect("platform made");
    tx(ev);
}

fn seen(state: &Shared, id: &str, name: &str) {
    fire(state, PlatformEvent::Seen { id: id.into(), name: name.into(), rssi: -60 });
}

fn connected(state: &Shared, id: &str, name: &str) {
    fire(state, PlatformEvent::Connected { id: id.into(), name: name.into(), route: Route::Bridge, ports: vec![format!("ble:{id}")] });
}

/// Drains until `want` holds for an event (state applied first), or panics after 3 s.
fn wait_for(bt: &mut Bluetooth, what: &str, want: impl Fn(&BluetoothEvent, &BluetoothState) -> bool) -> BluetoothEvent {
    let end = Instant::now() + Duration::from_secs(3);
    while Instant::now() < end {
        while let Some(ev) = bt.poll() {
            if want(&ev, bt.state()) {
                return ev;
            }
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    panic!("timed out waiting for {what}; state: {:?}", bt.state());
}

fn wait_state(bt: &mut Bluetooth, what: &str, want: impl Fn(&BluetoothState) -> bool) {
    if want(bt.state()) {
        return;
    }
    wait_for(bt, what, |_, s| want(s));
}

fn wait_until(what: &str, f: impl Fn() -> bool) {
    let end = Instant::now() + Duration::from_secs(3);
    while !f() {
        assert!(Instant::now() < end, "timed out waiting for {what}");
        std::thread::sleep(Duration::from_millis(5));
    }
}

fn temp_store(tag: &str) -> PathBuf {
    let p = std::env::temp_dir().join(format!("openrig-bt-test-{tag}-{}.json", std::process::id()));
    let _ = std::fs::remove_file(&p);
    p
}

fn stored(p: &PathBuf) -> serde_json::Value {
    serde_json::from_str(&std::fs::read_to_string(p).unwrap()).unwrap()
}

#[test]
fn start_returns_at_once_and_reports_the_adapter() {
    let state = shared(true);
    let t = Instant::now();
    let mut bt = start(&state, BluetoothConfig::default());
    assert!(t.elapsed() < Duration::from_millis(50));
    assert_eq!(bt.state().adapter, Adapter::Unknown);
    wait_state(&mut bt, "adapter on", |s| s.adapter == Adapter::On && s.permission == Permission::Granted);
    assert!(bt.state().generation > 0);
}

#[test]
fn connect_remembers_connects_and_offers_the_ports() {
    let state = shared(true);
    let path = temp_store("connect");
    let mut bt = start(&state, BluetoothConfig { store: Some(path.clone()), ..Default::default() });
    wait_state(&mut bt, "ready", |s| s.adapter == Adapter::On);
    bt.connect("AA:01", "Chocolate");
    wait_until("connect call", || state.lock().unwrap().connects == ["AA:01"]);
    wait_state(&mut bt, "connecting", |s| s.links.len() == 1 && s.links[0].state == LinkState::Connecting);
    connected(&state, "AA:01", "M-VAVE Chocolate");
    let ev = wait_for(&mut bt, "connected", |e, _| matches!(e, BluetoothEvent::Connected { .. }));
    assert_eq!(ev, BluetoothEvent::Connected { id: "AA:01".into(), name: "M-VAVE Chocolate".into() });
    let link = &bt.state().links[0];
    assert_eq!((link.state.clone(), link.enabled, link.name.as_str()), (LinkState::Connected, true, "M-VAVE Chocolate"));
    assert_eq!(bt.link_for_port("ble:AA:01").map(|l| l.id.as_str()), Some("AA:01"));
    wait_until("store", || stored(&path)["controllers"][0]["name"] == "M-VAVE Chocolate");
    assert_eq!(stored(&path)["controllers"][0]["enabled"], true);
    drop(bt);
    let _ = std::fs::remove_file(&path);
}

#[test]
fn remembered_devices_connect_when_seen_and_the_background_scan_stops_once_all_are_up() {
    let state = shared(true);
    let path = temp_store("auto");
    std::fs::write(&path, r#"{"version":1,"controllers":[{"id":"A","name":"Pedal A","enabled":true},{"id":"B","name":"Pedal B","enabled":false}]}"#).unwrap();
    let mut bt = start(&state, BluetoothConfig { store: Some(path.clone()), ..Default::default() });
    wait_state(&mut bt, "loaded", |s| s.links.len() == 2 && s.adapter == Adapter::On);
    assert_eq!(bt.state().links[0].state, LinkState::Waiting);
    assert_eq!(bt.state().links[1].state, LinkState::Idle, "disabled by the user, not waiting");
    assert!(!bt.state().scanning, "a background scan isn't the user's scan");
    wait_until("background scan", || state.lock().unwrap().scanning);

    seen(&state, "B", "Pedal B");
    seen(&state, "A", "Pedal A");
    wait_until("connect A only", || state.lock().unwrap().connects == ["A"]);
    connected(&state, "A", "Pedal A");
    wait_for(&mut bt, "connected", |e, _| matches!(e, BluetoothEvent::Connected { .. }));
    wait_until("scan stopped", || !state.lock().unwrap().scanning);
    std::thread::sleep(Duration::from_millis(150));
    assert_eq!(state.lock().unwrap().connects, ["A"], "B stays idle");
    drop(bt);
    let _ = std::fs::remove_file(&path);
}

#[test]
fn a_lost_device_reconnects_when_it_comes_back() {
    let state = shared(true);
    let mut bt = start(&state, BluetoothConfig::default());
    wait_state(&mut bt, "ready", |s| s.adapter == Adapter::On);
    bt.connect("A", "Pedal");
    wait_until("connect", || state.lock().unwrap().connects.len() == 1);
    connected(&state, "A", "Pedal");
    wait_for(&mut bt, "connected", |e, _| matches!(e, BluetoothEvent::Connected { .. }));
    fire(&state, PlatformEvent::Dropped { id: "A".into(), why: "out of range".into() });
    let ev = wait_for(&mut bt, "lost", |e, _| matches!(e, BluetoothEvent::Lost { .. }));
    assert_eq!(ev, BluetoothEvent::Lost { id: "A".into(), name: "Pedal".into() });
    assert_eq!(bt.state().links[0].state, LinkState::Lost);
    assert!(bt.state().links[0].ports.is_empty());
    wait_until("scanning for it", || state.lock().unwrap().scanning);
    seen(&state, "A", "Pedal");
    wait_until("reconnect", || state.lock().unwrap().connects.len() == 2);
    connected(&state, "A", "Pedal");
    wait_for(&mut bt, "connected again", |e, _| matches!(e, BluetoothEvent::Connected { .. }));
}

#[test]
fn a_phone_with_a_new_address_is_found_by_its_exact_name() {
    let state = shared(true);
    let path = temp_store("rename");
    std::fs::write(&path, r#"{"version":1,"controllers":[{"id":"OLD","name":"OpenRig BT Midi · Moto","enabled":true}]}"#).unwrap();
    let mut bt = start(&state, BluetoothConfig { store: Some(path.clone()), ..Default::default() });
    wait_state(&mut bt, "loaded", |s| s.links.len() == 1 && s.adapter == Adapter::On);
    seen(&state, "X", "Something else");
    seen(&state, "NEW", "OpenRig BT Midi · Moto");
    wait_until("connect NEW", || state.lock().unwrap().connects == ["NEW"]);
    wait_state(&mut bt, "id updated", |s| s.links[0].id == "NEW");
    wait_until("stored", || stored(&path)["controllers"][0]["id"] == "NEW");
    drop(bt);
    let _ = std::fs::remove_file(&path);
}

#[test]
fn two_remembered_devices_with_one_name_are_never_connected_by_name() {
    let state = shared(true);
    let path = temp_store("twins");
    std::fs::write(&path, r#"{"version":1,"controllers":[{"id":"A","name":"Chocolate","enabled":true},{"id":"B","name":"Chocolate","enabled":true}]}"#).unwrap();
    let mut bt = start(&state, BluetoothConfig { store: Some(path.clone()), ..Default::default() });
    wait_state(&mut bt, "loaded", |s| s.links.len() == 2 && s.adapter == Adapter::On);
    seen(&state, "C", "Chocolate");
    wait_state(&mut bt, "note", |s| s.links.iter().all(|l| l.note.as_deref().is_some_and(|n| n.contains("Chocolate"))));
    assert!(state.lock().unwrap().connects.is_empty(), "no guessing");
    // Seen under its own id it connects as usual.
    seen(&state, "B", "Chocolate");
    wait_until("connect B", || state.lock().unwrap().connects == ["B"]);
    drop(bt);
    let _ = std::fs::remove_file(&path);
}

#[test]
fn disconnect_keeps_it_remembered_but_idle_and_forget_removes_it() {
    let state = shared(true);
    let path = temp_store("disc");
    let mut bt = start(&state, BluetoothConfig { store: Some(path.clone()), ..Default::default() });
    wait_state(&mut bt, "ready", |s| s.adapter == Adapter::On);
    bt.connect("A", "Pedal");
    wait_until("connect", || state.lock().unwrap().connects.len() == 1);
    connected(&state, "A", "Pedal");
    wait_for(&mut bt, "connected", |e, _| matches!(e, BluetoothEvent::Connected { .. }));

    bt.disconnect("A");
    wait_state(&mut bt, "idle", |s| s.links[0].state == LinkState::Idle && !s.links[0].enabled);
    assert_eq!(state.lock().unwrap().disconnects, ["A"]);
    wait_until("stored disabled", || stored(&path)["controllers"][0]["enabled"] == false);
    seen(&state, "A", "Pedal");
    std::thread::sleep(Duration::from_millis(250));
    assert_eq!(state.lock().unwrap().connects.len(), 1, "a disabled device isn't auto-connected");

    bt.forget("A");
    wait_state(&mut bt, "forgotten", |s| s.links.is_empty());
    wait_until("stored empty", || stored(&path)["controllers"].as_array().unwrap().is_empty());
    assert!(bt.state().found.iter().any(|f| f.id == "A" && !f.remembered));
    drop(bt);
    let _ = std::fs::remove_file(&path);
}

#[test]
fn failures_are_reported_once_per_reason_and_retried_with_back_off() {
    let state = shared(false); // connect by id at any time, like Android
    let mut bt = start(&state, BluetoothConfig::default());
    wait_state(&mut bt, "ready", |s| s.adapter == Adapter::On);
    bt.connect("A", "Pedal");
    wait_until("1st", || state.lock().unwrap().connects.len() == 1);
    fire(&state, PlatformEvent::Failed { id: "A".into(), error: "busy".into() });
    let ev = wait_for(&mut bt, "failed", |e, _| matches!(e, BluetoothEvent::Failed { .. }));
    assert_eq!(ev, BluetoothEvent::Failed { id: "A".into(), name: "Pedal".into(), error: "busy".into() });
    assert_eq!(bt.state().links[0].state, LinkState::Failed("busy".into()));
    // Retried after the first back-off (1 s), not at once.
    std::thread::sleep(Duration::from_millis(500));
    assert_eq!(state.lock().unwrap().connects.len(), 1);
    wait_until("2nd", || state.lock().unwrap().connects.len() == 2);
    fire(&state, PlatformEvent::Failed { id: "A".into(), error: "busy".into() });
    std::thread::sleep(Duration::from_millis(200));
    let again: Vec<_> = bt.drain().filter(|e| matches!(e, BluetoothEvent::Failed { .. })).collect();
    assert!(again.is_empty(), "the same reason isn't reported twice: {again:?}");
    assert!(!state.lock().unwrap().scanning, "no background scan where connecting needs no sighting");
}

#[test]
fn a_connect_with_no_answer_times_out() {
    let state = shared(true);
    let mut bt = start(&state, BluetoothConfig::default());
    wait_state(&mut bt, "ready", |s| s.adapter == Adapter::On);
    bt.connect("A", "Pedal");
    let ev = wait_for(&mut bt, "timeout", |e, _| matches!(e, BluetoothEvent::Failed { .. }));
    assert!(matches!(ev, BluetoothEvent::Failed { error, .. } if error.contains("timed out")));
    assert_eq!(state.lock().unwrap().disconnects, ["A"], "the attempt is cancelled");
}

#[test]
fn a_user_scan_ends_by_itself_and_scanning_needs_bluetooth_on() {
    let state = shared(true);
    state.lock().unwrap().adapter = Some(Adapter::Off);
    let mut bt = start(&state, BluetoothConfig { scan_time: Duration::from_millis(300), ..Default::default() });
    wait_state(&mut bt, "off", |s| s.adapter == Adapter::Off);
    bt.scan();
    let ev = wait_for(&mut bt, "error", |e, _| matches!(e, BluetoothEvent::Error(_)));
    assert!(matches!(ev, BluetoothEvent::Error(m) if m.contains("Bluetooth is off")));
    bt.turn_on();
    wait_state(&mut bt, "on", |s| s.adapter == Adapter::On);
    bt.scan();
    wait_state(&mut bt, "scanning", |s| s.scanning);
    seen(&state, "Z", "Pads");
    wait_state(&mut bt, "found", |s| s.found.iter().any(|f| f.name == "Pads"));
    wait_state(&mut bt, "scan over", |s| !s.scanning);
    wait_until("platform scan stopped", || !state.lock().unwrap().scanning);
}

#[test]
fn connecting_attempt_on_stale_address_pivots_immediately_when_rotated_address_is_seen() {
    let state = shared(true);
    let mut bt = start(&state, BluetoothConfig::default());
    wait_state(&mut bt, "ready", |s| s.adapter == Adapter::On);
    bt.connect("OLD_MAC", "motorola edge 50 neo");
    wait_state(&mut bt, "connecting old", |s| s.links.iter().any(|l| l.id == "OLD_MAC" && l.state == LinkState::Connecting));
    seen(&state, "NEW_MAC", "motorola edge 50 neo");
    wait_until("pivoted to new mac", || state.lock().unwrap().connects.iter().any(|c| c == "NEW_MAC"));
    assert!(state.lock().unwrap().disconnects.iter().any(|d| d == "OLD_MAC"));
}

#[test]
fn live_rssi_updates_connected_link_and_clears_on_drop() {
    let state = shared(false);
    let mut bt = start(&state, BluetoothConfig::default());
    wait_state(&mut bt, "ready", |s| s.adapter == Adapter::On);
    bt.connect("A", "Pedal");
    connected(&state, "A", "Pedal");
    wait_state(&mut bt, "connected", |s| s.links.iter().any(|l| l.id == "A" && l.state == LinkState::Connected));
    fire(&state, PlatformEvent::Rssi { id: "A".into(), rssi: -63 });
    wait_state(&mut bt, "rssi set", |s| s.links.iter().any(|l| l.id == "A" && l.rssi == Some(-63)));
    fire(&state, PlatformEvent::Dropped { id: "A".into(), why: "gone".into() });
    wait_state(&mut bt, "rssi cleared", |s| s.links.iter().any(|l| l.id == "A" && l.rssi.is_none()));
}

#[test]
fn shutdown_is_bounded_when_the_platform_hangs() {
    let state = shared(true);
    state.lock().unwrap().shutdown_delay = Duration::from_secs(3);
    let mut bt = start(&state, BluetoothConfig::default());
    wait_state(&mut bt, "ready", |s| s.adapter == Adapter::On);
    let t = Instant::now();
    drop(bt);
    assert!(t.elapsed() <= SHUTDOWN_TIMEOUT + Duration::from_millis(100), "took {:?}", t.elapsed());
}
