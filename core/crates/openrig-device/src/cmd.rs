//! Commands sent from `openrig-core` to a [`crate::Session`] and events returned asynchronously.

use serde::{Deserialize, Serialize};

use crate::maintenance::{JobOutcome, JobProgress};
use crate::state::{
    AbSlot, BlockId, ConnectionState, Lane, MeterFrame, ModelRef, OutputRoutingState, ParamId,
    PcMirrorConfig, SpectrumFrame, SplitState, TempoDiv, TunerReading,
};

/// Commands targeting a device's looper.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub enum LooperCmd {
    SelectTrack(u8),
    TapTrack(u8),
    RecordOrOverdub,
    PlayStop,
    StopTrack(u8),
    StopAll,
    ClearTrack(u8),
    ClearAll,
    Undo,
    SetReverse { track: Option<u8>, enabled: bool },
    SetHalfSpeed { track: Option<u8>, enabled: bool },
    SetLevel { track: u8, value: f32 },
    SetInLevel { track: u8, value: f32 },
    SetTone { track: u8, band: u8, value: u8 },
}

/// Commands targeting a PC-side Dry DI Riff Looper.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum DiLooperCmd {
    ToggleRecord,
    TogglePlay,
    Stop,
    SetAutoStart(bool),
    SetTrim { start: f32, end: f32 },
    SetGainDb(f32),
    SetOsVolume(f32),
    SaveAs(String),
    LoadPath(String),
    DeleteSaved(String),
    Clear,
}

/// Commands targeting a local PC audio engine (Standalone).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum AudioCmd {
    Start,
    Stop,
    RefreshDevices,
    SelectInput(String),
    SelectOutput(String),
    SetBufferFrames(u32),
    SetInputChannel(u8),
    SetLatencyMode(u8),
}

