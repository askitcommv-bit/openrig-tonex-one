//! PC-side Dry DI Riff Looper:
//!   - Captures the TONEX Pedal's dedicated USB input 3, or input 2 while temporarily
//!     in `L=Wet / R=Dry` on stereo devices, with optional
//!     Auto-Start on Strum + 25 ms pre-roll so pick attacks are never clipped.
//!   - Loops `[trim_start .. trim_end]` seamlessly with a 15 ms cosine crossfade directly into
//!     the ToneX One's output (`USB Re-Amp` ON) so you can put your guitar down and tweak NAM
//!     captures, Cab IRs, Split/Merge, and FX hands-free!
//!   - Saves & loads custom `.wav` DI riffs in `pod_store::data_dir()/di_loops/`.

mod io;

/// How the UI names the OS volume control and its muted state on this platform.
pub use io::{MUTED_NOTE as OS_VOLUME_MUTED_NOTE, VOLUME_LABEL as OS_VOLUME_LABEL};

use anyhow::{anyhow, bail, Context, Result};
use pod_midi::tonex::Board;
use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

pub const SAMPLE_RATE: u32 = 48_000;
const MAX_RECORD_SAMPLES: usize = (SAMPLE_RATE as usize) * 30; // 30 seconds max
const PREROLL_SAMPLES: usize = (SAMPLE_RATE as usize) / 40;    // 25 ms pre-roll
const STRUM_THRESH: f32 = 0.015;                               // ~-36 dBFS strum trigger
const SPLIT_ROUTE_SETTLE: Duration = Duration::from_millis(65); // let in-flight wet frames drain after SplitRight flip
const XFADE_SAMPLES: usize = 720;                              // 15 ms smooth loop crossfade
const WAVEFORM_BINS: usize = 160;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LooperMode {
    Idle,
    /// Armed for recording: starts capturing the instant guitar signal exceeds strum threshold.
    Armed,
    Recording,
    Playing,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DiInput {
    DedicatedThird,
    SplitRight,
}

#[derive(Debug, Clone)]
pub struct SavedDiRiff {
    pub name: String,
    pub path: PathBuf,
}

/// The OS volume control of the ToneX One's output (Windows' slider for Speakers (ToneX One);
/// on macOS the device's own control, which the ToneX One doesn't have).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct OsVolume {
    /// Slider position, 0.0 ..= 1.0.
    pub level: f32,
    /// Gain the slider applies, in dB (0.0 at 100%).
    pub db: f32,
    pub muted: bool,
}

#[derive(Debug, Clone)]
pub struct LooperSnapshot {
    pub mode: LooperMode,
    pub input: Option<DiInput>,
    pub auto_start: bool,
    pub sample_count: usize,
    pub trim_start: f32, // 0.0 .. 1.0
    pub trim_end: f32,   // 0.0 .. 1.0
    pub playhead: f32,   // 0.0 .. 1.0 within full buffer
    pub gain_db: f32,    // -12.0 .. +12.0 dB
    pub active_name: String,
    pub waveform: Vec<f32>,
    pub note: Option<String>,
    /// The OS volume of the ToneX One's output. The loop is played in shared mode, so it is
    /// scaled by this. `None` while the device isn't found, or when it has no such control.
    pub os_volume: Option<OsVolume>,
    /// Why there is no volume control to show, where that is normal (macOS).
    pub os_volume_absent_note: Option<&'static str>,
}

struct SharedState {
    mode: LooperMode,
    board: Option<Board>,
    take: u64,
    input: Option<DiInput>,
    /// Earliest instant at which captured samples are guaranteed dry (`None` until UI confirms route).
    route_ready_at: Option<Instant>,
    auto_start: bool,
    samples: Vec<f32>,
    trim_start: f32,
    trim_end: f32,
    play_pos: usize,
    gain_db: f32,
    active_name: String,
    waveform: Vec<f32>,
    note: Option<String>,
    /// Set by worker when max recording length hits 30 s so UI knows to flip to Playing.
    auto_finished_rec: bool,
    os_volume: Option<OsVolume>,
    /// Slider position the UI asked for, applied by the worker.
    set_os_volume: Option<f32>,
    /// Screenshot scenes: a demo loop at 100% OS volume; the worker leaves the real device alone.
    demo: bool,
}

impl Default for SharedState {
    fn default() -> Self {
        SharedState {
            mode: LooperMode::Idle,
            board: None,
            take: 0,
            input: None,
            route_ready_at: None,
            auto_start: true,
            samples: Vec::new(),
            trim_start: 0.0,
            trim_end: 1.0,
            play_pos: 0,
            gain_db: 0.0,
            active_name: String::new(),
            waveform: Vec::new(),
            note: None,
            auto_finished_rec: false,
            os_volume: None,
            set_os_volume: None,
            demo: false,
        }
    }
}

