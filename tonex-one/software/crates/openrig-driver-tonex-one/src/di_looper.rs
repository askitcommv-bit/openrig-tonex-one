//! Cross-platform Dry DI Riff Looper for ToneX One powered by `openrig-audio`.
//!
//! Captures raw dry guitar DI from the ToneX One USB capture endpoint's Right channel (while
//! ToneX is in `L Wet / R Dry`), optionally waiting for the first strum with a 25 ms pre-roll,
//! and loops `[trim_start .. trim_end]` with a 15 ms cosine crossfade back into the ToneX One
//! playback endpoint (USB Re-Amp) so you can tweak amps, cabs, and FX hands-free.

use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use anyhow::{anyhow, bail, Context, Result};
use openrig_audio::backend::{CaptureStream, RenderStream};
use openrig_audio::{BufferPreference, ChannelMix, Flow, LatencyMode};
use openrig_device::{DiLooperMode, DiLooperState, SavedDiRiffEntry};

pub const SAMPLE_RATE: u32 = 48_000;
const MAX_RECORD_SAMPLES: usize = (SAMPLE_RATE as usize) * 30;
const PREROLL_SAMPLES: usize = (SAMPLE_RATE as usize) / 40; // 25 ms
const STRUM_THRESH: f32 = 0.015;
const XFADE_SAMPLES: usize = 720; // 15 ms
const WAVEFORM_BINS: usize = 160;
const TONEX_NEEDLE: &str = "ToneX One";

struct Shared {
    mode: DiLooperMode,
    auto_start: bool,
    samples: Vec<f32>,
    trim_start: f32,
    trim_end: f32,
    play_pos: usize,
    gain_db: f32,
    active_name: String,
    waveform: Vec<f32>,
    note: Option<String>,
    auto_finished_rec: bool,
}

impl Default for Shared {
    fn default() -> Self {
        Self {
            mode: DiLooperMode::Idle,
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
        }
    }
}

pub struct DiLooper {
    stop: Arc<AtomicBool>,
    shared: Arc<Mutex<Shared>>,
    loops_dir: PathBuf,
    saved_riffs: Vec<SavedDiRiffEntry>,
    worker: Option<JoinHandle<()>>,
}

impl DiLooper {
    pub fn start(data_dir: Option<&Path>) -> Self {
        let loops_dir = data_dir
            .map(|d| d.join("di_loops"))
            .unwrap_or_else(|| std::env::temp_dir().join("openrig_di_loops"));
        let _ = std::fs::create_dir_all(&loops_dir);
        let saved_riffs = scan_saved_riffs(&loops_dir);

        let stop = Arc::new(AtomicBool::new(false));
        let shared = Arc::new(Mutex::new(Shared::default()));
        let s_stop = Arc::clone(&stop);
        let s_shared = Arc::clone(&shared);
        let worker = thread::Builder::new()
            .name("tonex-di-looper".into())
            .spawn(move || run_worker(s_stop, s_shared))
            .ok();

        Self {
            stop,
            shared,
            loops_dir,
            saved_riffs,
            worker,
        }
    }

    pub fn new_offline_demo() -> Self {
        let mut s = Shared::default();
        s.note = Some("Record raw dry guitar DI or import a .wav riff".into());
        Self {
            stop: Arc::new(AtomicBool::new(true)),
            shared: Arc::new(Mutex::new(s)),
            loops_dir: std::env::temp_dir().join("openrig_di_loops_demo"),
            saved_riffs: Vec::new(),
            worker: None,
        }
    }

