//! OS audio backend abstraction. Each backend exposes the same surface (endpoint listing and
//! resolution, `CaptureStream` / `RenderStream` with `open` / `start` / `wait` / `read_into` /
//! `render_block`, real-time thread boost), so everything above it is platform-neutral:
//! - Windows: WASAPI (`IAudioClient3` low-latency shared, event-driven exclusive, MMCSS).
//! - macOS: Core Audio HAL IOProcs with per-process buffer sizes and Mach real-time threads.
//! - Linux (`alsa` feature, on by default): direct ALSA `hw:` devices with small periods, the
//!   PipeWire / PulseAudio servers through ALSA's plugins, `SCHED_FIFO` threads (direct or rtkit).
//! - Android: AAudio in callback mode (low-latency, exclusive MMAP where granted), devices from
//!   `AudioManager` through JNI, the microphone permission.
//! - Elsewhere, or Linux built without `alsa`: a stub that lists nothing and explains why
//!   streams can't open.

#[cfg(windows)]
pub mod wasapi;
#[cfg(target_os = "macos")]
pub mod coreaudio;
#[cfg(all(target_os = "linux", feature = "alsa"))]
pub mod alsa;
#[cfg(target_os = "android")]
pub mod aaudio;
// The Android device naming has no JNI in it: its tests run on every host.
#[cfg(all(test, not(target_os = "android")))]
#[path = "aaudio/names.rs"]
mod aaudio_names;
#[cfg(not(any(windows, target_os = "macos", target_os = "android", all(target_os = "linux", feature = "alsa"))))]
mod stub;

use crate::convert::StreamFormat;
use crate::types::LatencyMode;

/// Error returned when an active hardware audio stream is disconnected, invalidated, or reset.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StreamLost;

/// Immutable metadata of an opened capture or render hardware stream.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StreamInfo {
    pub format: StreamFormat,
    pub actual_mode: LatencyMode,
    pub buffer_frames: u32,
    pub period_frames: u32,
    /// Render side: frames the stream keeps queued ahead of the device, which is what a listener
    /// waits through (latency estimates use it). Capture streams report their period here.
    pub queue_frames: u32,
    /// Optional diagnostic note: why a fallback occurred (e.g. Exclusive -> LL-Shared), or how
    /// the stream differs from what was asked (e.g. converted by ALSA, no real-time priority).
    pub fallback_reason: Option<String>,
}

impl StreamInfo {
    /// Queue depth of a shared-mode render stream: two periods (never more than the buffer, never
    /// less than one period), the double buffering every shared backend keeps.
    pub fn shared_queue_frames(period_frames: u32, buffer_frames: u32) -> u32 {
        period_frames
            .saturating_mul(2)
            .min(buffer_frames)
            .max(period_frames.min(buffer_frames))
    }
}

/// Result of waiting for a hardware DMA event.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WaitOutcome {
    Ready,
    Timeout,
    Failed,
}

#[cfg(windows)]
pub use wasapi::{
    boost_audio_thread, ensure_com, list_endpoints, resolve_endpoint, CaptureStream, MmcssGuard,
    RenderStream,
};

/// The real-time scheduling guard a stream's worker thread holds (MMCSS on Windows; Mach
/// time-constraint policy + IO workgroup on macOS; `SCHED_FIFO` on Linux; nice -19 on Android). Get it from
/// `stream.realtime_guard()`.
#[cfg(target_os = "macos")]
pub use coreaudio::{
    boost_audio_thread, device_volume, ensure_com, list_endpoints, resolve_endpoint,
    set_device_volume, CaptureStream, DeviceVolume, RealtimeGuard as MmcssGuard, RenderStream,
};

#[cfg(all(target_os = "linux", feature = "alsa"))]
pub use self::alsa::{
    boost_audio_thread, ensure_com, list_endpoints, realtime_status, resolve_endpoint,
    CaptureStream, RealtimeGuard as MmcssGuard, RealtimeStatus, RenderStream,
};

#[cfg(target_os = "android")]
pub use self::aaudio::{
    boost_audio_thread, ensure_com, list_endpoints, resolve_endpoint, CaptureStream,
    RealtimeGuard as MmcssGuard, RenderStream,
};

#[cfg(not(any(windows, target_os = "macos", target_os = "android", all(target_os = "linux", feature = "alsa"))))]
pub use stub::{
    boost_audio_thread, ensure_com, list_endpoints, resolve_endpoint, CaptureStream, MmcssGuard,
    RenderStream,
};
