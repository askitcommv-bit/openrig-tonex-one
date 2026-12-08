//! Pushed audio → any output, on the same engine as the routes.
//!
//! For apps that already have their own audio stream and just need to play it on a PC output
//! (e.g. the POD HD Pro hub, which streams the pedal over USB itself): the producer pushes frames
//! into a lock-free SPSC ring; a dedicated event-driven WASAPI render thread pulls them through
//! the [`AdaptiveResampler`] (Catmull-Rom interpolation steered by a PI drift controller), so the
//! two clocks never click, drop or repeat samples. The ring target adapts to the producer's real
//! burst size and the output's period, exactly as for capture → render routes.

use crate::backend::{ensure_com, RenderStream, StreamInfo, WaitOutcome};
use crate::convert::db_to_linear;
use crate::resampler::AdaptiveResampler;
use crate::ringbuf::{spsc_ring, RingProducer};
use crate::router::compute_target_fill_frames;
use crate::types::{BufferPreference, ChannelMix, LatencyMode, RouteTelemetry};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, AtomicU8, AtomicUsize, Ordering};
use std::sync::Arc;
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

/// How to open a push-render output.
#[derive(Debug, Clone)]
pub struct PushRenderConfig {
    /// WASAPI endpoint id of the output.
    pub output_id: String,
    /// Rate of the pushed frames.
    pub source_rate: u32,
    pub latency_mode: LatencyMode,
    pub buffer: BufferPreference,
}

/// Shared between the producer side and the render thread.
struct Live {
    gain_bits: AtomicU32,
    mix: AtomicU8,
    peak_bits: AtomicU32,
    drift_bits: AtomicU32,
    xruns: AtomicU64,
    /// Largest push seen recently (source frames): the producer's burst size.
    burst: AtomicUsize,
    lost: AtomicBool,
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

fn mix_from_u8(v: u8) -> ChannelMix {
    match v {
        1 => ChannelMix::LeftMono,
        2 => ChannelMix::RightMono,
        3 => ChannelMix::SumMono,
        4 => ChannelMix::Swap,
        _ => ChannelMix::Stereo,
    }
}

/// A running push-render output. Dropping it stops the render thread (bounded wait).
pub struct PushRender {
    prod: RingProducer<[f32; 2]>,
    live: Arc<Live>,
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
    info: StreamInfo,
    source_rate: u32,
}

impl PushRender {
    /// Opens the output (falling back to a shared mode if the requested one is refused) and
    /// starts its render thread. Silence plays until enough has been pushed.
    pub fn open(cfg: &PushRenderConfig) -> anyhow::Result<Self> {
        ensure_com();
        let mut ren = RenderStream::open(&cfg.output_id, cfg.latency_mode, cfg.buffer, true)?;
        let info = ren.info().clone();
        let ren_rate = info.format.sample_rate;
        let src_rate = cfg.source_rate.max(8_000);
        // Ring: half a second of source audio, far more than any target fill.
        let (prod, mut cons) = spsc_ring::<[f32; 2]>((src_rate as usize / 2).max(4096));
        let live = Arc::new(Live {
            gain_bits: AtomicU32::new(1.0f32.to_bits()),
            mix: AtomicU8::new(0),
            peak_bits: AtomicU32::new(0),
            drift_bits: AtomicU32::new(0),
            xruns: AtomicU64::new(0),
            burst: AtomicUsize::new(src_rate as usize / 1000),
            lost: AtomicBool::new(false),
        });
        let stop = Arc::new(AtomicBool::new(false));
        let ren_period_in_src = ((info.period_frames.max(1) as u64 * src_rate as u64) / ren_rate.max(1) as u64) as usize;
        let (t_live, t_stop) = (live.clone(), stop.clone());
        ren.start()?;
        let thread = thread::Builder::new().name("openrig-push-ren".into()).spawn(move || {
            ensure_com();
            let _rt = ren.realtime_guard();
            let initial = compute_target_fill_frames(t_live.burst.load(Ordering::Relaxed), ren_period_in_src);
            let mut resampler = AdaptiveResampler::new(src_rate, ren_rate, initial);
            let mut scratch: Vec<[f32; 2]> = Vec::with_capacity(2048);
            let mut smooth_peak = 0.0f32;
            while !t_stop.load(Ordering::Acquire) {
                match ren.wait(100) {
                    WaitOutcome::Ready => {
                        let burst = t_live.burst.load(Ordering::Relaxed);
                        resampler.ensure_min_target_fill(compute_target_fill_frames(burst, ren_period_in_src));
                        let gain = f32::from_bits(t_live.gain_bits.load(Ordering::Relaxed));
                        let mix = mix_from_u8(t_live.mix.load(Ordering::Relaxed));
                        let mut stats = crate::resampler::ResampleStats::default();
                        match ren.render_block(mix, gain, &mut scratch, |out| stats = resampler.process_block(&mut cons, out)) {
                            Ok(peak) => {
                                smooth_peak = peak.max(smooth_peak * 0.90);
                                t_live.peak_bits.store(smooth_peak.to_bits(), Ordering::Relaxed);
                                t_live.drift_bits.store(stats.drift_ppm.to_bits(), Ordering::Relaxed);
                                t_live.xruns.fetch_add(stats.xruns_in_block, Ordering::Relaxed);
                            }
                            Err(_) => {
                                t_live.lost.store(true, Ordering::Release);
                                break;
                            }
                        }
                    }
                    WaitOutcome::Timeout => {
                        smooth_peak *= 0.85;
                        t_live.peak_bits.store(smooth_peak.to_bits(), Ordering::Relaxed);
                    }
                    WaitOutcome::Failed => {
                        t_live.lost.store(true, Ordering::Release);
                        break;
                    }
                }
            }
            t_live.peak_bits.store(0, Ordering::Relaxed);
        })?;
        Ok(Self { prod, live, stop, thread: Some(thread), info, source_rate: src_rate })
    }

