//! Lock-free real-time standalone guitar rig engine (`RigEngine` + `RigHandle`).
//!
//! Implements [`openrig_audio::AudioProcessor`] so it drops straight into `openrig-audio`'s
//! MMCSS `"Pro Audio"` WASAPI Exclusive / Low-Latency Shared render thread:
//!
//! `Input -> Tuner -> Noise Gate -> NAM A2/A1 Amp -> Cab IR + HP/LP -> 4-Band EQ -> Stereo Delay -> Stereo Reverb -> Limiter -> Output`
//!
//! All heavy work (loading `.nam` JSON weights, prewarming WaveNet/LSTM models, decoding `.wav`
//! IRs, and dropping replaced models) happens OFF the real-time audio thread.
//!
//! **Deprecated since 1.1.0.** OpenRig Standalone v1.1 moves to the `openrig-fx` 48 kHz engine
//! (`openrig_fx::resample::Bridge` + `openrig_fx::dsp::nam::Nam`). This module is kept, unchanged
//! in behaviour, for Standalone v1.0.x. It still takes `try_lock`s and may allocate on the audio
//! thread (rate changes, swap queue, garbage channel); the new path does neither.
#![allow(deprecated)]

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::{mpsc, Arc, Mutex};
use std::time::Instant;

use openrig_audio::AudioProcessor;
use serde::{Deserialize, Serialize};

use crate::dsp::{db_to_lin, soft_limit, CabFilter, NoiseGate, StereoDelay, StereoReverb, ToneStackEq};
use crate::ir::{DecodedIr, IrConvolver};
use crate::model::NamModel;
use crate::tuner::{ChromaticTuner, TunerReading};

/// Complete serializable parameters for a standalone OpenRig signal chain.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct RigParams {
    // Input / Output
    pub input_gain_db: f32,
    pub output_gain_db: f32,
    pub tuner_enabled: bool,
    pub tuner_mute: bool,

    // Noise Gate
    pub gate_enabled: bool,
    pub gate_threshold_db: f32,
    pub gate_release_ms: f32,

    // NAM A2 / A1 Amp Block
    pub amp_enabled: bool,
    /// Input drive trim into the NAM capture (`-18 .. +18 dB`).
    pub amp_input_db: f32,
    /// Output level trim after the NAM capture (`-18 .. +18 dB`).
    pub amp_output_db: f32,
    /// Normalize output loudness using the capture's `metadata.loudness` (target `-18 dB`).
    pub amp_normalize: bool,
    /// Slimmable A2 model quality (`0.0 ..= 1.0`, `1.0` = full model).
    pub amp_slimmable_size: f32,

    // Cabinet IR Block
    pub cab_enabled: bool,
    pub cab_hp_hz: f32,
    pub cab_lp_hz: f32,
    pub cab_level_db: f32,

    // 4-Band Tone Stack EQ
    pub eq_enabled: bool,
    pub eq_bass_db: f32,
    pub eq_mid_db: f32,
    pub eq_treble_db: f32,
    pub eq_presence_db: f32,

    // Stereo Delay
    pub delay_enabled: bool,
    pub delay_time_ms: f32,
    pub delay_feedback: f32,
    pub delay_mix: f32,
    pub delay_ping_pong: bool,

    // Stereo Reverb
    pub reverb_enabled: bool,
    pub reverb_decay: f32,
    pub reverb_damping: f32,
    pub reverb_mix: f32,
}

impl Default for RigParams {
    fn default() -> Self {
        Self {
            input_gain_db: 0.0,
            output_gain_db: 0.0,
            tuner_enabled: false,
            tuner_mute: false,

            gate_enabled: true,
            gate_threshold_db: -52.0,
            gate_release_ms: 85.0,

            amp_enabled: true,
            amp_input_db: 0.0,
            amp_output_db: 0.0,
            amp_normalize: true,
            amp_slimmable_size: 1.0,

            cab_enabled: true,
            cab_hp_hz: 80.0,
            cab_lp_hz: 8500.0,
            cab_level_db: 0.0,

            eq_enabled: false,
            eq_bass_db: 0.0,
            eq_mid_db: 0.0,
            eq_treble_db: 0.0,
            eq_presence_db: 0.0,

            delay_enabled: false,
            delay_time_ms: 380.0,
            delay_feedback: 0.35,
            delay_mix: 0.25,
            delay_ping_pong: false,

            reverb_enabled: true,
            reverb_decay: 0.45,
            reverb_damping: 0.40,
            reverb_mix: 0.22,
        }
    }
}

