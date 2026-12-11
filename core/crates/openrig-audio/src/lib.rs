//! # `openrig-audio`
//!
//! Modular ultra-low-latency cross-device audio routing crate designed for **OpenRig for ToneX One**,
//! **OpenRig for POD HD Pro**, and any other desktop audio/guitar app.
//!
//! ## Key Capabilities
//! - **ASIO4ALL-class low latency on any PC output device** without external drivers:
//!   - **WASAPI Exclusive (Event-Driven)** with automatic hardware format negotiation (`f32`,
//!     `24-in-32`, `i32`, `i24` packed, `i16`) and `AUDCLNT_E_BUFFER_SIZE_NOT_ALIGNED` recovery.
//!   - **Windows 10/11 `IAudioClient3` Low-Latency Shared** at the driver's minimum hardware period
//!     so users can play along with YouTube/Spotify/DAWs with minimal lag.
//!   - **MMCSS `"Pro Audio"`** thread scheduling on dedicated event-driven capture & render threads.
//! - **macOS:** Core Audio HAL IOProcs with per-process buffer sizes and Mach real-time threads.
//! - **Linux (`alsa` feature, default):** direct ALSA `hw:` devices at 64-frame periods with mmap
//!   access and in-place xrun recovery, PipeWire / PulseAudio through ALSA's plugins for desktop
//!   use (and as the fallback when the server holds a card), `SCHED_FIFO` worker threads (directly
//!   or via rtkit, `rtkit` feature). Built without `alsa`, Linux gets a stub that lists nothing.
//! - **Android:** AAudio in callback mode (low-latency performance mode, exclusive MMAP where
//!   Android grants it, a latency tuner that grows buffers only on glitches), devices from
//!   `AudioManager` with stable ids, the microphone permission ([`android`]).
//! - **Adaptive Sample-Rate & Clock-Drift Compensation:** Lock-free SPSC ring buffer + 4-point
//!   Catmull-Rom cubic fractional resampler steered by a PI loop keeps two independent quartz
//!   hardware clocks locked cleanly with zero clicks, supporting arbitrary rate mismatches (e.g.
//!   44.1 kHz <-> 48 kHz <-> 96 kHz).
//! - **Drop-in OpenRig Profiles:** `RigAudioProfile::tonex_one()`, `RigAudioProfile::pod_hd_pro()`,
//!   or `RigAudioProfile::custom(...)` with `DualRigBridge`.

pub mod backend;
pub mod bridge;
pub mod convert;
pub mod resampler;
pub mod ringbuf;
pub mod pull;
pub mod push;
pub mod router;
pub mod types;

pub use backend::{list_endpoints, resolve_endpoint};
/// A device's own output volume control (macOS); the DI looper shows it when the device has one.
#[cfg(target_os = "macos")]
pub use backend::{device_volume, set_device_volume, DeviceVolume};
/// How the audio threads' real-time request went (Linux: direct `SCHED_FIFO`, rtkit, or neither).
#[cfg(all(target_os = "linux", feature = "alsa"))]
pub use backend::{realtime_status, RealtimeStatus};
/// Android-only pieces: the activity the permission prompt needs, the microphone permission, and
/// live stream counters (see `backend::aaudio`).
#[cfg(target_os = "android")]
pub mod android {
    pub use crate::backend::aaudio::{
        open_app_settings, record_permission, record_permission_granted, request_record_permission,
        set_activity, set_permission_handlers, RecordPermission, StreamStats,
    };
}
pub use bridge::{DualRigBridge, DualRigConfig, DualRigTelemetry};
pub use pull::{CaptureSource, PullCapture, PullCaptureConfig};
pub use push::{PushRender, PushRenderConfig};
pub use router::{AudioProcessor, AudioRouteHandle, RoutePolicy};
pub use types::{
    is_likely_bluetooth_name, AudioEndpoint, BufferPreference, ChannelMix, EndpointSelector, Flow,
    LatencyMode, RigAudioProfile, RouteConfig, RouteTelemetry,
};

#[cfg(test)]
mod tests {
    use super::*;
    use crate::convert::{
        db_to_linear, decode_capture_buffer, encode_render_buffer, SampleFormat, StreamFormat,
    };
    use crate::resampler::AdaptiveResampler;
    use crate::ringbuf::spsc_ring;
    use std::f32::consts::TAU;
    use std::thread;

