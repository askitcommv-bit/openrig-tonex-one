//! Link checks: does Android's MIDI stack carry the app's largest SysEx intact, how fast, and
//! does switching presets hold up.
//!
//! - [`CheckKind::SetlistRead`]: all 16 presets as stored on the pedal (SLOT_STATE, `0x25` →
//!   `0x63`), the read a setlist backup does. Each run's raw replies are compared byte for byte
//!   with the first run's: the stored presets don't change, so any difference is the link.
//! - [`CheckKind::FlashRead`]: 512-byte chunks of the pedal's flash (read-only `0x42` → `0x6A`),
//!   the largest messages the app receives (604 bytes of SysEx; firmware 1.3.49 serves at most
//!   512 bytes a chunk, also when asked for 1 KB). The pedal sends a CRC32 of each chunk; the
//!   received data must match it, and repeat reads of an offset must match each other.
//! - [`CheckKind::Switching`]: preset changes asked by the app, each confirmed by the pedal's
//!   preset list. Refused while a preset has unsaved edits, so the pedal's auto-save never writes.
//!
//! Nothing here writes to the pedal's flash: every request is a read, apart from preset selection.

use crate::link::{apply_event, Ctx};
use pod_midi::tonex::{crc32_ieee, TonexEvent, TonexMidi, NUM_SLOTS};
use serde::Serialize;
use std::time::{Duration, Instant};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CheckKind {
    SetlistRead { runs: u32 },
    FlashRead { runs: u32 },
    Switching { rounds: u32 },
}

impl CheckKind {
    pub fn title(self) -> &'static str {
        match self {
            CheckKind::SetlistRead { .. } => "Setlist read",
            CheckKind::FlashRead { .. } => "Flash read",
            CheckKind::Switching { .. } => "Preset switching",
        }
    }

    fn total(self) -> u32 {
        match self {
            CheckKind::SetlistRead { runs } | CheckKind::FlashRead { runs } => runs,
            CheckKind::Switching { rounds } => rounds,
        }
    }
}

#[derive(Debug, Clone)]
pub struct CheckProgress {
    pub kind: CheckKind,
    pub done: u32,
    pub total: u32,
    pub failures: u32,
}

/// Min / median / 95th percentile / max, in ms.
#[derive(Debug, Clone, Copy, Default, Serialize)]
pub struct Stats {
    pub min: f32,
    pub median: f32,
    pub p95: f32,
    pub max: f32,
}