pub struct DiLooper {
    stop: Arc<AtomicBool>,
    shared: Arc<Mutex<SharedState>>,
    loops_dir: PathBuf,
    pub saved_riffs: Vec<SavedDiRiff>,
    worker: Option<JoinHandle<()>>,
}

impl DiLooper {
    pub fn start() -> Self {
        let loops_dir = pod_store::data_dir().join("di_loops");
        let _ = std::fs::create_dir_all(&loops_dir);
        let saved_riffs = scan_saved_riffs(&loops_dir);

        let stop = Arc::new(AtomicBool::new(false));
        let shared = Arc::new(Mutex::new(SharedState::default()));
        let s_stop = stop.clone();
        let s_shared = shared.clone();
        let worker = thread::Builder::new()
            .name("tonex-di-looper".into())
            .spawn(move || run_worker(s_stop, s_shared))
            .ok();

        DiLooper { stop, shared, loops_dir, saved_riffs, worker }
    }

    pub fn refresh_saved_riffs(&mut self) {
        self.saved_riffs = scan_saved_riffs(&self.loops_dir);
    }

    pub fn set_demo_playing(&self, name: &str) {
        let mut g = self.shared.lock().unwrap();
        let len = (SAMPLE_RATE as usize) * 6;
        g.samples = vec![0.0; len];
        g.trim_start = 0.08;
        g.trim_end = 0.92;
        g.play_pos = (len as f32 * 0.44) as usize;
        g.gain_db = 0.0;
        g.active_name = name.to_string();
        g.waveform = (0..WAVEFORM_BINS)
            .map(|i| {
                let beat = ((i % 20) as f32) / 20.0;
                let env = (1.0 - beat * 0.78).max(0.12);
                let accent = if i % 40 < 4 { 0.92 } else { 0.65 };
                (env * accent).clamp(0.08, 0.95)
            })
            .collect();
        g.mode = LooperMode::Playing;
        g.note = Some(format!("Looping \"{name}\" (6.0 s) -> pedal USB Re-Amp"));
        g.demo = true;
        g.os_volume = Some(OsVolume { level: 1.0, db: 0.0, muted: false });
    }

    pub fn snapshot(&self) -> LooperSnapshot {
        let g = self.shared.lock().unwrap();
        let playhead = if g.samples.is_empty() {
            0.0
        } else {
            (g.play_pos as f32 / g.samples.len() as f32).clamp(0.0, 1.0)
        };
        LooperSnapshot {
            mode: g.mode,
            input: g.input,
            auto_start: g.auto_start,
            sample_count: g.samples.len(),
            trim_start: g.trim_start,
            trim_end: g.trim_end,
            playhead,
            gain_db: g.gain_db,
            active_name: g.active_name.clone(),
            waveform: g.waveform.clone(),
            note: g.note.clone(),
            os_volume: g.os_volume,
            os_volume_absent_note: io::NO_CONTROL_NOTE,
        }
    }

    /// Moves the OS volume slider of the ToneX One's output (0.0 ..= 1.0) and unmutes it.
    pub fn set_os_volume(&self, level: f32) {
        if let Ok(mut g) = self.shared.lock() {
            g.set_os_volume = Some(level.clamp(0.0, 1.0));
            if let Some(v) = g.os_volume.as_mut() {
                v.level = level.clamp(0.0, 1.0);
                v.muted = false;
            }
        }
    }

    /// Returns true once if recording auto-stopped at the 30 s limit and transitioned to Playing.
    pub fn take_auto_finished_rec(&self) -> bool {
        let mut g = self.shared.lock().unwrap();
        std::mem::take(&mut g.auto_finished_rec)
    }

    pub fn set_auto_start(&self, on: bool) {
        let mut g = self.shared.lock().unwrap();
        g.auto_start = on;
    }

    pub fn set_board(&self, board: Option<Board>) {
        let mut g = self.shared.lock().unwrap();
        if g.board != board {
            g.board = board;
            g.take = g.take.wrapping_add(1);
            g.input = None;
            g.route_ready_at = None;
        }
    }

    pub fn confirm_input(&self, input: DiInput) {
        let mut g = self.shared.lock().unwrap();
        if g.input == Some(input) && g.route_ready_at.is_none() {
            let settle = match input {
                DiInput::DedicatedThird => Duration::ZERO,
                DiInput::SplitRight => SPLIT_ROUTE_SETTLE,
            };
            g.route_ready_at = Some(Instant::now() + settle);
        }
    }

