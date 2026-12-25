//! The hardware check (#25, firmware with SysEx 0x0E: `PedalFw::hw_check`): a read-only report of
//! what software can see of the board, so reports from different units show board revisions, and
//! each LED's colour order, for units whose ALT LED lights green and blue the other way round.
//!
//! The pedal keeps the colour order in flash when OpenRig is installed. This app also remembers it
//! for each pedal (by chip ID, in its data folder), so a RAM boot gets it back on connect.

use pod_midi::tonex::{Board, TonexEvent, TonexMidi, HW_REPORT_WORDS};
use std::path::PathBuf;
use std::time::Instant;

/// The report word with the ALT colour order the pedal read from its LED fingerprint at power-up
/// (fw v1.3.76 `board_led_alt_detected`): 0 as wired, 1 green and blue swapped, 0x7F unclear.
const ALT_DETECTED_WORD: usize = 47;

/// Each LED's colour order, as the pedal reports it: BASS, MID, TREBLE, ALT.
pub type LedOrders = [u8; 4];

/// The order of LEDs in [`LedOrders`], with their names on the pedal.
pub const LED_NAMES: [&str; 4] = ["BASS", "MID", "TREBLE", "ALT"];

/// How each colour order lights the LED's three pins (fw board.c LED_ORDER): `ORDER_PINS[o][c]` =
/// the pin that colour `c` (red, green, blue) drives.
const ORDER_PINS: [[u8; 3]; 6] = [[0, 1, 2], [0, 2, 1], [1, 0, 2], [1, 2, 0], [2, 0, 1], [2, 1, 0]];

/// What a pin showed in the LED check: the colour seen when the app lit the pin wired for red,
/// green, then blue.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Seen {
    Red,
    Green,
    Blue,
}

impl Seen {
    pub const ALL: [Seen; 3] = [Seen::Red, Seen::Green, Seen::Blue];

    fn idx(self) -> u8 {
        self as u8
    }

    pub fn label(self) -> &'static str {
        match self {
            Seen::Red => "Red",
            Seen::Green => "Green",
            Seen::Blue => "Blue",
        }
    }
}

/// The colour order that makes an LED right, from what its pins showed in the check: `seen[p]` is
/// the colour pin `p` lit (asked in the usual order: the red pin first). `None` unless each colour
/// was seen once.
pub fn order_from_seen(seen: [Seen; 3]) -> Option<u8> {
    // Colour c must drive the pin that showed c.
    let mut pin_of = [u8::MAX; 3];
    for (p, s) in seen.iter().enumerate() {
        if pin_of[s.idx() as usize] != u8::MAX {
            return None;
        }
        pin_of[s.idx() as usize] = p as u8;
    }
    ORDER_PINS.iter().position(|o| *o == pin_of).map(|o| o as u8)
}

#[derive(Default)]
pub struct HwCheck {
    /// The last report and when it came.
    pub report: Option<(Instant, Vec<u32>)>,
    /// Each LED's colour order, as the pedal last reported it.
    pub orders: Option<LedOrders>,
    /// The last save's answer (0 saved, 1 unchanged, 2 not here: RAM boot, 3 failed).
    pub saved: Option<u8>,
    /// The orders were asked for on this connection.
    asked: bool,
}

impl HwCheck {
    /// A new connection: nothing known about it yet.
    pub fn reset(&mut self) {
        *self = Self::default();
    }

    /// Asks the connected pedal for its colour order once per connection (only the ToneX One has
    /// these LEDs), so a remembered order can be put back.
    pub fn on_connected(&mut self, dev: &mut TonexMidi, board: Board, supported: bool) {
        if supported && matches!(board, Board::ToneXOne | Board::ToneXOnePlus) && !self.asked {
            self.asked = true;
            let _ = dev.request_led_order();
        }
    }

    /// Takes the pedal's answers. A reported order that differs from the one remembered for this
    /// pedal is put back (and saved where OpenRig is installed).
    pub fn on_event(&mut self, ev: &TonexEvent, dev: Option<&mut TonexMidi>, chip_uid: Option<u64>) -> bool {
        match ev {
            TonexEvent::HwReport(words) => {
                self.report = Some((Instant::now(), words.clone()));
                true
            }
            TonexEvent::LedOrder { orders, saved } => {
                self.orders = Some(*orders);
                match saved {
                    Some(s) => {
                        self.saved = Some(*s);
                        remember(chip_uid, *orders);
                    }
                    None => {
                        if let (Some(want), Some(dev)) = (remembered(chip_uid), dev) {
                            if want != *orders {
                                let _ = dev.set_led_order(want, true);
                            }
                        }
                    }
                }
                true
            }
            _ => false,
        }
    }
}

