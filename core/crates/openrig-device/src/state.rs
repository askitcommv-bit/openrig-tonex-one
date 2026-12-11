//! Device-neutral rig state rendered by `openrig-core`'s UI.
//!
//! Every [`Param`] pairs its live `value` with its `saved` value, and every [`BlockState`] pairs
//! `on` with `saved_on` plus optional `unsaved_types`, so unsaved highlighting works identically
//! across every driver without per-app diff code.

use serde::{Deserialize, Serialize};

/// Stable block identifier within a chain (preserved across reorders and edits).
pub type BlockId = u32;

/// Parameter identifier within a block or global list.
pub type ParamId = u32;

/// Number of logarithmic frequency bands in a [`SpectrumFrame`] (20 Hz .. 20 kHz).
pub const SPECTRUM_BANDS: usize = 64;

/// Parallel routing lane (ignored when serial).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Lane {
    #[default]
    Pre,
    A,
    B,
    Post,
}

/// Live connection state of a [`crate::Session`].
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum ConnectionState {
    #[default]
    Connecting,
    Connected {
        firmware: Option<String>,
    },
    /// Device was unplugged mid-session; UI retains last state and retries in the background.
    Offline {
        reason: String,
    },
}

impl ConnectionState {
    pub fn is_connected(&self) -> bool {
        matches!(self, Self::Connected { .. })
    }
}

/// Active A/B comparison buffer.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum AbSlot {
    #[default]
    A,
    B,
}

/// Display unit for a [`ParamSpec`].
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum ParamUnit {
    #[default]
    None,
    Percent,
    Db,
    Hz,
    Ms,
    Seconds,
    Semitones,
    Bpm,
    Custom(String),
}

/// Response curve hint for UI sliders and formatting.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum ParamCurve {
    #[default]
    Linear,
    Logarithmic,
    /// Discrete choice list (labels stored in [`ParamSpec::choices`]).
    Discrete,
    /// Boolean toggle (0.0 = off, 1.0 = on).
    Toggle,
}

/// Static description of one controllable parameter — enough for core to render a complete
/// working control on day one without driver-specific UI code.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ParamSpec {
    pub label: String,
    pub min: f32,
    pub max: f32,
    pub default: f32,
    pub unit: ParamUnit,
    pub curve: ParamCurve,
    /// Optional number of discrete steps (for stepped knobs / switches).
    pub steps: Option<u32>,
    /// Choice labels when `curve == ParamCurve::Discrete`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub choices: Vec<String>,
}

/// One live parameter value alongside its last saved value.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Param {
    pub id: ParamId,
    pub spec: ParamSpec,
    pub value: f32,
    pub saved: f32,
}

impl Param {
    /// True if the live value differs noticeably from the last saved value.
    pub fn is_dirty(&self) -> bool {
        let span = (self.spec.max - self.spec.min).abs().max(1.0);
        (self.value - self.saved).abs() > span * 1e-4
    }
}

/// Identifies the DSP model a block runs.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum ModelRef {
    /// A catalogue model from `openrig-fx` (e.g. `"drive.sd1"`, `"reverb.cloud"`).
    /// `RigApp` renders these with `openrig-core::fx_card` (rich custom EQ/4-Tap/Cab cards).
    Fx { id: String },
    /// Any device-native model outside `openrig-fx` (e.g. Line 6, Boss, Valeton).
    /// `RigApp` renders a clean generic card from [`BlockState::params`].
    Generic {
        category: String,
        id: String,
        name: String,
    },
}

/// Rhythmic tempo-sync division for time/rate blocks.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum TempoDiv {
    #[default]
    Free,
    Quarter,
    DottedEighth,
    Eighth,
    TripletEighth,
    Half,
}

/// Reference to an external audio asset loaded into a block (NAM capture or Cab IR).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct AssetRef {
    /// e.g. `"nam"`, `"ir"`, `"ir2"`.
    pub role: String,
    pub name: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub sha256: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub path: String,
}