/// Metadata describing the currently loaded `.nam` capture.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LoadedNamInfo {
    pub path: PathBuf,
    pub display_name: String,
    pub architecture: String,
    pub version: String,
    pub sample_rate: u32,
    pub loudness_db: Option<f32>,
    pub input_level_dbu: Option<f32>,
    pub modeled_by: Option<String>,
    pub gear: Option<String>,
    pub slimmable_breakpoints: Vec<f32>,
}

/// Metadata describing the currently loaded cabinet IR.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LoadedIrInfo {
    /// `None` when using the built-in 4x12 studio IR.
    pub path: Option<PathBuf>,
    pub display_name: String,
    pub sample_rate: u32,
    pub duration_ms: f32,
    pub is_builtin: bool,
}

/// Real-time telemetry snapshot read by the UI thread.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct RigMeters {
    pub in_peak: f32,
    pub out_peak: f32,
    pub gate_open: f32,
    pub sample_rate: u32,
    pub cpu_pct: f32,
    pub nam_loaded: bool,
    pub ir_loaded: bool,
    pub tuner: TunerReading,
}

struct SharedAtomics {
    params_gen: AtomicU64,
    in_peak_bits: AtomicU32,
    out_peak_bits: AtomicU32,
    gate_open_bits: AtomicU32,
    sample_rate: AtomicU32,
    cpu_pct_bits: AtomicU32,
    nam_loaded: AtomicBool,
    ir_loaded: AtomicBool,
    tuner_valid: AtomicBool,
    tuner_hz_bits: AtomicU32,
    tuner_midi: AtomicU32,
    tuner_cents_bits: AtomicU32,
}

impl SharedAtomics {
    fn new(sample_rate: u32) -> Self {
        Self {
            params_gen: AtomicU64::new(1),
            in_peak_bits: AtomicU32::new(0.0f32.to_bits()),
            out_peak_bits: AtomicU32::new(0.0f32.to_bits()),
            gate_open_bits: AtomicU32::new(1.0f32.to_bits()),
            sample_rate: AtomicU32::new(sample_rate),
            cpu_pct_bits: AtomicU32::new(0.0f32.to_bits()),
            nam_loaded: AtomicBool::new(false),
            ir_loaded: AtomicBool::new(true),
            tuner_valid: AtomicBool::new(false),
            tuner_hz_bits: AtomicU32::new(0.0f32.to_bits()),
            tuner_midi: AtomicU32::new(69),
            tuner_cents_bits: AtomicU32::new(0.0f32.to_bits()),
        }
    }

    fn snapshot(&self) -> RigMeters {
        let valid = self.tuner_valid.load(Ordering::Relaxed);
        let tuner = if valid {
            TunerReading {
                valid: true,
                freq_hz: f32::from_bits(self.tuner_hz_bits.load(Ordering::Relaxed)),
                midi_note: self.tuner_midi.load(Ordering::Relaxed) as i32,
                cents: f32::from_bits(self.tuner_cents_bits.load(Ordering::Relaxed)),
            }
        } else {
            TunerReading::default()
        };
        RigMeters {
            in_peak: f32::from_bits(self.in_peak_bits.load(Ordering::Relaxed)),
            out_peak: f32::from_bits(self.out_peak_bits.load(Ordering::Relaxed)),
            gate_open: f32::from_bits(self.gate_open_bits.load(Ordering::Relaxed)),
            sample_rate: self.sample_rate.load(Ordering::Relaxed),
            cpu_pct: f32::from_bits(self.cpu_pct_bits.load(Ordering::Relaxed)),
            nam_loaded: self.nam_loaded.load(Ordering::Relaxed),
            ir_loaded: self.ir_loaded.load(Ordering::Relaxed),
            tuner,
        }
    }
}

