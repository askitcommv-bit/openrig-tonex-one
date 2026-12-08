//! Event-driven dual-thread low-latency audio router (`AudioRouteHandle`).
//!
//! Each active route runs:
//! - One dedicated MMCSS `"Pro Audio"` **capture thread** woken by WASAPI hardware DMA events,
//!   pushing stereo `[f32; 2]` frames into a lock-free SPSC ring buffer.
//! - One dedicated MMCSS `"Pro Audio"` **render thread** woken by the output device's DMA events,
//!   pulling through `AdaptiveResampler` (Catmull-Rom cubic + PI clock-drift lock) directly into
//!   the output hardware buffer.
//! - A lightweight **supervisor thread** handling config updates, live mix/gain hot-swaps without
//!   reopening streams, and automatic hot-plug reconnection when USB devices disconnect/reconnect.

use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, AtomicU8, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use crate::backend::{
    ensure_com, resolve_endpoint, CaptureStream, RenderStream, WaitOutcome,
};
use crate::convert::db_to_linear;
use crate::resampler::AdaptiveResampler;
use crate::ringbuf::spsc_ring;
use crate::types::{
    ChannelMix, EndpointSelector, Flow, LatencyMode, RouteConfig, RouteTelemetry,
};

/// Shared real-time atomics updated inside the audio callbacks (zero locks, zero allocation).
struct LiveAtomics {
    mix: AtomicU8,
    gain_bits: AtomicU32,
    peak_bits: AtomicU32,
    drift_ppm_bits: AtomicU32,
    xruns: AtomicU64,
}

impl LiveAtomics {
    fn new(mix: ChannelMix, gain_db: f32) -> Self {
        Self {
            mix: AtomicU8::new(mix_to_u8(mix)),
            gain_bits: AtomicU32::new(db_to_linear(gain_db).to_bits()),
            peak_bits: AtomicU32::new(0.0f32.to_bits()),
            drift_ppm_bits: AtomicU32::new(0.0f32.to_bits()),
            xruns: AtomicU64::new(0),
        }
    }

    fn set_mix_and_gain(&self, mix: ChannelMix, gain_db: f32) {
        self.mix.store(mix_to_u8(mix), Ordering::Relaxed);
        self.gain_bits
            .store(db_to_linear(gain_db).to_bits(), Ordering::Relaxed);
    }

    #[inline]
    fn load_mix(&self) -> ChannelMix {
        u8_to_mix(self.mix.load(Ordering::Relaxed))
    }

    #[inline]
    fn load_gain(&self) -> f32 {
        f32::from_bits(self.gain_bits.load(Ordering::Relaxed))
    }

    #[inline]
    fn store_peak(&self, v: f32) {
        self.peak_bits
            .store(v.clamp(0.0, 1.0).to_bits(), Ordering::Relaxed);
    }

    #[inline]
    fn load_peak(&self) -> f32 {
        f32::from_bits(self.peak_bits.load(Ordering::Relaxed))
    }

    #[inline]
    fn store_drift_ppm(&self, ppm: f32) {
        self.drift_ppm_bits.store(ppm.to_bits(), Ordering::Relaxed);
    }

    #[inline]
    fn load_drift_ppm(&self) -> f32 {
        f32::from_bits(self.drift_ppm_bits.load(Ordering::Relaxed))
    }

    #[inline]
    fn add_xruns(&self, n: u64) {
        if n > 0 {
            self.xruns.fetch_add(n, Ordering::Relaxed);
        }
    }

    #[inline]
    fn load_xruns(&self) -> u64 {
        self.xruns.load(Ordering::Relaxed)
    }

    fn reset_meters(&self) {
        self.store_peak(0.0);
        self.store_drift_ppm(0.0);
        self.xruns.store(0, Ordering::Relaxed);
    }
}

fn mix_to_u8(m: ChannelMix) -> u8 {
    match m {
        ChannelMix::Stereo => 0,
        ChannelMix::LeftMono => 1,
        ChannelMix::RightMono => 2,
        ChannelMix::SumMono => 3,
        ChannelMix::Swap => 4,
    }
}

