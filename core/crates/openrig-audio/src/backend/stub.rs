//! Placeholder backend for targets without a native implementation (BSD, ...), and for Linux
//! builds made without the `alsa` feature (e.g. CI without libasound2-dev): lists no devices and
//! refuses to open streams with a clear message, so the app still builds and runs.

use super::{StreamInfo, StreamLost, WaitOutcome};
use crate::types::{AudioEndpoint, BufferPreference, ChannelMix, EndpointSelector, Flow, LatencyMode};

#[cfg(target_os = "linux")]
const UNSUPPORTED: &str =
    "This build has no Linux audio: it was made without the `alsa` feature (rebuild with libasound2-dev installed)";
#[cfg(not(target_os = "linux"))]
const UNSUPPORTED: &str = "Low-latency audio isn't built for this operating system yet (Windows, macOS and Linux only)";

pub struct MmcssGuard;

pub fn boost_audio_thread() -> Option<MmcssGuard> {
    None
}

pub fn ensure_com() {}

pub fn list_endpoints(_flow: Flow) -> anyhow::Result<Vec<AudioEndpoint>> {
    Ok(Vec::new())
}

pub fn resolve_endpoint(
    _flow: Flow,
    _selector: &EndpointSelector,
) -> anyhow::Result<Option<AudioEndpoint>> {
    Ok(None)
}

pub struct CaptureStream {
    info: StreamInfo,
}

impl CaptureStream {
    pub fn open(
        _endpoint_id: &str,
        _mode: LatencyMode,
        _buffer: BufferPreference,
        _allow_fallback: bool,
    ) -> anyhow::Result<Self> {
        anyhow::bail!(UNSUPPORTED)
    }

    pub fn open_loopback(_render_id: &str) -> anyhow::Result<Self> {
        anyhow::bail!(UNSUPPORTED)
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

    pub fn realtime_guard(&self) -> Option<MmcssGuard> {
        None
    }

    pub fn read_into(&mut self, _out: &mut Vec<[f32; 2]>) -> Result<usize, StreamLost> {
        Err(StreamLost)
    }
}

pub struct RenderStream {
    info: StreamInfo,
}

impl RenderStream {
    pub fn open(
        _endpoint_id: &str,
        _mode: LatencyMode,
        _buffer: BufferPreference,
        _allow_fallback: bool,
    ) -> anyhow::Result<Self> {
        anyhow::bail!(UNSUPPORTED)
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

    pub fn realtime_guard(&self) -> Option<MmcssGuard> {
        None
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