/// Action sent from the UI to a connected [`crate::Session`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum DeviceCommand {
    // --- Presets & Setlists ---
    SelectPreset(u16),
    SavePreset(u16),
    RevertPreset,
    RenamePreset { slot: u16, name: String },
    MovePreset { from: u16, to: u16 },
    ClearPreset(u16),
    NewPreset,
    DuplicatePreset { from: u16, to: Option<u16> },
    SetPresetNotes { slot: u16, notes: String },
    SetPresetColor { slot: u16, color: Option<[u8; 3]> },
    SetAb(AbSlot),
    ClearAb,
    Undo,
    Redo,
    SelectSetlist(usize),
    NewSetlist,
    RenameSetlist { index: usize, name: String },
    DeleteSetlist(usize),
    RestoreFactorySetlist,
    /// Bulk-import all stored presets (and names/settings) from the connected hardware device.
    PullAllFromDevice,
    /// Push / resync the active setlist to the connected hardware device.
    PushSetlistToDevice,

    // --- Portable Bundle Import / Export ---
    ExportPresetFile { slot: u16, path: String },
    ImportPresetFile { slot: Option<u16>, path: String },
    ExportSetlistFile { index: usize, path: String },
    ImportSetlistFile { path: String },
    ExportBackupFile { path: String },
    ImportBackupFile { path: String },

    // --- Signal chain & blocks ---
    SetBlockOn { block: BlockId, on: bool },
    SetParam { block: BlockId, param: ParamId, value: f32 },
    ChangeModel { block: BlockId, model: ModelRef },
    AddBlock { lane: Lane, index: usize, model: ModelRef },
    RemoveBlock(BlockId),
    MoveBlock { block: BlockId, lane: Lane, index: usize },
    SetSplit(SplitState),
    SetBlockTempoDiv { block: BlockId, div: TempoDiv },
    /// Apply a full edited `openrig_fx::chain::ChainBlock` JSON payload from `fx_card::show`
    /// (covers knobs, model/family switch, multi-band EQ + cuts + slopes, cab mics, 4-Tap, wet cuts, sync).
    ApplyFxBlock { block: BlockId, fx_block: serde_json::Value },
    /// Toggle stomp-lock on a block.
    ToggleBlockLock(BlockId),
    /// Press (`true`) or release (`false`) a Freeze block pad.
    FreezeTrigger { block: BlockId, pressed: bool },
    /// Paste a copied `openrig_fx::chain::ChainBlock` JSON payload onto `target_block`.
    PasteBlock { target_block: BlockId, fx_block: serde_json::Value },

    // --- External assets ---
    LoadNam { block: BlockId, path: String },
    LoadIr { block: BlockId, path: String },
    LoadIr2 { block: BlockId, path: String },
    ClearAsset { block: BlockId, role: String },

    // --- Live performance & globals ---
    SetGlobal { param: ParamId, value: f32 },
    SetBypass(bool),
    SetTrails(bool),
    SetAutosave(bool),
    SetTuner(bool),
    SetTunerMute(bool),
    SetTestRiff(bool),
    /// Toggle per-preset NAM Auto-Level Match (updates loaded NAM block level(s) live).
    SetAutoLevelNam(bool),
    /// Toggle hardware Master Volume mode (`true` = Follow Knob, `false` = Per-Preset).
    SetVolFollowKnob(bool),
    /// One-click FOH Left (Cab) / Stage Amp Right (No Cab) parallel split preset.
    ApplyFohAmpSplit,
    /// Clear split preset back to standard Stereo Wet.
    SetOutputStereoWet,
    SetFootswitchMode(u8),
    SetFootswitchAbSlots { slot_a: u16, slot_b: u16 },
    SetFootswitchHoldAction(u8),
    SetCycleConfig {
        count: u8,
        led_mode: u8,
        bank_colors: [u8; 4],
        slots: Vec<u16>,
    },
    SetPedalboardFocus(BlockId),
    SetHardwareKnobMode(u8),
    SetHardwareKnob {
        layer: u8,
        knob: u8,
        target: Option<(u8, u8)>,
    },
    OnDeviceMidiSync,
    OnDeviceMidiDelete(usize),
    OnDeviceMidiClearAll,
    OnDeviceMidiQuickSetup {
        id: String,
        channel: u8,
    },
    AnswerPrompt {
        prompt_id: String,
        choice_id: String,
    },
    DiLooper(DiLooperCmd),
    SetTempoBpm(f32),
    TapTempo,
    Looper(LooperCmd),
    /// Subscribe (`Some(block)`) or unsubscribe (`None`) from live EQ FFT frames.
    SubscribeSpectrum(Option<BlockId>),

    // --- Audio I/O & hardware settings ---
    SetOutputRouting(OutputRoutingState),
    SetUsbAudioHighSpeed24Bit(bool),
    SetPcMirrorConfig(PcMirrorConfig),
    RefreshPcMirrorDevices,
    AudioEngine(AudioCmd),

    // --- Maintenance / Firmware backup file operations ---
    /// Load and verify an external firmware backup file from disk into the driver's backups store.
    ImportMaintenanceBackup(String),
    /// Copy the active verified firmware backup (and sidecars) to a user-chosen path.
    ExportMaintenanceBackup(String),

    /// Escape hatch for optional driver-specific UI crates only; never emitted by generic core UI.
    Raw(Vec<u8>),
}

/// Hint describing which part of [`crate::RigState`] changed, so the UI can avoid redundant work.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum StateDelta {
    Full,
    Presets,
    Chain,
    Block(BlockId),
    Globals,
    Io,
}

/// Asynchronous event pushed by a session's I/O thread and drained via [`crate::Session::poll`].
#[derive(Debug, Clone, PartialEq)]
pub enum DeviceEvent {
    ConnectionChanged(ConnectionState),
    StateChanged(StateDelta),
    CapabilitiesChanged,
    Meters(MeterFrame),
    Tuner(TunerReading),
    Spectrum(SpectrumFrame),
    Notice(String),
    Error(String),
    JobProgress(JobProgress),
    JobFinished { job_id: String, outcome: JobOutcome },
}