fn u8_to_mix(v: u8) -> ChannelMix {
    match v {
        1 => ChannelMix::LeftMono,
        2 => ChannelMix::RightMono,
        3 => ChannelMix::SumMono,
        4 => ChannelMix::Swap,
        _ => ChannelMix::Stereo,
    }
}

/// Real-time stereo DSP processor invoked on the MMCSS `"Pro Audio"` render thread.
///
/// When attached to an [`AudioRouteHandle`] via [`AudioRouteHandle::start_with_processor`],
/// the configured [`ChannelMix`] is applied **before** `process` (so e.g. `LeftMono` or
/// `RightMono` isolates a single guitar channel on a 2-channel audio interface), and the
/// processor's stereo `[L, R]` output is rendered cleanly to the output device with master gain.
///
/// Implementations must be allocation-free and non-blocking inside [`AudioProcessor::process`].
pub trait AudioProcessor: Send + 'static {
    /// Called once on the audio thread when a new hardware stream session starts.
    fn prepare(&mut self, _sample_rate: u32, _max_block_frames: usize) {}

    /// Processes a stereo block in place at `sample_rate` Hz.
    fn process(&mut self, sample_rate: u32, frames: &mut [[f32; 2]]);
}

/// Optional per-route override so callers can e.g. keep a USB rig capture stream in
/// `SharedLowLatency` (DAW-shareable) while running the PC speaker render leg in `Exclusive`.
#[derive(Debug, Clone, PartialEq)]
pub struct RoutePolicy {
    /// Human-readable label used in thread names and waiting messages.
    pub label: String,
    /// Optional override for the capture leg's `LatencyMode` (when `None`, uses `cfg.mode`).
    pub capture_mode_override: Option<LatencyMode>,
}

impl Default for RoutePolicy {
    fn default() -> Self {
        Self {
            label: "audio-route".into(),
            capture_mode_override: None,
        }
    }
}

/// Handle to a background low-latency cross-device audio bridge.
pub struct AudioRouteHandle {
    stop: Arc<AtomicBool>,
    cfg: Arc<Mutex<RouteConfig>>,
    policy: Arc<Mutex<RoutePolicy>>,
    telemetry: Arc<Mutex<RouteTelemetry>>,
    live: Arc<LiveAtomics>,
    supervisor: Option<JoinHandle<()>>,
}

impl AudioRouteHandle {
    /// Starts a managed pass-through audio route with the given initial configuration and policy.
    pub fn start(initial: RouteConfig, policy: RoutePolicy) -> Self {
        Self::start_inner(initial, policy, None)
    }

    /// Starts a managed audio route with an inline real-time [`AudioProcessor`] running on the
    /// MMCSS `"Pro Audio"` render thread (e.g. NAM A2 amp modeling + IR cabinet + stereo FX).
    pub fn start_with_processor(
        initial: RouteConfig,
        policy: RoutePolicy,
        processor: Box<dyn AudioProcessor>,
    ) -> Self {
        Self::start_inner(initial, policy, Some(Arc::new(Mutex::new(processor))))
    }

    fn start_inner(
        initial: RouteConfig,
        policy: RoutePolicy,
        processor: Option<Arc<Mutex<Box<dyn AudioProcessor>>>>,
    ) -> Self {
        let stop = Arc::new(AtomicBool::new(false));
        let live = Arc::new(LiveAtomics::new(initial.mix, initial.gain_db));
        let cfg = Arc::new(Mutex::new(initial));
        let policy_arc = Arc::new(Mutex::new(policy.clone()));
        let telemetry = Arc::new(Mutex::new(RouteTelemetry::default()));

        let s_stop = stop.clone();
        let s_cfg = cfg.clone();
        let s_policy = policy_arc.clone();
        let s_tel = telemetry.clone();
        let s_live = live.clone();

        let thread_name = format!("openrig-sup-{}", policy.label);
        let supervisor = thread::Builder::new()
            .name(thread_name)
            .spawn(move || supervisor_loop(s_stop, s_cfg, s_policy, s_tel, s_live, processor))
            .ok();

        Self {
            stop,
            cfg,
            policy: policy_arc,
            telemetry,
            live,
            supervisor,
        }
    }

