//! OS audio backend abstraction. Each backend exposes the same surface (endpoint listing and
//! resolution, `CaptureStream` / `RenderStream` with `open` / `start` / `wait` / `read_into` /
//! `render_block`, real-time thread boost), so everything above it is platform-neutral:
//! - Windows: WASAPI (`IAudioClient3` low-latency shared, event-driven exclusive, MMCSS).
//! - macOS: Core Audio HAL IOProcs with per-process buffer sizes and Mach real-time threads.
//! - Elsewhere: a stub that lists nothing and explains why streams can't open.

#[cfg(windows)]
pub mod wasapi;
#[cfg(target_os = "macos")]
pub mod coreaudio;
#[cfg(not(any(windows, target_os = "macos")))]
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
    /// Optional diagnostic note when a fallback occurred (e.g. Exclusive -> LL-Shared and why).
    pub fallback_reason: Option<String>,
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
/// time-constraint policy + IO workgroup on macOS). Get it from `stream.realtime_guard()`.
#[cfg(target_os = "macos")]
pub use coreaudio::{
    boost_audio_thread, device_volume, ensure_com, list_endpoints, resolve_endpoint,
    set_device_volume, CaptureStream, DeviceVolume, RealtimeGuard as MmcssGuard, RenderStream,
};

#[cfg(not(any(windows, target_os = "macos")))]
pub use stub::{
    boost_audio_thread, ensure_com, list_endpoints, resolve_endpoint, CaptureStream, MmcssGuard,
    RenderStream,
};