    pub fn snapshot(&self) -> DiLooperState {
        let g = self.shared.lock().unwrap();
        let playhead = if g.samples.is_empty() {
            0.0
        } else {
            (g.play_pos as f32 / g.samples.len() as f32).clamp(0.0, 1.0)
        };
        DiLooperState {
            mode: g.mode,
            auto_start: g.auto_start,
            sample_count: g.samples.len(),
            sample_rate: SAMPLE_RATE,
            trim_start: g.trim_start,
            trim_end: g.trim_end,
            playhead,
            gain_db: g.gain_db,
            active_name: g.active_name.clone(),
            waveform: g.waveform.clone(),
            note: g.note.clone(),
            os_volume: None,
            os_volume_absent_note: None,
            saved_riffs: self.saved_riffs.clone(),
        }
    }

    pub fn take_auto_finished_rec(&self) -> bool {
        let mut g = self.shared.lock().unwrap();
        let was = g.auto_finished_rec;
        g.auto_finished_rec = false;
        was
    }

    pub fn mode(&self) -> DiLooperMode {
        self.shared.lock().unwrap().mode
    }

    pub fn has_samples(&self) -> bool {
        !self.shared.lock().unwrap().samples.is_empty()
    }

    pub fn start_record(&self) {
        let mut g = self.shared.lock().unwrap();
        g.samples.clear();
        g.waveform.clear();
        g.trim_start = 0.0;
        g.trim_end = 1.0;
        g.play_pos = 0;
        g.active_name = "Unsaved DI Take".into();
        g.auto_finished_rec = false;
        g.mode = if g.auto_start {
            g.note = Some("Armed: strum your guitar to start recording dry DI...".into());
            DiLooperMode::Armed
        } else {
            g.note = Some("Recording dry guitar DI... click Stop & Loop when done".into());
            DiLooperMode::Recording
        };
    }

    pub fn stop_record_and_play(&self) -> bool {
        let mut g = self.shared.lock().unwrap();
        if g.samples.len() >= (SAMPLE_RATE as usize) / 4 {
            g.waveform = compute_waveform(&g.samples);
            g.play_pos = 0;
            g.mode = DiLooperMode::Playing;
            let secs = g.samples.len() as f32 / SAMPLE_RATE as f32;
            g.note = Some(format!(
                "Looping {secs:.1} s dry DI into ToneX One - tweak freely!"
            ));
            true
        } else {
            g.mode = DiLooperMode::Idle;
            g.note = Some("Recording too short (< 0.25 s) - try again".into());
            false
        }
    }

    pub fn start_play(&self) -> bool {
        let mut g = self.shared.lock().unwrap();
        if g.samples.is_empty() {
            return false;
        }
        g.play_pos = ((g.trim_start * g.samples.len() as f32) as usize).min(g.samples.len() - 1);
        g.mode = DiLooperMode::Playing;
        let secs = ((g.trim_end - g.trim_start).max(0.02) * g.samples.len() as f32) / SAMPLE_RATE as f32;
        g.note = Some(format!("Looping {secs:.1} s dry DI into ToneX One"));
        true
    }

    pub fn stop(&self) {
        let mut g = self.shared.lock().unwrap();
        g.mode = DiLooperMode::Idle;
        g.note = None;
    }

    pub fn clear(&self) {
        let mut g = self.shared.lock().unwrap();
        g.mode = DiLooperMode::Idle;
        g.samples.clear();
        g.waveform.clear();
        g.trim_start = 0.0;
        g.trim_end = 1.0;
        g.play_pos = 0;
        g.active_name.clear();
        g.note = None;
    }

    pub fn set_auto_start(&self, on: bool) {
        self.shared.lock().unwrap().auto_start = on;
    }

    pub fn set_trim(&self, start: f32, end: f32) {
        let mut g = self.shared.lock().unwrap();
        let s = start.clamp(0.0, 0.96);
        let e = end.clamp(s + 0.04, 1.0);
        g.trim_start = s;
        g.trim_end = e;
    }

    pub fn set_gain_db(&self, db: f32) {
        self.shared.lock().unwrap().gain_db = db.clamp(-12.0, 12.0);
    }

