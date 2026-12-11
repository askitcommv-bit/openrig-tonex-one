//! Public configuration, device descriptors, profiles, and telemetry types for `openrig-audio`.

use serde::{Deserialize, Serialize};

/// Audio stream flow direction.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Flow {
    /// Output / playback device (speakers, headphones, DAC, rig USB speakers).
    Playback,
    /// Input / capture device (guitar interface, rig USB line out, microphone).
    Recording,
}

/// Low-latency engine strategy (Windows WASAPI; mapped to Core Audio buffer sizes on macOS; on
/// Linux the endpoint decides the path, `hw:` direct or the sound server, and the mode decides how
/// deep the buffer is).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum LatencyMode {
    /// **Recommended default.** Uses Windows 10/11 `IAudioClient3::InitializeSharedAudioStream`
    /// at the driver's minimum hardware period (often 128 samples / 2.67 ms) with event-driven
    /// callbacks and zero Windows resampling — other apps (YouTube, Spotify, DAWs) keep playing.
    #[default]
    SharedLowLatency,
    /// **ASIO4ALL-class lowest latency.** Uses event-driven WASAPI Exclusive mode directly
    /// against hardware DMA buffers (often 32–128 samples / ~1–3 ms per leg). Locks out other
    /// apps on the chosen output endpoint while active.
    Exclusive,
    /// Conservative event-driven WASAPI shared mode (driver default period, ~10 ms).
    /// Useful as a safe fallback on quirky virtual or legacy drivers.
    SharedStandard,
}

impl LatencyMode {
    /// The modes this platform's backend can honour, in picker order. macOS Core Audio always
    /// shares the device (with a per-process low-latency buffer), so it has no Exclusive mode.
    pub fn available() -> &'static [LatencyMode] {
        #[cfg(target_os = "macos")]
        {
            &[LatencyMode::SharedLowLatency, LatencyMode::SharedStandard]
        }
        #[cfg(not(target_os = "macos"))]
        {
            &[LatencyMode::SharedLowLatency, LatencyMode::Exclusive, LatencyMode::SharedStandard]
        }
    }

    #[cfg(not(any(target_os = "macos", target_os = "linux", target_os = "android")))]
    pub fn label(self) -> &'static str {
        match self {
            LatencyMode::SharedLowLatency => "Low-Latency Shared (Win10+)",
            LatencyMode::Exclusive => "Exclusive (ASIO-Class)",
            LatencyMode::SharedStandard => "Standard Shared",
        }
    }

    #[cfg(target_os = "macos")]
    pub fn label(self) -> &'static str {
        match self {
            LatencyMode::SharedLowLatency => "Low-Latency (Core Audio)",
            LatencyMode::Exclusive => "Exclusive (not on macOS)",
            LatencyMode::SharedStandard => "Standard (Core Audio)",
        }
    }

    /// ALSA: `hw:` cards are always exclusive and the PipeWire / PulseAudio endpoints always shared,
    /// so the mode picks the buffer depth: Exclusive 2 periods (lowest), Low-Latency 3 periods
    /// (safer on USB), Standard 3 larger periods. An Exclusive request on a shared endpoint runs
    /// shared and says why.
    #[cfg(target_os = "linux")]
    pub fn label(self) -> &'static str {
        match self {
            LatencyMode::SharedLowLatency => "Low-Latency (ALSA)",
            LatencyMode::Exclusive => "Direct hardware (ALSA hw)",
            LatencyMode::SharedStandard => "Standard (ALSA)",
        }
    }

    /// AAudio: Exclusive asks for the MMAP path Android grants on some devices (other apps can't
    /// use the device meanwhile); Low-Latency is AAudio's low-latency performance mode, shared;
    /// Standard is AAudio's default (power-saving buffers).
    #[cfg(target_os = "android")]
    pub fn label(self) -> &'static str {
        match self {
            LatencyMode::SharedLowLatency => "Low-Latency (AAudio)",
            LatencyMode::Exclusive => "Exclusive (AAudio MMAP)",
            LatencyMode::SharedStandard => "Standard (AAudio)",
        }
    }

    /// Compact form for status lines ("Output requested X, fell back to Y").
    #[cfg(not(target_os = "linux"))]
    pub fn short_label(self) -> &'static str {
        match self {
            LatencyMode::SharedLowLatency => "LL-Shared",
            LatencyMode::Exclusive => "Exclusive",
            LatencyMode::SharedStandard => "Shared",
        }
    }

    /// Linux: "LL-Shared" would be wrong for a `hw:` card, which is never shared.
    #[cfg(target_os = "linux")]
    pub fn short_label(self) -> &'static str {
        match self {
            LatencyMode::SharedLowLatency => "Low-Latency",
            LatencyMode::Exclusive => "Direct",
            LatencyMode::SharedStandard => "Standard",
        }
    }
}

/// Requested hardware buffer period in frames (clamped & aligned to each device's capabilities).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum BufferPreference {
    /// Request the absolute minimum period supported by the driver (ASIO4ALL-style lowest latency).
    #[default]
    AutoLowest,
    Samples32,
    Samples64,
    Samples128,
    Samples256,
    Samples512,
}