/// One block in the signal chain.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct BlockState {
    pub id: BlockId,
    pub lane: Lane,
    pub category_label: String,
    pub model: ModelRef,
    pub on: bool,
    pub saved_on: bool,
    pub toggleable: bool,
    pub draggable: bool,
    pub params: Vec<Param>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tempo_div: Option<TempoDiv>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub asset: Option<AssetRef>,
    /// Optional metadata summary shown next to the loaded asset (e.g. NAM loudness / Auto-Match / Cal).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub asset_note: Option<String>,
    /// Types/models on this block that hold unsaved per-type settings (shown with a red `*`).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub unsaved_types: Vec<String>,
    /// Full serialized `openrig_fx::chain::ChainBlock` for `ModelRef::Fx` blocks so `RigApp`
    /// renders the rich shared `fx_card` (multi-band EQ + live spectrum, dual-mic Cab, 4-Tap,
    /// wet cuts, studio presets, favorites) with zero duplicated UI code.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fx_block: Option<serde_json::Value>,
    /// Saved copy of `fx_block` for unsaved ticks and saved-curve overlays.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub saved_fx_block: Option<serde_json::Value>,
    /// Optional stomp-lock state (`Some(locked)` shows the Lock toggle in the block header).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub locked: Option<bool>,
    /// Allowed `openrig-fx` family names this slot can switch to (empty = fixed family).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub allowed_families: Vec<String>,
    /// Optional per-knob hardware range cap `(param_index, max_cc_0_to_127, hover_reason)`
    /// (e.g. shared delay RAM cap when two delays are active simultaneously).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub param_limits: Vec<(u32, u8, String)>,
}

impl BlockState {
    /// True if on/off, any parameter, any FX extra, or any remembered per-type setting differs from saved.
    pub fn is_dirty(&self) -> bool {
        self.on != self.saved_on
            || self.params.iter().any(Param::is_dirty)
            || !self.unsaved_types.is_empty()
            || (self.fx_block.is_some() && self.fx_block != self.saved_fx_block)
    }
}

/// Parallel A/B split and merge parameters.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SplitState {
    pub enabled: bool,
    pub crossover: bool,
    pub crossover_hz: f32,
    pub level_a_db: f32,
    pub level_b_db: f32,
    pub pan_a: f32,
    pub pan_b: f32,
    pub invert_b: bool,
    pub blend: f32,
}

impl Default for SplitState {
    fn default() -> Self {
        Self {
            enabled: false,
            crossover: false,
            crossover_hz: 500.0,
            level_a_db: 0.0,
            level_b_db: 0.0,
            pan_a: 0.0,
            pan_b: 0.0,
            invert_b: false,
            blend: 0.5,
        }
    }
}

/// Complete signal chain of the active preset.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct ChainState {
    pub split: Option<SplitState>,
    pub blocks: Vec<BlockState>,
}

/// Summary row for one preset in the preset list / sidebar.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct PresetSlot {
    pub index: u16,
    pub name: String,
    /// True when the slot is cleared/empty (skipped by footswitch stepping).
    pub empty: bool,
    /// Optional RGB swatch color `[r, g, b]` when `slot_colors` is enabled.
    pub color: Option<[u8; 3]>,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub notes: String,
    pub dirty: bool,
}

/// Summary of one named setlist bank in the session.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct SetlistSummary {
    pub name: String,
    pub preset_count: u16,
    /// True when this setlist is the one currently loaded on connected hardware.
    pub on_device: bool,
}

/// Preset list and currently active slot.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct PresetTable {
    pub setlist_name: Option<String>,
    /// All named setlists available in this session (empty when `setlists` cap is false).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub setlists: Vec<SetlistSummary>,
    /// Index of the currently viewed setlist in `setlists`.
    #[serde(default)]
    pub active_setlist: usize,
    /// Index of the setlist currently loaded on connected hardware (`None` for software-only or unknown).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub device_setlist: Option<usize>,
    /// Optional label for a built-in factory/showcase setlist that can be restored.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub factory_setlist_name: Option<String>,
    pub active_index: u16,
    pub slots: Vec<PresetSlot>,
}