    pub fn start_record(&self) {
        let mut g = self.shared.lock().unwrap();
        g.take = g.take.wrapping_add(1);
        g.input = None;
        g.route_ready_at = None;
        g.samples.clear();
        g.waveform.clear();
        g.trim_start = 0.0;
        g.trim_end = 1.0;
        g.play_pos = 0;
        g.active_name = "Unsaved DI Loop".into();
        g.auto_finished_rec = false;
        g.mode = if g.auto_start { LooperMode::Armed } else { LooperMode::Recording };
        g.note = Some(if g.auto_start {
            "Armed — strum your guitar to start recording DI…".into()
        } else {
            "Recording dry guitar DI…".into()
        });
    }

    /// Stops recording and returns `true` if audio was captured (ready to loop!).
    pub fn stop_record_and_play(&self) -> bool {
        let mut g = self.shared.lock().unwrap();
        if g.samples.len() < (SAMPLE_RATE as usize) / 10 {
            // Less than 100 ms captured -> cancel cleanly
            g.samples.clear();
            g.waveform.clear();
            g.mode = LooperMode::Idle;
            g.note = Some("Recording too short — cancelled".into());
            return false;
        }
        // Trim any tiny trailing silence beyond 150 ms after last note? Keep exact user timing so grooves lock!
        g.waveform = compute_waveform(&g.samples);
        g.trim_start = 0.0;
        g.trim_end = 1.0;
        g.play_pos = 0;
        g.mode = LooperMode::Playing;
        let secs = g.samples.len() as f32 / SAMPLE_RATE as f32;
        g.note = Some(format!("Looping {:.1}s dry DI → the pedal", secs));
        true
    }

    pub fn start_play(&self) -> bool {
        let mut g = self.shared.lock().unwrap();
        if g.samples.is_empty() {
            return false;
        }
        let (s0, _) = trim_bounds(g.samples.len(), g.trim_start, g.trim_end);
        g.play_pos = s0;
        g.mode = LooperMode::Playing;
        let secs = g.samples.len() as f32 / SAMPLE_RATE as f32;
        g.note = Some(format!("Looping \"{}\" ({secs:.1}s) → the pedal", g.active_name));
        true
    }

    pub fn stop(&self) {
        let mut g = self.shared.lock().unwrap();
        g.mode = LooperMode::Idle;
        g.note = None;
    }

    pub fn clear(&self) {
        let mut g = self.shared.lock().unwrap();
        g.mode = LooperMode::Idle;
        g.samples.clear();
        g.waveform.clear();
        g.active_name.clear();
        g.trim_start = 0.0;
        g.trim_end = 1.0;
        g.play_pos = 0;
        g.note = None;
    }

    pub fn set_trim(&self, start: f32, end: f32) {
        let mut g = self.shared.lock().unwrap();
        let s = start.clamp(0.0, 0.96);
        let e = end.clamp((s + 0.04).min(1.0), 1.0);
        g.trim_start = s;
        g.trim_end = e;
    }

    pub fn set_gain_db(&self, db: f32) {
        let mut g = self.shared.lock().unwrap();
        g.gain_db = db.clamp(-12.0, 12.0);
    }

    pub fn save_current_as(&mut self, name: &str) -> Result<PathBuf> {
        let trimmed = name.trim();
        if trimmed.is_empty() {
            bail!("Enter a name for the DI riff");
        }
        let safe: String = trimmed
            .chars()
            .take(40)
            .map(|c| if c.is_ascii_alphanumeric() || c == ' ' || c == '-' || c == '_' { c } else { '_' })
            .collect();
        let (slice, full_name) = {
            let mut g = self.shared.lock().unwrap();
            if g.samples.is_empty() {
                bail!("No recorded DI loop to save");
            }
            let (s0, s1) = trim_bounds(g.samples.len(), g.trim_start, g.trim_end);
            g.active_name = trimmed.to_string();
            (g.samples[s0..s1].to_vec(), trimmed.to_string())
        };
        let path = self.loops_dir.join(format!("{safe}.wav"));
        write_wav_mono_48k(&path, &slice)?;
        self.refresh_saved_riffs();
        let mut g = self.shared.lock().unwrap();
        g.note = Some(format!("Saved DI riff \"{full_name}\""));
        Ok(path)
    }

    pub fn delete_saved(&mut self, path: &Path) {
        let _ = std::fs::remove_file(path);
        self.refresh_saved_riffs();
    }