    pub fn save_current_as(&mut self, name: &str) -> Result<PathBuf> {
        let (slice, clean_name) = {
            let g = self.shared.lock().unwrap();
            if g.samples.is_empty() {
                bail!("No DI loop recorded to save");
            }
            let len = g.samples.len();
            let s = ((g.trim_start * len as f32) as usize).min(len - 1);
            let e = ((g.trim_end * len as f32) as usize).clamp(s + 1, len);
            let clean: String = name
                .trim()
                .chars()
                .map(|c| {
                    if c.is_alphanumeric() || c == ' ' || c == '-' || c == '_' {
                        c
                    } else {
                        '_'
                    }
                })
                .collect();
            let clean = if clean.trim().is_empty() {
                "My DI Riff".to_string()
            } else {
                clean.trim().to_string()
            };
            (g.samples[s..e].to_vec(), clean)
        };
        let _ = std::fs::create_dir_all(&self.loops_dir);
        let path = self.loops_dir.join(format!("{clean_name}.wav"));
        write_wav_16(&path, &slice, SAMPLE_RATE)?;
        {
            let mut g = self.shared.lock().unwrap();
            g.active_name = clean_name.clone();
            g.note = Some(format!("Saved DI riff \"{clean_name}\""));
        }
        self.saved_riffs = scan_saved_riffs(&self.loops_dir);
        Ok(path)
    }

    pub fn load_wav(&mut self, path: &Path) -> Result<String> {
        let samples = read_wav_mono_48k(path)?;
        if samples.len() < (SAMPLE_RATE as usize) / 10 {
            bail!("WAV file is too short (< 0.1 s)");
        }
        let name = path
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or("Imported DI")
            .to_string();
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
            g.note = Some(format!("Loaded \"{name}\" ({secs:.1} s) - click Loop DI"));
        }
        Ok(name)
    }

    pub fn delete_saved(&mut self, path: &Path) -> Result<()> {
        if path.exists() {
            std::fs::remove_file(path)?;
        }
        self.saved_riffs = scan_saved_riffs(&self.loops_dir);
        Ok(())
    }

    pub fn shutdown_detached(mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(h) = self.worker.take() {
            let _ = thread::Builder::new()
                .name("tonex-di-drop".into())
                .spawn(move || {
                    let _ = h.join();
                });
        }
    }
}

impl Drop for DiLooper {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
    }
}

fn find_tonex_endpoint(flow: Flow) -> Option<String> {
    openrig_audio::list_endpoints(flow)
        .ok()?
        .into_iter()
        .find(|d| d.name.contains(TONEX_NEEDLE))
        .map(|d| d.id)
}