    #[test]
    fn ringbuf_wraparound_and_skip() {
        let (mut p, mut c) = spsc_ring::<[f32; 2]>(64);
        assert_eq!(p.capacity(), 64);

        let block_a: Vec<[f32; 2]> = (0..50).map(|i| [i as f32, -(i as f32)]).collect();
        assert_eq!(p.push_slice(&block_a), 50);
        assert_eq!(c.len(), 50);

        let mut out = vec![[0.0; 2]; 30];
        assert_eq!(c.pop_slice(&mut out), 30);
        assert_eq!(out[0], [0.0, 0.0]);
        assert_eq!(out[29], [29.0, -29.0]);

        // Push across wrap boundary
        let block_b: Vec<[f32; 2]> = (100..144).map(|i| [i as f32, 1.0]).collect();
        assert_eq!(p.push_slice(&block_b), 44);
        assert_eq!(c.len(), 64);
        // Full now
        assert_eq!(p.push_slice(&[[999.0, 999.0]]), 0);

        // Skip remaining 20 from block_a
        assert_eq!(c.skip(20), 20);
        assert_eq!(c.pop(), Some([100.0, 1.0]));
    }

    #[test]
    fn ringbuf_concurrent_spsc_integrity() {
        let (mut prod, mut cons) = spsc_ring::<[f32; 2]>(1024);
        const TOTAL: usize = 100_000;

        let writer = thread::spawn(move || {
            let mut sent = 0usize;
            let mut chunk = [[0.0f32; 2]; 64];
            while sent < TOTAL {
                let n = (TOTAL - sent).min(chunk.len());
                for (i, slot) in chunk[..n].iter_mut().enumerate() {
                    let v = (sent + i) as f32;
                    *slot = [v, v * 0.5];
                }
                let pushed = prod.push_slice(&chunk[..n]);
                sent += pushed;
                if pushed == 0 {
                    thread::yield_now();
                }
            }
        });

        let mut got = 0usize;
        let mut buf = [[0.0f32; 2]; 48];
        while got < TOTAL {
            let n = cons.pop_slice(&mut buf);
            for frame in &buf[..n] {
                let expected = got as f32;
                assert_eq!(frame[0], expected);
                assert_eq!(frame[1], expected * 0.5);
                got += 1;
            }
            if n == 0 {
                thread::yield_now();
            }
        }
        writer.join().unwrap();
    }

    #[test]
    fn sample_format_roundtrips() {
        let src = [
            [0.0f32, 0.0],
            [0.5, -0.5],
            [0.85, -0.85],
            [-0.25, 0.75],
        ];
        let cases = [
            (SampleFormat::F32, 1e-6),
            (SampleFormat::I32, 1e-6),
            (SampleFormat::I24In32, 2e-6),
            (SampleFormat::I24Packed, 2e-6),
            (SampleFormat::I16, 1e-4),
        ];

        for (sf, tol) in cases {
            let fmt = StreamFormat {
                sample_rate: 48_000,
                channels: 2,
                sample_format: sf,
            };
            let mut raw = vec![0u8; src.len() * fmt.block_align()];
            let pk = encode_render_buffer(&src, fmt, ChannelMix::Stereo, 1.0, &mut raw);
            assert!((pk - 0.85).abs() < 1e-5);

            let mut decoded = Vec::new();
            decode_capture_buffer(&raw, src.len(), fmt, &mut decoded);
            assert_eq!(decoded.len(), src.len());
            for (a, b) in src.iter().zip(decoded.iter()) {
                assert!(
                    (a[0] - b[0]).abs() <= tol && (a[1] - b[1]).abs() <= tol,
                    "format {sf:?}: expected {a:?}, got {b:?}"
                );
            }
        }

        // Verify +24 dB boost works cleanly and soft-limits smoothly below 1.0 without wrap/clip.
        let boost_lin = db_to_linear(24.0);
        assert!(boost_lin > 15.0 && boost_lin < 16.5);
        let fmt = StreamFormat {
            sample_rate: 48_000,
            channels: 2,
            sample_format: SampleFormat::F32,
        };
        let mut raw = vec![0u8; 2 * fmt.block_align()];
        let pk = encode_render_buffer(&[[0.25, -0.25], [0.8, -0.8]], fmt, ChannelMix::Stereo, boost_lin, &mut raw);
        assert!(pk > 0.95 && pk <= 1.0, "expected soft-limited peak near 1.0, got {pk}");
    }