    pub fn load_wav(&mut self, path: &Path) -> Result<String> {
        let (name, samples) = read_wav_mono_48k(path)?;
        let wf = compute_waveform(&samples);
        let secs = samples.len() as f32 / SAMPLE_RATE as f32;
        {
            let mut g = self.shared.lock().unwrap();
            g.samples = samples;
            g.waveform = wf;
            g.trim_start = 0.0;
            g.trim_end = 1.0;
            g.play_pos = 0;
            g.active_name = name.clone();
            g.note = Some(format!("Loaded \"{name}\" ({secs:.1}s)"));
        }
        Ok(name)
    }
}

impl Drop for DiLooper {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(h) = self.worker.take() {
            let deadline = Instant::now() + Duration::from_millis(350);
            while !h.is_finished() && Instant::now() < deadline {
                thread::sleep(Duration::from_millis(5));
            }
            if h.is_finished() {
                // Already bounded by the 350 ms wait loop above and verified finished.
                #[allow(clippy::disallowed_methods)]
                let _ = h.join();
            }
        }
    }
}

fn trim_bounds(len: usize, start: f32, end: f32) -> (usize, usize) {
    if len == 0 {
        return (0, 0);
    }
    let s0 = ((len as f32 * start.clamp(0.0, 0.98)).round() as usize).min(len.saturating_sub(1));
    let mut s1 = ((len as f32 * end.clamp(0.02, 1.0)).round() as usize).min(len);
    if s1 <= s0 + 480 {
        s1 = (s0 + 480).min(len);
    }
    (s0, s1)
}

fn compute_waveform(samples: &[f32]) -> Vec<f32> {
    if samples.is_empty() {
        return Vec::new();
    }
    let mut bins = vec![0.0f32; WAVEFORM_BINS];
    let n = samples.len();
    for (b, slot) in bins.iter_mut().enumerate() {
        let i0 = (b * n) / WAVEFORM_BINS;
        let i1 = (((b + 1) * n) / WAVEFORM_BINS).max(i0 + 1).min(n);
        let mut pk = 0.0f32;
        for &s in &samples[i0..i1] {
            let a = s.abs();
            if a > pk {
                pk = a;
            }
        }
        *slot = pk;
    }
    let max_pk = bins.iter().copied().fold(0.0f32, f32::max).max(0.05);
    for b in &mut bins {
        *b = (*b / max_pk).clamp(0.0, 1.0);
    }
    bins
}

fn scan_saved_riffs(dir: &Path) -> Vec<SavedDiRiff> {
    let Ok(rd) = std::fs::read_dir(dir) else { return Vec::new() };
    let mut out: Vec<SavedDiRiff> = rd
        .flatten()
        .filter_map(|e| {
            let p = e.path();
            let ext = p.extension()?.to_str()?;
            if !ext.eq_ignore_ascii_case("wav") {
                return None;
            }
            let name = p.file_stem()?.to_str()?.to_string();
            Some(SavedDiRiff { name, path: p })
        })
        .collect();
    out.sort_by(|a, b| a.name.to_lowercase().cmp(&b.name.to_lowercase()));
    out
}

fn write_wav_mono_48k(path: &Path, samples: &[f32]) -> Result<()> {
    let data_bytes = (samples.len() * 2) as u32;
    let riff_size = 36u32.saturating_add(data_bytes);
    let mut buf = Vec::with_capacity(44 + data_bytes as usize);
    buf.extend_from_slice(b"RIFF");
    buf.extend_from_slice(&riff_size.to_le_bytes());
    buf.extend_from_slice(b"WAVE");
    buf.extend_from_slice(b"fmt ");
    buf.extend_from_slice(&16u32.to_le_bytes());
    buf.extend_from_slice(&1u16.to_le_bytes()); // PCM
    buf.extend_from_slice(&1u16.to_le_bytes()); // Mono
    buf.extend_from_slice(&SAMPLE_RATE.to_le_bytes());
    buf.extend_from_slice(&(SAMPLE_RATE * 2).to_le_bytes());
    buf.extend_from_slice(&2u16.to_le_bytes());
    buf.extend_from_slice(&16u16.to_le_bytes());
    buf.extend_from_slice(b"data");
    buf.extend_from_slice(&data_bytes.to_le_bytes());
    for &s in samples {
        let q = (s.clamp(-1.0, 1.0) * 32767.0).round() as i16;
        buf.extend_from_slice(&q.to_le_bytes());
    }
    pod_store::write_atomic(path, &buf).with_context(|| format!("writing {}", path.display()))
}