struct NamSlot {
    model: NamModel,
    model_rate: u32,
    loudness_gain: f32,
    last_slim_size: f32,
}

enum SwapCommand {
    SetNam(Option<Box<NamSlot>>),
    SetIr(Option<Box<IrConvolver>>, Option<DecodedIr>),
}

#[allow(dead_code)]
enum Garbage {
    Nam(Box<NamSlot>),
    Ir(Box<IrConvolver>),
}

struct SharedState {
    atomics: SharedAtomics,
    params: Mutex<RigParams>,
    swaps: Mutex<Vec<SwapCommand>>,
    garbage_tx: mpsc::Sender<Garbage>,
    garbage_rx: Mutex<mpsc::Receiver<Garbage>>,
}

/// Cloneable UI-thread controller for a running [`RigEngine`].
#[deprecated(
    since = "1.1.0",
    note = "use the openrig-fx engine: openrig_fx::resample::Bridge + openrig_fx::dsp::nam::{Nam, NamSlot}"
)]
#[derive(Clone)]
pub struct RigHandle {
    shared: Arc<SharedState>,
}

impl RigHandle {
    /// Pushes updated DSP parameters to the real-time audio thread (non-blocking).
    pub fn set_params(&self, params: &RigParams) {
        if let Ok(mut g) = self.shared.params.lock() {
            *g = params.clone();
            self.shared.atomics.params_gen.fetch_add(1, Ordering::Release);
        }
        self.drain_garbage();
    }

    /// Reads live input/output meters, gate status, CPU load, and chromatic tuner reading.
    pub fn meters(&self) -> RigMeters {
        self.drain_garbage();
        self.shared.atomics.snapshot()
    }

    /// Loads, builds, and prewarms a `.nam` file (NAM A2, NAM A1, LSTM, etc.) off the audio
    /// thread, then hot-swaps it seamlessly into the live engine.
    pub fn load_nam_file(&self, path: &Path, slimmable_size: f32) -> Result<LoadedNamInfo, String> {
        let mut model = NamModel::load(path).map_err(|e| format!("{e}"))?;
        model.set_max_block_size(1024);
        let breakpoints: Vec<f32> = model
            .slimmable_breakpoints()
            .into_iter()
            .map(|v| v as f32)
            .collect();
        if !breakpoints.is_empty() {
            model.set_slimmable_size(slimmable_size.clamp(0.0, 1.0) as f64);
        }
        let meta = model.metadata().clone();
        let model_rate = model.sample_rate().round() as u32;
        // Standard NAM loudness normalization targets -18.0 dB.
        let loudness_gain = meta
            .loudness
            .map(|l| db_to_lin((-18.0 - l as f32).clamp(-18.0, 18.0)))
            .unwrap_or(1.0);

        let display_name = meta
            .name
            .clone()
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| {
                path.file_stem()
                    .and_then(|s| s.to_str())
                    .unwrap_or("NAM Capture")
                    .to_string()
            });
        let gear = match (&meta.gear_make, &meta.gear_model) {
            (Some(mk), Some(md)) if !mk.is_empty() && !md.is_empty() => Some(format!("{mk} {md}")),
            (Some(mk), _) if !mk.is_empty() => Some(mk.clone()),
            (_, Some(md)) if !md.is_empty() => Some(md.clone()),
            _ => None,
        };

        let info = LoadedNamInfo {
            path: path.to_path_buf(),
            display_name,
            architecture: model.architecture().to_string(),
            version: model.version().to_string(),
            sample_rate: model_rate,
            loudness_db: meta.loudness.map(|v| v as f32),
            input_level_dbu: meta.input_level_dbu.map(|v| v as f32),
            modeled_by: meta.modeled_by,
            gear,
            slimmable_breakpoints: breakpoints,
        };

