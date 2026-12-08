//! Native Linux backend: direct ALSA (`hw:` devices with 64-frame periods, mmap access,
//! poll-driven worker threads, in-place xrun recovery), the PipeWire / PulseAudio servers
//! through ALSA's plugins for desktop use, and `SCHED_FIFO` worker threads (direct or via
//! rtkit). Same public surface as the WASAPI and Core Audio backends, so the router, bridge,
//! pull and push layers stay platform-neutral.
//!
//! No extra audio thread: unlike Core Audio there is no callback to bridge, so the router's
//! worker thread talks to the PCM itself (`wait` = poll on its fds), one hop fewer.

mod device;
mod pcm;
mod rt;
mod stream;

use crate::types::{AudioEndpoint, EndpointSelector, Flow};

pub use device::list_endpoints;
pub use rt::{realtime_status, RealtimeGuard, RealtimeStatus};
pub use stream::{CaptureStream, RenderStream};

/// COM has no Linux counterpart; kept so callers stay platform-neutral.
pub fn ensure_com() {}

/// Stream-less real-time boost (kept for callers without a stream): `SCHED_FIFO`.
pub fn boost_audio_thread() -> Option<RealtimeGuard> {
    RealtimeGuard::acquire()
}

/// Resolves an `EndpointSelector` to a currently present ALSA endpoint.
pub fn resolve_endpoint(flow: Flow, selector: &EndpointSelector) -> anyhow::Result<Option<AudioEndpoint>> {
    let all = list_endpoints(flow)?;
    Ok(match selector {
        EndpointSelector::ById(id) => all.into_iter().find(|d| d.id == *id),
        EndpointSelector::MatchName(needles) => {
            all.into_iter().find(|d| EndpointSelector::matches_name(&d.name, needles))
        }
        EndpointSelector::DefaultDevice => {
            let default = all.iter().find(|d| d.is_default).cloned();
            default.or_else(|| all.into_iter().next())
        }
    })
}
