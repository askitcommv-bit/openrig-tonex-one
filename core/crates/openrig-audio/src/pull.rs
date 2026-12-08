//! Any input (or what Windows plays) → pulled by the app, on the same engine as the routes.
//!
//! The mirror image of [`crate::push`], for apps that run their own output clock and need PC
//! audio in it (e.g. the POD HD Pro hub, which streams to the pedal over USB itself): a dedicated
//! event-driven WASAPI capture thread fills a lock-free SPSC ring, and the app's own audio thread
//! pulls exactly the frames it needs through the [`AdaptiveResampler`] (Catmull-Rom interpolation
//! steered by a PI drift controller), so the two clocks never click, drop or repeat samples.
//!
//! A source that goes quiet (a loopback delivers nothing while Windows plays nothing) is noticed
//! and the route starts afresh when sound returns, so latency never creeps up across pauses.

use crate::backend::{ensure_com, list_endpoints, CaptureStream, StreamInfo, WaitOutcome};
use crate::resampler::AdaptiveResampler;
use crate::ringbuf::{spsc_ring, RingConsumer};
use crate::router::compute_target_fill_frames;
use crate::types::{BufferPreference, Flow, LatencyMode, RouteTelemetry};
use anyhow::Context;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::Arc;
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

/// Where a pull-capture route takes its sound from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CaptureSource {
    /// A recording endpoint (WASAPI id).
    Device(String),
    /// What Windows plays on a render endpoint (WASAPI id), or on the default output (`None`).
    Loopback(Option<String>),
}

/// How to open a pull-capture route.
#[derive(Debug, Clone)]
pub struct PullCaptureConfig {
    pub source: CaptureSource,
    /// Rate of the frames the app pulls.
    pub target_rate: u32,
    /// For [`CaptureSource::Device`] (a loopback always runs in shared mode).
    pub latency_mode: LatencyMode,
    pub buffer: BufferPreference,
}

/// Written by the capture thread.
struct Live {
    /// Source frames captured so far.
    arrived: AtomicU64,
    /// Largest packet seen (source frames): the capture's burst size.
    burst: AtomicUsize,
    /// Packets that didn't fully fit (the app stopped pulling).
    overflows: AtomicU64,
    lost: AtomicBool,
}

/// A running pull-capture route. Dropping it stops the capture thread (bounded wait).
pub struct PullCapture {
    cons: RingConsumer<[f32; 2]>,
    resampler: AdaptiveResampler,
    live: Arc<Live>,
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
    info: StreamInfo,
    src_rate: u32,
    target_rate: u32,
    /// `live.arrived` at the last pull.
    seen: u64,
    /// Target frames pulled since sound last arrived.
    quiet: usize,
    idle: bool,
    xruns: u64,
    drift_ppm: f32,
    peak: f32,
}