        let slot = Box::new(NamSlot {
            model,
            model_rate,
            loudness_gain,
            last_slim_size: slimmable_size,
        });
        if let Ok(mut q) = self.shared.swaps.lock() {
            q.push(SwapCommand::SetNam(Some(slot)));
        }
        self.drain_garbage();
        Ok(info)
    }

    /// Removes the active NAM capture (amp stage becomes clean pass-through).
    pub fn clear_nam(&self) {
        if let Ok(mut q) = self.shared.swaps.lock() {
            q.push(SwapCommand::SetNam(None));
        }
        self.drain_garbage();
    }

    /// Decodes a `.wav` impulse response off the audio thread and hot-swaps it into the cab stage.
    pub fn load_ir_file(&self, path: &Path) -> Result<LoadedIrInfo, String> {
        let decoded = DecodedIr::load_wav(path)?;
        let target_sr = self.shared.atomics.sample_rate.load(Ordering::Relaxed).max(8_000);
        let convolver = Box::new(IrConvolver::from_decoded(&decoded, target_sr));
        let display_name = path
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or("Cabinet IR")
            .to_string();
        let info = LoadedIrInfo {
            path: Some(path.to_path_buf()),
            display_name,
            sample_rate: decoded.sample_rate,
            duration_ms: decoded.duration_ms(),
            is_builtin: false,
        };
        if let Ok(mut q) = self.shared.swaps.lock() {
            q.push(SwapCommand::SetIr(Some(convolver), Some(decoded)));
        }
        self.drain_garbage();
        Ok(info)
    }

    /// Loads the built-in 4x12 studio cabinet IR.
    pub fn use_builtin_cab(&self) -> LoadedIrInfo {
        let target_sr = self.shared.atomics.sample_rate.load(Ordering::Relaxed).max(8_000);
        let decoded = DecodedIr::builtin_4x12(target_sr);
        let convolver = Box::new(IrConvolver::from_decoded(&decoded, target_sr));
        let info = LoadedIrInfo {
            path: None,
            display_name: "OpenRig Built-in 4x12 Studio Cab".into(),
            sample_rate: decoded.sample_rate,
            duration_ms: decoded.duration_ms(),
            is_builtin: true,
        };
        if let Ok(mut q) = self.shared.swaps.lock() {
            q.push(SwapCommand::SetIr(Some(convolver), Some(decoded)));
        }
        self.drain_garbage();
        info
    }

    /// Disables/clears the loaded IR convolver.
    pub fn clear_ir(&self) {
        if let Ok(mut q) = self.shared.swaps.lock() {
            q.push(SwapCommand::SetIr(None, None));
        }
        self.drain_garbage();
    }

    /// Drops replaced NAM/IR models safely on the UI thread (never on the real-time audio thread).
    fn drain_garbage(&self) {
        if let Ok(rx) = self.shared.garbage_rx.try_lock() {
            while rx.try_recv().is_ok() {}
        }
    }
}

/// Real-time audio processor implementing [`openrig_audio::AudioProcessor`].
#[deprecated(
    since = "1.1.0",
    note = "use the openrig-fx engine: openrig_fx::resample::Bridge + openrig_fx::dsp::nam::{Nam, NamSlot}"
)]
pub struct RigEngine {
    shared: Arc<SharedState>,
    sample_rate: u32,
    params: RigParams,
    applied_gen: u64,

    gate: NoiseGate,
    nam: Option<Box<NamSlot>>,
    ir: Option<Box<IrConvolver>>,
    ir_source: Option<DecodedIr>,
    cab_filter: CabFilter,
    eq: ToneStackEq,
    delay: StereoDelay,
    reverb: StereoReverb,
    tuner: ChromaticTuner,

    mono_buf: Vec<f32>,
    resample_in: Vec<f32>,
    resample_out: Vec<f32>,
    smooth_in_peak: f32,
    smooth_out_peak: f32,
    smooth_cpu: f32,
}