impl BufferPreference {
    pub fn target_frames(self) -> Option<u32> {
        match self {
            BufferPreference::AutoLowest => None,
            BufferPreference::Samples32 => Some(32),
            BufferPreference::Samples64 => Some(64),
            BufferPreference::Samples128 => Some(128),
            BufferPreference::Samples256 => Some(256),
            BufferPreference::Samples512 => Some(512),
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            BufferPreference::AutoLowest => "Auto (Lowest)",
            BufferPreference::Samples32 => "32 samples",
            BufferPreference::Samples64 => "64 samples",
            BufferPreference::Samples128 => "128 samples",
            BufferPreference::Samples256 => "256 samples",
            BufferPreference::Samples512 => "512 samples",
        }
    }
}

/// How stereo channels `[L, R]` are routed from source to destination.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum ChannelMix {
    /// Pass Left and Right straight through (`[L, R]`).
    #[default]
    Stereo,
    /// Center Left channel into both ears (`[L, L]`) — e.g. ToneX `L=Wet / R=Dry` or mono Ch 1 DI.
    LeftMono,
    /// Center Right channel into both ears (`[R, R]`) — e.g. Dry DI on Right channel.
    RightMono,
    /// Sum Left and Right to centered mono (`[(L + R) * 0.5; 2]`).
    SumMono,
    /// Swap Left and Right (`[R, L]`).
    Swap,
}

impl ChannelMix {
    #[inline]
    pub fn apply(self, frame: [f32; 2]) -> [f32; 2] {
        match self {
            ChannelMix::Stereo => frame,
            ChannelMix::LeftMono => [frame[0], frame[0]],
            ChannelMix::RightMono => [frame[1], frame[1]],
            ChannelMix::SumMono => {
                let m = 0.5 * (frame[0] + frame[1]);
                [m, m]
            }
            ChannelMix::Swap => [frame[1], frame[0]],
        }
    }
}

/// A selectable host audio endpoint.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AudioEndpoint {
    /// Stable OS endpoint identifier (e.g. WASAPI IMMDevice ID).
    pub id: String,
    /// User-friendly name shown by the OS (e.g. `"Speakers (Realtek(R) Audio)"`).
    pub name: String,
    /// Whether this is currently the OS default console device for its flow.
    pub is_default: bool,
    /// Heuristic flag indicating a Bluetooth A2DP/HFP device whose radio/codec adds ~100–250 ms
    /// of unavoidable hardware latency regardless of driver mode.
    pub likely_bluetooth: bool,
}

/// Heuristic check for Bluetooth audio endpoints based on device/interface name.
pub fn is_likely_bluetooth_name(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    const NEEDLES: &[&str] = &[
        "bluetooth",
        "hands-free",
        "ag audio",
        "a2dp",
        "airpods",
        "galaxy buds",
        "pixel buds",
        "wh-1000",
        "wf-1000",
        "bose qc",
        "jbl ",
        "bt-",
        "bth",
    ];
    NEEDLES.iter().any(|n| lower.contains(n))
}

/// How a route selects its source or destination audio endpoint.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum EndpointSelector {
    /// Exact OS endpoint ID.
    ById(String),
    /// First active endpoint whose friendly name contains any of the given case-insensitive substrings.
    MatchName(Vec<String>),
    /// The OS default console device for the relevant flow.
    DefaultDevice,
}

impl EndpointSelector {
    pub fn matches_name(name: &str, needles: &[String]) -> bool {
        let lower = name.to_ascii_lowercase();
        needles
            .iter()
            .any(|needle| !needle.is_empty() && lower.contains(&needle.to_ascii_lowercase()))
    }
}

/// Configuration for a single cross-device audio bridge (`source` -> `destination`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RouteConfig {
    /// Whether this audio route should actively stream.
    #[serde(default)]
    pub enabled: bool,
    /// Recording endpoint to capture from.
    pub source: Option<EndpointSelector>,
    /// Playback endpoint to render to.
    pub destination: Option<EndpointSelector>,
    /// Low-latency engine mode (Exclusive vs Low-Latency Shared vs Standard Shared).
    #[serde(default)]
    pub mode: LatencyMode,
    /// Preferred hardware buffer period (clamped to driver limits).
    #[serde(default)]
    pub buffer: BufferPreference,
    /// If true and `Exclusive` (or `SharedLowLatency`) cannot open, fall back cleanly to the next
    /// lower-privilege mode instead of staying silent.
    #[serde(default = "default_true")]
    pub allow_fallback: bool,
    /// Stereo/mono routing matrix.
    #[serde(default)]
    pub mix: ChannelMix,
    /// Output trim in decibels (`0.0` = unity gain, clamped to `[-60.0, +12.0]`).
    #[serde(default)]
    pub gain_db: f32,
}

fn default_true() -> bool {
    true
}

impl Default for RouteConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            source: None,
            destination: None,
            mode: LatencyMode::SharedLowLatency,
            buffer: BufferPreference::AutoLowest,
            allow_fallback: true,
            mix: ChannelMix::Stereo,
            gain_db: 0.0,
        }
    }
}

