//! The firmware probe on desktop, for comparing with the tablet on the same pedal:
//!
//! ```text
//! cargo run -p openrig-tonex-android --example fw_probe --release [-- --leave-ram-first]
//! ```
//!
//! Connects to the ToneX One over MIDI, then runs `fw_probe::run` (loader identity, RAM boot of
//! the bundled firmware, back to the installed firmware and preset; no flash write) and prints the
//! report as JSON on the last line.
//!
//! `--leave-ram-first`: when the pedal runs firmware from RAM (an earlier test boot), first send
//! `reboot_to_installed` (what a replug does) so the probe starts from the installed firmware.

use openrig_tonex_one::fw_probe;
use pod_midi::tonex::{TonexEvent, TonexMidi, Waker};
use std::sync::Arc;
use std::time::{Duration, Instant};

const NAME: &str = "OpenRig fw probe";

/// The desktop's own midir path, which keeps SysEx (openrig-midi's desktop backend drops it).
fn connect(waker: &Waker, timeout: Duration) -> Option<TonexMidi> {
    let deadline = Instant::now() + timeout;
    loop {
        if let Ok(d) = TonexMidi::connect(Arc::clone(waker), NAME) {
            return Some(d);
        }
        if Instant::now() >= deadline {
            return None;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
}

fn main() {
    let leave_ram = std::env::args().any(|a| a == "--leave-ram-first");
    let waker: Waker = Arc::new(|| {});
    let Some(mut dev) = connect(&waker, Duration::from_secs(1)) else {
        eprintln!("No ToneX One on MIDI");
        std::process::exit(2);
    };
    if leave_ram {
        let deadline = Instant::now() + Duration::from_secs(3);
        let mut from_ram = None;
        while Instant::now() < deadline && from_ram.is_none() {
            if let Some(TonexEvent::HelloReply(h)) = dev.poll_timeout(Duration::from_millis(50)) {
                from_ram = Some(!h.installed);
                println!("Pedal before: v{}.{}.{} from {}", h.fw.0, h.fw.1, h.fw.2, if h.installed { "flash" } else { "RAM" });
            }
        }
        if from_ram == Some(true) {
            println!("Leaving the RAM firmware: reboot_to_installed");
            let _ = dev.reboot_to_installed();
            drop(dev);
            std::thread::sleep(Duration::from_millis(1500));
            dev = match connect(&waker, Duration::from_secs(15)) {
                Some(d) => d,
                None => {
                    eprintln!("The pedal didn't come back after reboot_to_installed");
                    std::process::exit(2);
                }
            };
        }
    }
    let report = fw_probe::run(dev, waker, &mut |line| println!("{line}"));
    println!("{}", serde_json::to_string(&report).unwrap_or_default());
    std::process::exit(if report.passed { 0 } else { 1 });
}