    /// Applies updated route configuration.
    ///
    /// Changes to `mix` or `gain_db` take effect instantaneously on the live audio thread
    /// with zero interruption; endpoint/mode/buffer changes cleanly reopen the stream.
    pub fn update_config(&self, new_cfg: RouteConfig) {
        self.live.set_mix_and_gain(new_cfg.mix, new_cfg.gain_db);
        if let Ok(mut g) = self.cfg.lock() {
            *g = new_cfg;
        }
    }

    /// Updates route policy (such as capture mode override).
    pub fn update_policy(&self, new_policy: RoutePolicy) {
        if let Ok(mut g) = self.policy.lock() {
            *g = new_policy;
        }
    }

    /// Snapshot of current route telemetry (latency, sample rates, mode, drift ppm, xruns, peak).
    pub fn telemetry(&self) -> RouteTelemetry {
        let mut t = self
            .telemetry
            .lock()
            .map(|g| g.clone())
            .unwrap_or_default();
        if t.active {
            t.peak = self.live.load_peak();
            t.drift_ppm = self.live.load_drift_ppm();
            t.xruns = self.live.load_xruns();
        }
        t
    }

    /// Lock-free real-time linear peak (`0.0 ..= 1.0`).
    #[inline]
    pub fn peak(&self) -> f32 {
        self.live.load_peak()
    }
}

/// Joins a background audio/supervisor thread up to `max_wait` so a wedged USB/WASAPI kernel
/// driver call (`IAudioClient::Stop`, `GetBuffer`, etc.) can never freeze the UI thread on exit.
fn join_with_timeout(handle: JoinHandle<()>, max_wait: Duration) {
    let deadline = Instant::now() + max_wait;
    while !handle.is_finished() && Instant::now() < deadline {
        thread::sleep(Duration::from_millis(5));
    }
    if handle.is_finished() {
        let _ = handle.join();
    }
}

impl Drop for AudioRouteHandle {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        if let Some(h) = self.supervisor.take() {
            join_with_timeout(h, Duration::from_millis(400));
        }
    }
}

/// Signature of all settings that require reopening the hardware streams when changed.
#[derive(Clone, PartialEq, Eq)]
struct StreamKey {
    src_sel: EndpointSelector,
    dst_sel: EndpointSelector,
    src_id: String,
    dst_id: String,
    cap_mode: LatencyMode,
    ren_mode: LatencyMode,
    buffer: crate::types::BufferPreference,
    allow_fallback: bool,
}

struct ActiveSession {
    key: StreamKey,
    stop_flag: Arc<AtomicBool>,
    lost_flag: Arc<AtomicBool>,
    cap_thread: Option<JoinHandle<()>>,
    ren_thread: Option<JoinHandle<()>>,
    base_telemetry: RouteTelemetry,
}

impl ActiveSession {
    fn is_lost(&self) -> bool {
        self.lost_flag.load(Ordering::Acquire)
    }

    fn shutdown(mut self) {
        self.stop_flag.store(true, Ordering::Release);
        if let Some(h) = self.cap_thread.take() {
            join_with_timeout(h, Duration::from_millis(350));
        }
        if let Some(h) = self.ren_thread.take() {
            join_with_timeout(h, Duration::from_millis(350));
        }
    }
}

fn selector_hint(sel: &EndpointSelector) -> String {
    match sel {
        EndpointSelector::ById(_) => "selected audio device".into(),
        EndpointSelector::MatchName(needles) => needles
            .first()
            .cloned()
            .unwrap_or_else(|| "audio device".into()),
        EndpointSelector::DefaultDevice => "default audio device".into(),
    }
}