/// Hardware profile describing an OpenRig device's USB audio endpoints so the same modular
/// `DualRigBridge` works seamlessly across ToneX One, POD HD Pro, or any other USB modeler.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RigAudioProfile {
    /// Human-readable hardware name shown in status messages (e.g. `"ToneX One"`, `"POD HD Pro"`).
    pub rig_name: String,
    /// Substrings matching the rig's USB recording endpoint (audio *from* the rig *into* the PC).
    pub capture_needles: Vec<String>,
    /// Substrings matching the rig's USB playback endpoint (audio *from* the PC *into* the rig).
    pub playback_needles: Vec<String>,
    /// Substrings excluded from user-selectable PC output/input pickers to prevent feedback loops.
    pub exclude_from_pc_pickers: Vec<String>,
}

impl RigAudioProfile {
    /// Built-in profile for **OpenRig for ToneX One** (NAM A2-Lite / ToneX One USB Audio).
    pub fn tonex_one() -> Self {
        Self {
            rig_name: "ToneX One".into(),
            capture_needles: vec!["ToneX One".into()],
            playback_needles: vec!["ToneX One".into()],
            exclude_from_pc_pickers: vec!["ToneX One".into()],
        }
    }

    /// Built-in profile for **OpenRig for POD HD Pro** (Line 6 POD HD Pro / Pro X USB Audio).
    pub fn pod_hd_pro() -> Self {
        Self {
            rig_name: "POD HD Pro".into(),
            capture_needles: vec!["POD HD Pro".into(), "POD HD".into(), "Line 6 POD HD".into()],
            playback_needles: vec!["POD HD Pro".into(), "POD HD".into(), "Line 6 POD HD".into()],
            exclude_from_pc_pickers: vec!["POD HD Pro".into(), "POD HD".into()],
        }
    }

    /// Build a custom profile for any USB guitar processor / interface.
    pub fn custom(rig_name: impl Into<String>, needles: Vec<String>) -> Self {
        Self {
            rig_name: rig_name.into(),
            capture_needles: needles.clone(),
            playback_needles: needles.clone(),
            exclude_from_pc_pickers: needles,
        }
    }

    pub fn is_rig_endpoint(&self, endpoint_name: &str) -> bool {
        EndpointSelector::matches_name(endpoint_name, &self.exclude_from_pc_pickers)
    }
}

/// Live diagnostics for an active or waiting audio route.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct RouteTelemetry {
    /// True while both capture and render streams are running.
    pub active: bool,
    /// Resolved capture endpoint friendly name.
    pub source_name: Option<String>,
    /// Resolved render endpoint friendly name.
    pub destination_name: Option<String>,
    /// True if the resolved destination looks like a Bluetooth device.
    pub destination_is_bluetooth: bool,
    /// The actual WASAPI/OS mode running on capture.
    pub capture_mode: Option<LatencyMode>,
    /// The actual WASAPI/OS mode running on render.
    pub render_mode: Option<LatencyMode>,
    /// Hardware sample rate of capture stream (Hz).
    pub capture_rate: u32,
    /// Hardware sample rate of render stream (Hz).
    pub render_rate: u32,
    /// Capture callback period in frames.
    pub capture_period_frames: u32,
    /// Render callback period in frames.
    pub render_period_frames: u32,
    /// Estimated total software + buffer round-trip latency (ms), excluding external hardware/BT radio delay.
    pub estimated_latency_ms: f32,
    /// Live adaptive clock-drift compensation in parts-per-million (`ppm`).
    pub drift_ppm: f32,
    /// Cumulative underrun + overrun recovery events since stream open.
    pub xruns: u64,
    /// Real-time linear peak (`0.0 ..= 1.0`).
    pub peak: f32,
    /// Human-readable status, warning, or error note for the UI.
    pub status_note: Option<String>,
}

impl RouteTelemetry {
    /// Compact one-line summary suitable for a status badge in egui / CLI.
    pub fn summary_line(&self) -> String {
        if !self.active {
            return self
                .status_note
                .clone()
                .unwrap_or_else(|| "Idle".to_string());
        }
        let mode = self
            .render_mode
            .or(self.capture_mode)
            .map(LatencyMode::short_label)
            .unwrap_or("Active");
        let rate_str = if self.capture_rate == self.render_rate {
            format!("{:.1} kHz", self.render_rate as f32 / 1000.0)
        } else {
            format!(
                "{:.1}->{:.1} kHz",
                self.capture_rate as f32 / 1000.0,
                self.render_rate as f32 / 1000.0
            )
        };
        let mut s = format!(
            "{} · {:.1} ms · {} ({}/{}) · {:+.0} ppm",
            mode,
            self.estimated_latency_ms,
            rate_str,
            self.capture_period_frames,
            self.render_period_frames,
            self.drift_ppm
        );
        if self.xruns > 0 {
            s.push_str(&format!(" · {} xruns", self.xruns));
        }
        if self.destination_is_bluetooth {
            s.push_str(" · Bluetooth (+100-250 ms radio delay)");
        }
        s
    }
}
