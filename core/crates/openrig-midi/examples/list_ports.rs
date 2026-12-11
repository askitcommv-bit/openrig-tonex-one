//! Lists MIDI ports with their ids and profiles; `--watch [seconds]` also runs the service and
//! prints what each controller sends (default 30 s).
//!
//! ```text
//! cargo run -p openrig-midi --example list_ports
//! cargo run -p openrig-midi --example list_ports -- --watch 60
//! ```

use openrig_midi::*;
use std::sync::Arc;
use std::time::{Duration, Instant};

fn main() {
    init_os_midi();
    let client = "openrig-midi-list";
    println!("Inputs:");
    for d in list_inputs(client) {
        println!("  {:<32} profile {:<28} lit {:>3}  id {}", d.name(), format!("{:?}", d.profile()), d.lit_value(), d.key());
    }
    println!("Outputs:");
    for d in list_outputs(client) {
        println!("  {:<32} profile {:<28} id {}", d.name(), format!("{:?}", d.profile()), d.key());
    }

    let mut args = std::env::args().skip(1);
    if args.next().as_deref() != Some("--watch") {
        return;
    }
    let secs = args.next().and_then(|s| s.parse().ok()).unwrap_or(30u64);
    println!("\nWatching for {secs} s (plug controllers in and out, press things)...");
    let mut midi = MidiService::start(MidiConfig::default(), Arc::new(|| {}));
    let end = Instant::now() + Duration::from_secs(secs);
    while Instant::now() < end {
        while let Some(ev) = midi.poll() {
            match ev {
                MidiEvent::Ports(p) => println!("ports: {:?}", p.iter().map(DeviceId::name).collect::<Vec<_>>()),
                MidiEvent::Connected { device, output } => println!("+ {} (lights: {output})", device.profile()),
                MidiEvent::Disconnected { device } => println!("- {}", device.profile()),
                MidiEvent::OpenFailed { device, error } => println!("! {}: {error}", device.profile()),
                MidiEvent::Message { device, message } => {
                    let press = if message.is_press() { "press" } else { "release" };
                    println!("  {:<24} {:<16} value {:>3}  {press}", device.profile(), message.control().describe(), message.value());
                }
                MidiEvent::SysEx { device, bytes } => println!("  {:<24} SysEx {bytes:02X?}", device.profile()),
            }
        }
        std::thread::sleep(Duration::from_millis(5));
    }
}