impl PullCapture {
    /// Opens the source and starts its capture thread.
    pub fn open(cfg: &PullCaptureConfig) -> anyhow::Result<Self> {
        ensure_com();
        let mut cap = match &cfg.source {
            CaptureSource::Device(id) => CaptureStream::open(id, cfg.latency_mode, cfg.buffer, true)?,
            CaptureSource::Loopback(id) => {
                let id = match id {
                    Some(id) => id.clone(),
                    None => list_endpoints(Flow::Playback)?.into_iter().find(|e| e.is_default).map(|e| e.id).context("no default output")?,
                };
                CaptureStream::open_loopback(&id)?
            }
        };
        let info = cap.info().clone();
        let src_rate = info.format.sample_rate.max(8_000);
        let target_rate = cfg.target_rate.max(8_000);
        let (mut prod, cons) = spsc_ring::<[f32; 2]>((src_rate as usize / 2).max(4096));
        let live = Arc::new(Live {
            arrived: AtomicU64::new(0),
            burst: AtomicUsize::new(info.period_frames.max(1) as usize),
            overflows: AtomicU64::new(0),
            lost: AtomicBool::new(false),
        });
        let stop = Arc::new(AtomicBool::new(false));
        cap.start()?;
        let (t_live, t_stop) = (live.clone(), stop.clone());
        let max_burst = src_rate as usize / 20;
        let thread = thread::Builder::new().name("openrig-pull-cap".into()).spawn(move || {
            ensure_com();
            let _rt = cap.realtime_guard();
            let mut scratch: Vec<[f32; 2]> = Vec::with_capacity(4096);
            while !t_stop.load(Ordering::Acquire) {
                match cap.wait(100) {
                    WaitOutcome::Ready => match cap.read_into(&mut scratch) {
                        Ok(0) => {}
                        Ok(n) => {
                            let pushed = prod.push_slice(&scratch);
                            if pushed < n {
                                t_live.overflows.fetch_add(1, Ordering::Relaxed);
                            }
                            if n > t_live.burst.load(Ordering::Relaxed) {
                                t_live.burst.store(n.min(max_burst), Ordering::Relaxed);
                            }
                            t_live.arrived.fetch_add(n as u64, Ordering::Release);
                        }
                        Err(_) => {
                            t_live.lost.store(true, Ordering::Release);
                            break;
                        }
                    },
                    // Nothing to capture (a loopback while Windows plays nothing).
                    WaitOutcome::Timeout => {}
                    WaitOutcome::Failed => {
                        t_live.lost.store(true, Ordering::Release);
                        break;
                    }
                }
            }
        })?;
        let initial = compute_target_fill_frames(info.period_frames as usize, 64);
        Ok(Self {
            cons,
            resampler: AdaptiveResampler::new(src_rate, target_rate, initial),
            live,
            stop,
            thread: Some(thread),
            info,
            src_rate,
            target_rate,
            seen: 0,
            quiet: usize::MAX / 2,
            idle: true,
            xruns: 0,
            drift_ppm: 0.0,
            peak: 0.0,
        })
    }

    /// Target frames of no new sound after which the source counts as quiet.
    fn quiet_after(&self) -> usize {
        self.target_rate as usize / 10
    }

    /// Fills `out` with the next frames at the target rate (silence while the source is quiet or
    /// still filling up). Call from the app's one audio thread; never blocks. Returns whether
    /// sound is flowing.
    pub fn pull(&mut self, out: &mut [[f32; 2]]) -> bool {
        if out.is_empty() {
            return !self.idle;
        }
        let arrived = self.live.arrived.load(Ordering::Acquire);
        if arrived != self.seen {
            self.seen = arrived;
            self.quiet = 0;
        } else {
            self.quiet = self.quiet.saturating_add(out.len());
        }
        if self.quiet >= self.quiet_after() {
            out.fill([0.0; 2]);
            if !self.idle {
                // Start afresh when sound returns: no stale tail, no cushion grown by the pause.
                self.idle = true;
                self.cons.skip(self.cons.len());
                let initial = compute_target_fill_frames(self.live.burst.load(Ordering::Relaxed), self.period_in_src(out.len()));
                self.resampler = AdaptiveResampler::new(self.src_rate, self.target_rate, initial);
                self.peak = 0.0;
            }
            return false;
        }
        self.idle = false;
        let burst = self.live.burst.load(Ordering::Relaxed);
        self.resampler.ensure_min_target_fill(compute_target_fill_frames(burst, self.period_in_src(out.len())));
        let stats = self.resampler.process_block(&mut self.cons, out);
        self.xruns += stats.xruns_in_block;
        self.drift_ppm = stats.drift_ppm;
        let block_peak = out.iter().fold(0.0f32, |m, f| m.max(f[0].abs()).max(f[1].abs()));
        self.peak = block_peak.max(self.peak * 0.97);
        true
    }

    fn period_in_src(&self, frames: usize) -> usize {
        ((frames as u64 * self.src_rate as u64) / self.target_rate as u64).max(1) as usize
    }

    /// The source went away (unplugged, taken exclusively by another app).
    pub fn is_lost(&self) -> bool {
        self.live.lost.load(Ordering::Acquire)
    }

