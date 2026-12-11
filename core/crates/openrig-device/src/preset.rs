//! Portable preset blobs and cross-device translation through [`RigSnapshot`].
//!
//! OpenRig keeps one shared library on disk:
//! - Opening a preset on the driver that created it uses its lossless [`PresetBlob`].
//! - Opening a preset from another driver translates its [`RigSnapshot`] via
//!   [`crate::Session::import_snapshot`], returning a [`Translation`] with an explicit list of
//!   anything clamped, approximated, or dropped so nothing is lost silently.

use serde::{Deserialize, Serialize};

use crate::state::{ChainState, Param, RigState};

/// Opaque, versioned native preset bytes owned by a specific driver.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PresetBlob {
    /// Driver id that produced this blob (matches [`crate::DriverInfo::id`]).
    pub driver_id: String,
    /// Driver-defined format identifier (e.g. `"openrig-chain"`, `"tonex-slot"`, `"pod-hd-bundle"`).
    pub format: String,
    pub version: u32,
    pub bytes: Vec<u8>,
}

/// Device-neutral snapshot of a single preset, stored next to the native [`PresetBlob`] so any
/// driver can preview, translate, and play it.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct RigSnapshot {
    pub source_driver: String,
    pub name: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub notes: String,
    pub chain: ChainState,
    pub globals: Vec<Param>,
}

impl RigSnapshot {
    /// Capture a snapshot from the active preset of a [`RigState`].
    pub fn from_rig_state(source_driver: impl Into<String>, state: &RigState) -> Self {
        let (name, notes) = state
            .presets
            .active_slot()
            .map(|s| (s.name.clone(), s.notes.clone()))
            .unwrap_or_default();
        Self {
            source_driver: source_driver.into(),
            name,
            notes,
            chain: state.chain.clone(),
            globals: state.globals.clone(),
        }
    }
}

/// How much a translation step altered the original sound.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum LossSeverity {
    /// Minor adjustment (e.g. parameter range clamped slightly).
    Minor,
    /// Substituted a similar model or simplified routing.
    Approximated,
    /// Block or feature had to be dropped because the target device lacks it.
    Dropped,
}

/// One human-readable item in a preset translation report.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TranslationLoss {
    pub severity: LossSeverity,
    pub subject: String,
    pub detail: String,
}

/// Result of adapting a [`RigSnapshot`] to a target device.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Translation {
    pub chain: ChainState,
    pub globals: Vec<Param>,
    pub losses: Vec<TranslationLoss>,
}

impl Translation {
    /// Exact, lossless translation with no items in the loss report.
    pub fn exact(chain: ChainState, globals: Vec<Param>) -> Self {
        Self { chain, globals, losses: Vec::new() }
    }

    pub fn is_exact(&self) -> bool {
        self.losses.is_empty()
    }
}