fn read_wav_mono_48k(path: &Path) -> Result<(String, Vec<f32>)> {
    let name = path.file_stem().and_then(|s| s.to_str()).unwrap_or("DI Riff").to_string();
    let bytes = std::fs::read(path).with_context(|| format!("reading {}", path.display()))?;
    if bytes.len() < 44 || &bytes[0..4] != b"RIFF" || &bytes[8..12] != b"WAVE" {
        bail!("Not a valid .wav file");
    }
    let mut audio_fmt = 0u16;
    let mut channels = 0u16;
    let mut sample_rate = 0u32;
    let mut bits = 0u16;
    let mut data: Option<&[u8]> = None;

    let mut pos = 12usize;
    while pos + 8 <= bytes.len() {
        let id = &bytes[pos..pos + 4];
        let sz = u32::from_le_bytes([bytes[pos + 4], bytes[pos + 5], bytes[pos + 6], bytes[pos + 7]]) as usize;
        pos += 8;
        let end = pos.saturating_add(sz).min(bytes.len());
        if id == b"fmt " && end - pos >= 16 {
            audio_fmt = u16::from_le_bytes([bytes[pos], bytes[pos + 1]]);
            channels = u16::from_le_bytes([bytes[pos + 2], bytes[pos + 3]]);
            sample_rate = u32::from_le_bytes([bytes[pos + 4], bytes[pos + 5], bytes[pos + 6], bytes[pos + 7]]);
            bits = u16::from_le_bytes([bytes[pos + 14], bytes[pos + 15]]);
            if audio_fmt == 0xFFFE && end - pos >= 26 {
                audio_fmt = u16::from_le_bytes([bytes[pos + 24], bytes[pos + 25]]);
            }
        } else if id == b"data" {
            data = Some(&bytes[pos..end]);
        }
        pos = end + (sz & 1);
    }

    let data = data.ok_or_else(|| anyhow!("WAV file missing 'data' chunk"))?;
    if channels == 0 || sample_rate == 0 {
        bail!("WAV file missing valid header");
    }
    let ch = channels as usize;
    let bps = (bits / 8) as usize;
    if bps == 0 || !matches!((audio_fmt, bits), (1, 16) | (1, 24) | (1, 32) | (3, 32)) {
        bail!("Unsupported WAV format ({bits}-bit). Use 16/24/32-bit PCM or 32-bit float WAV.");
    }
    let frame_bytes = ch * bps;
    let max_in = (sample_rate as usize) * 30;
    let frames = (data.len() / frame_bytes).min(max_in);
    if frames == 0 {
        bail!("WAV file is empty");
    }
    let mut mono = Vec::with_capacity(frames);
    for f in 0..frames {
        let base = f * frame_bytes;
        let s = match (audio_fmt, bits) {
            (1, 16) => i16::from_le_bytes([data[base], data[base + 1]]) as f32 / 32768.0,
            (1, 24) => {
                let mut v = (data[base] as i32) | ((data[base + 1] as i32) << 8) | ((data[base + 2] as i32) << 16);
                if (v & 0x80_0000) != 0 {
                    v |= !0xFF_FFFF;
                }
                v as f32 / 8_388_608.0
            }
            (1, 32) => i32::from_le_bytes([data[base], data[base + 1], data[base + 2], data[base + 3]]) as f32 / 2_147_483_648.0,
            (3, 32) => f32::from_le_bytes([data[base], data[base + 1], data[base + 2], data[base + 3]]),
            _ => 0.0,
        };
        mono.push(if s.is_finite() { s } else { 0.0 });
    }
    let out = if sample_rate == SAMPLE_RATE {
        mono
    } else {
        let ratio = sample_rate as f64 / SAMPLE_RATE as f64;
        let out_len = ((mono.len() as f64 / ratio).ceil() as usize).min(MAX_RECORD_SAMPLES);
        let mut res = Vec::with_capacity(out_len);
        for i in 0..out_len {
            let src = i as f64 * ratio;
            let idx = src.floor() as usize;
            let frac = (src - idx as f64) as f32;
            let a = mono.get(idx).copied().unwrap_or(0.0);
            let b = mono.get(idx + 1).copied().unwrap_or(a);
            res.push(a + (b - a) * frac);
        }
        res
    };
    Ok((name, out))
}

/// Keeps `SharedState::os_volume` in step with the OS volume slider of the ToneX One's output
/// (the user may move it in the OS at any time) and applies slider moves asked for by the UI.
struct VolumeWatch {
    endpoint: Option<io::EndpointVolume>,
    board: Option<Board>,
    next_open: Instant,
    next_read: Instant,
}

