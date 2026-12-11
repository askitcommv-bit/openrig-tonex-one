//! Device maintenance jobs (firmware update, RAM boot, flash backup/restore, capture upload).
//!
//! Devices keep their own flashing/transfer protocol logic; `openrig-core` draws the shared
//! confirmation dialog, progress bar (with KB done), "do not unplug" warning, and error banner.

use anyhow::Result;
use serde::{Deserialize, Serialize};

/// Risk level of a maintenance job, used by the UI to choose confirmation styling.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum DangerLevel {
    /// Safe read-only or RAM-only operation (no persistent flash writes).
    Safe,
    /// Writes settings or non-boot storage; reversible.
    Caution,
    /// Writes firmware or flash sectors; requires explicit confirmation and "do not unplug" notice.
    Critical,
}

/// One advertised maintenance action for a device.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MaintenanceJob {
    pub id: String,
    pub label: String,
    pub description: String,
    pub danger: DangerLevel,
    pub needs_confirm: bool,
    /// Warning shown while the job is running (e.g. `"Do not unplug the pedal while flashing"`).
    pub running_warning: Option<String>,
}

/// Live progress reported during a maintenance job.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct JobProgress {
    pub job_id: String,
    pub stage: String,
    /// 0.0 ..= 1.0 when determinate, `None` for indeterminate steps.
    pub fraction: Option<f32>,
    /// Optional byte progress so slow transfers visibly count up (e.g. KB done / total KB).
    pub bytes_done: Option<u64>,
    pub bytes_total: Option<u64>,
    pub detail: Option<String>,
}

/// Terminal result of a maintenance job.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum JobOutcome {
    Succeeded {
        message: String,
        /// Optional path to a saved output file (e.g. stock firmware backup) for "Show in folder".
        saved_file: Option<String>,
    },
    Cancelled,
    Failed {
        message: String,
    },
}

/// Driver-implemented maintenance runner attached to a [`crate::Session`].
pub trait Maintenance: Send {
    /// Jobs currently available on this device. An empty slice hides the Maintenance UI.
    fn jobs(&self) -> Vec<MaintenanceJob>;

    /// Start a job by id on a background worker thread. Must never block.
    fn start(&mut self, job_id: &str) -> Result<()>;

    /// Request cancellation of the active job, if supported.
    fn cancel(&mut self) -> Result<()> {
        Ok(())
    }

    /// True if a job is currently running.
    fn is_running(&self) -> bool;
}

/// Semantic accent tone for guided firmware / maintenance wizard banners, pills, and callouts.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum WizardTone {
    #[default]
    Muted,
    Ok,
    Cyan,
    Warn,
    Err,
}

/// Visual state of a numbered step card in a guided firmware wizard.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum WizardCardTone {
    Done,
    ActiveCyan,
    ActiveWarn,
    #[default]
    Locked,
}

/// Visual style of a step action button.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum WizardBtnStyle {
    PrimaryCyan,
    PrimaryWarn,
    #[default]
    Secondary,
    WarmCaution,
}

/// Explicit risk-acceptance clickwrap dialog shown before running a destructive flash job.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WizardConfirm {
    pub title: String,
    pub summary: String,
    pub warning_heading: String,
    pub warning_body: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub license_note: Option<String>,
    pub checkbox_label: String,
    pub confirm_label: String,
    pub confirm_style: WizardBtnStyle,
}

/// One action button inside a wizard step card.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WizardButton {
    /// Maintenance job ID passed to `Maintenance::start(&job_id)`.
    pub job_id: String,
    pub label: String,
    pub enabled: bool,
    pub style: WizardBtnStyle,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub disabled_hint: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hover_hint: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub confirm: Option<WizardConfirm>,
}

/// Compact file status strip inside a backup step (verified filename + `Load...` / `Save Copy...`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WizardFileStrip {
    pub verified: bool,
    pub label: String,
    pub monospace: bool,
    pub tone: WizardTone,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hover_tip: Option<String>,
    /// Local path revealed in the OS file manager when the user clicks the filename.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reveal_path: Option<String>,
    /// Label for an optional "Load..." button that opens a file picker -> `ImportMaintenanceBackup`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub import_label: Option<String>,
    /// Label for an optional "Save Copy..." button that opens a save picker -> `ExportMaintenanceBackup`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub export_label: Option<String>,
    /// Default filename suggested when exporting a copy (e.g. `"stock_backup.bin"`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub export_suggested_name: Option<String>,
}

/// One numbered card in a guided firmware / maintenance wizard (`1 -> 2 -> 3`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WizardStep {
    pub number: String,
    pub title: String,
    pub description: String,
    pub badge: String,
    pub badge_tone: WizardTone,
    pub tone: WizardCardTone,
    /// When `true`, the downward connector arrow below this step is highlighted green.
    pub connector_done: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub file_strip: Option<WizardFileStrip>,
    /// Primary button row (1 full-width button, or 2 equal-width buttons side by side).
    #[serde(default)]
    pub buttons: Vec<WizardButton>,
    /// Optional secondary full-width button below the primary row (e.g. "Back to installed firmware").
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub extra_button: Option<WizardButton>,
    /// Optional inline callout banner inside the card (status/error/notice).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub callout: Option<(WizardTone, String)>,
    /// Maintenance job IDs whose live progress bar renders inline inside this card.
    #[serde(default)]
    pub progress_job_ids: Vec<String>,
}

/// Complete, hardware-agnostic guided Firmware / Maintenance wizard snapshot owned by `RigState`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct MaintenanceWizard {
    pub window_title: String,
    pub status_tone: WizardTone,
    pub status_headline: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub status_subline: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub status_pill: Option<(String, WizardTone)>,
    #[serde(default)]
    pub steps: Vec<WizardStep>,
    pub footer_note: String,
}