impl PresetTable {
    pub fn active_slot(&self) -> Option<&PresetSlot> {
        self.slots.iter().find(|s| s.index == self.active_index)
    }
}

/// Output signal mix mode for an output bus.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum OutputRouteMode {
    #[default]
    StereoWet,
    LeftWetRightDry,
    StereoDry,
    Off,
}

/// Independent USB-to-computer and Headphones/line-out routing state.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct OutputRoutingState {
    pub usb_mode: OutputRouteMode,
    pub usb_per_preset: bool,
    pub phones_mode: OutputRouteMode,
    pub phones_per_preset: bool,
    pub mix_computer_playback: bool,
}

/// Switchable hardware USB audio link mode.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UsbAudioFormat {
    /// Configured preference: `true` = 24-bit High-Speed (UAC2), `false` = 16-bit Compat (UAC1).
    pub high_speed_24bit: bool,
    /// Actual negotiated link description (e.g. `"24-bit · High-Speed (UAC2)"`).
    pub active_description: String,
}

/// Local PC audio engine status (for Standalone).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct AudioEngineState {
    pub running: bool,
    pub input_device: Option<String>,
    pub output_device: Option<String>,
    pub sample_rate_hz: u32,
    pub buffer_frames: u32,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub available_inputs: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub available_outputs: Vec<String>,
    /// 0 = Input 1 (Left mono), 1 = Input 2 (Right mono), 2 = Sum 1+2, 3 = Stereo.
    pub input_channel: u8,
    /// 0 = Shared Low-Latency, 1 = Exclusive.
    pub latency_mode: u8,
    pub dsp_percent: f32,
    pub latency_ms: f32,
}

/// Audio endpoint entry exposed to the UI for PC Mirror / USB Re-Amp pickers.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct PcAudioEndpoint {
    pub id: String,
    pub name: String,
    pub likely_bluetooth: bool,
}

/// Device-neutral PC Audio Mirror & USB Re-Amp configuration (matches `openrig_audio::DualRigConfig`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct PcMirrorConfig {
    pub listen_enabled: bool,
    pub output_device_id: Option<String>,
    /// 0 = Stereo, 1 = LeftMono (Wet centered), 2 = RightMono (Dry centered).
    pub monitor_mix: u8,
    /// 0 = SharedLowLatency, 1 = Exclusive.
    pub latency_mode: u8,
    /// 0 = AutoLowest, 1 = 32, 2 = 64, 3 = 128, 4 = 256, 5 = 512.
    pub buffer_preference: u8,
    pub keep_rig_daw_shareable: bool,
    pub monitor_gain_db: f32,
    pub input_send_enabled: bool,
    pub input_device_id: Option<String>,
}

impl Default for PcMirrorConfig {
    fn default() -> Self {
        Self {
            listen_enabled: false,
            output_device_id: None,
            monitor_mix: 0,
            latency_mode: 0,
            buffer_preference: 0,
            keep_rig_daw_shareable: false,
            monitor_gain_db: 6.0,
            input_send_enabled: false,
            input_device_id: None,
        }
    }
}

/// Live status telemetry for the PC Audio Mirror & USB Re-Amp bridge.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct PcMirrorTelemetry {
    pub monitor_active: bool,
    pub monitor_peak: f32,
    pub monitor_summary: String,
    pub monitor_is_bt: bool,
    pub input_send_active: bool,
    pub input_send_summary: String,
    pub monitor_status_note: Option<String>,
    pub input_send_status_note: Option<String>,
}

/// Complete PC Audio Mirror & USB Re-Amp panel state (for hardware drivers that support `pc_mirror_reamp`).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct PcMirrorState {
    pub rig_name: String,
    pub show_reamp_send: bool,
    pub show_engine_controls: bool,
    pub config: PcMirrorConfig,
    pub telemetry: PcMirrorTelemetry,
    pub outputs: Vec<PcAudioEndpoint>,
    pub inputs: Vec<PcAudioEndpoint>,
}

/// PC-side Dry DI Riff Looper operating mode.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum DiLooperMode {
    #[default]
    Idle,
    Armed,
    Recording,
    Playing,
}