    pub fn telemetry(&self) -> RouteTelemetry {
        let fill_ms = self.cons.len() as f32 * 1000.0 / self.src_rate as f32;
        let cap_ms = self.info.period_frames as f32 * 1000.0 / self.src_rate as f32;
        RouteTelemetry {
            active: !self.is_lost() && !self.idle,
            capture_mode: Some(self.info.actual_mode),
            capture_rate: self.src_rate,
            render_rate: self.target_rate,
            capture_period_frames: self.info.period_frames,
            estimated_latency_ms: fill_ms + cap_ms,
            drift_ppm: self.drift_ppm,
            xruns: self.xruns + self.live.overflows.load(Ordering::Relaxed),
            peak: self.peak,
            status_note: self.info.fallback_reason.clone(),
            ..Default::default()
        }
    }
}

impl Drop for PullCapture {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        if let Some(h) = self.thread.take() {
            // Bounded: a wedged audio driver must never freeze the caller (AGENTS.md rule 5).
            let deadline = Instant::now() + Duration::from_millis(400);
            while !h.is_finished() && Instant::now() < deadline {
                thread::sleep(Duration::from_millis(5));
            }
            if h.is_finished() {
                let _ = h.join();
            }
        }
    }
}

#[cfg(all(test, any(windows, all(target_os = "linux", feature = "alsa"))))]
mod tests {
    use super::*;

    /// Real hardware: plays a quiet tone on the default output through [`crate::PushRender`] and
    /// pulls it back through a loopback of that output in 1 ms blocks (like the POD hub's USB
    /// stream) for 3 s: sound must flow without a single xrun once settled.
    /// `cargo test -p openrig-audio pull -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn pulls_a_loopback_of_the_default_output_without_xruns() {
        use crate::push::{PushRender, PushRenderConfig};
        let out = list_endpoints(Flow::Playback).unwrap().into_iter().find(|e| e.is_default).expect("a default output");
        let mut player = PushRender::open(&PushRenderConfig { output_id: out.id.clone(), source_rate: 48_000, latency_mode: LatencyMode::SharedLowLatency, buffer: BufferPreference::AutoLowest }).unwrap();
        player.set_gain_db(-30.0); // quiet
        let mut cap = PullCapture::open(&PullCaptureConfig { source: CaptureSource::Loopback(None), target_rate: 48_000, latency_mode: LatencyMode::SharedStandard, buffer: BufferPreference::AutoLowest }).unwrap();
        let mut phase = 0.0f32;
        let mut tone = vec![[0.0f32; 2]; 48];
        let mut block = vec![[0.0f32; 2]; 48];
        let start = Instant::now();
        let mut next = start;
        let (mut flowing, mut settled) = (0usize, None);
        while start.elapsed() < Duration::from_secs(3) {
            for f in tone.iter_mut() {
                let v = (phase * std::f32::consts::TAU).sin() * 0.5;
                *f = [v, v];
                phase = (phase + 440.0 / 48_000.0).fract();
            }
            player.push(&tone);
            if cap.pull(&mut block) {
                flowing += 1;
            }
            next += Duration::from_millis(1);
            while Instant::now() < next {
                std::hint::spin_loop();
            }
            if settled.is_none() && start.elapsed() > Duration::from_millis(800) {
                settled = Some(cap.telemetry().xruns);
            }
        }
        let t = cap.telemetry();
        println!("loopback of {}: {:?} {} Hz period {} · latency {:.1} ms · drift {:.0} ppm · xruns {} · peak {:.4} · flowing {flowing}/3000 ms", out.name, t.capture_mode, t.capture_rate, t.capture_period_frames, t.estimated_latency_ms, t.drift_ppm, t.xruns, t.peak);
        assert!(!cap.is_lost());
        assert!(flowing > 2000, "sound flowed for {flowing} of 3000 blocks");
        assert!(t.peak > 0.0001, "the tone came back");
        assert_eq!(t.xruns, settled.unwrap(), "xruns after warm-up");
    }
}
