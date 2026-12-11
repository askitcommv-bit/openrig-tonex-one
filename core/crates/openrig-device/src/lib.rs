//! Hardware-agnostic device driver contract for OpenRig.
//!
//! `openrig-device` has **no UI dependencies (`egui`)** and **no OS USB/MIDI/audio calls**.
//! Every hardware driver — and the built-in Standalone fallback driver — implements [`Driver`]
//! and [`Session`] against this crate only, so drivers can be unit-tested headless, checked in CI
//! without physical pedals, and reused across desktop, mobile, or CLI frontends.
//!
//! ## Key rules
//! - **Hide unavailable features:** [`Capabilities`] is binary (`bool` / `Option<T>`). Anything
//!   `false` or `None` is completely hidden by the UI. Capabilities are queried from the live
//!   [`Session`], so older firmware automatically hides features it cannot run.
//! - **UI thread never blocks:** [`Driver::probe`] and [`Driver::connect`] run on a background
//!   worker thread; [`Session::send`] and [`Session::poll`] never block; [`Session::close`] joins
//!   within [`SHUTDOWN_BUDGET`] (400 ms) and detaches slow port drops.
//! - **Standalone fallback:** Exactly one driver marks [`DriverInfo::is_fallback`] = `true`. When
//!   no physical device is connected or selected, [`resolve_startup`] opens the fallback driver.

pub mod caps;
pub mod cmd;
pub mod driver;
pub mod maintenance;
pub mod preset;
pub mod registry;
pub mod state;
pub mod testkit;

use std::time::Duration;

/// Hard upper bound for [`Session::close`] (AGENTS rule 5: a stalled USB driver must never freeze
/// the application window).
pub const SHUTDOWN_BUDGET: Duration = Duration::from_millis(400);

pub use caps::{
    AssetCaps, AudioIoCaps, Capabilities, ChainCaps, ChainTopology, ControlCaps, LiveCaps,
    LooperCaps, OnDeviceMidiCaps, PresetCaps, PresetSlots,
};
pub use cmd::{AudioCmd, DeviceCommand, DeviceEvent, DiLooperCmd, LooperCmd, StateDelta};
pub use driver::{Candidate, Driver, DriverInfo, PortSnapshot, Session, UsbDeviceInfo, WakeFn};
pub use maintenance::{
    DangerLevel, JobOutcome, JobProgress, Maintenance, MaintenanceJob, MaintenanceWizard,
    WizardBtnStyle, WizardButton, WizardCardTone, WizardConfirm, WizardFileStrip, WizardStep,
    WizardTone,
};
pub use preset::{LossSeverity, PresetBlob, RigSnapshot, Translation, TranslationLoss};
pub use registry::{
    ClaimStatus, DeviceEntry, DriverRegistry, HotplugEvent, StartupDecision, SwitchTarget,
};
pub use state::{
    AbSlot, AssetRef, AudioEngineState, BlockId, BlockState, ChainState, ConnectionState,
    CpuBlockCost, CpuBudget, DevicePrompt, DevicePromptChoice, DiLooperMode, DiLooperOsVolume,
    DiLooperState, FootswitchState, HardwareKnobOption, HardwareKnobSlot, HardwareKnobTarget,
    HardwareKnobsState, IoState, Lane, LooperState, LooperTrackState, MeterFrame, ModelRef,
    OnDeviceMidiQuickSetup, OnDeviceMidiRow, OnDeviceMidiState, OutputRouteMode,
    OutputRoutingState, Param, ParamCurve, ParamId, ParamSpec, ParamUnit, PcAudioEndpoint,
    PcMirrorConfig, PcMirrorState, PcMirrorTelemetry, PresetSlot, PresetTable, RigState,
    SavedDiRiffEntry, SetlistSummary, SpectrumFrame, SplitState, TempoDiv, TunerReading,
    UsbAudioFormat, SPECTRUM_BANDS,
};