/// One saved `.wav` dry DI riff in the user's `di_loops/` folder.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct SavedDiRiffEntry {
    pub name: String,
    pub path: String,
}

/// OS output volume readout for the DI looper's playback endpoint.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct DiLooperOsVolume {
    pub label: String,
    pub level: f32,
    pub db: f32,
    pub muted: bool,
    pub muted_note: String,
}

/// Live UI snapshot of the PC-side Dry DI Riff Looper (shown inside the `INPUT` card).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct DiLooperState {
    pub mode: DiLooperMode,
    pub auto_start: bool,
    pub sample_count: usize,
    pub sample_rate: u32,
    pub trim_start: f32,
    pub trim_end: f32,
    pub playhead: f32,
    pub gain_db: f32,
    pub active_name: String,
    pub waveform: Vec<f32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub os_volume: Option<DiLooperOsVolume>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub os_volume_absent_note: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub saved_riffs: Vec<SavedDiRiffEntry>,
}

/// Audio I/O sub-state of a [`RigState`].
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct IoState {
    pub audio_engine: Option<AudioEngineState>,
    pub output_routing: Option<OutputRoutingState>,
    pub usb_audio_format: Option<UsbAudioFormat>,
    /// True when the device has a built-in dry test riff input source.
    pub has_test_riff: bool,
    /// Hardware master volume mode (`Some(true)` = Follow Knob, `Some(false)` = Per-Preset).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub vol_follow_knob: Option<bool>,
    /// True when the chain is currently configured as FOH Left (Cab) / Stage Amp Right (No Cab).
    pub foh_amp_split_active: bool,
    /// Optional PC Audio Mirror & USB Re-Amp panel state (hardware processors).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pc_mirror: Option<PcMirrorState>,
    /// Optional PC-side Dry DI Riff Looper snapshot (hardware processors).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub di_looper: Option<DiLooperState>,
}

/// Per-block CPU cost entry for the top-bar CPU hover breakdown.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CpuBlockCost {
    pub block_id: BlockId,
    pub label: String,
    pub percent: f32,
}

/// Live or estimated DSP CPU load.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct CpuBudget {
    pub total_percent: f32,
    pub estimated_offline: bool,
    pub breakdown: Vec<CpuBlockCost>,
}

/// High-frequency level meter snapshot (delivered via [`crate::DeviceEvent::Meters`]).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct MeterFrame {
    /// Linear peak 0.0..=1.0 for input L/R and output L/R.
    pub input_peak: [f32; 2],
    pub output_peak: [f32; 2],
    /// Optional per-block gain-reduction dB (negative = attenuation, positive = lift).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub block_gain_db: Vec<(BlockId, f32)>,
    /// Optional noise gate open indicator (`Some(true)` = gate open).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub gate_open: Option<bool>,
    /// Optional compressor input/output peaks in dBFS.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub comp_io_db: Option<(f32, f32)>,
    /// True while a Freeze block is holding a pad.
    #[serde(default)]
    pub frozen: bool,
}

/// One track inside a multi-track hardware/software looper.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct LooperTrackState {
    /// 0 = empty, 1 = recording, 2 = playing, 3 = overdubbing, 4 = muted/stopped.
    pub state: u8,
    /// Playback level (0..=127).
    pub level: u8,
    /// Record input level (0..=127).
    pub in_level: u8,
    /// Loop length in tenths of a second.
    pub tenths: u16,
    /// Live linear peak 0.0..=1.0.
    pub peak: f32,
    /// Bass / Mid / Treble tone (0..=127, 64 = flat).
    pub tone: [u8; 3],
    pub reverse: bool,
    pub half_speed: bool,
}

impl Default for LooperTrackState {
    fn default() -> Self {
        Self {
            state: 0,
            level: 100,
            in_level: 100,
            tenths: 0,
            peak: 0.0,
            tone: [64, 64, 64],
            reverse: false,
            half_speed: false,
        }
    }
}