/// Computes the mathematically safe SPSC ring midpoint (in capture-rate frames) for two
/// independent asynchronous DMA clocks pushing `cap_period` and pulling `ren_period_in_cap`
/// frames per wakeup.
///
/// Because the worst-case sawtooth trough sits `0.5 * (cap_period + ren_period_in_cap)` below
/// the time-average midpoint, adding a real jitter cushion (`>= 96` frames ≈ 2.0 ms) guarantees
/// zero underruns across all buffer sizes (32..=512 samples) and mismatched USB/PC periods.
#[inline]
pub(crate) fn compute_target_fill_frames(cap_period: usize, ren_period_in_cap: usize) -> usize {
    let half_swing = (cap_period + ren_period_in_cap).div_ceil(2);
    let max_period = cap_period.max(ren_period_in_cap);
    let jitter_margin = (max_period / 2).clamp(96, 256);
    (half_swing + jitter_margin).max(128)
}

/// One leg's status note: a mode fallback ("Output requested X, fell back to Y (why)"), or a
/// note the backend left without changing the mode (e.g. ALSA converting the format, or no
/// real-time priority on Linux). Reasons are "; "-separated; one already shown for another leg
/// (`seen`) is not repeated.
fn leg_note(
    leg: &str,
    requested: LatencyMode,
    info: &crate::backend::StreamInfo,
    seen: &mut Vec<String>,
) -> Option<String> {
    let fresh: Vec<&str> = info
        .fallback_reason
        .as_deref()
        .unwrap_or("")
        .split("; ")
        .filter(|r| !r.is_empty() && !seen.iter().any(|s| s == r))
        .collect();
    seen.extend(fresh.iter().map(|r| r.to_string()));
    let joined = fresh.join("; ");
    let reason = (!joined.is_empty()).then_some(joined.as_str());
    if info.actual_mode != requested {
        let mut msg = format!(
            "{leg} requested {}, fell back to {}",
            requested.short_label(),
            info.actual_mode.short_label()
        );
        if let Some(reason) = reason {
            msg.push_str(&format!(" ({reason})"));
        }
        Some(msg)
    } else {
        reason.map(|r| format!("{leg}: {r}"))
    }
}