    #[test]
    fn multichannel_and_mono_format_conversion() {
        // 4-channel output should write ch0/ch1 and zero ch2/ch3
        let fmt4 = StreamFormat {
            sample_rate: 48_000,
            channels: 4,
            sample_format: SampleFormat::F32,
        };
        let mut raw = vec![0xFFu8; 2 * fmt4.block_align()];
        encode_render_buffer(
            &[[0.25, -0.5], [0.5, -0.25]],
            fmt4,
            ChannelMix::LeftMono,
            1.0,
            &mut raw,
        );
        // Check ch2/ch3 of frame 0 are zeroed
        assert_eq!(&raw[8..16], &[0u8; 8]);
        // Decoding 4ch takes ch0/ch1 (both 0.25 because LeftMono)
        let mut dec = Vec::new();
        decode_capture_buffer(&raw, 2, fmt4, &mut dec);
        assert_eq!(dec, vec![[0.25, 0.25], [0.5, 0.5]]);

        // Mono input duplicates to stereo
        let fmt1 = StreamFormat {
            sample_rate: 48_000,
            channels: 1,
            sample_format: SampleFormat::F32,
        };
        let raw_mono: Vec<u8> = [0.6f32, -0.4]
            .iter()
            .flat_map(|s| s.to_le_bytes())
            .collect();
        decode_capture_buffer(&raw_mono, 2, fmt1, &mut dec);
        assert_eq!(dec, vec![[0.6, 0.6], [-0.4, -0.4]]);
    }

    #[test]
    fn resampler_converts_44100_to_48000_cleanly() {
        let (mut prod, mut cons) = spsc_ring::<[f32; 2]>(4096);
        let mut resampler = AdaptiveResampler::new(44_100, 48_000, 192);

        let freq = 440.0f32;
        let mut in_idx = 0usize;
        let mut out_idx = 0usize;
        let mut total_xruns = 0u64;
        let mut max_err_after_warmup = 0.0f32;

        // Simulate 1 second of 128-frame output blocks at 48 kHz
        let mut out_block = vec![[0.0f32; 2]; 128];
        let mut src_frac_accum = 0.0f64;

        // Pre-fill initial ring target
        let mut init_buf = Vec::new();
        for _ in 0..220 {
            let s = (TAU * freq * in_idx as f32 / 44_100.0).sin() * 0.8;
            init_buf.push([s, -s]);
            in_idx += 1;
        }
        prod.push_slice(&init_buf);

        for blk in 0..375 {
            src_frac_accum += 128.0 * (44_100.0 / 48_000.0);
            let push_n = src_frac_accum.floor() as usize;
            src_frac_accum -= push_n as f64;

            let mut in_chunk = Vec::with_capacity(push_n);
            for _ in 0..push_n {
                let s = (TAU * freq * in_idx as f32 / 44_100.0).sin() * 0.8;
                in_chunk.push([s, -s]);
                in_idx += 1;
            }
            assert_eq!(prod.push_slice(&in_chunk), push_n);

            let stats = resampler.process_block(&mut cons, &mut out_block);
            total_xruns += stats.xruns_in_block;

            if blk > 20 {
                // Verify signal is alive, clean, anti-symmetric L=-R, and non-NaN
                let mut blk_peak = 0.0f32;
                for frame in &out_block {
                    assert!(frame[0].is_finite() && frame[1].is_finite());
                    max_err_after_warmup = max_err_after_warmup.max((frame[0] + frame[1]).abs());
                    blk_peak = blk_peak.max(frame[0].abs());
                }
                assert!(blk_peak > 0.75 && blk_peak < 0.85, "unexpected peak {blk_peak}");
            }
            out_idx += out_block.len();
        }
        assert_eq!(total_xruns, 0, "expected zero xruns in 44.1 -> 48 kHz stream");
        assert!(max_err_after_warmup < 1e-5);
        assert!(out_idx >= 48_000);
    }