/// Live snapshot of a 3-track looper (rendered by `openrig_core::views::looper_panel`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct LooperState {
    /// 0..=2, or 3 = all loops.
    pub selected: u8,
    pub mem_pct: u8,
    pub restart: bool,
    pub tracks: [LooperTrackState; 3],
    /// Max +/- dB for per-loop 3-band tone (`None` = unavailable).
    pub tone_db: Option<f32>,
    pub modes_available: bool,
}

impl Default for LooperState {
    fn default() -> Self {
        Self {
            selected: 0,
            mem_pct: 0,
            restart: false,
            tracks: [LooperTrackState::default(); 3],
            tone_db: Some(12.0),
            modes_available: true,
        }
    }
}

/// Live chromatic tuner reading (delivered via [`crate::DeviceEvent::Tuner`]).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct TunerReading {
    pub detected: bool,
    pub freq_hz: f32,
    pub midi_note: u8,
    pub cents: f32,
}

/// 64-band logarithmic FFT spectrum for an EQ block's input and output (20 Hz .. 20 kHz, dBFS).
#[derive(Debug, Clone, PartialEq)]
pub struct SpectrumFrame {
    pub block: BlockId,
    pub in_db: [f32; SPECTRUM_BANDS],
    pub out_db: [f32; SPECTRUM_BANDS],
}

/// Generic hardware footswitch configuration (shown only when `ControlCaps::footswitch_config` is true).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct FootswitchState {
    /// Active mode index into `modes`.
    pub mode: u8,
    /// Available mode labels for this device/firmware.
    pub modes: Vec<String>,
    /// Slot A / Slot B indices for A/B Dual mode.
    pub ab_slot_a: u16,
    pub ab_slot_b: u16,
    /// Extended Cycle step count (2..=16) and assigned preset slot per step.
    pub cycle_count: u8,
    pub cycle_slots: Vec<u16>,
    /// Extended Cycle LED display mode (0..=4) and 4 bank color indices (0..=7).
    pub cycle_led_mode: u8,
    pub cycle_bank_colors: [u8; 4],
    /// Pedalboard mode focused block id.
    pub pedalboard_focus: Option<BlockId>,
    /// Hold-stomp 3s action: 0 = Tuner, 1 = Bypass, 2 = Off.
    pub hold_action: u8,
    /// Mute output while tuner is active.
    pub tuner_mute: bool,
}

/// Target assigned to one physical hardware knob.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct HardwareKnobTarget {
    pub block: u8,
    pub param: u8,
    pub label: String,
}

/// One physical knob on one layer (e.g. Main knob, ALT Bass).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct HardwareKnobSlot {
    pub layer: u8,
    pub knob: u8,
    pub layer_name: String,
    pub name: String,
    pub badge: String,
    pub builtin_job: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub assigned: Option<HardwareKnobTarget>,
    pub enabled: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub disabled_hint: Option<String>,
}

/// Selectable assignment option shown in the Pedal Knobs drawer.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct HardwareKnobOption {
    pub group: String,
    pub block: u8,
    pub param: u8,
    pub label: String,
}

/// Physical hardware knob assignment state (`Factory` / `Global` / `Custom`).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct HardwareKnobsState {
    pub mode: u8,
    pub modes: Vec<String>,
    pub global_users: usize,
    pub dirty: bool,
    pub slots: Vec<HardwareKnobSlot>,
    pub options: Vec<HardwareKnobOption>,
}

/// One mapping row stored inside a connected device's on-board MIDI map.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct OnDeviceMidiRow {
    pub index: usize,
    pub trigger_label: String,
    pub action_label: String,
}

/// One-click MIDI map preset offered by a connected device (e.g. PC 0-15, classic CC chart).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct OnDeviceMidiQuickSetup {
    pub id: String,
    pub label: String,
    pub detail: String,
}

/// On-device flash MIDI map summary (for standalone USB-host controllers plugged into the pedal).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct OnDeviceMidiState {
    pub used: usize,
    pub max: usize,
    pub rows: Vec<OnDeviceMidiRow>,
    pub quick_setups: Vec<OnDeviceMidiQuickSetup>,
}

