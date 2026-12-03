//! OS audio backend abstraction.
//!
//! Currently ships with a full native Windows low-latency WASAPI backend
//! (`IAudioClient3` Shared Low-Latency + `AUDCLNT_SHAREMODE_EXCLUSIVE` Event-Driven + MMCSS).
//! Non-Windows targets compile cleanly with a stub backend ready for CoreAudio / PipeWire.

#[cfg(windows)]
pub mod wasapi;

use crate::convert::StreamFormat;
use crate::types::LatencyMode;
#[cfg(not(windows))]
use crate::types::{AudioEndpoint, BufferPreference, ChannelMix, EndpointSelector, Flow};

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

#[cfg(not(windows))]
pub struct MmcssGuard;

#[cfg(not(windows))]
pub fn boost_audio_thread() -> Option<MmcssGuard> {
    None
}

#[cfg(not(windows))]
pub fn ensure_com() {}

#[cfg(not(windows))]
pub fn list_endpoints(_flow: Flow) -> anyhow::Result<Vec<AudioEndpoint>> {
    Ok(Vec::new())
}

#[cfg(not(windows))]
pub fn resolve_endpoint(
    _flow: Flow,
    _selector: &EndpointSelector,
) -> anyhow::Result<Option<AudioEndpoint>> {
    Ok(None)
}

#[cfg(not(windows))]
pub struct CaptureStream {
    info: StreamInfo,
}

#[cfg(not(windows))]
impl CaptureStream {
    pub fn open(
        _endpoint_id: &str,
        _mode: LatencyMode,
        _buffer: BufferPreference,
        _allow_fallback: bool,
    ) -> anyhow::Result<Self> {
        anyhow::bail!("Low-latency audio backend is currently implemented for Windows (WASAPI)")
    }

    pub fn open_loopback(_endpoint_id: &str) -> anyhow::Result<Self> {
        anyhow::bail!("Low-latency audio backend is currently implemented for Windows (WASAPI)")
    }

    pub fn info(&self) -> &StreamInfo {
        &self.info
    }

    pub fn start(&mut self) -> anyhow::Result<()> {
        Ok(())
    }

    pub fn wait(&self, _timeout_ms: u32) -> WaitOutcome {
        WaitOutcome::Timeout
    }

    pub fn read_into(&mut self, _out: &mut Vec<[f32; 2]>) -> Result<usize, StreamLost> {
        Err(StreamLost)
    }
}

#[cfg(not(windows))]
pub struct RenderStream {
    info: StreamInfo,
}

#[cfg(not(windows))]
impl RenderStream {
    pub fn open(
        _endpoint_id: &str,
        _mode: LatencyMode,
        _buffer: BufferPreference,
        _allow_fallback: bool,
    ) -> anyhow::Result<Self> {
        anyhow::bail!("Low-latency audio backend is currently implemented for Windows (WASAPI)")
    }

    pub fn info(&self) -> &StreamInfo {
        &self.info
    }

    pub fn start(&mut self) -> anyhow::Result<()> {
        Ok(())
    }

    pub fn wait(&self, _timeout_ms: u32) -> WaitOutcome {
        WaitOutcome::Timeout
    }

    pub fn render_block<F>(
        &mut self,
        _mix: ChannelMix,
        _gain: f32,
        _scratch: &mut Vec<[f32; 2]>,
        _fill: F,
    ) -> Result<f32, StreamLost>
    where
        F: FnMut(&mut [[f32; 2]]),
    {
        Err(StreamLost)
    }
}