impl Stats {
    pub fn of(samples: &[f32]) -> Stats {
        if samples.is_empty() {
            return Stats::default();
        }
        let mut s = samples.to_vec();
        s.sort_by(|a, b| a.total_cmp(b));
        let at = |q: f32| s[((s.len() - 1) as f32 * q).round() as usize];
        Stats { min: s[0], median: at(0.5), p95: at(0.95), max: s[s.len() - 1] }
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct CheckResult {
    pub name: String,
    pub runs: u32,
    /// Runs where everything arrived, matched and checked out.
    pub ok: u32,
    /// Replies whose bytes differed from the reference (first run / same offset) or failed the CRC.
    pub corrupt: u32,
    /// Replies that never came (within the timeout).
    pub missing: u32,
    /// Messages received per run.
    pub msgs_per_run: u32,
    /// SysEx bytes received per run.
    pub bytes_per_run: u64,
    /// Longest single message received, in bytes.
    pub largest_msg: u64,
    /// Time per run.
    pub ms: Stats,
    /// Received SysEx throughput over the whole check, in KB/s.
    pub kb_per_s: f32,
    pub note: String,
}

impl CheckResult {
    fn new(name: &str) -> Self {
        CheckResult {
            name: name.to_string(),
            runs: 0,
            ok: 0,
            corrupt: 0,
            missing: 0,
            msgs_per_run: 0,
            bytes_per_run: 0,
            largest_msg: 0,
            ms: Stats::default(),
            kb_per_s: 0.0,
            note: String::new(),
        }
    }

    pub fn passed(&self) -> bool {
        self.runs > 0 && self.ok == self.runs && self.corrupt == 0 && self.missing == 0
    }

    pub fn summary(&self) -> String {
        if self.runs == 0 {
            return format!("{}: {}", self.name, self.note);
        }
        format!(
            "{}: {}/{} ok, {} corrupt, {} missing, median {:.0} ms (p95 {:.0}), {} B per run, {:.1} KB/s{}",
            self.name,
            self.ok,
            self.runs,
            self.corrupt,
            self.missing,
            self.ms.median,
            self.ms.p95,
            self.bytes_per_run,
            self.kb_per_s,
            if self.note.is_empty() { String::new() } else { format!(" ({})", self.note) }
        )
    }
}

/// Runs `kind` to the end (or until cancelled). Events it doesn't need still reach the view.
pub fn run(kind: CheckKind, dev: &mut TonexMidi, ctx: &Ctx, session_start: Instant) -> CheckResult {
    ctx.update(|v| {
        v.check = Some(CheckProgress { kind, done: 0, total: kind.total(), failures: 0 });
        v.note(format!("{} started", kind.title()));
    });
    match kind {
        CheckKind::SetlistRead { runs } => setlist_read(runs, dev, ctx, session_start),
        CheckKind::FlashRead { runs } => flash_read(runs, dev, ctx, session_start),
        CheckKind::Switching { rounds } => switching(rounds, dev, ctx, session_start),
    }
}

fn progress(ctx: &Ctx, done: u32, failures: u32) {
    ctx.update(|v| {
        if let Some(p) = v.check.as_mut() {
            p.done = done;
            p.failures = failures;
        }
    });
}

/// Waits up to `timeout` for events, handing each to `want`; stops early when `want` says so.
/// Events `want` doesn't take (returns `None` for) go to the view.
fn wait_for(dev: &mut TonexMidi, ctx: &Ctx, session_start: Instant, timeout: Duration, mut want: impl FnMut(&TonexEvent) -> Option<bool>) -> bool {
    let deadline = Instant::now() + timeout;
    loop {
        let left = deadline.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return false;
        }
        let Some(ev) = dev.poll_timeout(left.min(Duration::from_millis(50))) else { continue };
        match want(&ev) {
            Some(true) => return true,
            Some(false) => {}
            None => apply_event(ctx, dev, ev, session_start),
        }
    }
}

fn finish(mut r: CheckResult, times: &[f32], total_rx: u64, wall: Duration) -> CheckResult {
    r.ms = Stats::of(times);
    r.kb_per_s = if wall.as_secs_f32() > 0.0 { total_rx as f32 / 1024.0 / wall.as_secs_f32() } else { 0.0 };
    r
}

fn setlist_read(runs: u32, dev: &mut TonexMidi, ctx: &Ctx, session_start: Instant) -> CheckResult {
    let mut r = CheckResult::new("Setlist read (16 stored presets)");
    let mut reference: Option<Vec<Option<Vec<u8>>>> = None;
    let mut times = Vec::new();
    let mut total_rx = 0u64;
    let wall = Instant::now();
    for i in 0..runs {
        if ctx.cancelled() {
            r.note = "cancelled".into();
            break;
        }
        ctx.tap.arm(0x63);
        let t0 = Instant::now();
        for slot in 0..NUM_SLOTS as u8 {
            if dev.request_slot_state(slot).is_err() {
                r.note = "sending failed".into();
                return finish(r, &times, total_rx, wall.elapsed());
            }
        }
        let mut got = [false; NUM_SLOTS];
        let mut n = 0;
        wait_for(dev, ctx, session_start, Duration::from_secs(5), |ev| match ev {
            TonexEvent::SlotState { slot, .. } => {
                let s = *slot as usize % NUM_SLOTS;
                if !got[s] {
                    got[s] = true;
                    n += 1;
                }
                Some(n == NUM_SLOTS)
            }
            _ => None,
        });
        let ms = t0.elapsed().as_secs_f32() * 1000.0;
        let raw = ctx.tap.take();
        let mut per_slot: Vec<Option<Vec<u8>>> = vec![None; NUM_SLOTS];
        let mut bytes = 0u64;
        for m in raw {
            bytes += m.len() as u64;
            r.largest_msg = r.largest_msg.max(m.len() as u64);
            let slot = (m[5] & 0x0F) as usize;
            per_slot[slot] = Some(m);
        }
        total_rx += bytes;
        let missing = per_slot.iter().filter(|m| m.is_none()).count() as u32;
        if missing > 0 {
            let slots: Vec<String> = per_slot.iter().enumerate().filter(|(_, m)| m.is_none()).map(|(s, _)| (s + 1).to_string()).collect();
            ctx.update(|v| v.note(format!("Run {}: no reply for preset {} within 5 s", i + 1, slots.join(", "))));
        }
        let mut corrupt = 0;
        match &reference {
            None if missing == 0 => reference = Some(per_slot.clone()),
            None => {}
            Some(want) => {
                for (slot, (a, b)) in want.iter().zip(&per_slot).enumerate() {
                    if let (Some(a), Some(b)) = (a, b) {
                        if a != b {
                            corrupt += 1;
                            let at = a.iter().zip(b.iter()).position(|(x, y)| x != y).unwrap_or(a.len().min(b.len()));
                            ctx.update(|v| v.note(format!("Run {}: preset {} differs at byte {at} ({} vs {} bytes)", i + 1, slot + 1, a.len(), b.len())));
                        }
                    }
                }
            }
        }
        r.runs += 1;
        r.missing += missing;
        r.corrupt += corrupt;
        if missing == 0 && corrupt == 0 {
            r.ok += 1;
        }
        r.msgs_per_run = r.msgs_per_run.max(NUM_SLOTS as u32 - missing);
        r.bytes_per_run = r.bytes_per_run.max(bytes);
        times.push(ms);
        progress(ctx, i + 1, r.runs - r.ok);
    }
    finish(r, &times, total_rx, wall.elapsed())
}

/// Flash chunk size: the most the pedal serves in one reply (firmware 1.3.49 answers a 1 KB
/// request with 512 bytes).
const FLASH_CHUNK: u16 = 512;
/// Offsets cycle through the first this-many chunks, so every offset is read several times.
const FLASH_OFFSETS: u32 = 32;

fn flash_read(runs: u32, dev: &mut TonexMidi, ctx: &Ctx, session_start: Instant) -> CheckResult {
    let mut r = CheckResult::new("Flash read (512 B chunks, pedal CRC32)");
    let _ = dev.request_flash_info();
    let mut info = None;
    wait_for(dev, ctx, session_start, Duration::from_millis(1500), |ev| match ev {
        TonexEvent::FlashInfo(fi) => {
            info = Some(*fi);
            Some(true)
        }
        _ => None,
    });
    let Some(info) = info.filter(|i| i.ok) else {
        r.note = "the pedal didn't answer FLASH_INFO: this firmware doesn't serve flash reads".into();
        return r;
    };
    ctx.update(|v| v.note(format!("Flash: {} ({} KB)", info.summary(), info.flash_size / 1024)));
    let mut reference: Vec<Option<Vec<u8>>> = vec![None; FLASH_OFFSETS as usize];
    let mut times = Vec::new();
    let mut total_rx = 0u64;
    let wall = Instant::now();
    for i in 0..runs {
        if ctx.cancelled() {
            r.note = "cancelled".into();
            break;
        }
        let idx = i % FLASH_OFFSETS;
        let offset = idx * FLASH_CHUNK as u32;
        ctx.tap.arm(0x6A);
        let t0 = Instant::now();
        if dev.request_flash_chunk(offset, FLASH_CHUNK).is_err() {
            r.note = "sending failed".into();
            break;
        }
        let mut chunk = None;
        wait_for(dev, ctx, session_start, Duration::from_secs(2), |ev| match ev {
            TonexEvent::FlashChunk { ok, offset: o, len, crc32, data } if *o == offset => {
                chunk = Some((*ok, *len, *crc32, data.clone()));
                Some(true)
            }
            _ => None,
        });
        let ms = t0.elapsed().as_secs_f32() * 1000.0;
        let raw = ctx.tap.take();
        let bytes: u64 = raw.iter().map(|m| m.len() as u64).sum();
        total_rx += bytes;
        r.largest_msg = r.largest_msg.max(raw.iter().map(|m| m.len() as u64).max().unwrap_or(0));
        r.runs += 1;
        match chunk {
            None => r.missing += 1,
            Some((ok, len, crc, data)) => {
                // The pedal may serve less than asked; what it says it sent must have arrived whole.
                let good = ok && len > 0 && data.len() == len as usize && crc32_ieee(&data) == crc;
                let same = match &reference[idx as usize] {
                    Some(want) => *want == data,
                    None => {
                        if good {
                            reference[idx as usize] = Some(data.clone());
                        }
                        true
                    }
                };
                if good && same {
                    r.ok += 1;
                } else {
                    r.corrupt += 1;
                    ctx.update(|v| v.note(format!("Chunk @0x{offset:05X}: ok {ok}, {} B, CRC {}, repeat {}", data.len(), if crc32_ieee(&data) == crc { "match" } else { "MISMATCH" }, if same { "same" } else { "DIFFERS" })));
                }
            }
        }
        r.msgs_per_run = 1;
        r.bytes_per_run = r.bytes_per_run.max(bytes);
        times.push(ms);
        progress(ctx, i + 1, r.runs - r.ok);
    }
    finish(r, &times, total_rx, wall.elapsed())
}

fn switching(rounds: u32, dev: &mut TonexMidi, ctx: &Ctx, session_start: Instant) -> CheckResult {
    let mut r = CheckResult::new("Preset switching (app → pedal → confirmed)");
    let (filled, original, unsaved) = {
        let v = ctx.view.lock().unwrap_or_else(|p| p.into_inner());
        let filled: Vec<u8> = v.presets.iter().enumerate().filter(|(_, p)| p.filled).map(|(i, _)| i as u8).collect();
        (filled, v.active, v.has_unsaved())
    };
    if unsaved {
        r.note = "a preset has unsaved edits made on the pedal: switching would auto-save them, so the check didn't run".into();
        return r;
    }
    if filled.len() < 2 {
        r.note = "needs at least two filled presets".into();
        return r;
    }
    let mut times = Vec::new();
    let mut current = original.unwrap_or(filled[0]);
    for i in 0..rounds {
        if ctx.cancelled() {
            r.note = "cancelled".into();
            break;
        }
        let pos = filled.iter().position(|&s| s == current).map_or(0, |p| p + 1);
        let target = filled[pos % filled.len()];
        let t0 = Instant::now();
        ctx.update(|v| v.pending = Some((target, t0)));
        if dev.select_slot(target).and_then(|_| dev.request_presets()).is_err() {
            r.note = "sending failed".into();
            break;
        }
        let confirmed = wait_for(dev, ctx, session_start, Duration::from_secs(2), |ev| match ev {
            TonexEvent::Presets { active_slot, .. } if *active_slot == target => Some(true),
            _ => None,
        });
        let ms = t0.elapsed().as_secs_f32() * 1000.0;
        ctx.update(|v| {
            v.pending = None;
            if confirmed {
                v.active = Some(target);
                v.select_ms.push(ms);
            }
        });
        r.runs += 1;
        if confirmed {
            r.ok += 1;
            current = target;
            times.push(ms);
        } else {
            r.missing += 1;
        }
        progress(ctx, i + 1, r.runs - r.ok);
        // Let the audio settle the way a player would; also keeps this from hammering the DSP.
        std::thread::sleep(Duration::from_millis(150));
    }
    if let Some(orig) = original.filter(|&o| o != current) {
        let _ = dev.select_slot(orig).and_then(|_| dev.request_presets());
        let back = wait_for(dev, ctx, session_start, Duration::from_secs(2), |ev| match ev {
            TonexEvent::Presets { active_slot, .. } if *active_slot == orig => Some(true),
            _ => None,
        });
        ctx.update(|v| {
            if back {
                v.active = Some(orig);
            }
            v.note(format!("Back to preset {}{}", orig + 1, if back { " (confirmed)" } else { ": NOT confirmed" }));
        });
    }
    r.msgs_per_run = 1;
    finish(r, &times, 0, Duration::ZERO)
}