fn start_session(
    key: StreamKey,
    src_name: String,
    dst_name: String,
    dst_bt: bool,
    label: &str,
    live: Arc<LiveAtomics>,
    processor: Option<Arc<Mutex<Box<dyn AudioProcessor>>>>,
) -> anyhow::Result<ActiveSession> {
    let mut cap = CaptureStream::open(&key.src_id, key.cap_mode, key.buffer, key.allow_fallback)?;
    let mut ren = RenderStream::open(&key.dst_id, key.ren_mode, key.buffer, key.allow_fallback)?;

    let cap_info = cap.info().clone();
    let ren_info = ren.info().clone();

    // Compute mathematically safe midpoint ring fill (in capture-rate frames) to absorb
    // asynchronous capture & render DMA bursts + OS/USB scheduling jitter cleanly with zero clicks.
    let ren_period_in_cap = ((ren_info.period_frames as f64 * cap_info.format.sample_rate as f64)
        / ren_info.format.sample_rate.max(8_000) as f64)
        .ceil() as usize;
    let cap_period_init = cap_info.period_frames as usize;
    let target_fill = compute_target_fill_frames(cap_period_init, ren_period_in_cap);

    // Ring capacity: generous power-of-two (>= 4096 frames) so transient OS stalls never alias.
    let ring_cap = (target_fill * 8).max(4096);
    let (mut prod, mut cons) = spsc_ring::<[f32; 2]>(ring_cap);

    // Estimate end-to-end software buffer latency honestly:
    // ~0.5 capture burst (average packet wait) + target ring midpoint + active render queue depth.
    let cap_ms = (cap_info.period_frames as f32 * 1000.0) / cap_info.format.sample_rate as f32;
    let ring_ms = (target_fill as f32 * 1000.0) / cap_info.format.sample_rate as f32;
    let ren_ms = (ren_info.queue_frames as f32 * 1000.0) / ren_info.format.sample_rate as f32;
    let estimated_latency_ms = 0.5 * cap_ms + ring_ms + ren_ms;

    let mut seen_reasons = Vec::new();
    let fallback_notes: Vec<String> = [
        leg_note("Output", key.ren_mode, &ren_info, &mut seen_reasons),
        leg_note("Input", key.cap_mode, &cap_info, &mut seen_reasons),
    ]
    .into_iter()
    .flatten()
    .collect();
    let fallback_note = (!fallback_notes.is_empty()).then(|| fallback_notes.join(" · "));

    // Start both DMA streams together only after both endpoints opened cleanly so capture
    // does not accumulate stale packets while render probes Exclusive hardware formats.
    cap.start()?;
    ren.start()?;

    let base_telemetry = RouteTelemetry {
        active: true,
        source_name: Some(src_name),
        destination_name: Some(dst_name),
        destination_is_bluetooth: dst_bt,
        capture_mode: Some(cap_info.actual_mode),
        render_mode: Some(ren_info.actual_mode),
        capture_rate: cap_info.format.sample_rate,
        render_rate: ren_info.format.sample_rate,
        capture_period_frames: cap_info.period_frames,
        render_period_frames: ren_info.period_frames,
        estimated_latency_ms,
        drift_ppm: 0.0,
        xruns: 0,
        peak: 0.0,
        status_note: fallback_note,
    };

    live.reset_meters();
    let stop_flag = Arc::new(AtomicBool::new(false));
    let lost_flag = Arc::new(AtomicBool::new(false));
    let observed_cap_burst = Arc::new(AtomicUsize::new(cap_period_init));

    // --- Dedicated event-driven Capture thread ---
    let cap_stop = stop_flag.clone();
    let cap_lost = lost_flag.clone();
    let cap_live = live.clone();
    let cap_burst_tx = observed_cap_burst.clone();
    let cap_name = format!("openrig-cap-{label}");
    let cap_thread = thread::Builder::new().name(cap_name).spawn(move || {
        ensure_com();
        let _rt = cap.realtime_guard();
        let mut scratch: Vec<[f32; 2]> = Vec::with_capacity(2048);
        let mut big_packet_streak = 0u32;
        let mut tracked_burst = cap_period_init;

        while !cap_stop.load(Ordering::Acquire) {
            match cap.wait(100) {
                WaitOutcome::Ready => match cap.read_into(&mut scratch) {
                    Ok(n) if n > 0 => {
                        // Detect real hardware USB packet bursts larger than advertised period
                        // (e.g. usbaudio.sys delivering 480-frame packets on a 128-frame stream).
                        if n > tracked_burst && n <= 960 {
                            big_packet_streak += 1;
                            if big_packet_streak >= 3 {
                                tracked_burst = n;
                                cap_burst_tx.store(n, Ordering::Relaxed);
                                big_packet_streak = 0;
                            }
                        } else {
                            big_packet_streak = 0;
                        }
                        let pushed = prod.push_slice(&scratch);
                        if pushed < scratch.len() {
                            cap_live.add_xruns(1);
                        }
                    }
                    Ok(_) => {}
                    Err(_) => {
                        cap_lost.store(true, Ordering::Release);
                        break;
                    }
                },
                WaitOutcome::Timeout => {}
                WaitOutcome::Failed => {
                    cap_lost.store(true, Ordering::Release);
                    break;
                }
            }
        }
    })?;

    // --- Dedicated event-driven Render + AdaptiveResampler thread ---
    let ren_stop = stop_flag.clone();
    let ren_lost = lost_flag.clone();
    let ren_live = live;
    let ren_name = format!("openrig-ren-{label}");
    let cap_rate = cap_info.format.sample_rate;
    let ren_rate = ren_info.format.sample_rate;
    let ren_max_block = ren_info.buffer_frames.max(ren_info.period_frames).max(256) as usize;
    let ren_thread = thread::Builder::new().name(ren_name).spawn(move || {
        ensure_com();
        let _rt = ren.realtime_guard();
        let mut resampler = AdaptiveResampler::new(cap_rate, ren_rate, target_fill);
        let mut scratch: Vec<[f32; 2]> = Vec::with_capacity(2048);
        let mut smooth_peak = 0.0f32;

        // Lock the processor ONCE for the lifetime of this render thread (zero mutex calls per
        // audio callback; `ActiveSession::shutdown()` joins this thread before any new session).
        let mut proc_guard = processor.as_ref().and_then(|p| p.lock().ok());
        if let Some(ref mut proc) = proc_guard {
            proc.prepare(ren_rate, ren_max_block);
        }

        while !ren_stop.load(Ordering::Acquire) {
            match ren.wait(100) {
                WaitOutcome::Ready => {
                    let mix = ren_live.load_mix();
                    let gain = ren_live.load_gain();
                    let mut stats = crate::resampler::ResampleStats::default();
                    let render_mix = if proc_guard.is_some() {
                        ChannelMix::Stereo
                    } else {
                        mix
                    };
                    let real_cap_burst = observed_cap_burst.load(Ordering::Relaxed);
                    let needed_target = compute_target_fill_frames(real_cap_burst, ren_period_in_cap);
                    resampler.ensure_min_target_fill(needed_target);
                    let res = ren.render_block(render_mix, gain, &mut scratch, |out| {
                        stats = resampler.process_block(&mut cons, out);
                        if let Some(ref mut proc) = proc_guard {
                            if mix != ChannelMix::Stereo {
                                for frame in out.iter_mut() {
                                    *frame = mix.apply(*frame);
                                }
                            }
                            proc.process(ren_rate, out);
                        }
                    });
                    match res {
                        Ok(blk_peak) => {
                            smooth_peak = blk_peak.max(smooth_peak * 0.90);
                            ren_live.store_peak(smooth_peak);
                            ren_live.store_drift_ppm(stats.drift_ppm);
                            ren_live.add_xruns(stats.xruns_in_block);
                        }
                        Err(_) => {
                            ren_lost.store(true, Ordering::Release);
                            break;
                        }
                    }
                }
                WaitOutcome::Timeout => {
                    smooth_peak *= 0.85;
                    ren_live.store_peak(smooth_peak);
                }
                WaitOutcome::Failed => {
                    ren_lost.store(true, Ordering::Release);
                    break;
                }
            }
        }
        ren_live.store_peak(0.0);
    })?;

    Ok(ActiveSession {
        key,
        stop_flag,
        lost_flag,
        cap_thread: Some(cap_thread),
        ren_thread: Some(ren_thread),
        base_telemetry,
    })
}

