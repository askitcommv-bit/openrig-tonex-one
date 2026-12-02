//! High-level dual-direction rig bridge (`DualRigBridge`) designed to drop directly into
//! **OpenRig for ToneX One**, **OpenRig for POD HD Pro**, or any other OpenRig desktop app.
//!
//! Manages two independent low-latency routes:
//! 1. **Monitor (`Rig USB Out -> Any PC Output`)**: listen to your modeler through laptop speakers,
//!    studio monitors, headphones, or another interface at ASIO-class latency.
//! 2. **USB Re-Amp / Input Send (`Any PC Input -> Rig USB In`)**: feed a guitar interface or
//!    another processor straight into your rig's USB audio input.

use serde::{Deserialize, Serialize};

use crate::backend::list_endpoints;
use crate::router::{AudioRouteHandle, RoutePolicy};
use crate::types::{
    AudioEndpoint, BufferPreference, ChannelMix, EndpointSelector, Flow, LatencyMode,
    RigAudioProfile, RouteConfig, RouteTelemetry,
};

/// Persisted configuration for `DualRigBridge`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DualRigConfig {
    /// Enable low-latency monitoring (`Rig USB -> output_device_id`).
    #[serde(default)]
    pub listen_enabled: bool,
    /// Selected PC playback endpoint ID.
    #[serde(default)]
    pub output_device_id: Option<String>,
    /// Stereo/mono channel matrix on the monitor path.
    #[serde(default)]
    pub monitor_mix: ChannelMix,
    /// Low-latency engine mode (Exclusive / Low-Latency Shared / Standard Shared).
    #[serde(default)]
    pub latency_mode: LatencyMode,
    /// Hardware buffer period preference (`AutoLowest` = minimum period exposed by driver).
    #[serde(default)]
    pub buffer_preference: BufferPreference,
    /// When `true`, keeps the rig's USB capture leg in `SharedLowLatency` even when
    /// the PC output device runs in `Exclusive` mode, so DAWs can still record from the rig
    /// simultaneously. Defaults to `false` so selecting Exclusive mode puts both capture and
    /// output at minimum DMA latency.
    #[serde(default)]
    pub keep_rig_daw_shareable: bool,
    /// Output monitor trim in dB (`0.0` = unity).
    #[serde(default)]
    pub monitor_gain_db: f32,

    /// Enable USB re-amp / input send (`input_device_id -> Rig USB`).
    #[serde(default)]
    pub input_send_enabled: bool,
    /// Selected PC recording endpoint ID.
    #[serde(default)]
    pub input_device_id: Option<String>,
}

impl Default for DualRigConfig {
    fn default() -> Self {
        Self {
            listen_enabled: false,
            output_device_id: None,
            monitor_mix: ChannelMix::Stereo,
            latency_mode: LatencyMode::SharedLowLatency,
            buffer_preference: BufferPreference::AutoLowest,
            keep_rig_daw_shareable: false,
            monitor_gain_db: 6.0,
            input_send_enabled: false,
            input_device_id: None,
        }
    }
}

/// Combined live telemetry for both routes of a `DualRigBridge`.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct DualRigTelemetry {
    pub monitor: RouteTelemetry,
    pub input_send: RouteTelemetry,
}

/// Drop-in dual-direction low-latency audio bridge for any OpenRig hardware profile.
pub struct DualRigBridge {
    profile: RigAudioProfile,
    monitor: AudioRouteHandle,
    input_send: AudioRouteHandle,
}

impl DualRigBridge {
    /// Starts the bridge for `profile` (e.g. `RigAudioProfile::tonex_one()` or `RigAudioProfile::pod_hd_pro()`).
    pub fn start(profile: RigAudioProfile, initial: DualRigConfig) -> Self {
        let (mon_cfg, mon_pol) = Self::build_monitor(&profile, &initial);
        let (in_cfg, in_pol) = Self::build_input_send(&profile, &initial);
        let monitor = AudioRouteHandle::start(mon_cfg, mon_pol);
        let input_send = AudioRouteHandle::start(in_cfg, in_pol);
        Self {
            profile,
            monitor,
            input_send,
        }
    }