impl VolumeWatch {
    const READ_EVERY: Duration = Duration::from_millis(250);
    const RETRY_EVERY: Duration = Duration::from_secs(2);

    fn new() -> Self {
        let now = Instant::now();
        VolumeWatch { endpoint: None, board: None, next_open: now, next_read: now }
    }

    fn poll(&mut self, shared: &Mutex<SharedState>) {
        use io::{find_tonex_endpoint, EndpointVolume, Flow};
        let Ok(g) = shared.lock() else { return };
        if g.demo {
            return; // a screenshot's demo loop: neither read nor set this PC's volume
        }
        let now = Instant::now();
        if self.board != g.board {
            self.endpoint = None;
            self.board = g.board;
            self.next_open = now;
        }
        drop(g);
        if self.endpoint.is_none() && now >= self.next_open {
            self.next_open = now + Self::RETRY_EVERY;
            self.endpoint = find_tonex_endpoint(Flow::Playback, self.board).and_then(|id| EndpointVolume::open(&id).ok());
            self.next_read = now;
        }
        let pending = shared.lock().ok().and_then(|mut g| g.set_os_volume.take());
        let Some(ep) = self.endpoint.as_ref() else {
            publish_os_volume(shared, None);
            return;
        };
        if let Some(level) = pending {
            if ep.set(level).is_err() {
                self.endpoint = None;
                return;
            }
            self.next_read = now;
        }
        if now >= self.next_read {
            self.next_read = now + Self::READ_EVERY;
            match ep.get() {
                Ok(v) => {
                    publish_os_volume(shared, Some(OsVolume { level: v.level, db: v.db, muted: v.muted }));
                }
                Err(_) => self.endpoint = None,
            }
        }
    }
}

/// Stores a volume read from the OS, unless a screenshot's demo loop owns the value: the scene can
/// turn demo on while a read is already under way, and that read must not land on the faked 100%.
fn publish_os_volume(shared: &Mutex<SharedState>, v: Option<OsVolume>) {
    if let Ok(mut g) = shared.lock() {
        if !g.demo {
            g.os_volume = v;
        }
    }
}

