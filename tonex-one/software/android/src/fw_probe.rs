//! Firmware updater probe: the desktop app's Step 1 path, end to end, measured, with **no flash
//! write**. The same code runs on Android (the PoC app's "Firmware probe" button or the
//! `fw-probe` marker) and on desktop (`cargo run -p openrig-tonex-android --example fw_probe
//! --release`), so the two can be compared on the same pedal.
//!
//! 1. Reads the pedal's state over MIDI: firmware, running from flash, active preset. Refuses to go
//!    on when the pedal runs firmware from RAM (it couldn't be put back) or holds unsaved edits
//!    (a reboot would lose them).
//! 2. USB devices as the OS lists them (Android).
//! 3. `reboot_to_sdp` (MIDI), then times the NXP SDP loader (1FC9:0135) appearing, the USB
//!    permission, and reads the loader's HAB status (nothing written: identity only).
//! 4. RAM boot of the bundled Open Firmware (`tonex_sdp::boot_ram_firmware_with_timeout`, the
//!    desktop's Step 1): RAM only, zero flash writes, timed per stage.
//! 5. Waits for the pedal's MIDI again: firmware and "running from RAM" from HELLO.
//! 6. `reboot_to_installed`: back to the firmware on flash, checked from HELLO, then the preset it
//!    was on, confirmed.
//!
//! Everything goes to the caller's log line by line and into a [`Report`] (JSON).

use pod_midi::tonex::{HelloReply, PresetEntry, TonexEvent, TonexMidi, Waker, MIDI_IN_CLIENT, PORT_MATCH};
use serde::Serialize;
use std::time::{Duration, Instant};

/// Starts the probe once when this file is in the app's files folder (deleted when it starts).
pub const MARKER: &str = "fw-probe";

/// The name the pedal is told in HELLO.
const EDITOR_NAME: &str = "OpenRig fw probe";
const SDP_APPEAR_TIMEOUT: Duration = Duration::from_secs(10);
const MIDI_BACK_TIMEOUT: Duration = Duration::from_secs(15);
const HELLO_TIMEOUT: Duration = Duration::from_secs(3);

/// What the pedal said about itself.
#[derive(Debug, Clone, Serialize, Default)]
pub struct PedalState {
    pub fw: String,
    pub from_flash: bool,
    pub active_slot: Option<u8>,
    pub presets: usize,
}

/// One probe run. Times in ms.
#[derive(Debug, Clone, Serialize, Default)]
pub struct Report {
    pub kind: &'static str,
    pub platform: &'static str,
    pub app: String,
    pub bundled_fw: &'static str,
    pub passed: bool,
    pub error: Option<String>,
    pub before: PedalState,
    pub usb_devices: Vec<String>,
    /// `reboot_to_sdp` sent → loader on the USB list.
    pub sdp_appear_ms: Option<f32>,
    /// Loader on the list → open (includes the permission prompt on Android).
    pub loader_open_ms: Option<f32>,
    pub permission_prompted: bool,
    pub transport: String,
    pub hab: Option<String>,
    /// The whole RAM boot (open → jump, plus the 600 ms settle the routine waits).
    pub ram_boot_ms: Option<f32>,
    /// First byte uploaded → jump sent.
    pub upload_ms: Option<f32>,
    pub upload_bytes: usize,
    pub upload_kb_s: Option<f32>,
    /// Jump → the pedal's MIDI back with HELLO answered.
    pub ram_fw_back_ms: Option<f32>,
    pub ram: PedalState,
    /// `reboot_to_installed` sent → MIDI back with HELLO answered.
    pub installed_back_ms: Option<f32>,
    pub after: PedalState,
    pub slot_restored: bool,
    pub total_ms: f32,
    /// Timestamped lines of the run.
    pub log: Vec<String>,
}

struct Run<'a> {
    start: Instant,
    report: Report,
    out: &'a mut dyn FnMut(&str),
}

impl Run<'_> {
    fn ms(&self) -> f32 {
        self.start.elapsed().as_secs_f32() * 1000.0
    }

    fn note(&mut self, line: impl AsRef<str>) {
        let line = format!("[fw-probe +{:>6.0} ms] {}", self.ms(), line.as_ref());
        (self.out)(&line);
        self.report.log.push(line);
    }
}

fn state(hello: &HelloReply, presets: Option<&(u8, Vec<PresetEntry>)>) -> PedalState {
    PedalState {
        fw: format!("v{}.{}.{}", hello.fw.0, hello.fw.1, hello.fw.2),
        from_flash: hello.installed,
        active_slot: presets.map(|p| p.0).or(Some(hello.active_slot)),
        presets: presets.map(|p| p.1.len()).unwrap_or(0),
    }
}