    /// Queues frames for playback (call from the one producer thread). Returns how many fit; a
    /// full ring (the output stalled) drops the rest and counts an xrun.
    pub fn push(&mut self, frames: &[[f32; 2]]) -> usize {
        if frames.is_empty() {
            return 0;
        }
        // Track the producer's burst size (decaying slowly so one late period doesn't stick).
        let prev = self.live.burst.load(Ordering::Relaxed);
        let next = if frames.len() > prev { frames.len().min(self.source_rate as usize / 20) } else { prev };
        self.live.burst.store(next, Ordering::Relaxed);
        let pushed = self.prod.push_slice(frames);
        if pushed < frames.len() {
            self.live.xruns.fetch_add(1, Ordering::Relaxed);
        }
        pushed
    }

    /// Output trim in dB (applied with the engine's soft safety limiter).
    pub fn set_gain_db(&self, gain_db: f32) {
        self.live.gain_bits.store(db_to_linear(gain_db.clamp(-60.0, 24.0)).to_bits(), Ordering::Relaxed);
    }

    pub fn set_mix(&self, mix: ChannelMix) {
        self.live.mix.store(mix_to_u8(mix), Ordering::Relaxed);
    }

    /// The output went away (unplugged, taken exclusively by another app).
    pub fn is_lost(&self) -> bool {
        self.live.lost.load(Ordering::Acquire)
    }

    pub fn telemetry(&self) -> RouteTelemetry {
        let fill_ms = self.prod.len() as f32 * 1000.0 / self.source_rate as f32;
        let out_ms = self.info.buffer_frames.max(self.info.period_frames) as f32 * 1000.0 / self.info.format.sample_rate.max(1) as f32;
        RouteTelemetry {
            active: !self.is_lost(),
            render_mode: Some(self.info.actual_mode),
            capture_rate: self.source_rate,
            render_rate: self.info.format.sample_rate,
            render_period_frames: self.info.period_frames,
            estimated_latency_ms: fill_ms + out_ms,
            drift_ppm: f32::from_bits(self.live.drift_bits.load(Ordering::Relaxed)),
            xruns: self.live.xruns.load(Ordering::Relaxed),
            peak: f32::from_bits(self.live.peak_bits.load(Ordering::Relaxed)),
            status_note: self.info.fallback_reason.clone(),
            ..Default::default()
        }
    }
}

impl Drop for PushRender {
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mix_round_trips_through_the_atomic() {
        for m in [ChannelMix::Stereo, ChannelMix::LeftMono, ChannelMix::RightMono, ChannelMix::SumMono, ChannelMix::Swap] {
            assert_eq!(mix_from_u8(mix_to_u8(m)), m);
        }
    }

    /// Real hardware: a producer pushing 1 ms bursts of silence (like the POD hub's USB stream)
    /// into the default output for 3 s must run without a single xrun once settled.
    /// `cargo test -p openrig-audio push -- --ignored --nocapture`
    #[cfg(any(windows, all(target_os = "linux", feature = "alsa")))]
    #[test]
    #[ignore]
    fn pushes_into_default_output_without_xruns() {
        let out = crate::backend::list_endpoints(crate::types::Flow::Playback).unwrap().into_iter().find(|e| e.is_default).expect("a default output");
        let cfg = PushRenderConfig { output_id: out.id.clone(), source_rate: 48_000, latency_mode: LatencyMode::SharedLowLatency, buffer: BufferPreference::AutoLowest };
        let mut pr = PushRender::open(&cfg).unwrap();
        pr.set_gain_db(-60.0);
        let burst = vec![[0.0f32; 2]; 48];
        let start = Instant::now();
        let mut next = start;
        let mut settled_xruns = None;
        while start.elapsed() < Duration::from_secs(3) {
            pr.push(&burst);
            next += Duration::from_millis(1);
            while Instant::now() < next {
                std::hint::spin_loop();
            }
            if settled_xruns.is_none() && start.elapsed() > Duration::from_millis(500) {
                settled_xruns = Some(pr.telemetry().xruns);
            }
        }
        let t = pr.telemetry();
        println!("{}: {:?} {} Hz period {} · latency {:.1} ms · drift {:.0} ppm · xruns {}", out.name, t.render_mode, t.render_rate, t.render_period_frames, t.estimated_latency_ms, t.drift_ppm, t.xruns);
        assert!(!pr.is_lost());
        assert_eq!(t.xruns, settled_xruns.unwrap(), "xruns after warm-up");
    }
}
