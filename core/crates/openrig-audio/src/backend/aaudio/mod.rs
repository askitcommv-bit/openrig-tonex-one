//! Native Android backend: AAudio (NDK, API 26+; OpenRig's Android builds need API 29) in
//! callback mode with low-latency performance mode and exclusive MMAP access where Android grants
//! it, devices from `AudioManager` through JNI with stable endpoint keys, and the microphone
//! permission. Same public surface as the other backends, so the router, bridge, pull and push
//! layers stay platform-neutral.
//!
//! Why AAudio directly and not Oboe: Oboe is a C++ library (a CMake build inside a cargo build,
//! plus the C++ runtime in the APK) whose extra value is workarounds for Android 8.0 / 8.1 and an
//! OpenSL ES fallback for Android 7 and older. OpenRig's Android builds start at Android 10
//! (API 29), where AAudio is complete, so the one thing worth taking from Oboe, its latency
//! tuner, lives in [`RenderStream`] in a few lines.

mod device;
mod io;
pub(crate) mod names;
mod sys;

use crate::types::{AudioEndpoint, EndpointSelector, Flow};

pub use device::{
    open_app_settings, record_permission, record_permission_granted, request_record_permission, set_activity,
    set_permission_handlers, RecordPermission,
};
pub use io::{boost_audio_thread, CaptureStream, RealtimeGuard, RenderStream, StreamStats};

/// COM has no Android counterpart; kept so callers stay platform-neutral.
pub fn ensure_com() {}

/// Every device OpenRig can route to for `flow`, as Android lists it now. Endpoint ids are stable
/// keys (`usb:ToneX One`, `speaker`, ...), valid across replugging, unlike AAudio's device ids.
pub fn list_endpoints(flow: Flow) -> anyhow::Result<Vec<AudioEndpoint>> {
    Ok(device::devices(flow)?.into_iter().map(|d| d.endpoint).collect())
}

/// Resolves an `EndpointSelector` to a currently present device.
pub fn resolve_endpoint(flow: Flow, selector: &EndpointSelector) -> anyhow::Result<Option<AudioEndpoint>> {
    let all = list_endpoints(flow)?;
    Ok(match selector {
        EndpointSelector::ById(id) => all.into_iter().find(|d| d.id == *id),
        EndpointSelector::MatchName(needles) => all.into_iter().find(|d| EndpointSelector::matches_name(&d.name, needles)),
        EndpointSelector::DefaultDevice => {
            let default = all.iter().find(|d| d.is_default).cloned();
            default.or_else(|| all.into_iter().next())
        }
    })
}
