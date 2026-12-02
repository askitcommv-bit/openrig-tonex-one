//! Thin ToneX One adapter over the shared `openrig-audio` low-latency audio router.
//!
//! Preserves persisted `AudioMonitorConfig` compatibility while upgrading audio monitoring and
//! USB re-amp routing to event-driven WASAPI Exclusive / `IAudioClient3` Low-Latency Shared +
//! adaptive Catmull-Rom clock-drift resampling (`openrig_audio::DualRigBridge`).

pub use openrig_audio::{AudioEndpoint, BufferPreference, DualRigConfig, DualRigTelemetry, LatencyMode};

use openrig_audio::{ChannelMix, DualRigBridge, RigAudioProfile};
use serde::{Deserialize, Serialize};

/// How the monitor mixes the stereo pair coming back from `Line (ToneX One NAM A2-Lite)`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum MonitorMix {
    /// Pass Left and Right straight through (both channels as sent by ToneX).
    #[default]
    Stereo,
    /// Center Left (Wet NAM amp) into both ears — ideal when ToneX is in `L=Wet / R=Dry` for DAW.
    WetCenter,
    /// Center Right (Dry DI) into both ears when ToneX is in `L=Wet / R=Dry`.
    DryCenter,
}

impl From<MonitorMix> for ChannelMix {
    fn from(m: MonitorMix) -> Self {
        match m {
            MonitorMix::Stereo => ChannelMix::Stereo,
            MonitorMix::WetCenter => ChannelMix::LeftMono,
            MonitorMix::DryCenter => ChannelMix::RightMono,
        }
    }
}

impl From<ChannelMix> for MonitorMix {
    fn from(m: ChannelMix) -> Self {
        match m {
            ChannelMix::LeftMono => MonitorMix::WetCenter,
            ChannelMix::RightMono => MonitorMix::DryCenter,
            ChannelMix::Stereo | ChannelMix::SumMono | ChannelMix::Swap => MonitorMix::Stereo,
        }
    }
}

fn default_monitor_gain_db() -> f32 {
    6.0
}

/// Persisted monitor & routing choices.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AudioMonitorConfig {
    #[serde(default)]
    pub listen_enabled: bool,
    #[serde(default)]
    pub output_device_id: Option<String>,
    #[serde(default)]
    pub monitor_mix: MonitorMix,
    #[serde(default)]
    pub latency_mode: LatencyMode,
    #[serde(default)]
    pub buffer_preference: BufferPreference,
    #[serde(default)]
    pub keep_rig_daw_shareable: bool,
    #[serde(default = "default_monitor_gain_db")]
    pub monitor_gain_db: f32,
    #[serde(default)]
    pub input_send_enabled: bool,
    #[serde(default)]
    pub input_device_id: Option<String>,
}

impl Default for AudioMonitorConfig {
    fn default() -> Self {
        Self {
            listen_enabled: false,
            output_device_id: None,
            monitor_mix: MonitorMix::Stereo,
            latency_mode: LatencyMode::SharedLowLatency,
            buffer_preference: BufferPreference::AutoLowest,
            keep_rig_daw_shareable: false,
            monitor_gain_db: default_monitor_gain_db(),
            input_send_enabled: false,
            input_device_id: None,
        }
    }
}

impl AudioMonitorConfig {
    pub fn to_dual_rig_config(&self) -> DualRigConfig {
        DualRigConfig {
            listen_enabled: self.listen_enabled,
            output_device_id: self.output_device_id.clone(),
            monitor_mix: self.monitor_mix.into(),
            latency_mode: self.latency_mode,
            buffer_preference: self.buffer_preference,
            keep_rig_daw_shareable: self.keep_rig_daw_shareable,
            monitor_gain_db: self.monitor_gain_db,
            input_send_enabled: self.input_send_enabled,
            input_device_id: self.input_device_id.clone(),
        }
    }

    pub fn apply_dual_rig_config(&mut self, cfg: &DualRigConfig) {
        self.listen_enabled = cfg.listen_enabled;
        self.output_device_id = cfg.output_device_id.clone();
        self.monitor_mix = cfg.monitor_mix.into();
        self.latency_mode = cfg.latency_mode;
        self.buffer_preference = cfg.buffer_preference;
        self.keep_rig_daw_shareable = cfg.keep_rig_daw_shareable;
        self.monitor_gain_db = cfg.monitor_gain_db;
        self.input_send_enabled = cfg.input_send_enabled;
        self.input_device_id = cfg.input_device_id.clone();
    }
}

/// Live bridge status shown in the ToneX window.
#[derive(Debug, Clone, Default)]
pub struct AudioMonitorStatus {
    pub listen_active: bool,
    pub input_active: bool,
}

pub struct TonexAudioBridge {
    inner: DualRigBridge,
}

impl TonexAudioBridge {
    pub fn start(initial: AudioMonitorConfig) -> Self {
        let inner = DualRigBridge::start(
            RigAudioProfile::tonex_one(),
            initial.to_dual_rig_config(),
        );
        Self { inner }
    }

    pub fn update_config(&self, new_cfg: AudioMonitorConfig) {
        self.inner.update_config(&new_cfg.to_dual_rig_config());
    }

    pub fn telemetry(&self) -> DualRigTelemetry {
        self.inner.telemetry()
    }

    pub fn status(&self) -> AudioMonitorStatus {
        let tel = self.inner.telemetry();
        AudioMonitorStatus {
            listen_active: tel.monitor.active,
            input_active: tel.input_send.active,
        }
    }

    /// Live linear peak (`0.0..=1.0`) of `(guitar_input, tonex_output)`.
    pub fn peaks(&self) -> (f32, f32) {
        self.inner.peaks()
    }
}

/// Lists all active Windows playback devices (excluding the ToneX One itself to prevent feedback).
pub fn list_output_devices() -> Vec<AudioEndpoint> {
    DualRigBridge::list_pc_outputs(&RigAudioProfile::tonex_one())
}

/// Lists all active Windows recording devices (excluding the ToneX One itself to prevent feedback).
pub fn list_input_devices() -> Vec<AudioEndpoint> {
    DualRigBridge::list_pc_inputs(&RigAudioProfile::tonex_one())
}