impl RigEngine {
    /// Creates a linked `(RigEngine, RigHandle)` pair pre-loaded with the built-in 4x12 studio IR.
    pub fn new(initial_sample_rate: u32) -> (Self, RigHandle) {
        let sr = initial_sample_rate.max(8_000);
        let (garbage_tx, garbage_rx) = mpsc::channel();
        let params = RigParams::default();
        let shared = Arc::new(SharedState {
            atomics: SharedAtomics::new(sr),
            params: Mutex::new(params.clone()),
            swaps: Mutex::new(Vec::new()),
            garbage_tx,
            garbage_rx: Mutex::new(garbage_rx),
        });
        let builtin = DecodedIr::builtin_4x12(sr);
        let ir = Some(Box::new(IrConvolver::from_decoded(&builtin, sr)));

        let engine = Self {
            shared: shared.clone(),
            sample_rate: sr,
            params,
            applied_gen: 0,
            gate: NoiseGate::new(sr),
            nam: None,
            ir,
            ir_source: Some(builtin),
            cab_filter: CabFilter::new(sr),
            eq: ToneStackEq::new(sr),
            delay: StereoDelay::new(sr),
            reverb: StereoReverb::new(sr),
            tuner: ChromaticTuner::new(sr),
            mono_buf: Vec::with_capacity(2048),
            resample_in: Vec::with_capacity(4096),
            resample_out: Vec::with_capacity(4096),
            smooth_in_peak: 0.0,
            smooth_out_peak: 0.0,
            smooth_cpu: 0.0,
        };
        (engine, RigHandle { shared })
    }

    fn reconfigure_rate(&mut self, sr: u32) {
        let sr = sr.max(8_000);
        if sr == self.sample_rate {
            return;
        }
        self.sample_rate = sr;
        self.shared.atomics.sample_rate.store(sr, Ordering::Relaxed);
        self.gate.set_sample_rate(sr);
        self.cab_filter.set_sample_rate(sr);
        self.eq.set_sample_rate(sr);
        self.delay.set_sample_rate(sr);
        self.reverb.set_sample_rate(sr);
        self.tuner.set_sample_rate(sr);
        // Re-build IR convolver at the new device sample rate if an IR is loaded.
        if let Some(src) = &self.ir_source {
            let next_ir = Box::new(IrConvolver::from_decoded(src, sr));
            if let Some(old) = self.ir.replace(next_ir) {
                let _ = self.shared.garbage_tx.send(Garbage::Ir(old));
            }
        }
    }

    fn poll_updates(&mut self) {
        let gen = self.shared.atomics.params_gen.load(Ordering::Acquire);
        if gen != self.applied_gen {
            if let Ok(g) = self.shared.params.try_lock() {
                self.params = g.clone();
                self.applied_gen = gen;
            }
        }
        if let Ok(mut q) = self.shared.swaps.try_lock() {
            if !q.is_empty() {
                for cmd in q.drain(..) {
                    match cmd {
                        SwapCommand::SetNam(next) => {
                            if let Some(old) = std::mem::replace(&mut self.nam, next) {
                                let _ = self.shared.garbage_tx.send(Garbage::Nam(old));
                            }
                            self.shared
                                .atomics
                                .nam_loaded
                                .store(self.nam.is_some(), Ordering::Relaxed);
                        }
                        SwapCommand::SetIr(next, src) => {
                            self.ir_source = src;
                            if let Some(old) = std::mem::replace(&mut self.ir, next) {
                                let _ = self.shared.garbage_tx.send(Garbage::Ir(old));
                            }
                            self.shared
                                .atomics
                                .ir_loaded
                                .store(self.ir.is_some(), Ordering::Relaxed);
                        }
                    }
                }
            }
        }
    }
}

impl AudioProcessor for RigEngine {
    fn prepare(&mut self, sample_rate: u32, max_block_frames: usize) {
        self.reconfigure_rate(sample_rate);
        let cap = max_block_frames.max(2048);
        if self.mono_buf.capacity() < cap {
            self.mono_buf.reserve(cap - self.mono_buf.capacity());
        }
        if self.resample_in.capacity() < cap * 2 {
            self.resample_in.reserve(cap * 2 - self.resample_in.capacity());
        }
        if self.resample_out.capacity() < cap * 2 {
            self.resample_out.reserve(cap * 2 - self.resample_out.capacity());
        }
    }