fn run_worker(stop: Arc<AtomicBool>, shared: Arc<Mutex<Shared>>) {
    let mut cap: Option<CaptureStream> = None;
    let mut ren: Option<RenderStream> = None;
    let mut scratch: Vec<[f32; 2]> = Vec::with_capacity(4096);
    let mut preroll: VecDeque<f32> = VecDeque::with_capacity(PREROLL_SAMPLES + 1024);
    let mut last_wf = Instant::now();
    let mut last_probe = Instant::now() - Duration::from_secs(5);

    while !stop.load(Ordering::Relaxed) {
        let mode = shared.lock().unwrap().mode;

        match mode {
            DiLooperMode::Idle => {
                cap = None;
                ren = None;
                preroll.clear();
                thread::sleep(Duration::from_millis(25));
            }
            DiLooperMode::Armed | DiLooperMode::Recording => {
                ren = None;
                if cap.is_none() {
                    if last_probe.elapsed() < Duration::from_millis(400) {
                        thread::sleep(Duration::from_millis(20));
                        continue;
                    }
                    last_probe = Instant::now();
                    let Some(id) = find_tonex_endpoint(Flow::Recording) else {
                        shared.lock().unwrap().note =
                            Some("Waiting for ToneX One USB audio input...".into());
                        thread::sleep(Duration::from_millis(60));
                        continue;
                    };
                    match CaptureStream::open(
                        &id,
                        LatencyMode::SharedLowLatency,
                        BufferPreference::AutoLowest,
                        true,
                    ) {
                        Ok(mut s) => {
                            if s.start().is_ok() {
                                cap = Some(s);
                            }
                        }
                        Err(e) => {
                            shared.lock().unwrap().note = Some(format!("Audio input error: {e}"));
                            thread::sleep(Duration::from_millis(120));
                            continue;
                        }
                    }
                }
                if let Some(c) = cap.as_mut() {
                    scratch.clear();
                    if c.read_into(&mut scratch).is_err() {
                        cap = None;
                        continue;
                    }
                    if scratch.is_empty() {
                        thread::sleep(Duration::from_millis(8));
                        continue;
                    }
                    let mut g = shared.lock().unwrap();
                    for &[l, r] in &scratch {
                        // In L=Wet / R=Dry mode, Right is raw dry DI; fall back to Left if mono.
                        let dry = if r.abs() > 1e-6 { r } else { l };
                        match g.mode {
                            DiLooperMode::Armed => {
                                if preroll.len() >= PREROLL_SAMPLES {
                                    preroll.pop_front();
                                }
                                preroll.push_back(dry);
                                if dry.abs() >= STRUM_THRESH {
                                    g.mode = DiLooperMode::Recording;
                                    g.samples.extend(preroll.drain(..));
                                    g.note = Some("Recording dry DI... click Stop & Loop".into());
                                }
                            }
                            DiLooperMode::Recording => {
                                g.samples.push(dry);
                                if g.samples.len() >= MAX_RECORD_SAMPLES {
                                    g.waveform = compute_waveform(&g.samples);
                                    g.play_pos = 0;
                                    g.mode = DiLooperMode::Playing;
                                    g.auto_finished_rec = true;
                                    g.note = Some("Recorded 30.0 s (max) - now looping!".into());
                                    break;
                                }
                            }
                            _ => break,
                        }
                    }
                    if g.mode == DiLooperMode::Recording && last_wf.elapsed() >= Duration::from_millis(80)
                    {
                        last_wf = Instant::now();
                        g.waveform = compute_waveform(&g.samples);
                    }
                }
            }
            DiLooperMode::Playing => {
                cap = None;
                if ren.is_none() {
                    if last_probe.elapsed() < Duration::from_millis(400) {
                        thread::sleep(Duration::from_millis(20));
                        continue;
                    }
                    last_probe = Instant::now();
                    let Some(id) = find_tonex_endpoint(Flow::Playback) else {
                        shared.lock().unwrap().note =
                            Some("Waiting for ToneX One USB audio output...".into());
                        thread::sleep(Duration::from_millis(60));
                        continue;
                    };
                    match RenderStream::open(
                        &id,
                        LatencyMode::SharedLowLatency,
                        BufferPreference::AutoLowest,
                        true,
                    ) {
                        Ok(mut s) => {
                            if s.start().is_ok() {
                                ren = Some(s);
                            }
                        }
                        Err(e) => {
                            shared.lock().unwrap().note = Some(format!("Audio output error: {e}"));
                            thread::sleep(Duration::from_millis(120));
                            continue;
                        }
                    }
                }
                if let Some(r) = ren.as_mut() {
                    let _ = r.wait(15);
                    let res = r.render_block(ChannelMix::Stereo, 1.0, &mut scratch, |out| {
                        let mut g = shared.lock().unwrap();
                        if g.samples.is_empty() || g.mode != DiLooperMode::Playing {
                            for frame in out.iter_mut() {
                                *frame = [0.0, 0.0];
                            }
                            return;
                        }
                        let len = g.samples.len();
                        let s_idx = ((g.trim_start * len as f32) as usize).min(len - 1);
                        let e_idx = ((g.trim_end * len as f32) as usize).clamp(s_idx + 1, len);
                        let span = e_idx - s_idx;
                        let xfade = XFADE_SAMPLES.min(span / 4);
                        let gain = 10.0f32.powf(g.gain_db / 20.0);
                        if g.play_pos < s_idx || g.play_pos >= e_idx {
                            g.play_pos = s_idx;
                        }
                        for frame in out.iter_mut() {
                            let mut smp = g.samples[g.play_pos];
                            if xfade > 0 && g.play_pos >= e_idx - xfade {
                                let k = g.play_pos - (e_idx - xfade);
                                let t = k as f32 / xfade as f32;
                                let fade_out = 0.5 * (1.0 + (std::f32::consts::PI * t).cos());
                                let fade_in = 1.0 - fade_out;
                                let head = g.samples[s_idx + k];
                                smp = smp * fade_out + head * fade_in;
                            }
                            let v = (smp * gain).clamp(-1.0, 1.0);
                            *frame = [v, v];
                            g.play_pos += 1;
                            if g.play_pos >= e_idx {
                                g.play_pos = s_idx;
                            }
                        }
                    });
                    if res.is_err() {
                        ren = None;
                    }
                }
            }
        }
    }
}