    #[test]
    fn resampler_locks_onto_quartz_clock_drift_without_xruns() {
        for &true_drift_ppm in &[150.0f64, -150.0f64] {
            let (mut prod, mut cons) = spsc_ring::<[f32; 2]>(4096);
            let target = 192usize;
            let mut resampler = AdaptiveResampler::new(48_000, 48_000, target);

            // Seed ring at target fill
            prod.push_slice(&vec![[0.25, -0.25]; target + 16]);

            let mut out = vec![[0.0f32; 2]; 128];
            let mut in_accum = 0.0f64;
            let mut xruns = 0u64;

            // Simulate 15 seconds (~5600 blocks of 128 samples @ 48 kHz)
            // Capture clock runs at `1.0 + true_drift_ppm * 1e-6` relative to render clock.
            for _ in 0..5600 {
                in_accum += 128.0 * (1.0 + true_drift_ppm * 1e-6);
                let push_n = in_accum.floor() as usize;
                in_accum -= push_n as f64;
                assert_eq!(prod.push_slice(&vec![[0.25, -0.25]; push_n]), push_n);

                let stats = resampler.process_block(&mut cons, &mut out);
                xruns += stats.xruns_in_block;
            }

            assert_eq!(
                xruns, 0,
                "drift {true_drift_ppm} ppm caused {xruns} xruns"
            );
            let measured = resampler.drift_ppm() as f64;
            assert!(
                (measured - true_drift_ppm).abs() < 25.0,
                "expected drift lock near {true_drift_ppm} ppm, got {measured:.1} ppm"
            );
            // `cons.len()` is measured at the trough right after consuming a 128-frame block;
            // adding half a block gives the sawtooth midpoint, which should sit tightly on `target`.
            let midpoint_fill = (cons.len() + out.len() / 2) as isize;
            assert!(
                (midpoint_fill - target as isize).abs() < 12,
                "ring fill midpoint drifted away from target {target}: got {midpoint_fill}"
            );
        }
    }

    #[test]
    fn profiles_and_bluetooth_detection() {
        let tonex = RigAudioProfile::tonex_one();
        assert!(tonex.is_rig_endpoint("Line (ToneX One NAM A2-Lite)"));
        assert!(!tonex.is_rig_endpoint("Speakers (Realtek(R) Audio)"));

        let pod = RigAudioProfile::pod_hd_pro();
        assert!(pod.is_rig_endpoint("Digital Audio Interface (Line 6 POD HD Pro)"));
        assert!(pod.is_rig_endpoint("Speakers (POD HD Pro X)"));
        assert!(!pod.is_rig_endpoint("Headphones (Focusrite USB Audio)"));

        assert!(is_likely_bluetooth_name("Headphones (AirPods Pro Stereo)"));
        assert!(is_likely_bluetooth_name("Headset (WH-1000XM5 Hands-Free AG Audio)"));
        assert!(is_likely_bluetooth_name("Speakers (Bluetooth Audio)"));
        assert!(!is_likely_bluetooth_name("Speakers (Realtek(R) Audio)"));
        assert!(!is_likely_bluetooth_name("Line (ToneX One NAM A2-Lite)"));
        assert!((db_to_linear(0.0) - 1.0).abs() < 1e-6);
        assert_eq!(db_to_linear(-60.0), 0.0);
    }

    #[test]
    fn resampler_bursty_512_and_mismatched_periods_zero_xruns() {
        // Simulates real asynchronous capture/render DMA packet bursts at 128, 256, 512, and
        // mismatched USB 480-frame capture vs 128-frame Low-Latency Shared render with +/-1.5 ms
        // scheduling jitter and +120 ppm crystal clock drift.
        for &(cap_period, ren_period) in &[(128usize, 128usize), (256, 256), (512, 512), (480, 128)] {
            let target = crate::router::compute_target_fill_frames(cap_period, ren_period);
            let ring_cap = (target * 8).max(4096);
            let (mut prod, mut cons) = spsc_ring::<[f32; 2]>(ring_cap);
            let mut resampler = AdaptiveResampler::new(48_000, 48_000, target);

            let cap_dt = cap_period as f64 / (48_000.0 * (1.0 + 120e-6));
            let ren_dt = ren_period as f64 / 48_000.0;
            let mut next_cap_t = 0.0f64;
            let mut next_ren_t = ren_dt * 0.37; // arbitrary non-aligned phase
            let mut out = vec![[0.0f32; 2]; ren_period];
            let cap_pkt = vec![[0.25f32, -0.25f32]; cap_period];
            let mut xruns = 0u64;
            let mut tick = 0u64;

            while next_ren_t < 4.0 {
                // Deterministic pseudo-jitter up to +/- 1.2 ms on capture delivery
                let jitter =
                    ((((tick.wrapping_mul(2654435761) >> 24) & 0xFF) as f64 / 255.0) - 0.5)
                        * 0.0024;
                if next_cap_t + jitter <= next_ren_t {
                    assert_eq!(prod.push_slice(&cap_pkt), cap_period);
                    next_cap_t += cap_dt;
                    tick += 1;
                } else {
                    let st = resampler.process_block(&mut cons, &mut out);
                    xruns += st.xruns_in_block;
                    next_ren_t += ren_dt;
                }
            }
            assert_eq!(
                xruns, 0,
                "cap={cap_period}, ren={ren_period} (target={target}) suffered {xruns} xruns"
            );
        }
    }
}
