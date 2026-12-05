//! Native macOS backend: Core Audio HAL device IOProcs with per-process low-latency buffer
//! sizes, Mach real-time worker threads, and device-UID endpoint ids. Same public surface as
//! the WASAPI backend, so the router, bridge, pull and push layers stay platform-neutral.

mod device;
mod io;
mod sys;

use crate::types::{AudioEndpoint, EndpointSelector, Flow};

pub use device::{device_volume, list_endpoints, set_device_volume, DeviceVolume};
pub use io::{boost_audio_thread, CaptureStream, RealtimeGuard, RenderStream};

/// COM has no macOS counterpart; kept so callers stay platform-neutral.
pub fn ensure_com() {}

/// Resolves an `EndpointSelector` to a currently present Core Audio device.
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