    fn process(&mut self, sample_rate: u32, frames: &mut [[f32; 2]]) {
        if frames.is_empty() {
            return;
        }
        let start = Instant::now();
        if sample_rate != self.sample_rate {
            self.reconfigure_rate(sample_rate);
        }
        self.poll_updates();

        let n = frames.len();
        self.mono_buf.resize(n, 0.0);

        let in_gain = db_to_lin(self.params.input_gain_db);
        let mut blk_in_peak = 0.0f32;
        for (dst, src) in self.mono_buf.iter_mut().zip(frames.iter()) {
            let s = (src[0] + src[1]) * 0.5 * in_gain;
            let clean = if s.is_finite() { s } else { 0.0 };
            blk_in_peak = blk_in_peak.max(clean.abs());
            *dst = clean;
        }

        // 1. Chromatic tuner taps the raw DI guitar signal before gate/amp.
        if self.params.tuner_enabled {
            self.tuner.push(&self.mono_buf);
            let r = self.tuner.reading();
            self.shared.atomics.tuner_valid.store(r.valid, Ordering::Relaxed);
            self.shared
                .atomics
                .tuner_hz_bits
                .store(r.freq_hz.to_bits(), Ordering::Relaxed);
            self.shared
                .atomics
                .tuner_midi
                .store(r.midi_note as u32, Ordering::Relaxed);
            self.shared
                .atomics
                .tuner_cents_bits
                .store(r.cents.to_bits(), Ordering::Relaxed);

            if self.params.tuner_mute {
                for f in frames.iter_mut() {
                    *f = [0.0, 0.0];
                }
                self.smooth_in_peak = blk_in_peak.max(self.smooth_in_peak * 0.88);
                self.smooth_out_peak *= 0.85;
                self.shared
                    .atomics
                    .in_peak_bits
                    .store(self.smooth_in_peak.clamp(0.0, 1.0).to_bits(), Ordering::Relaxed);
                self.shared
                    .atomics
                    .out_peak_bits
                    .store(self.smooth_out_peak.clamp(0.0, 1.0).to_bits(), Ordering::Relaxed);
                return;
            }
        } else {
            self.shared.atomics.tuner_valid.store(false, Ordering::Relaxed);
        }

        // 2. Noise Gate
        let gate_open = if self.params.gate_enabled {
            self.gate.process(
                &mut self.mono_buf,
                self.params.gate_threshold_db,
                self.params.gate_release_ms,
            )
        } else {
            1.0
        };

        // 3. NAM A2 / A1 Neural Amp Modeler stage
        if self.params.amp_enabled {
            if let Some(ref mut slot) = self.nam {
                // Handle A2 slimmable container quality switch if changed.
                let req_slim = self.params.amp_slimmable_size.clamp(0.0, 1.0);
                if (req_slim - slot.last_slim_size).abs() > 0.02
                    && slot.model.is_slimmable()
                {
                    slot.model.set_slimmable_size(req_slim as f64);
                    slot.last_slim_size = req_slim;
                }

                let amp_in = db_to_lin(self.params.amp_input_db);
                if (amp_in - 1.0).abs() > 1e-4 {
                    for s in &mut self.mono_buf {
                        *s *= amp_in;
                    }
                }

                if slot.model_rate == self.sample_rate {
                    slot.model.process_in_place(&mut self.mono_buf);
                } else {
                    // Transparent linear block resampling around NAM when device rate != model rate (e.g. 44.1k vs 48k).
                    let target_len = (((n as f64) * (slot.model_rate as f64)
                        / (self.sample_rate as f64))
                        .round() as usize)
                        .max(1);
                    resample_linear(&self.mono_buf, &mut self.resample_in, target_len);
                    self.resample_out.resize(target_len, 0.0);
                    slot.model.process(&self.resample_in, &mut self.resample_out);
                    resample_linear(&self.resample_out, &mut self.mono_buf, n);
                }

                let mut amp_out = db_to_lin(self.params.amp_output_db);
                if self.params.amp_normalize {
                    amp_out *= slot.loudness_gain;
                }
                if (amp_out - 1.0).abs() > 1e-4 {
                    for s in &mut self.mono_buf {
                        *s *= amp_out;
                    }
                }
            }
        }

        // 4. Cabinet IR Convolution + HP/LP shaping
        if self.params.cab_enabled {
            if let Some(ref mut conv) = self.ir {
                conv.process_in_place(&mut self.mono_buf);
            }
            self.cab_filter
                .update(self.params.cab_hp_hz, self.params.cab_lp_hz);
            self.cab_filter.process(&mut self.mono_buf);
            let cab_gain = db_to_lin(self.params.cab_level_db);
            if (cab_gain - 1.0).abs() > 1e-4 {
                for s in &mut self.mono_buf {
                    *s *= cab_gain;
                }
            }
        }

        // 5. 4-Band Studio Tone Stack EQ
        if self.params.eq_enabled {
            self.eq.update(
                self.params.eq_bass_db,
                self.params.eq_mid_db,
                self.params.eq_treble_db,
                self.params.eq_presence_db,
            );
            self.eq.process(&mut self.mono_buf);
        }

        // Expand mono rig output to stereo before Stereo Delay & Reverb.
        for (dst, &m) in frames.iter_mut().zip(&self.mono_buf) {
            *dst = [m, m];
        }

        // 6. Stereo Delay
        if self.params.delay_enabled && self.params.delay_mix > 0.001 {
            self.delay.process(
                frames,
                self.params.delay_time_ms,
                self.params.delay_feedback,
                self.params.delay_mix,
                self.params.delay_ping_pong,
            );
        }

        // 7. Stereo Reverb
        if self.params.reverb_enabled && self.params.reverb_mix > 0.001 {
            self.reverb.process(
                frames,
                self.params.reverb_decay,
                self.params.reverb_damping,
                self.params.reverb_mix,
            );
        }

        // 8. Master output level + soft safety limiter + metering
        let out_gain = db_to_lin(self.params.output_gain_db);
        let mut blk_out_peak = 0.0f32;
        for f in frames.iter_mut() {
            let l = soft_limit(if f[0].is_finite() { f[0] * out_gain } else { 0.0 });
            let r = soft_limit(if f[1].is_finite() { f[1] * out_gain } else { 0.0 });
            f[0] = l;
            f[1] = r;
            blk_out_peak = blk_out_peak.max(l.abs()).max(r.abs());
        }

        let elapsed_s = start.elapsed().as_secs_f32();
        let budget_s = (n as f32) / (self.sample_rate as f32);
        let cpu_pct = if budget_s > 0.0 {
            (elapsed_s / budget_s * 100.0).clamp(0.0, 100.0)
        } else {
            0.0
        };

        self.smooth_in_peak = blk_in_peak.max(self.smooth_in_peak * 0.88);
        self.smooth_out_peak = blk_out_peak.max(self.smooth_out_peak * 0.88);
        self.smooth_cpu = self.smooth_cpu * 0.90 + cpu_pct * 0.10;

        self.shared
            .atomics
            .in_peak_bits
            .store(self.smooth_in_peak.clamp(0.0, 1.0).to_bits(), Ordering::Relaxed);
        self.shared
            .atomics
            .out_peak_bits
            .store(self.smooth_out_peak.clamp(0.0, 1.0).to_bits(), Ordering::Relaxed);
        self.shared
            .atomics
            .gate_open_bits
            .store(gate_open.clamp(0.0, 1.0).to_bits(), Ordering::Relaxed);
        self.shared
            .atomics
            .cpu_pct_bits
            .store(self.smooth_cpu.to_bits(), Ordering::Relaxed);
    }
}

fn resample_linear(src: &[f32], dst: &mut Vec<f32>, out_len: usize) {
    dst.resize(out_len, 0.0);
    if src.is_empty() || out_len == 0 {
        dst.fill(0.0);
        return;
    }
    if src.len() == 1 || out_len == 1 {
        dst.fill(src[0]);
        return;
    }
    let scale = (src.len() - 1) as f64 / (out_len - 1) as f64;
    for (i, slot) in dst.iter_mut().enumerate() {
        let pos = i as f64 * scale;
        let idx = (pos.floor() as usize).min(src.len() - 1);
        let frac = (pos - idx as f64) as f32;
        let a = src[idx];
        let b = src[(idx + 1).min(src.len() - 1)];
        *slot = a + (b - a) * frac;
    }
}
