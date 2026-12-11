//! Bluetooth LE MIDI from the command line, through the same API the apps use.
//!
//! ```text
//! cargo run -p openrig-midi --example ble_midi -- scan [seconds]
//! cargo run -p openrig-midi --example ble_midi -- monitor <name|id> [seconds] [--store file]
//! cargo run -p openrig-midi --example ble_midi -- latency <name|id> [count] [--no-low-latency]
//! ```
//!
//! - `scan`: lists devices advertising the BLE MIDI service.
//! - `monitor`: connects (`Bluetooth::connect`, or the store's auto-connect when the device is
//!   remembered there) and prints what the controller service (`MidiService`) receives from it,
//!   with timings: connect time, time until the service opened its port.
//! - `latency`: round trip through `OsBackend` to a device that echoes (the OpenRig test pedal
//!   with Echo on): `count` CC messages 25 ms apart; prints min / median / p95 / max.
//!
//! `OPENRIG_BT_DEBUG=1` prints each connect step (Windows).

use openrig_midi::bluetooth::{Bluetooth, BluetoothConfig, BluetoothEvent, LinkState};
use openrig_midi::{Backend, MidiConfig, MidiEvent, MidiService, OsBackend};
use std::sync::mpsc::channel;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let flag = |f: &str| args.iter().any(|a| a == f);
    let opt = |f: &str| args.iter().position(|a| a == f).and_then(|i| args.get(i + 1)).cloned();
    let pos: Vec<&String> = {
        let mut v = Vec::new();
        let mut skip = false;
        for a in &args {
            if skip {
                skip = false;
            } else if a == "--store" {
                skip = true;
            } else if !a.starts_with("--") {
                v.push(a);
            }
        }
        v
    };
    openrig_midi::init_os_midi();
    let config = BluetoothConfig { store: opt("--store").map(Into::into), low_latency: !flag("--no-low-latency"), ..Default::default() };
    match pos.first().map(|s| s.as_str()) {
        Some("scan") => scan(config, pos.get(1).and_then(|s| s.parse().ok()).unwrap_or(8)),
        Some("monitor") if pos.len() >= 2 => monitor(config, pos[1], pos.get(2).and_then(|s| s.parse().ok()).unwrap_or(60)),
        Some("latency") if pos.len() >= 2 => latency(config, pos[1], pos.get(2).and_then(|s| s.parse().ok()).unwrap_or(200)),
        _ => eprintln!("usage: ble_midi scan [s] | monitor <name|id> [s] [--store f] | latency <name|id> [count] [--no-low-latency]"),
    }
}

fn ms(d: Duration) -> String {
    format!("{:.1} ms", d.as_secs_f64() * 1000.0)
}