fn compute_waveform(samples: &[f32]) -> Vec<f32> {
    if samples.is_empty() {
        return Vec::new();
    }
    let mut bins = Vec::with_capacity(WAVEFORM_BINS);
    let step = (samples.len() as f32 / WAVEFORM_BINS as f32).max(1.0);
    for i in 0..WAVEFORM_BINS {
        let a = (i as f32 * step) as usize;
        let b = (((i + 1) as f32 * step) as usize).min(samples.len());
        if a >= b {
            bins.push(0.0);
            continue;
        }
        let mut pk = 0.0f32;
        for &s in &samples[a..b] {
            pk = pk.max(s.abs());
        }
        bins.push(pk.min(1.0));
    }
    bins
}

fn scan_saved_riffs(dir: &Path) -> Vec<SavedDiRiffEntry> {
    let mut out = Vec::new();
    if let Ok(rd) = std::fs::read_dir(dir) {
        for ent in rd.flatten() {
            let p = ent.path();
            if p.extension()
                .and_then(|s| s.to_str())
                .is_some_and(|e| e.eq_ignore_ascii_case("wav"))
            {
                let name = p
                    .file_stem()
                    .and_then(|s| s.to_str())
                    .unwrap_or("DI Riff")
                    .to_string();
                out.push(SavedDiRiffEntry {
                    name,
                    path: p.to_string_lossy().to_string(),
                });
            }
        }
    }
    out.sort_by(|a, b| a.name.to_lowercase().cmp(&b.name.to_lowercase()));
    out
}

fn write_wav_16(path: &Path, samples: &[f32], sr: u32) -> Result<()> {
    let data_bytes = (samples.len() * 2) as u32;
    let mut buf = Vec::with_capacity(44 + data_bytes as usize);
    buf.extend_from_slice(b"RIFF");
    buf.extend_from_slice(&(36 + data_bytes).to_le_bytes());
    buf.extend_from_slice(b"WAVEfmt ");
    buf.extend_from_slice(&16u32.to_le_bytes());
    buf.extend_from_slice(&1u16.to_le_bytes()); // PCM
    buf.extend_from_slice(&1u16.to_le_bytes()); // mono
    buf.extend_from_slice(&sr.to_le_bytes());
    buf.extend_from_slice(&(sr * 2).to_le_bytes());
    buf.extend_from_slice(&2u16.to_le_bytes());
    buf.extend_from_slice(&16u16.to_le_bytes());
    buf.extend_from_slice(b"data");
    buf.extend_from_slice(&data_bytes.to_le_bytes());
    for &s in samples {
        let i = (s.clamp(-1.0, 1.0) * 32767.0).round() as i16;
        buf.extend_from_slice(&i.to_le_bytes());
    }
    std::fs::write(path, buf).with_context(|| format!("writing {}", path.display()))
}

