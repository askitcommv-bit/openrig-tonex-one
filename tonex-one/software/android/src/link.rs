//! The pedal link on its own thread: finds the ToneX One, connects, follows it, and keeps a
//! [`View`] the UI draws from.
//!
//! The link goes through `openrig_midi`'s OS port layer ([`OsBackend`]: Android's MIDI API on
//! Android) and the unchanged ToneX protocol (`pod_midi::tonex`, [`TonexMidi::connect_via`]). A
//! [`RawTap`] in between keeps copies of chosen raw messages for the link check's byte
//! comparisons; it changes nothing on the way.
//!
//! Threading: the UI only queues [`Cmd`]s and reads the [`View`]. Everything that can block
//! (listing ports, opening them, waiting for answers) runs on the `openrig-link` thread.

use crate::checks::{self, CheckKind, CheckProgress, CheckResult};
use crate::fw_probe;
use openrig_midi::{Backend, InputConnection, InputSink, OsBackend, OutputPort};
use pod_midi::tonex::{HelloReply, PresetEntry, TonexEvent, TonexMidi, Waker, MIDI_IN_CLIENT, PORT_MATCH};
use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{channel, Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// The name the pedal is told in HELLO (16 characters at most).
pub const EDITOR_NAME: &str = "OpenRig Android";

/// How often the link looks for the pedal while it isn't connected, and checks it's still there
/// while it is.
const WATCH_EVERY: Duration = Duration::from_millis(700);
/// The legacy PING, which keeps the session an editor and proves the output still works.
const PING_EVERY: Duration = Duration::from_secs(2);
const LOG_LINES: usize = 60;

/// Copies of raw pedal messages with one reply opcode, while armed; byte counters always.
#[derive(Default)]
pub struct RawTap {
    armed: Mutex<Option<(u8, Vec<Vec<u8>>)>>,
    pub rx_bytes: AtomicU64,
    pub rx_msgs: AtomicU64,
    pub tx_bytes: AtomicU64,
    pub tx_msgs: AtomicU64,
    /// Longest message seen in each direction.
    pub rx_largest: AtomicU64,
    pub tx_largest: AtomicU64,
}

impl RawTap {
    /// Starts keeping every pedal message `F0 7D 4E 32 <opcode> …`, dropping what was kept before.
    pub fn arm(&self, opcode: u8) {
        if let Ok(mut a) = self.armed.lock() {
            *a = Some((opcode, Vec::new()));
        }
    }

    /// What was kept since [`Self::arm`], in arrival order; disarms.
    pub fn take(&self) -> Vec<Vec<u8>> {
        self.armed.lock().ok().and_then(|mut a| a.take()).map(|(_, v)| v).unwrap_or_default()
    }

    fn record_rx(&self, m: &[u8]) {
        self.rx_bytes.fetch_add(m.len() as u64, Ordering::Relaxed);
        self.rx_msgs.fetch_add(1, Ordering::Relaxed);
        self.rx_largest.fetch_max(m.len() as u64, Ordering::Relaxed);
        if m.len() > 5 && m[..4] == [0xF0, 0x7D, 0x4E, 0x32] {
            if let Ok(mut a) = self.armed.lock() {
                if let Some((op, kept)) = a.as_mut() {
                    if m[4] == *op {
                        kept.push(m.to_vec());
                    }
                }
            }
        }
    }

    fn record_tx(&self, m: &[u8]) {
        self.tx_bytes.fetch_add(m.len() as u64, Ordering::Relaxed);
        self.tx_msgs.fetch_add(1, Ordering::Relaxed);
        self.tx_largest.fetch_max(m.len() as u64, Ordering::Relaxed);
    }
}

/// A port layer with a [`RawTap`] on it.
struct Tapped<B> {
    inner: B,
    tap: Arc<RawTap>,
}

struct TapOut {
    port: Box<dyn OutputPort>,
    tap: Arc<RawTap>,
}

impl OutputPort for TapOut {
    fn send(&mut self, bytes: &[u8]) -> bool {
        self.tap.record_tx(bytes);
        self.port.send(bytes)
    }
}

impl<B: Backend> Backend for Tapped<B> {
    fn inputs(&mut self) -> Vec<(String, String)> {
        self.inner.inputs()
    }

    fn outputs(&mut self) -> Vec<(String, String)> {
        self.inner.outputs()
    }

    fn open_input(&mut self, key: &str, mut sink: InputSink) -> Result<InputConnection, String> {
        let tap = Arc::clone(&self.tap);
        self.inner.open_input(
            key,
            Box::new(move |m: &[u8]| {
                tap.record_rx(m);
                sink(m)
            }),
        )
    }

    fn open_output(&mut self, key: &str) -> Result<Box<dyn OutputPort>, String> {
        let port = self.inner.open_output(key)?;
        Ok(Box::new(TapOut { port, tap: Arc::clone(&self.tap) }))
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Status {
    /// No ToneX One on Android's MIDI list.
    Searching,
    /// Seen; opening the ports.
    Connecting,
    Connected,
}

/// Everything the UI shows. Written by the link thread, read (cloned) by the UI each frame.
#[derive(Clone)]
pub struct View {
    pub status: Status,
    /// When the current status began.
    pub since: Instant,
    pub port: String,
    pub hello: Option<HelloReply>,
    pub presets: Vec<PresetEntry>,
    pub active: Option<u8>,
    /// A preset the app asked for, not yet confirmed by the pedal.
    pub pending: Option<(u8, Instant)>,
    /// The last preset change made on the pedal (footswitch, controller), when it arrived.
    pub from_pedal: Option<(u8, Instant)>,
    /// Ports open → session ready, of the last connection.
    pub connect_ms: Option<f32>,
    /// Session ready → full preset list in, of the last connection.
    pub list_ms: Option<f32>,
    /// Each app preset change: asked → confirmed by the pedal.
    pub select_ms: Vec<f32>,
    /// The pending change came from a controller press (logged as `what`).
    pub pending_from: Option<String>,
    /// Each controller preset change: Bluetooth message in → confirmed by the pedal.
    pub controller_ms: Vec<f32>,
    pub connects: u32,
    /// Connections that ended without the app asking (unplug, power loss, a stalled port).
    pub drops: u32,
    pub log: VecDeque<(Instant, String)>,
    pub check: Option<CheckProgress>,
    pub results: Vec<CheckResult>,
    pub rx_bytes: u64,
    pub tx_bytes: u64,
    pub rx_largest: u64,
    pub tx_largest: u64,
    /// Why the last connection attempt failed.
    pub error: Option<String>,
    /// Longest time the pedal sent nothing while connected (it answers the 2 s ping), in ms: a
    /// pedal browning out on the tablet's USB power shows up here or as a drop.
    pub max_silence_ms: f32,
    /// The full link check is running (it has run once this app run when set and `check` is None).
    pub suite: Option<&'static str>,
    /// The firmware probe: "running", "passed" or "failed" (with the reason) once started.
    pub probe: Option<String>,
}

impl Default for View {
    fn default() -> Self {
        View {
            status: Status::Searching,
            since: Instant::now(),
            port: String::new(),
            hello: None,
            presets: Vec::new(),
            active: None,
            pending: None,
            from_pedal: None,
            connect_ms: None,
            list_ms: None,
            select_ms: Vec::new(),
            pending_from: None,
            controller_ms: Vec::new(),
            connects: 0,
            drops: 0,
            log: VecDeque::new(),
            check: None,
            results: Vec::new(),
            rx_bytes: 0,
            tx_bytes: 0,
            rx_largest: 0,
            tx_largest: 0,
            error: None,
            max_silence_ms: 0.0,
            suite: None,
            probe: None,
        }
    }
}

impl View {
    pub fn note(&mut self, line: impl Into<String>) {
        let line = line.into();
        log::info!("{line}");
        crate::record::line(&line);
        self.log.push_front((Instant::now(), line));
        self.log.truncate(LOG_LINES);
    }

    pub fn fw(&self) -> Option<(u8, u8, u8)> {
        self.hello.map(|h| h.fw)
    }

    /// Whether any preset holds edits made on the pedal that aren't saved: switching away from it
    /// would let the pedal's auto-save write them to flash.
    pub fn has_unsaved(&self) -> bool {
        self.presets.iter().any(|p| p.unsaved)
    }
}

pub enum Cmd {
    Select(u8),
    /// A press on a MIDI controller (Bluetooth), received at `at`; `what` says which, for the log.
    Controller { action: Action, at: Instant, what: String },
    Refresh,
    Run(CheckKind),
    /// Every check in turn ([`SUITE`]).
    RunSuite,
    /// The firmware updater probe ([`fw_probe`]): loader, RAM boot, back to the installed
    /// firmware. No flash write.
    FirmwareProbe,
}

/// What a controller press asks for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Action {
    /// The next (+1) or previous (-1) preset that holds something, wrapping around.
    Step(i8),
    /// Preset slot index.
    Slot(u8),
}

/// The full link check: what the proof of concept has to answer, in one go.
pub const SUITE: [CheckKind; 3] = [
    CheckKind::SetlistRead { runs: 100 },
    CheckKind::FlashRead { runs: 1000 },
    CheckKind::Switching { rounds: 40 },
];

/// With this file in the app's files folder (`adb push`), the full check starts by itself once
/// the pedal is connected: for a run with the pedal in the tablet's only USB port, where adb
/// can't reach the tablet.
pub const AUTORUN_MARKER: &str = "autorun";

/// The UI's handle on the link thread.
pub struct Link {
    cmds: Sender<Cmd>,
    pub view: Arc<Mutex<View>>,
    /// Stops a running check.
    pub cancel: Arc<AtomicBool>,
}

impl Link {
    /// Starts the link thread. `repaint` runs whenever the [`View`] changed.
    pub fn start(repaint: Waker) -> Link {
        let (cmds, rx) = channel();
        let view = Arc::new(Mutex::new(View::default()));
        let cancel = Arc::new(AtomicBool::new(false));
        let ctx = Ctx { view: Arc::clone(&view), cancel: Arc::clone(&cancel), repaint, tap: Arc::new(RawTap::default()) };
        std::thread::Builder::new()
            .name("openrig-link".into())
            .spawn(move || run(rx, ctx))
            .expect("spawn the link thread");
        Link { cmds, view, cancel }
    }

    pub fn send(&self, cmd: Cmd) {
        if matches!(cmd, Cmd::Run(_) | Cmd::RunSuite) {
            self.cancel.store(false, Ordering::Relaxed);
        }
        let _ = self.cmds.send(cmd);
    }

    /// A sender for another thread (the controller) to queue commands with.
    pub fn sender(&self) -> Sender<Cmd> {
        self.cmds.clone()
    }

    pub fn snapshot(&self) -> View {
        self.view.lock().map(|v| v.clone()).unwrap_or_default()
    }
}

/// What the link thread shares with the UI.
pub struct Ctx {
    pub view: Arc<Mutex<View>>,
    pub cancel: Arc<AtomicBool>,
    pub repaint: Waker,
    pub tap: Arc<RawTap>,
}

impl Ctx {
    /// Changes the view and asks the UI to draw it.
    pub fn update<R>(&self, f: impl FnOnce(&mut View) -> R) -> R {
        let r = {
            let mut v = self.view.lock().unwrap_or_else(|p| p.into_inner());
            let r = f(&mut v);
            v.rx_bytes = self.tap.rx_bytes.load(Ordering::Relaxed);
            v.tx_bytes = self.tap.tx_bytes.load(Ordering::Relaxed);
            v.rx_largest = self.tap.rx_largest.load(Ordering::Relaxed);
            v.tx_largest = self.tap.tx_largest.load(Ordering::Relaxed);
            r
        };
        (self.repaint)();
        r
    }

    pub fn cancelled(&self) -> bool {
        self.cancel.load(Ordering::Relaxed)
    }

    fn set_status(&self, status: Status) {
        self.update(|v| {
            if v.status != status {
                v.status = status;
                v.since = Instant::now();
            }
        });
    }
}

fn pedal_present(lister: &mut OsBackend) -> Option<String> {
    lister.inputs().into_iter().map(|(_, name)| name).find(|n| n.contains(PORT_MATCH))
}

fn run(cmds: Receiver<Cmd>, ctx: Ctx) {
    let mut lister = OsBackend::new("openrig-watch");
    #[cfg(target_os = "android")]
    if let Err(e) = openrig_midi::android::check() {
        ctx.update(|v| {
            v.error = Some(e.clone());
            v.note(format!("Android MIDI unavailable: {e}"));
        });
    }
    ctx.update(|v| v.note("Looking for the ToneX One on Android's MIDI list"));
    loop {
        let Some(name) = pedal_present(&mut lister) else {
            ctx.set_status(Status::Searching);
            // Commands that need the pedal wait for nothing: drop them.
            match cmds.recv_timeout(WATCH_EVERY) {
                Ok(Cmd::Controller { what, .. }) => {
                    ctx.update(|v| v.note(format!("{what}: no pedal connected")));
                    continue;
                }
                Ok(_) | Err(RecvTimeoutError::Timeout) => continue,
                Err(RecvTimeoutError::Disconnected) => return,
            }
        };
        ctx.set_status(Status::Connecting);
        ctx.update(|v| v.note(format!("Found \"{name}\", opening it")));
        let mut backend = Tapped { inner: OsBackend::new(MIDI_IN_CLIENT), tap: Arc::clone(&ctx.tap) };
        let t0 = Instant::now();
        match TonexMidi::connect_via(&mut backend, Arc::clone(&ctx.repaint), EDITOR_NAME) {
            Ok(dev) => {
                let open_ms = t0.elapsed().as_secs_f32() * 1000.0;
                let ended = session(dev, open_ms, &cmds, &ctx, &mut lister);
                match ended {
                    End::Dropped(why) => ctx.update(|v| {
                        v.drops += 1;
                        v.note(format!("Link lost: {why}"));
                    }),
                    End::Probe => {}
                    End::Quit => return,
                }
            }
            Err(e) => {
                ctx.update(|v| {
                    v.error = Some(format!("{e:#}"));
                    v.note(format!("Couldn't open the pedal: {e:#}"));
                });
                std::thread::sleep(Duration::from_secs(1));
            }
        }
    }
}

enum End {
    Dropped(String),
    /// The firmware probe rebooted the pedal (it's back on its installed firmware): reconnect.
    Probe,
    Quit,
}

/// Applies one pedal event to the view (everything a check doesn't consume itself).
pub fn apply_event(ctx: &Ctx, dev: &mut TonexMidi, ev: TonexEvent, session_start: Instant) {
    match ev {
        TonexEvent::HelloReply(h) => {
            dev.set_firmware(Some(h.fw));
            ctx.update(|v| {
                v.hello = Some(h);
                v.active = Some(h.active_slot);
                v.note(format!(
                    "Pedal: firmware v{}.{}.{}, {} presets, {}",
                    h.fw.0,
                    h.fw.1,
                    h.fw.2,
                    h.slots,
                    if h.installed { "running from flash" } else { "running from RAM" }
                ));
            });
        }
        TonexEvent::Presets { active_slot, slots } => ctx.update(|v| {
            let first = v.presets.is_empty();
            v.presets = slots;
            v.active = Some(active_slot);
            if first {
                let ms = session_start.elapsed().as_secs_f32() * 1000.0;
                v.list_ms = Some(ms);
                v.note(format!("Preset list in: {} presets, active {} ({ms:.0} ms after connecting)", v.presets.len(), active_slot + 1));
            }
            if let Some((slot, t)) = v.pending {
                if slot == active_slot {
                    let ms = t.elapsed().as_secs_f32() * 1000.0;
                    v.pending = None;
                    match v.pending_from.take() {
                        Some(what) => {
                            v.controller_ms.push(ms);
                            v.note(format!("{what}: preset {} active ({ms:.0} ms, Bluetooth message in → pedal confirmed)", slot + 1));
                        }
                        None => {
                            v.select_ms.push(ms);
                            v.note(format!("Preset {} active ({ms:.0} ms, asked → confirmed)", slot + 1));
                        }
                    }
                }
            }
        }),
        TonexEvent::SlotSelected(slot) => ctx.update(|v| {
            if v.pending.is_some_and(|(s, _)| s == slot) {
                return;
            }
            v.active = Some(slot);
            v.from_pedal = Some((slot, Instant::now()));
            let name = v.presets.get(slot as usize).map(|p| p.name.clone()).unwrap_or_default();
            v.note(format!("Pedal switched to preset {} {name}", slot + 1));
        }),
        TonexEvent::PedalError { cmd, code } => ctx.update(|v| v.note(format!("Pedal refused command 0x{cmd:02X}: {code:?}"))),
        _ => {}
    }
}

fn run_check(kind: CheckKind, dev: &mut TonexMidi, ctx: &Ctx, start: Instant) {
    let result = checks::run(kind, dev, ctx, start);
    let json = serde_json::to_string(&result).unwrap_or_default();
    log::info!("OPENRIG_POC_RESULT {json}");
    crate::record::result(&json);
    ctx.update(|v| {
        v.check = None;
        v.note(result.summary());
        v.results.insert(0, result);
    });
}

fn run_suite(dev: &mut TonexMidi, ctx: &Ctx, start: Instant) {
    ctx.update(|v| {
        v.suite = Some("running");
        let fw = v.fw().map(|(a, b, c)| format!("v{a}.{b}.{c}")).unwrap_or_else(|| "?".into());
        let active = v.active.map(|a| a.to_string()).unwrap_or_else(|| "?".into());
        v.note(format!("Full link check: firmware {fw}, active slot index {active}, port \"{}\"", v.port));
    });
    for kind in SUITE {
        if ctx.cancelled() {
            break;
        }
        run_check(kind, dev, ctx, start);
    }
    let _ = dev.request_presets();
    ctx.update(|v| {
        v.suite = Some("done");
        let active = v.active.map(|a| a.to_string()).unwrap_or_else(|| "?".into());
        v.note(format!(
            "Full link check done: {} of {} checks passed, active slot index {active}, {} drops, longest silence {:.0} ms",
            v.results.iter().take(SUITE.len()).filter(|r| r.passed()).count(),
            SUITE.len(),
            v.drops,
            v.max_silence_ms
        ));
    });
}

/// Runs the firmware probe on the session's pedal, records its report, and ends the session (the
/// pedal rebooted twice; the link reconnects to it).
fn firmware_probe(dev: TonexMidi, ctx: &Ctx) -> End {
    ctx.update(|v| {
        v.probe = Some("running".into());
        v.note("Firmware probe: loader, RAM boot of the bundled firmware, back to the installed one (no flash write)");
    });
    let report = fw_probe::run(dev, Arc::clone(&ctx.repaint), &mut |line| ctx.update(|v| v.note(line)));
    let json = serde_json::to_string(&report).unwrap_or_default();
    log::info!("OPENRIG_FW_PROBE {json}");
    crate::record::result(&json);
    ctx.update(|v| {
        v.probe = Some(match &report.error {
            None => format!(
                "passed: loader {:.0} ms, RAM boot {:.0} ms ({:.0} KB/s), back on {} in {:.1} s total",
                report.sdp_appear_ms.unwrap_or(0.0),
                report.ram_boot_ms.unwrap_or(0.0),
                report.upload_kb_s.unwrap_or(0.0),
                report.after.fw,
                report.total_ms / 1000.0
            ),
            Some(e) => format!("failed: {e}"),
        });
    });
    End::Probe
}

fn session(mut dev: TonexMidi, open_ms: f32, cmds: &Receiver<Cmd>, ctx: &Ctx, lister: &mut OsBackend) -> End {
    let start = Instant::now();
    let port = dev.port_name().to_string();
    ctx.update(|v| {
        v.status = Status::Connected;
        v.since = start;
        v.port = port.clone();
        v.connect_ms = Some(open_ms);
        v.list_ms = None;
        v.presets.clear();
        v.pending = None;
        v.pending_from = None;
        v.error = None;
        v.connects += 1;
        v.note(format!("Connected to \"{port}\" (ports open in {open_ms:.0} ms)"));
    });
    let _ = dev.request_presets();
    let mut last_ping = Instant::now();
    let mut last_watch = Instant::now();
    let mut last_rx = (ctx.tap.rx_msgs.load(Ordering::Relaxed), Instant::now());
    let mut silence_from = Instant::now();
    loop {
        // The pedal answers every ping: the longest gap between its messages.
        let rx = ctx.tap.rx_msgs.load(Ordering::Relaxed);
        if rx != last_rx.0 {
            last_rx = (rx, Instant::now());
            silence_from = last_rx.1;
        } else {
            let gap = silence_from.elapsed().as_secs_f32() * 1000.0;
            let worse = ctx.view.lock().map(|v| gap > v.max_silence_ms).unwrap_or(false);
            if worse && gap > 2500.0 {
                ctx.update(|v| v.max_silence_ms = gap);
            }
        }
        let autorun = {
            let v = ctx.view.lock().unwrap_or_else(|p| p.into_inner());
            v.suite.is_none() && !v.presets.is_empty() && start.elapsed() > Duration::from_secs(3)
        } && crate::record::has(AUTORUN_MARKER);
        let probe = start.elapsed() > Duration::from_secs(2) && ctx.view.lock().map(|v| v.probe.is_none()).unwrap_or(false) && crate::record::has(fw_probe::MARKER);
        if probe {
            // Once: the marker goes before the pedal reboots.
            crate::record::write(fw_probe::MARKER, None);
            ctx.update(|v| v.note("Firmware probe marker found: starting the firmware probe"));
            return firmware_probe(dev, ctx);
        }
        if autorun {
            ctx.update(|v| v.note("Auto-run marker found: starting the full link check"));
            run_suite(&mut dev, ctx, start);
            continue;
        }
        loop {
            match cmds.try_recv() {
                Ok(Cmd::Controller { action, at, what }) => {
                    let target = ctx.update(|v| {
                        // Leaving a preset with unsaved pedal edits makes the pedal save it to
                        // flash; the proof of concept never writes flash.
                        if v.has_unsaved() {
                            v.note(format!("{what}: not switching, a preset has unsaved edits on the pedal"));
                            return None;
                        }
                        let filled: Vec<u8> = v.presets.iter().enumerate().filter(|(_, p)| p.filled).map(|(i, _)| i as u8).collect();
                        let target = match action {
                            Action::Slot(s) => filled.contains(&s).then_some(s),
                            Action::Step(d) => {
                                let cur = v.active.and_then(|a| filled.iter().position(|&s| s == a));
                                let n = filled.len() as i32;
                                (n > 0).then(|| {
                                    let i = match cur {
                                        Some(i) => (i as i32 + d as i32).rem_euclid(n),
                                        None => 0,
                                    };
                                    filled[i as usize]
                                })
                            }
                        };
                        match target {
                            Some(s) if Some(s) == v.active && filled.len() > 1 => v.note(format!("{what}: preset {} is already active", s + 1)),
                            Some(_) => {}
                            None => v.note(format!("{what}: no such preset on the pedal")),
                        }
                        target.filter(|&s| Some(s) != v.active).inspect(|&s| {
                            v.pending = Some((s, at));
                            v.pending_from = Some(what.clone());
                        })
                    });
                    if let Some(slot) = target {
                        if dev.select_slot(slot).and_then(|_| dev.request_presets()).is_err() {
                            return End::Dropped("sending failed".into());
                        }
                    }
                }
                Ok(Cmd::Select(slot)) => {
                    ctx.update(|v| {
                        v.pending = Some((slot, Instant::now()));
                        v.pending_from = None;
                    });
                    // The pedal doesn't report a preset change the app asked for: ask for the list,
                    // whose active slot confirms it.
                    if dev.select_slot(slot).and_then(|_| dev.request_presets()).is_err() {
                        return End::Dropped("sending failed".into());
                    }
                }
                Ok(Cmd::Refresh) => {
                    let _ = dev.request_presets();
                }
                Ok(Cmd::Run(kind)) => run_check(kind, &mut dev, ctx, start),
                Ok(Cmd::RunSuite) => run_suite(&mut dev, ctx, start),
                Ok(Cmd::FirmwareProbe) => return firmware_probe(dev, ctx),
                Err(std::sync::mpsc::TryRecvError::Empty) => break,
                Err(std::sync::mpsc::TryRecvError::Disconnected) => return End::Quit,
            }
        }
        if let Some(ev) = dev.poll_timeout(Duration::from_millis(15)) {
            apply_event(ctx, &mut dev, ev, start);
            while let Some(ev) = dev.poll() {
                apply_event(ctx, &mut dev, ev, start);
            }
        }
        if last_ping.elapsed() >= PING_EVERY {
            last_ping = Instant::now();
            if dev.ping().is_err() {
                return End::Dropped("the output port is gone".into());
            }
            ctx.update(|_| {});
        }
        if last_watch.elapsed() >= WATCH_EVERY {
            last_watch = Instant::now();
            if pedal_present(lister).is_none() {
                return End::Dropped("the ToneX One left Android's MIDI list (unplugged or lost power)".into());
            }
        }
    }
}