fn supervisor_loop(
    stop: Arc<AtomicBool>,
    cfg_lock: Arc<Mutex<RouteConfig>>,
    policy_lock: Arc<Mutex<RoutePolicy>>,
    tel_lock: Arc<Mutex<RouteTelemetry>>,
    live: Arc<LiveAtomics>,
    processor: Option<Arc<Mutex<Box<dyn AudioProcessor>>>>,
) {
    let mut active: Option<ActiveSession> = None;
    let mut next_retry = Instant::now();
    let mut last_note: Option<String> = None;

    while !stop.load(Ordering::Acquire) {
        let cfg = cfg_lock.lock().map(|g| g.clone()).unwrap_or_default();
        let policy = policy_lock.lock().map(|g| g.clone()).unwrap_or_default();

        // Detect device loss from either audio thread.
        if active.as_ref().is_some_and(ActiveSession::is_lost) {
            if let Some(sess) = active.take() {
                sess.shutdown();
            }
            live.reset_meters();
            last_note = Some("Audio device disconnected; waiting to reconnect...".into());
            next_retry = Instant::now() + Duration::from_millis(1000);
        }

        if !cfg.enabled {
            if let Some(sess) = active.take() {
                sess.shutdown();
            }
            live.reset_meters();
            last_note = None;
            if let Ok(mut t) = tel_lock.lock() {
                *t = RouteTelemetry::default();
            }
            thread::sleep(Duration::from_millis(40));
            continue;
        }

        let (Some(src_sel), Some(dst_sel)) = (&cfg.source, &cfg.destination) else {
            if let Some(sess) = active.take() {
                sess.shutdown();
            }
            live.reset_meters();
            let note = if cfg.destination.is_none() {
                "Select an output device to monitor".to_string()
            } else {
                "Select an input device".to_string()
            };
            if let Ok(mut t) = tel_lock.lock() {
                *t = RouteTelemetry {
                    status_note: Some(note),
                    ..Default::default()
                };
            }
            thread::sleep(Duration::from_millis(50));
            continue;
        };

        let cap_mode = policy.capture_mode_override.unwrap_or(cfg.mode);
        let ren_mode = cfg.mode;

        // Check if active session still matches requested settings (including MatchName / DefaultDevice changes).
        let need_open = match &active {
            None => true,
            Some(sess) => {
                sess.key.src_sel != *src_sel
                    || sess.key.dst_sel != *dst_sel
                    || sess.key.cap_mode != cap_mode
                    || sess.key.ren_mode != ren_mode
                    || sess.key.buffer != cfg.buffer
                    || sess.key.allow_fallback != cfg.allow_fallback
            }
        };

        if need_open {
            if let Some(sess) = active.take() {
                sess.shutdown();
                live.reset_meters();
                // Allow a brief breath when switching endpoints/modes so exclusive handles release.
                next_retry = Instant::now();
            }

            if Instant::now() >= next_retry {
                let resolved_src = resolve_endpoint(Flow::Recording, src_sel);
                let resolved_dst = resolve_endpoint(Flow::Playback, dst_sel);

                match (resolved_src, resolved_dst) {
                    (Ok(Some(src)), Ok(Some(dst))) => {
                        let key = StreamKey {
                            src_sel: src_sel.clone(),
                            dst_sel: dst_sel.clone(),
                            src_id: src.id.clone(),
                            dst_id: dst.id.clone(),
                            cap_mode,
                            ren_mode,
                            buffer: cfg.buffer,
                            allow_fallback: cfg.allow_fallback,
                        };
                        match start_session(
                            key,
                            src.name,
                            dst.name,
                            dst.likely_bluetooth,
                            &policy.label,
                            live.clone(),
                            processor.clone(),
                        ) {
                            Ok(sess) => {
                                last_note = sess.base_telemetry.status_note.clone();
                                if let Ok(mut t) = tel_lock.lock() {
                                    *t = sess.base_telemetry.clone();
                                }
                                active = Some(sess);
                            }
                            Err(e) => {
                                last_note = Some(format!("Audio engine error: {e}"));
                                next_retry = Instant::now() + Duration::from_millis(1200);
                            }
                        }
                    }
                    (Ok(None), _) => {
                        last_note = Some(format!("Waiting for {}...", selector_hint(src_sel)));
                        next_retry = Instant::now() + Duration::from_millis(1000);
                    }
                    (_, Ok(None)) => {
                        last_note = Some(format!("Waiting for {}...", selector_hint(dst_sel)));
                        next_retry = Instant::now() + Duration::from_millis(1000);
                    }
                    (Err(e), _) | (_, Err(e)) => {
                        last_note = Some(format!("Endpoint lookup error: {e}"));
                        next_retry = Instant::now() + Duration::from_millis(1200);
                    }
                }
            }
        }

        if let Ok(mut t) = tel_lock.lock() {
            if let Some(sess) = &active {
                let mut snap = sess.base_telemetry.clone();
                snap.peak = live.load_peak();
                snap.drift_ppm = live.load_drift_ppm();
                snap.xruns = live.load_xruns();
                *t = snap;
            } else {
                *t = RouteTelemetry {
                    status_note: last_note.clone(),
                    ..Default::default()
                };
            }
        }

        thread::sleep(Duration::from_millis(45));
    }

    if let Some(sess) = active.take() {
        sess.shutdown();
    }
}