/// What a fresh connection said: HELLO, the preset list, and the other events seen (for the log
/// when one of the first two is missing).
struct Answers {
    hello: Option<HelloReply>,
    presets: Option<(u8, Vec<PresetEntry>)>,
    other: Vec<String>,
}

/// Waits for HELLO and the preset list on a fresh connection.
fn read_pedal(dev: &mut TonexMidi, timeout: Duration) -> Answers {
    let deadline = Instant::now() + timeout;
    let mut a = Answers { hello: None, presets: None, other: Vec::new() };
    let _ = dev.request_presets();
    while Instant::now() < deadline && (a.hello.is_none() || a.presets.is_none()) {
        match dev.poll_timeout(Duration::from_millis(50)) {
            Some(TonexEvent::HelloReply(h)) => {
                dev.set_firmware(Some(h.fw));
                a.hello = Some(h);
            }
            Some(TonexEvent::Presets { active_slot, slots }) => a.presets = Some((active_slot, slots)),
            Some(ev) if a.other.len() < 12 => a.other.push(format!("{ev:?}").chars().take(80).collect()),
            _ => {}
        }
    }
    a
}

impl Answers {
    /// HELLO, or why it's missing.
    fn hello(&self, who: &str) -> Result<HelloReply, String> {
        self.hello.ok_or_else(|| {
            format!(
                "{who} didn't answer HELLO within {} s (preset list {}; other events: {})",
                HELLO_TIMEOUT.as_secs(),
                if self.presets.is_some() { "in" } else { "missing" },
                if self.other.is_empty() { "none".to_string() } else { self.other.join(" | ") }
            )
        })
    }
}