    /// Updates bridge configuration live.
    pub fn update_config(&self, cfg: &DualRigConfig) {
        let (mon_cfg, mon_pol) = Self::build_monitor(&self.profile, cfg);
        let (in_cfg, in_pol) = Self::build_input_send(&self.profile, cfg);
        self.monitor.update_policy(mon_pol);
        self.monitor.update_config(mon_cfg);
        self.input_send.update_policy(in_pol);
        self.input_send.update_config(in_cfg);
    }

    /// Returns live telemetry for both monitor and input-send routes.
    pub fn telemetry(&self) -> DualRigTelemetry {
        DualRigTelemetry {
            monitor: self.monitor.telemetry(),
            input_send: self.input_send.telemetry(),
        }
    }

    /// Lock-free real-time linear peaks `(input_send_peak, monitor_output_peak)` in `0.0..=1.0`.
    #[inline]
    pub fn peaks(&self) -> (f32, f32) {
        (self.input_send.peak(), self.monitor.peak())
    }

    /// Lists all active PC playback endpoints, excluding this rig's own endpoints to avoid feedback.
    pub fn list_pc_outputs(profile: &RigAudioProfile) -> Vec<AudioEndpoint> {
        list_endpoints(Flow::Playback)
            .unwrap_or_default()
            .into_iter()
            .filter(|d| !profile.is_rig_endpoint(&d.name))
            .collect()
    }

    /// Lists all active PC recording endpoints, excluding this rig's own endpoints to avoid feedback.
    pub fn list_pc_inputs(profile: &RigAudioProfile) -> Vec<AudioEndpoint> {
        list_endpoints(Flow::Recording)
            .unwrap_or_default()
            .into_iter()
            .filter(|d| !profile.is_rig_endpoint(&d.name))
            .collect()
    }

    fn build_monitor(profile: &RigAudioProfile, cfg: &DualRigConfig) -> (RouteConfig, RoutePolicy) {
        let route = RouteConfig {
            enabled: cfg.listen_enabled,
            source: Some(EndpointSelector::MatchName(profile.capture_needles.clone())),
            destination: cfg
                .output_device_id
                .as_ref()
                .map(|id| EndpointSelector::ById(id.clone())),
            mode: cfg.latency_mode,
            buffer: cfg.buffer_preference,
            allow_fallback: true,
            mix: cfg.monitor_mix,
            gain_db: cfg.monitor_gain_db,
        };
        let capture_mode_override = if cfg.keep_rig_daw_shareable
            && cfg.latency_mode == LatencyMode::Exclusive
        {
            Some(LatencyMode::SharedLowLatency)
        } else {
            None
        };
        let policy = RoutePolicy {
            label: "monitor".into(),
            capture_mode_override,
        };
        (route, policy)
    }

    fn build_input_send(
        profile: &RigAudioProfile,
        cfg: &DualRigConfig,
    ) -> (RouteConfig, RoutePolicy) {
        // Keep re-amp path DAW-friendly when requested so DAWs can share the rig's playback stream.
        let mode = if cfg.keep_rig_daw_shareable && cfg.latency_mode == LatencyMode::Exclusive {
            LatencyMode::SharedLowLatency
        } else {
            cfg.latency_mode
        };
        let route = RouteConfig {
            enabled: cfg.input_send_enabled,
            source: cfg
                .input_device_id
                .as_ref()
                .map(|id| EndpointSelector::ById(id.clone())),
            destination: Some(EndpointSelector::MatchName(profile.playback_needles.clone())),
            mode,
            buffer: cfg.buffer_preference,
            allow_fallback: true,
            mix: ChannelMix::Stereo,
            gain_db: 0.0,
        };
        let policy = RoutePolicy {
            label: "reamp".into(),
            capture_mode_override: None,
        };
        (route, policy)
    }
}