/// Only a pedal that says who it is gets one: never another pedal's colour fix.
fn path(chip_uid: u64) -> PathBuf {
    pod_store::data_dir().join(format!("led_order_{chip_uid:016X}.txt"))
}

/// The colour order remembered for this pedal, if one was set.
fn remembered(chip_uid: Option<u64>) -> Option<LedOrders> {
    let text = pod_store::read_text(&path(chip_uid?))?;
    let v: Vec<u8> = text.split_whitespace().filter_map(|t| t.parse().ok()).filter(|&o| o < 6).collect();
    <LedOrders>::try_from(v).ok()
}

fn remember(chip_uid: Option<u64>, orders: LedOrders) {
    let Some(uid) = chip_uid else { return };
    let text = orders.map(|o| o.to_string()).join(" ");
    let _ = pod_store::write_atomic(&path(uid), text.as_bytes());
}

/// The report as text to paste into a GitHub issue: the facts by name, then every word.
/// `led_order`: each LED's colour order, and whether the user's LED check set it just now.
pub fn report_text(
    words: &[u32],
    pedal: &str,
    fw: &str,
    chip_uid: Option<u64>,
    led_order: Option<(LedOrders, bool)>,
) -> String {
    let w = |i: usize| words.get(i).copied().unwrap_or(0);
    let mut s = format!("OpenRig hardware report · {pedal} · firmware {fw}\n");
    if let Some(uid) = chip_uid {
        s += &format!("chip ID {uid:016X}\n");
    }
    if words.len() < HW_REPORT_WORDS || w(0) != 1 {
        s += &format!("(layout {} with {} words)\n", w(0), words.len());
    }
    s += &format!("silicon DIGPROG {:08X} · boot SBMR1 {:08X} SBMR2 {:08X}\n", w(1), w(2), w(3));
    let i2c: Vec<String> = (0x08u32..=0x77)
        .filter(|a| w(39 + (*a as usize >> 5)) & (1 << (a & 31)) != 0)
        .map(|a| format!("0x{a:02X}"))
        .collect();
    s += &format!("I2C answers at: {}\n", if i2c.is_empty() { "none".into() } else { i2c.join(" ") });
    let led = |i: usize| (w(43 + i) & 0xFFFF, w(43 + i) >> 16);
    let mv = |c: u32| c * 3300 / 4095;
    // A pedal whose firmware doesn't read its LEDs (the TONEX Pedal) reports zeros.
    let has_fingerprint = (0..4).any(|i| w(43 + i) != 0);
    if !has_fingerprint {
        s += &format!("LED fingerprint: not read on this pedal\n");
    }
    for (i, name) in ["BASS red", "ALT red", "ALT green", "ALT blue"].iter().enumerate().filter(|_| has_fingerprint) {
        let (a, b) = led(i);
        s += &format!("{name:<9} pin {:>4} mV (100k) {:>4} mV (22k)\n", mv(a), mv(b));
    }
    // Word 47 (fw v1.3.76): the ALT colour order the pedal read from that fingerprint at power-up.
    if has_fingerprint && words.len() > ALT_DETECTED_WORD {
        let how = match w(ALT_DETECTED_WORD) {
            0 => "as wired",
            1 => "green and blue swapped",
            0x7F => "unclear, left as wired",
            _ => "not read",
        };
        s += &format!("ALT colours at power-up: {how} (from the fingerprint)\n");
    }
    if let Some((orders, checked)) = led_order {
        let o = orders.map(|o| o.to_string()).join(" ");
        let how = if checked { "from the LED check just now" } else { "LED check not run" };
        s += &format!("LED colour order (BASS MID TREBLE ALT): {o} ({how})\n");
    }
    s += "words:";
    for (i, v) in words.iter().enumerate() {
        if i % 8 == 0 {
            s += &format!("\n{i:02}:");
        }
        s += &format!(" {v:08X}");
    }
    s.push('\n');
    s
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_led_check_finds_the_order_that_puts_each_colour_right() {
        use Seen::*;
        assert_eq!(order_from_seen([Red, Green, Blue]), Some(0), "as wired");
        assert_eq!(order_from_seen([Red, Blue, Green]), Some(1), "PeeWee2023's ALT: green and blue swapped");
        assert_eq!(order_from_seen([Green, Red, Blue]), Some(2));
        assert_eq!(order_from_seen([Red, Red, Blue]), None, "each colour once");
        // Every order: lighting colour c on pin ORDER_PINS[o][c] shows c.
        for (o, pins) in ORDER_PINS.iter().enumerate() {
            let mut seen = [Red; 3];
            for (c, &p) in pins.iter().enumerate() {
                seen[p as usize] = Seen::ALL[c];
            }
            assert_eq!(order_from_seen(seen), Some(o as u8));
        }
    }

    #[test]
    fn the_report_names_what_it_found() {
        let mut w = vec![0u32; HW_REPORT_WORDS];
        w[0] = 1;
        w[1] = 0x006C_0001;
        w[39] = 1 << 0x10; // the AK4619 at 0x10
        w[46] = 2000 | (1900 << 16);
        let t = report_text(&w, "ToneX One", "v1.3.74-pedal.8", Some(0x1F48_71D7_68E2_B989), Some(([0, 0, 0, 1], true)));
        assert!(t.contains("chip ID 1F4871D768E2B989"));
        assert!(t.contains("DIGPROG 006C0001"));
        assert!(t.contains("I2C answers at: 0x10\n"));
        assert!(t.contains("ALT blue  pin 1611 mV (100k) 1531 mV (22k)"));
        assert!(t.contains("40: 00000000"));
        assert!(t.contains("LED colour order (BASS MID TREBLE ALT): 0 0 0 1 (from the LED check just now)"));
        let mut z = w.clone();
        z[46] = 0;
        let t = report_text(&z, "ToneX Pedal", "v1.3.74-pedal.8", None, None);
        assert!(t.contains("LED fingerprint: not read on this pedal\n") && !t.contains("ALT blue"));
        assert!(!t.contains("ALT colours at power-up"), "a 47-word report (v1.3.75) has no detection");
        let mut d = w.clone();
        d.push(1);
        let t = report_text(&d, "ToneX One", "v1.3.76-pedal.10", None, None);
        assert!(t.contains("ALT colours at power-up: green and blue swapped (from the fingerprint)\n"));
        *d.last_mut().unwrap() = 0x7F;
        assert!(report_text(&d, "ToneX One", "v1.3.76", None, None).contains("unclear, left as wired"));
    }

    #[test]
    fn led_order_probe_runs_on_tonex_one_and_tonex_one_plus() {
        use std::sync::{Arc, Mutex};
        use std::time::Duration;
        struct CaptureOut(Arc<Mutex<Vec<Vec<u8>>>>);
        impl openrig_midi::OutputPort for CaptureOut {
            fn send(&mut self, b: &[u8]) -> bool {
                self.0.lock().unwrap().push(b.to_vec());
                true
            }
        }
        struct CaptureBackend(Arc<Mutex<Vec<Vec<u8>>>>);
        impl openrig_midi::Backend for CaptureBackend {
            fn inputs(&mut self) -> Vec<(String, String)> { vec![("in".into(), "ToneX One+".into())] }
            fn outputs(&mut self) -> Vec<(String, String)> { vec![("out".into(), "ToneX One+".into())] }
            fn open_input(&mut self, _: &str, _: openrig_midi::InputSink) -> Result<openrig_midi::InputConnection, String> {
                Ok(Box::new(()))
            }
            fn open_output(&mut self, _: &str) -> Result<Box<dyn openrig_midi::OutputPort>, String> {
                Ok(Box::new(CaptureOut(Arc::clone(&self.0))))
            }
        }
        let sent = Arc::new(Mutex::new(Vec::new()));
        let mut backend = CaptureBackend(Arc::clone(&sent));
        let mut dev = TonexMidi::ports_via_key(&mut backend, "in", "out", "ToneX One+".into(), Arc::new(|| {}), "test", false)
            .unwrap()
            .open();
        let mut hw = HwCheck::default();
        hw.on_connected(&mut dev, Board::ToneXOnePlus, true);
        let deadline = Instant::now() + Duration::from_secs(1);
        let mut saw_led_req = false;
        while Instant::now() < deadline {
            if sent.lock().unwrap().iter().any(|m| m.len() >= 6 && m[4] == 0x0E) {
                saw_led_req = true;
                break;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(saw_led_req, "HwCheck::on_connected must query LED order on ToneX One+");
    }
}