/// Connects to the pedal as soon as its MIDI ports are listed, within `timeout`.
fn connect(waker: &Waker, timeout: Duration) -> Result<TonexMidi, String> {
    let deadline = Instant::now() + timeout;
    let mut last_err = String::from("the ToneX One's MIDI ports didn't come back");
    while Instant::now() < deadline {
        let mut backend = openrig_midi::OsBackend::new(MIDI_IN_CLIENT);
        use openrig_midi::Backend;
        if backend.inputs().iter().any(|(_, n)| n.contains(PORT_MATCH)) {
            // `connect`: the desktop's own midir path (openrig-midi's desktop backend drops SysEx,
            // which every pedal reply is); Android's MIDI API on Android.
            match TonexMidi::connect(waker.clone(), EDITOR_NAME) {
                Ok(dev) => return Ok(dev),
                Err(e) => last_err = format!("{e:#}"),
            }
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    Err(last_err)
}

/// Runs the probe on a connected pedal. `out` gets every log line as it happens. The pedal is
/// left on its installed firmware and the preset it was on, unless the report says otherwise.
pub fn run(dev: TonexMidi, waker: Waker, out: &mut dyn FnMut(&str)) -> Report {
    let mut r = Run {
        start: Instant::now(),
        report: Report {
            kind: "firmware-probe",
            platform: std::env::consts::OS,
            app: crate::version().to_string(),
            bundled_fw: tonex_sdp::BUNDLED_FW_VERSION,
            ..Default::default()
        },
        out,
    };
    let result = steps(&mut r, dev, &waker);
    r.report.total_ms = r.ms();
    match result {
        Ok(()) => {
            r.report.passed = true;
            r.note("PASSED: loader identity read, RAM boot, back on the installed firmware and preset");
        }
        Err(e) => {
            r.note(format!("FAILED: {e}"));
            r.report.error = Some(e);
        }
    }
    r.report
}

fn steps(r: &mut Run, dev: TonexMidi, waker: &Waker) -> Result<(), String> {
    // 1. The pedal as it is, on a connection of the probe's own: the pedal answers HELLO once per
    // connection, and the caller's link has already had that answer.
    r.note(format!("Bundled firmware {}, app {}", tonex_sdp::BUNDLED_FW_VERSION, r.report.app));
    drop(dev);
    let mut dev = connect(waker, Duration::from_secs(5)).map_err(|e| format!("reconnecting to the pedal: {e}"))?;
    let answers = read_pedal(&mut dev, HELLO_TIMEOUT);
    let hello = answers.hello("the pedal")?;
    let presets = answers.presets;
    r.report.before = state(&hello, presets.as_ref());
    let slot0 = r.report.before.active_slot.unwrap_or(hello.active_slot);
    r.note(format!(
        "Pedal: firmware {}, running from {}, active slot index {slot0}, {} presets",
        r.report.before.fw,
        if hello.installed { "flash" } else { "RAM" },
        r.report.before.presets
    ));
    if !hello.installed {
        return Err("the pedal runs firmware from RAM (a test boot): the probe couldn't put it back. Replug it so it runs the installed firmware, then run the probe again".into());
    }
    if hello.fw < (1, 2, 16) {
        return Err(format!("installed firmware {} can't switch to the SDP loader by itself (v1.2.16+ can)", r.report.before.fw));
    }
    if presets.as_ref().is_some_and(|(_, s)| s.iter().any(|p| p.unsaved)) {
        return Err("a preset has unsaved edits on the pedal: a reboot would lose them. Save or undo them first".into());
    }

    // 2. USB as the OS sees it.
    match openrig_usb::devices() {
        Ok(list) => {
            for d in &list {
                let line = format!("{} {} \"{}\" \"{}\"", d.id_label(), d.key, d.manufacturer, d.product);
                r.note(format!("USB device: {line}"));
                r.report.usb_devices.push(line);
            }
        }
        Err(e) => r.note(format!("USB list: {e}")),
    }

    // 3. Into the loader; its identity, nothing written.
    r.note("Sending reboot_to_sdp (MIDI)");
    dev.reboot_to_sdp().map_err(|e| format!("reboot_to_sdp: {e}"))?;
    let t_reboot = Instant::now();
    // Android's MIDI service writes asynchronously: closing the port at once can drop the message,
    // so the connection stays open until the pedal leaves the bus (or half a second has passed).
    std::thread::sleep(Duration::from_millis(500));
    drop(dev);
    while !tonex_sdp::is_sdp_present() {
        if t_reboot.elapsed() > SDP_APPEAR_TIMEOUT {
            return Err(format!("the SDP loader (1FC9:0135) didn't appear within {} s", SDP_APPEAR_TIMEOUT.as_secs()));
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    let appear = t_reboot.elapsed().as_secs_f32() * 1000.0;
    r.report.sdp_appear_ms = Some(appear);
    r.note(format!("SDP loader on the USB list after {appear:.0} ms"));

    let t_open = Instant::now();
    let prompted = std::cell::Cell::new(false);
    let lines = std::cell::RefCell::new(Vec::new());
    let info = tonex_sdp::read_loader_status(Duration::from_secs(6), &|_, msg| {
        if tonex_sdp::is_waiting_for_permission() {
            prompted.set(true);
        }
        lines.borrow_mut().push(msg.to_string());
    });
    for l in lines.take() {
        r.note(format!("loader: {l}"));
    }
    let info = info.map_err(|e| format!("reading the loader's status: {e:#}"))?;
    r.report.loader_open_ms = Some(t_open.elapsed().as_secs_f32() * 1000.0);
    r.report.permission_prompted = prompted.get();
    r.report.transport = info.transport.clone();
    r.report.hab = Some(format!("0x{:08X}", info.hab));
    r.note(format!(
        "Loader open after {:.0} ms ({}), HAB status 0x{:08X}{}",
        r.report.loader_open_ms.unwrap_or(0.0),
        if prompted.get() { "after the USB permission prompt" } else { "no prompt" },
        info.hab,
        if info.hab == 0x5678_7856 { " (open chip)" } else { " (UNEXPECTED)" }
    ));
    if !info.transport.is_empty() {
        r.note(format!("Transport: {}", info.transport));
    }
    if info.hab != 0x5678_7856 {
        return Err(format!("unexpected HAB status 0x{:08X}; stopping before any upload (replug the pedal to leave the loader)", info.hab));
    }

    // 4. RAM boot of the bundled firmware (the desktop's Step 1): RAM only.
    r.note(format!("RAM boot of the bundled Open Firmware {} (zero flash writes)", tonex_sdp::BUNDLED_FW_VERSION));
    let t_boot = Instant::now();
    let first_upload = std::cell::Cell::new(None::<Instant>);
    let jump = std::cell::Cell::new(None::<Instant>);
    let stages = std::cell::RefCell::new(Vec::new());
    let boot = tonex_sdp::boot_ram_firmware_with_timeout(tonex_sdp::BUNDLED_FW_BIN, tonex_sdp::BUNDLED_NAMB_BIN, Duration::from_secs(6), &|frac, msg| {
        if frac >= 0.10 && first_upload.get().is_none() {
            first_upload.set(Some(Instant::now()));
        }
        if frac >= 0.97 && jump.get().is_none() {
            jump.set(Some(Instant::now()));
        }
        // Stage changes only (the per-8 KB progress repeats its message).
        let mut s = stages.borrow_mut();
        let head = msg.split(" (").next().unwrap_or(msg).to_string();
        if s.last().is_none_or(|(_, h): &(f32, String)| *h != head) {
            s.push((t_boot.elapsed().as_secs_f32() * 1000.0, head));
        }
    });
    for (t, l) in stages.take() {
        r.note(format!("boot +{t:.0} ms: {l}"));
    }
    let hab = boot.map_err(|e| format!("RAM boot: {e:#}"))?;
    let boot_ms = t_boot.elapsed().as_secs_f32() * 1000.0;
    let bytes = tonex_sdp::BUNDLED_COLD_BIN.len() + tonex_sdp::BUNDLED_NAMB_BIN.len() + tonex_sdp::BUNDLED_FW_BIN.len() + 0x40;
    r.report.ram_boot_ms = Some(boot_ms);
    r.report.upload_bytes = bytes;
    if let (Some(a), Some(b)) = (first_upload.get(), jump.get()) {
        let ms = b.duration_since(a).as_secs_f32() * 1000.0;
        r.report.upload_ms = Some(ms);
        r.report.upload_kb_s = Some(bytes as f32 / 1024.0 / (ms / 1000.0).max(0.001));
    }
    r.note(format!(
        "RAM boot done in {boot_ms:.0} ms (HAB 0x{hab:08X}); upload {} KB in {:.0} ms = {:.0} KB/s",
        bytes / 1024,
        r.report.upload_ms.unwrap_or(0.0),
        r.report.upload_kb_s.unwrap_or(0.0)
    ));
    let t_jump = jump.get().unwrap_or(t_boot);

    // 5. The RAM firmware's MIDI.
    let mut dev = connect(waker, MIDI_BACK_TIMEOUT).map_err(|e| format!("after the RAM boot: {e}"))?;
    let answers = read_pedal(&mut dev, HELLO_TIMEOUT);
    let hello = answers.hello("the RAM firmware")?;
    let presets = answers.presets;
    r.report.ram_fw_back_ms = Some(t_jump.elapsed().as_secs_f32() * 1000.0);
    r.report.ram = state(&hello, presets.as_ref());
    r.note(format!(
        "RAM firmware back after {:.0} ms: {}, running from {}, {} presets",
        r.report.ram_fw_back_ms.unwrap_or(0.0),
        r.report.ram.fw,
        if hello.installed { "flash" } else { "RAM" },
        r.report.ram.presets
    ));
    if hello.fw != tonex_sdp::BUNDLED_FW_VER || hello.installed {
        return Err(format!("expected {} from RAM, the pedal reports {} from {}", tonex_sdp::BUNDLED_FW_VERSION, r.report.ram.fw, if hello.installed { "flash" } else { "RAM" }));
    }

    // 6. Back to the installed firmware and the preset it was on.
    r.note("Sending reboot_to_installed (MIDI)");
    dev.reboot_to_installed().map_err(|e| format!("reboot_to_installed: {e}"))?;
    let t_back = Instant::now();
    // Held open so Android's MIDI service gets the message out (see step 3); this also keeps the
    // probe from catching the RAM firmware's ports on their way out.
    std::thread::sleep(Duration::from_millis(500));
    drop(dev);
    let mut dev = connect(waker, MIDI_BACK_TIMEOUT).map_err(|e| format!("back to the installed firmware: {e}"))?;
    let answers = read_pedal(&mut dev, HELLO_TIMEOUT);
    let hello = answers.hello("the installed firmware")?;
    let presets = answers.presets;
    r.report.installed_back_ms = Some(t_back.elapsed().as_secs_f32() * 1000.0);
    r.report.after = state(&hello, presets.as_ref());
    r.note(format!(
        "Installed firmware back after {:.0} ms: {}, running from {}",
        r.report.installed_back_ms.unwrap_or(0.0),
        r.report.after.fw,
        if hello.installed { "flash" } else { "RAM" }
    ));
    if !hello.installed || r.report.after.fw != r.report.before.fw {
        return Err(format!("expected the installed {} from flash back, the pedal reports {}", r.report.before.fw, r.report.after.fw));
    }
    let mut active = r.report.after.active_slot;
    if active != Some(slot0) {
        r.note(format!("Active slot index {:?}: selecting {slot0} again", active));
        dev.select_slot(slot0).map_err(|e| format!("select_slot: {e}"))?;
        let deadline = Instant::now() + HELLO_TIMEOUT;
        let _ = dev.request_presets();
        while Instant::now() < deadline && active != Some(slot0) {
            if let Some(TonexEvent::Presets { active_slot, .. }) = dev.poll_timeout(Duration::from_millis(50)) {
                active = Some(active_slot);
            }
        }
    }
    r.report.slot_restored = active == Some(slot0);
    r.report.after.active_slot = active;
    r.note(format!("Active slot index {:?} (was {slot0})", active));
    if !r.report.slot_restored {
        return Err(format!("couldn't restore the active preset (slot index {slot0})"));
    }
    Ok(())
}