/// One action button in a driver-initiated confirmation/choice modal.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct DevicePromptChoice {
    pub id: String,
    pub label: String,
    pub primary: bool,
}

/// Generic driver-initiated modal prompt (long IR vs Cab 2, FX category limits, delay RAM cap).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct DevicePrompt {
    pub id: String,
    pub title: String,
    pub body: String,
    pub warn: bool,
    pub choices: Vec<DevicePromptChoice>,
}

/// Full device-neutral state snapshot owned by a [`crate::Session`].
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct RigState {
    pub connection: ConnectionState,
    pub presets: PresetTable,
    pub chain: ChainState,
    pub globals: Vec<Param>,
    pub bypass: bool,
    pub tuner_on: bool,
    pub ab_slot: AbSlot,
    /// True once an A/B reference snapshot has been captured.
    #[serde(default)]
    pub ab_active: bool,
    /// Delay/reverb trails spillover toggle (`None` = unsupported/hidden).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub trails: Option<bool>,
    /// On-device auto-save state `(enabled, writable)` (`None` = unsupported/hidden).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub autosave: Option<(bool, bool)>,
    /// Hardware footswitch configuration (`None` = unsupported/hidden).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub footswitch: Option<FootswitchState>,
    /// Physical hardware knob assignments (`None` = unsupported/hidden).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hardware_knobs: Option<HardwareKnobsState>,
    /// On-device flash MIDI map summary (`None` = unsupported/hidden).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub on_device_midi: Option<OnDeviceMidiState>,
    /// Pending driver modal prompt (long IR, FX limit, delay cap).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prompt: Option<DevicePrompt>,
    /// Built-in dry test riff active state (when supported).
    #[serde(default)]
    pub test_riff: bool,
    /// Per-preset NAM Auto-Level Match toggle (`Some(on)` on NAM-capable devices, `None` hides it).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub auto_level_nam: Option<bool>,
    /// Labels describing the next undo/redo step (`None` = stack empty).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub undo_label: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub redo_label: Option<String>,
    pub tempo_bpm: Option<f32>,
    /// Optional battery percentage (`0..=100`) for battery-powered hardware devices (`None` = AC/USB powered or unknown).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub battery_pct: Option<u8>,
    pub cpu: Option<CpuBudget>,
    pub io: IoState,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub looper: Option<LooperState>,
    /// Optional driver-provided guided firmware / maintenance wizard state (`None` uses generic job list).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub maintenance_wizard: Option<crate::maintenance::MaintenanceWizard>,
}

impl RigState {
    /// True if any block or global parameter differs from its saved value.
    pub fn has_unsaved_changes(&self) -> bool {
        self.chain.blocks.iter().any(BlockState::is_dirty)
            || self.globals.iter().any(Param::is_dirty)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_param(val: f32, saved: f32) -> Param {
        Param {
            id: 1,
            spec: ParamSpec {
                label: "Gain".into(),
                min: 0.0,
                max: 100.0,
                default: 50.0,
                unit: ParamUnit::Percent,
                curve: ParamCurve::Linear,
                steps: None,
                choices: Vec::new(),
            },
            value: val,
            saved,
        }
    }

    #[test]
    fn param_and_block_dirty_tracking_works() {
        let mut block = BlockState {
            id: 1,
            lane: Lane::Pre,
            category_label: "DRIVE".into(),
            model: ModelRef::Fx { id: "drive.sd1".into() },
            on: true,
            saved_on: true,
            toggleable: true,
            draggable: true,
            params: vec![sample_param(50.0, 50.0)],
            tempo_div: None,
            asset: None,
            asset_note: None,
            unsaved_types: Vec::new(),
            fx_block: None,
            saved_fx_block: None,
            locked: None,
            allowed_families: Vec::new(),
            param_limits: Vec::new(),
        };
        assert!(!block.is_dirty());

        block.params[0].value = 60.0;
        assert!(block.is_dirty());

        block.params[0].value = 50.0;
        block.unsaved_types.push("drive.ts9".into());
        assert!(block.is_dirty());
    }
}