fn read_wav_mono_48k(path: &Path) -> Result<Vec<f32>> {
    let bytes = std::fs::read(path).with_context(|| format!("reading {}", path.display()))?;
    if bytes.len() < 44 || &bytes[0..4] != b"RIFF" || &bytes[8..12] != b"WAVE" {
        bail!("{} is not a valid RIFF/WAVE file", path.display());
    }
    let mut fmt = 0u16;
    let mut ch = 0u16;
    let mut sr = 0u32;
    let mut bps = 0u16;
    let mut data: Option<&[u8]> = None;
    let mut pos = 12usize;
    while pos + 8 <= bytes.len() {
        let id = &bytes[pos..pos + 4];
        let sz = u32::from_le_bytes([bytes[pos + 4], bytes[pos + 5], bytes[pos + 6], bytes[pos + 7]])
            as usize;
        pos += 8;
        let end = pos.saturating_add(sz).min(bytes.len());
        if id == b"fmt " && end - pos >= 16 {
            fmt = u16::from_le_bytes([bytes[pos], bytes[pos + 1]]);
            ch = u16::from_le_bytes([bytes[pos + 2], bytes[pos + 3]]);
            sr = u32::from_le_bytes([bytes[pos + 4], bytes[pos + 5], bytes[pos + 6], bytes[pos + 7]]);
            bps = u16::from_le_bytes([bytes[pos + 14], bytes[pos + 15]]);
            if fmt == 0xFFFE && end - pos >= 26 {
                fmt = u16::from_le_bytes([bytes[pos + 24], bytes[pos + 25]]);
            }
        } else if id == b"data" {
            data = Some(&bytes[pos..end]);
        }
        pos = end + (sz & 1);
    }
    let data = data.ok_or_else(|| anyhow!("WAV file missing data chunk"))?;
    if ch == 0 || sr == 0 {
        bail!("Invalid WAV header");
    }
    let b_per_smp = (bps / 8) as usize;
    let frame_b = b_per_smp * ch as usize;
    if frame_b == 0 {
        bail!("Invalid WAV bit depth");
    }
    let n_frames = (data.len() / frame_b).min((sr as usize) * 60);
    let mut mono = Vec::with_capacity(n_frames);
    for f in 0..n_frames {
        let off = f * frame_b;
        let smp = match (fmt, bps) {
            (1, 16) => i16::from_le_bytes([data[off], data[off + 1]]) as f32 / 32768.0,
            (1, 24) => {
                let raw = ((data[off] as i32) << 8)
                    | ((data[off + 1] as i32) << 16)
                    | ((data[off + 2] as i32) << 24);
                (raw >> 8) as f32 / 8_388_608.0
            }
            (3, 32) => f32::from_le_bytes([data[off], data[off + 1], data[off + 2], data[off + 3]]),
            _ => bail!("Unsupported WAV format (fmt={fmt}, {bps}-bit)"),
        };
        mono.push(smp.clamp(-1.0, 1.0));
    }
    if sr == SAMPLE_RATE {
        return Ok(mono);
    }
    // Linear resample to 48 kHz for clean playback on ToneX One.
    let ratio = sr as f64 / SAMPLE_RATE as f64;
    let out_len = ((mono.len() as f64) / ratio).round() as usize;
    let mut resampled = Vec::with_capacity(out_len.min(MAX_RECORD_SAMPLES));
    for i in 0..out_len.min(MAX_RECORD_SAMPLES) {
        let src = i as f64 * ratio;
        let idx = src.floor() as usize;
        let frac = (src - idx as f64) as f32;
        let a = mono.get(idx).copied().unwrap_or(0.0);
        let b = mono.get(idx + 1).copied().unwrap_or(a);
        resampled.push(a + (b - a) * frac);
    }
    Ok(resampled)
}
