//! Bluetooth MIDI controller test harness (proof of concept): one Bluetooth LE MIDI footswitch
//! (an M-VAVE Chocolate, or a phone running the OpenRig test pedal) drives the pedal through the
//! tablet. Scanning and connecting are core's (`openrig_midi::android::bluetooth`); this keeps one
//! controller remembered, reconnects it, opens its MIDI input and turns presses into [`Cmd`]s.
//!
//! Fixed test mapping (the port uses the app's MIDI maps and learn instead):
//! - CC 20-23 (value 64+) or Notes 60-63: switch A = previous preset, B = next, C = preset 1,
//!   D = preset 2.
//! - Program n: preset n + 1.
//!
//! Threading: like the link, everything that touches Android runs on the `openrig-controller`
//! thread; the UI queues [`CtlCmd`]s and reads the [`CtlView`].

use crate::link::{Action, Cmd, View};
use openrig_midi::{Backend, InputConnection, OsBackend};
use pod_midi::tonex::Waker;
use std::sync::mpsc::{channel, Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// The remembered controller: `address\tname`.
const REMEMBERED: &str = "bt-controller.txt";
const TICK: Duration = Duration::from_millis(250);
/// Wait between reconnect attempts to a remembered controller that's lost or not found.
const RETRY_EVERY: Duration = Duration::from_secs(4);
/// A connect that hasn't finished by then is abandoned and retried.
const CONNECT_TIMEOUT: Duration = Duration::from_secs(12);
const SCAN_MS: u32 = 12_000;

#[derive(Clone, Default)]
pub struct CtlView {
    /// Bluetooth LE is there and on.
    pub ready: bool,
    /// What stops it, in words ("Bluetooth is off", "Allow Nearby devices"…).
    pub blocked: Option<String>,
    pub needs_permission: bool,
    pub scanning: bool,
    /// `(address, name, rssi)` of BLE MIDI devices seen.
    pub found: Vec<(String, String, i32)>,
    /// The remembered controller `(address, name)`.
    pub remembered: Option<(String, String)>,
    /// Its state in words, and whether its input is open.
    pub state: String,
    pub listening: bool,
    pub messages: u32,
    /// The last message, in words, and when.
    pub last: Option<(String, Instant)>,
}

pub enum CtlCmd {
    AskPermission,
    Scan,
    /// Connect to and remember `(address, name)`.
    Use(String, String),
    Forget,
}

pub struct Controller {
    cmds: Sender<CtlCmd>,
    pub view: Arc<Mutex<CtlView>>,
}

impl Controller {
    /// Starts the controller thread; presses go to the pedal link through `link`, events into its
    /// log (`link_view`).
    pub fn start(link: Sender<Cmd>, link_view: Arc<Mutex<View>>, repaint: Waker) -> Controller {
        let (cmds, rx) = channel();
        let view = Arc::new(Mutex::new(CtlView::default()));
        let shared = Arc::clone(&view);
        std::thread::Builder::new()
            .name("openrig-controller".into())
            .spawn(move || run(rx, Shared { view: shared, link, link_view, repaint }))
            .expect("spawn the controller thread");
        Controller { cmds, view }
    }

    pub fn send(&self, cmd: CtlCmd) {
        let _ = self.cmds.send(cmd);
    }

    pub fn snapshot(&self) -> CtlView {
        self.view.lock().map(|v| v.clone()).unwrap_or_default()
    }
}

#[derive(Clone)]
struct Shared {
    view: Arc<Mutex<CtlView>>,
    link: Sender<Cmd>,
    link_view: Arc<Mutex<View>>,
    repaint: Waker,
}

impl Shared {
    fn update<R>(&self, f: impl FnOnce(&mut CtlView) -> R) -> R {
        let r = f(&mut self.view.lock().unwrap_or_else(|p| p.into_inner()));
        (self.repaint)();
        r
    }

    fn note(&self, line: String) {
        self.link_view.lock().unwrap_or_else(|p| p.into_inner()).note(line);
        (self.repaint)();
    }
}

fn remembered() -> Option<(String, String)> {
    let text = crate::record::read(REMEMBERED)?;
    let (a, n) = text.trim_end().split_once('\t')?;
    Some((a.to_string(), n.to_string()))
}

/// A controller message in words, and what it asks for (`None`: shown, nothing else).
pub fn interpret(m: &[u8]) -> (String, Option<Action>) {
    let ch = |s: u8| (s & 0x0F) + 1;
    let switch = |i: u8| -> Action {
        match i {
            0 => Action::Step(-1),
            1 => Action::Step(1),
            n => Action::Slot(n - 2),
        }
    };
    match m {
        [s, cc, val] if s & 0xF0 == 0xB0 => {
            let action = (20..=23).contains(cc).then(|| *val >= 64).filter(|&on| on).map(|_| switch(cc - 20));
            (format!("CC {cc} = {val} (ch {})", ch(*s)), action)
        }
        [s, note, vel] if s & 0xF0 == 0x90 && *vel > 0 => {
            let action = (60..=63).contains(note).then(|| switch(note - 60));
            (format!("Note {note} on (ch {})", ch(*s)), action)
        }
        [s, note, _] if s & 0xF0 == 0x80 || s & 0xF0 == 0x90 => (format!("Note {note} off (ch {})", ch(*s)), None),
        [s, p] if s & 0xF0 == 0xC0 => (format!("Program {} (ch {})", p + 1, ch(*s)), Some(Action::Slot(*p))),
        _ => (m.iter().map(|b| format!("{b:02X}")).collect::<Vec<_>>().join(" "), None),
    }
}

#[cfg(target_os = "android")]
fn run(cmds: Receiver<CtlCmd>, s: Shared) {
    use openrig_midi::android::bluetooth::{self as bt, Adapter, LinkState};
    let mut backend = OsBackend::new("openrig-controller");
    let mut input: Option<(InputConnection, String)> = None;
    let mut last_try: Option<Instant> = None;
    let mut last_state: Option<LinkState> = None;
    let rem = remembered();
    s.update(|v| v.remembered = rem.clone());
    loop {
        // Commands from the UI.
        match cmds.recv_timeout(TICK) {
            Ok(CtlCmd::AskPermission) => match bt::request_permissions() {
                Ok(()) => s.note(format!("Bluetooth: asking Android for {}", bt::missing_permissions().join(", "))),
                Err(e) => s.note(format!("Bluetooth: can't ask for the permission: {e}")),
            },
            Ok(CtlCmd::Scan) => match bt::start_scan(SCAN_MS) {
                Ok(()) => s.note("Bluetooth: looking for MIDI controllers".into()),
                Err(e) => s.note(format!("Bluetooth: can't scan: {e}")),
            },
            Ok(CtlCmd::Use(address, name)) => {
                bt::stop_scan();
                if let Some((old, _)) = s.view.lock().ok().and_then(|v| v.remembered.clone()) {
                    if old != address {
                        bt::disconnect(&old);
                    }
                }
                crate::record::write(REMEMBERED, Some(&format!("{address}\t{name}")));
                s.update(|v| v.remembered = Some((address.clone(), name.clone())));
                s.note(format!("Bluetooth: using \"{name}\" ({address})"));
                last_try = None;
            }
            Ok(CtlCmd::Forget) => {
                input = None;
                if let Some((address, name)) = s.view.lock().ok().and_then(|v| v.remembered.clone()) {
                    bt::disconnect(&address);
                    s.note(format!("Bluetooth: forgot \"{name}\""));
                }
                crate::record::write(REMEMBERED, None);
                s.update(|v| {
                    v.remembered = None;
                    v.listening = false;
                });
                last_state = None;
            }
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => return,
        }

        // What's in the way.
        let missing = bt::missing_permissions();
        let adapter = bt::adapter();
        let blocked = match adapter {
            Adapter::Missing => Some("This device has no Bluetooth LE".to_string()),
            Adapter::Off => Some("Bluetooth is off".to_string()),
            Adapter::On if !missing.is_empty() => Some("Allow \"Nearby devices\" to use Bluetooth controllers".to_string()),
            Adapter::On => None,
        };
        let ready = blocked.is_none();
        let found: Vec<(String, String, i32)> = if ready { bt::found().into_iter().map(|f| (f.address, f.name, f.rssi)).collect() } else { Vec::new() };
        let scanning = ready && bt::scanning();

        // Keep the remembered controller connected, and its input open.
        let rem = s.view.lock().ok().and_then(|v| v.remembered.clone());
        let mut state = String::new();
        if let (true, Some((address, name))) = (ready, rem) {
            let link = bt::links().into_iter().find(|l| l.address == address);
            let st = link.as_ref().map(|l| l.state);
            let stale = link.as_ref().is_some_and(|l| l.state == LinkState::Connecting && l.age_ms > CONNECT_TIMEOUT.as_millis() as u64);
            let due = last_try.is_none_or(|t| t.elapsed() >= RETRY_EVERY);
            if (link.is_none() || matches!(st, Some(LinkState::Lost | LinkState::Failed)) || stale) && due {
                last_try = Some(Instant::now());
                if let Err(e) = bt::connect(&address, &name) {
                    s.note(format!("Bluetooth: {e}"));
                }
            }
            if st != last_state {
                match st {
                    Some(LinkState::Connected) => s.note(format!("Bluetooth: \"{name}\" connected")),
                    Some(LinkState::Lost) => s.note(format!("Bluetooth: \"{name}\" lost (out of range or off), reconnecting")),
                    Some(LinkState::Failed) => s.note(format!("Bluetooth: couldn't open \"{name}\", retrying")),
                    _ => {}
                }
                last_state = st;
            }
            state = match st {
                Some(LinkState::Connected) => "Connected".into(),
                Some(LinkState::Connecting) | None => "Connecting… (switch it on, in range)".into(),
                Some(LinkState::Lost) => "Lost: reconnecting".into(),
                Some(LinkState::Failed) => "Couldn't open it: retrying".into(),
            };
            match (&link, &input) {
                (Some(l), None) if l.state == LinkState::Connected => {
                    if let Some((key, port)) = backend.inputs().into_iter().find(|(k, _)| l.owns_port(k)) {
                        let sink_shared = s.clone();
                        let opened = backend.open_input(&key, Box::new(move |m: &[u8]| on_message(&sink_shared, m)));
                        match opened {
                            Ok(conn) => {
                                s.note(format!("Bluetooth: listening to \"{port}\""));
                                input = Some((conn, l.address.clone()));
                            }
                            Err(e) => s.note(format!("Bluetooth: couldn't open its MIDI input: {e}")),
                        }
                    }
                }
                (l, Some(_)) if l.as_ref().is_none_or(|l| l.state != LinkState::Connected) => input = None,
                _ => {}
            }
        } else if input.is_some() {
            input = None;
        }
        let listening = input.is_some();
        s.update(|v| {
            v.ready = ready;
            v.needs_permission = adapter == Adapter::On && !missing.is_empty();
            v.blocked = blocked;
            v.found = found;
            v.scanning = scanning;
            v.state = state;
            v.listening = listening;
        });
    }
}

/// A whole MIDI message from the controller (on a system binder thread).
fn on_message(s: &Shared, m: &[u8]) {
    let at = Instant::now();
    if m.first().is_some_and(|&b| b >= 0xF8) {
        return; // Clock and other real-time bytes.
    }
    let (what, action) = interpret(m);
    s.update(|v| {
        v.messages += 1;
        v.last = Some((what.clone(), at));
    });
    crate::record::line(&format!("Bluetooth {what}"));
    if let Some(action) = action {
        let _ = s.link.send(Cmd::Controller { action, at, what: format!("Bluetooth {what}") });
    }
}

#[cfg(not(target_os = "android"))]
fn run(cmds: Receiver<CtlCmd>, s: Shared) {
    // Bluetooth MIDI here is Android's; nothing to do elsewhere.
    s.update(|v| v.blocked = Some("Bluetooth controllers: Android only in this build".into()));
    while cmds.recv().is_ok() {}
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn switches_and_programs_map_to_actions() {
        assert_eq!(interpret(&[0xB0, 20, 127]).1, Some(Action::Step(-1)));
        assert_eq!(interpret(&[0xB0, 21, 127]).1, Some(Action::Step(1)));
        assert_eq!(interpret(&[0xB0, 22, 127]).1, Some(Action::Slot(0)));
        assert_eq!(interpret(&[0xB0, 23, 127]).1, Some(Action::Slot(1)));
        assert_eq!(interpret(&[0xB0, 21, 0]).1, None, "a release does nothing");
        assert_eq!(interpret(&[0x90, 61, 100]).1, Some(Action::Step(1)));
        assert_eq!(interpret(&[0x90, 61, 0]).1, None, "note on with velocity 0 is a release");
        assert_eq!(interpret(&[0xC0, 4]), ("Program 5 (ch 1)".to_string(), Some(Action::Slot(4))));
        assert_eq!(interpret(&[0xB0, 7, 127]).1, None);
    }
}