fn run_worker(stop: Arc<AtomicBool>, shared: Arc<Mutex<SharedState>>) {
    use io::{find_tonex_endpoint, Capture, Flow, Render};

    let mut cap: Option<Capture> = None;
    let mut active_take = 0;
    let mut discard_pending = false;
    let mut ren: Option<Render> = None;
    let mut cap_queue: VecDeque<[f32; 2]> = VecDeque::with_capacity(4096);
    let mut preroll: VecDeque<f32> = VecDeque::with_capacity(PREROLL_SAMPLES + 512);
    let mut ren_scratch: Vec<[f32; 2]> = Vec::with_capacity(1024);
    let mut next_retry = Instant::now();
    let mut last_wf_update = Instant::now();
    let mut volume = VolumeWatch::new();

    while !stop.load(Ordering::Relaxed) {
        volume.poll(&shared);
        let (mode, board, take) = {
            let g = shared.lock().unwrap();
            (g.mode, g.board, g.take)
        };

        match mode {
            LooperMode::Idle => {
                cap = None;
                ren = None;
                cap_queue.clear();
                preroll.clear();
                thread::sleep(Duration::from_millis(35));
            }
            LooperMode::Armed | LooperMode::Recording => {
                ren = None;
                if active_take != take {
                    active_take = take;
                    cap = None;
                    next_retry = Instant::now();
                }
                if cap.is_none() {
                    if Instant::now() >= next_retry {
                        if let Some(id) = find_tonex_endpoint(Flow::Recording, board) {
                            match Capture::open(&id, board == Some(Board::ToneXPedal)) {
                                Ok(c) => {
                                    let mut g = shared.lock().unwrap();
                                    if g.take != take || !matches!(g.mode, LooperMode::Armed | LooperMode::Recording) {
                                        continue;
                                    }
                                    let dedicated = c.dedicated_di();
                                    g.input = Some(if dedicated { DiInput::DedicatedThird } else { DiInput::SplitRight });
                                    g.route_ready_at = dedicated.then(Instant::now);
                                    discard_pending = !dedicated;
                                    cap = Some(c);
                                    cap_queue.clear();
                                    preroll.clear();
                                }
                                Err(e) => {
                                    if let Ok(mut g) = shared.lock() {
                                        g.note = Some(format!("DI capture error: {e}"));
                                    }
                                    next_retry = Instant::now() + Duration::from_millis(800);
                                }
                            }
                        } else {
                            if let Ok(mut g) = shared.lock() {
                                g.note = Some(format!("Waiting for {} audio device…", io::CAPTURE_NAME));
                            }
                            next_retry = Instant::now() + Duration::from_millis(800);
                        }
                    }
                }
                if let Some(c) = cap.as_mut() {
                    if c.read(&mut cap_queue).is_err() {
                        cap = None;
                        let mut g = shared.lock().unwrap();
                        if g.take == take {
                            g.input = None;
                            g.route_ready_at = None;
                        }
                        next_retry = Instant::now() + Duration::from_millis(800);
                    } else if !cap_queue.is_empty() {
                        let mut g = shared.lock().unwrap();
                        let now = Instant::now();
                        let ready = g.take == take && g.route_ready_at.is_some_and(|at| now >= at);
                        // Don't arm or record on wet samples queued before the stereo split settles.
                        if !ready || discard_pending {
                            cap_queue.clear();
                            if ready {
                                discard_pending = false;
                            }
                        }
                        // The backend maps the selected physical input into the right slot.
                        while let Some([_, dry]) = cap_queue.pop_front() {
                            if g.mode == LooperMode::Armed {
                                preroll.push_back(dry);
                                while preroll.len() > PREROLL_SAMPLES {
                                    preroll.pop_front();
                                }
                                if dry.abs() >= STRUM_THRESH {
                                    g.mode = LooperMode::Recording;
                                    g.samples.extend(preroll.drain(..));
                                    g.note = Some("Recording dry guitar DI…".into());
                                }
                            } else if g.mode == LooperMode::Recording {
                                g.samples.push(dry);
                                if g.samples.len() >= MAX_RECORD_SAMPLES {
                                    g.waveform = compute_waveform(&g.samples);
                                    g.trim_start = 0.0;
                                    g.trim_end = 1.0;
                                    g.play_pos = 0;
                                    g.mode = LooperMode::Playing;
                                    g.auto_finished_rec = true;
                                    g.note = Some("Reached 30s limit — looping dry DI → the pedal".into());
                                    break;
                                }
                            }
                        }
                        if g.mode == LooperMode::Recording && last_wf_update.elapsed() >= Duration::from_millis(90) {
                            last_wf_update = Instant::now();
                            g.waveform = compute_waveform(&g.samples);
                            let secs = g.samples.len() as f32 / SAMPLE_RATE as f32;
                            g.note = Some(format!("Recording dry guitar DI… {secs:.1}s"));
                        }
                    }
                }
                thread::sleep(Duration::from_millis(3));
            }
            LooperMode::Playing => {
                cap = None;
                cap_queue.clear();
                preroll.clear();
                if ren.is_none() {
                    if Instant::now() >= next_retry {
                        if let Some(id) = find_tonex_endpoint(Flow::Playback, board) {
                            match Render::open(&id) {
                                Ok(r) => ren = Some(r),
                                Err(e) => {
                                    if let Ok(mut g) = shared.lock() {
                                        g.note = Some(format!("DI playback error: {e}"));
                                    }
                                    next_retry = Instant::now() + Duration::from_millis(800);
                                }
                            }
                        } else {
                            if let Ok(mut g) = shared.lock() {
                                g.note = Some(format!("Waiting for {} audio device…", io::PLAYBACK_NAME));
                            }
                            next_retry = Instant::now() + Duration::from_millis(800);
                        }
                    }
                }
                if let Some(r) = ren.as_mut() {
                    match r.queued() {
                        Err(_) => {
                            ren = None;
                            next_retry = Instant::now() + Duration::from_millis(800);
                        }
                        Ok(queued) => {
                            // Keep ~20 ms (960 frames) queued in the OS for glitch-free low-latency looping
                            let target = 960usize;
                            if queued < target {
                                let need = (target - queued).min(512);
                                ren_scratch.clear();
                                {
                                    let mut g = shared.lock().unwrap();
                                    if g.mode == LooperMode::Playing && !g.samples.is_empty() {
                                        let len = g.samples.len();
                                        let (s0, s1) = trim_bounds(len, g.trim_start, g.trim_end);
                                        let loop_len = s1 - s0;
                                        let xfade = XFADE_SAMPLES.min(loop_len / 4);
                                        let gain = 10.0_f32.powf(g.gain_db / 20.0);
                                        if g.play_pos < s0 || g.play_pos >= s1 {
                                            g.play_pos = s0;
                                        }
                                        for _ in 0..need {
                                            let p = g.play_pos;
                                            let rel = p - s0;
                                            let mut s = g.samples[p];
                                            // Smooth cosine crossfade across loop seam for zero clicks!
                                            if xfade > 0 && rel >= loop_len - xfade {
                                                let k = rel - (loop_len - xfade);
                                                let t = k as f32 / xfade as f32;
                                                let fade_out = 0.5 * (1.0 + (t * std::f32::consts::PI).cos());
                                                let fade_in = 1.0 - fade_out;
                                                let head = g.samples[s0 + k];
                                                s = s * fade_out + head * fade_in;
                                            }
                                            let out = (s * gain).clamp(-0.99, 0.99);
                                            ren_scratch.push([out, out]);
                                            g.play_pos = if p + 1 >= s1 { s0 + xfade.min(loop_len - 1) } else { p + 1 };
                                        }
                                    }
                                }
                                if !ren_scratch.is_empty() && r.write(&ren_scratch).is_err() {
                                    ren = None;
                                    next_retry = Instant::now() + Duration::from_millis(800);
                                }
                            }
                        }
                    }
                }
                thread::sleep(Duration::from_millis(3));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A looper with no worker thread, so a test drives the volume watch itself.
    fn idle_looper() -> DiLooper {
        DiLooper {
            stop: Arc::new(AtomicBool::new(false)),
            shared: Arc::new(Mutex::new(SharedState::default())),
            loops_dir: std::env::temp_dir(),
            saved_riffs: Vec::new(),
            worker: None,
        }
    }

    #[test]
    fn the_demo_loop_shows_full_os_volume() {
        let looper = idle_looper();
        looper.set_demo_playing("Blues_Riff_112bpm.wav");
        let snap = looper.snapshot();
        assert_eq!(snap.mode, LooperMode::Playing);
        let v = snap.os_volume.expect("a demo loop shows the volume row");
        assert_eq!((v.level, v.db, v.muted), (1.0, 0.0, false));
    }

    #[test]
    fn a_volume_read_in_flight_never_lands_on_the_demo_loop() {
        let looper = idle_looper();
        looper.set_demo_playing("Blues_Riff_112bpm.wav");
        // The worker began reading this PC's volume before the scene turned demo on
        publish_os_volume(&looper.shared, Some(OsVolume { level: 0.16, db: -28.0, muted: false }));
        publish_os_volume(&looper.shared, None);
        assert_eq!(looper.snapshot().os_volume.map(|v| v.level), Some(1.0));
    }

    #[test]
    fn the_demo_loop_never_opens_or_sets_the_real_device() {
        let looper = idle_looper();
        looper.set_demo_playing("Blues_Riff_112bpm.wav");
        looper.set_os_volume(0.3);
        let mut watch = VolumeWatch::new();
        watch.poll(&looper.shared);
        assert!(watch.endpoint.is_none(), "demo mode must not open the OS endpoint");
        assert_eq!(looper.shared.lock().unwrap().set_os_volume, Some(0.3), "the slider move is never applied");
    }

    #[test]
    fn outside_demo_a_read_is_stored() {
        let looper = idle_looper();
        publish_os_volume(&looper.shared, Some(OsVolume { level: 0.5, db: -6.0, muted: false }));
        assert_eq!(looper.snapshot().os_volume.map(|v| v.level), Some(0.5));
    }

    #[test]
    fn split_right_confirm_waits_for_settle_and_is_idempotent_while_dedicated_is_immediate() {
        let looper = idle_looper();
        {
            let mut g = looper.shared.lock().unwrap();
            g.input = Some(DiInput::SplitRight);
            g.route_ready_at = None;
        }
        let before = Instant::now();
        looper.confirm_input(DiInput::SplitRight);
        let first_at = looper.shared.lock().unwrap().route_ready_at.expect("settle deadline armed");
        assert!(
            first_at >= before + SPLIT_ROUTE_SETTLE - Duration::from_millis(5),
            "SplitRight must wait ~65 ms before arming STRUM_THRESH"
        );
        // Repeated per-frame confirm_input calls must not push the settle deadline out again.
        thread::sleep(Duration::from_millis(5));
        looper.confirm_input(DiInput::SplitRight);
        assert_eq!(looper.shared.lock().unwrap().route_ready_at, Some(first_at));

        // DedicatedThird has zero settle delay since channel 3 is always dry.
        {
            let mut g = looper.shared.lock().unwrap();
            g.input = Some(DiInput::DedicatedThird);
            g.route_ready_at = None;
        }
        let t0 = Instant::now();
        looper.confirm_input(DiInput::DedicatedThird);
        let ded_at = looper.shared.lock().unwrap().route_ready_at.expect("dedicated ready immediately");
        assert!(ded_at <= Instant::now() && ded_at >= t0);
    }
}
