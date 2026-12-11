//! Unified OpenRig preferences (`last_claim_key`) and one-time non-destructive legacy data import.
//!
//! Keeps `openrig-core` 100% hardware-agnostic: the unified launcher supplies the list of
//! [`LegacyDriverSource`] folders to inspect on first run.

use std::path::Path;

use serde::{Deserialize, Serialize};

use crate::store;

const PREFS_FILE: &str = "unified_prefs.json";

/// Persisted user preferences for the unified OpenRig shell.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct UnifiedPrefs {
    /// Claim key of the last physical device opened, preselected in the Device Picker.
    pub last_claim_key: Option<String>,
}

impl UnifiedPrefs {
    pub fn load(data_dir: &Path) -> Self {
        let path = data_dir.join(PREFS_FILE);
        store::read_text(&path)
            .and_then(|s| serde_json::from_str(&s).ok())
            .unwrap_or_default()
    }

    pub fn save(&self, data_dir: &Path) {
        let path = data_dir.join(PREFS_FILE);
        if let Ok(json) = serde_json::to_string_pretty(self) {
            let _ = store::write_atomic(&path, json.as_bytes());
        }
    }
}

/// Description of a legacy branded OpenRig data directory that can be imported once into
/// `<unified_data_dir>/drivers/<driver_id>/` without modifying or deleting the original folder.
#[derive(Debug, Clone)]
pub struct LegacyDriverSource {
    pub driver_id: String,
    /// Candidate legacy directory names under `%APPDATA%` / `$XDG_DATA_HOME` (e.g. `"openrig/tonex-one"`).
    pub legacy_dir_names: Vec<String>,
    pub files: Vec<String>,
    pub dirs: Vec<String>,
    pub rewrite_json_paths: Vec<String>,
}

/// Inspect each configured legacy driver data folder and copy any missing user data once into
/// `<unified_root>/drivers/<driver_id>/`. Returns the driver IDs for which data was imported.
pub fn import_legacy_drivers(unified_root: &Path, sources: &[LegacyDriverSource]) -> Vec<String> {
    let mut imported = Vec::new();
    for src in sources {
        let dst = unified_root.join("drivers").join(&src.driver_id);
        let files_ref: Vec<&str> = src.files.iter().map(String::as_str).collect();
        let dirs_ref: Vec<&str> = src.dirs.iter().map(String::as_str).collect();
        let rewrite_ref: Vec<&str> = src.rewrite_json_paths.iter().map(String::as_str).collect();

        for legacy_name in &src.legacy_dir_names {
            let legacy_dir = store::data_dir_for(legacy_name);
            if !legacy_dir.is_dir() {
                continue;
            }
            if let Ok(true) =
                store::migrate_legacy_dir(&legacy_dir, &dst, &files_ref, &dirs_ref, &rewrite_ref)
            {
                imported.push(src.driver_id.clone());
                break;
            }
        }
    }
    imported
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unified_prefs_round_trips() {
        let tmp = std::env::temp_dir().join("openrig_test_unified_prefs");
        let _ = std::fs::remove_dir_all(&tmp);
        let prefs = UnifiedPrefs {
            last_claim_key: Some("demo-pedal:SN42".into()),
        };
        prefs.save(&tmp);
        let loaded = UnifiedPrefs::load(&tmp);
        assert_eq!(loaded, prefs);
        let _ = std::fs::remove_dir_all(&tmp);
    }
}