fn wait_ready(bt: &mut Bluetooth) {
    let end = Instant::now() + Duration::from_secs(5);
    while Instant::now() < end {
        bt.drain().for_each(drop);
        let s = bt.state();
        if s.adapter == openrig_midi::bluetooth::Adapter::On && s.permission == openrig_midi::bluetooth::Permission::Granted {
            return;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    eprintln!("Bluetooth not ready: {:?} / {:?}", bt.state().adapter, bt.state().permission);
    std::process::exit(1);
}

fn scan(config: BluetoothConfig, secs: u64) {
    let mut bt = Bluetooth::start(BluetoothConfig { scan_time: Duration::from_secs(secs), ..config }, Arc::new(|| {}));
    wait_ready(&mut bt);
    bt.scan();
    let end = Instant::now() + Duration::from_secs(secs);
    while Instant::now() < end {
        for ev in bt.drain() {
            if let BluetoothEvent::Error(e) = ev {
                eprintln!("error: {e}");
            }
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    println!("{} BLE MIDI device(s):", bt.state().found.len());
    for f in &bt.state().found {
        println!("  {}  {:<28} {} dBm{}", f.id, if f.name.is_empty() { "(no name)" } else { &f.name }, f.rssi, if f.remembered { "  remembered" } else { "" });
    }
}

/// Starts Bluetooth and gets `target` (name or id) connected: from the store if remembered there,
/// else by scanning for it and connecting. Returns the handle and the link's id.
fn connect(config: BluetoothConfig, target: &str) -> (Bluetooth, String) {
    let t0 = Instant::now();
    let mut bt = Bluetooth::start(config, Arc::new(|| {}));
    wait_ready(&mut bt);
    println!("Bluetooth ready after {}", ms(t0.elapsed()));
    let matches = |id: &str, name: &str| id.eq_ignore_ascii_case(target) || name == target;
    let remembered = bt.state().links.iter().find(|l| matches(&l.id, &l.name)).map(|l| l.id.clone());
    let mut asked: Option<(String, Instant)> = None;
    if remembered.is_some() {
        println!("\"{target}\" is remembered: waiting for auto-connect");
    } else {
        bt.scan();
        println!("scanning for \"{target}\"…");
    }
    let end = Instant::now() + Duration::from_secs(40);
    while Instant::now() < end {
        let events: Vec<BluetoothEvent> = bt.drain().collect();
        for ev in events {
            match ev {
                BluetoothEvent::Connected { id, name } => {
                    let since = asked.as_ref().map(|(_, t)| ms(t.elapsed())).unwrap_or_else(|| "(auto)".into());
                    println!("connected \"{name}\" ({id}): {since} after connect, {} after start", ms(t0.elapsed()));
                    return (bt, id);
                }
                BluetoothEvent::Failed { error, .. } => println!("attempt failed: {error} (retrying)"),
                BluetoothEvent::Error(e) => println!("error: {e}"),
                _ => {}
            }
        }
        if remembered.is_none() && asked.is_none() {
            if let Some(f) = bt.state().found.iter().find(|f| matches(&f.id, &f.name)).cloned() {
                println!("found \"{}\" ({}) at {} dBm after {}: connecting", f.name, f.id, f.rssi, ms(t0.elapsed()));
                bt.stop_scan();
                bt.connect(&f.id, &f.name);
                asked = Some((f.id, Instant::now()));
            }
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    eprintln!("gave up: {:?}", bt.state().links);
    std::process::exit(1);
}

fn monitor(config: BluetoothConfig, target: &str, secs: u64) {
    let t0 = Instant::now();
    let midi = Arc::new(Mutex::new(MidiService::start(MidiConfig::default(), Arc::new(|| {}))));
    let (mut bt, id) = connect(config, target);
    let t_link = Instant::now();
    let end = Instant::now() + Duration::from_secs(secs);
    let mut opened = false;
    println!("press the pedal's switches (Ctrl+C to stop)…");
    while Instant::now() < end {
        for ev in midi.lock().unwrap().drain() {
            match ev {
                MidiEvent::Connected { device, output } if bt.link_for_port(device.key()).is_some() => {
                    opened = true;
                    println!("controller service opened \"{}\" ({}) output={output}: {} after the link, {} after start", device.profile(), device.key(), ms(t_link.elapsed()), ms(t0.elapsed()));
                }
                MidiEvent::Disconnected { device } if device.key().starts_with("ble:") => println!("controller service: \"{}\" gone", device.profile()),
                MidiEvent::Message { device, message } if bt.link_for_port(device.key()).is_some() || device.key().starts_with("ble:") => {
                    println!("{:>9}  {}  {:?}", ms(t0.elapsed()), device.profile(), message)
                }
                _ => {}
            }
        }
        for ev in bt.drain() {
            match ev {
                BluetoothEvent::Lost { name, .. } => println!("{:>9}  link lost: {name} (reconnecting)", ms(t0.elapsed())),
                BluetoothEvent::Connected { name, .. } => println!("{:>9}  link back: {name}", ms(t0.elapsed())),
                BluetoothEvent::Failed { error, .. } => println!("{:>9}  attempt failed: {error}", ms(t0.elapsed())),
                _ => {}
            }
        }
        std::thread::sleep(Duration::from_millis(2));
    }
    let link = bt.state().links.iter().find(|l| l.id == id).cloned();
    println!("done; opened by the service: {opened}; link: {:?}", link.map(|l| (l.state, l.route, l.ports)));
}

fn latency(config: BluetoothConfig, target: &str, count: usize) {
    let (mut bt, id) = connect(config, target);
    let link = bt.state().links.iter().find(|l| l.id == id).cloned().expect("link");
    assert_eq!(link.state, LinkState::Connected);
    let key = link.ports.first().cloned().expect("a port");
    let mut backend = OsBackend::new("openrig-ble-latency");
    let (tx, rx) = channel::<(Instant, Vec<u8>)>();
    let _input = backend.open_input(&key, Box::new(move |m| {
        let _ = tx.send((Instant::now(), m.to_vec()));
    }))
    .expect("open input");
    let mut out = backend.open_output(&key).expect("open output");
    println!("round trip over {key}: {count} messages, 25 ms apart (Echo must be on in the test pedal)");
    let mut rtts = Vec::new();
    let mut lost = 0;
    for i in 0..count {
        let value = (i % 128) as u8;
        let cc = 100 + ((i / 128) % 8) as u8;
        let sent = Instant::now();
        out.send(&[0xB0, cc, value]);
        let deadline = sent + Duration::from_millis(500);
        let mut got = false;
        while let Ok((at, m)) = rx.recv_timeout(deadline.saturating_duration_since(Instant::now())) {
            if m == [0xB0, cc, value] {
                rtts.push(at - sent);
                got = true;
                break;
            }
        }
        if !got {
            lost += 1;
        }
        std::thread::sleep(Duration::from_millis(25));
        bt.drain().for_each(drop);
    }
    if rtts.is_empty() {
        println!("no echoes came back: is Echo on in the test pedal?");
        return;
    }
    rtts.sort();
    let pct = |p: f64| rtts[((rtts.len() - 1) as f64 * p).round() as usize];
    println!(
        "round trip: min {}  median {}  p95 {}  max {}  ({} of {count} back, {lost} lost)",
        ms(rtts[0]),
        ms(pct(0.5)),
        ms(pct(0.95)),
        ms(*rtts.last().unwrap()),
        rtts.len()
    );
    println!("one way ≈ half: median {}", ms(pct(0.5) / 2));
}
