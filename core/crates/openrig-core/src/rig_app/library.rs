//! Portable cross-device preset library stored under `<data_dir>/shared_library/`.
//!
//! Every entry stores both a device-neutral [`RigSnapshot`] (so any OpenRig driver can preview,
//! translate, and play it with an explicit loss report) and the originating driver's lossless
//! [`PresetBlob`] (so reopening it on the same hardware is bit-exact).

use std::path::{Path, PathBuf};

use openrig_device::{PresetBlob, RigSnapshot};
use serde::{Deserialize, Serialize};

use crate::store;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SharedPresetEntry {
    pub id: String,
    pub snapshot: RigSnapshot,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub native_blob: Option<PresetBlob>,
}

/// On-disk shared preset library browsable from any OpenRig driver.
pub struct SharedLibrary {
    dir: PathBuf,
    entries: Vec<SharedPresetEntry>,
}

impl SharedLibrary {
    pub fn open(data_dir: &Path) -> Self {
        let dir = data_dir.join("shared_library");
        let mut lib = Self {
            dir,
            entries: Vec::new(),
        };
        lib.reload();
        lib
    }

    pub fn entries(&self) -> &[SharedPresetEntry] {
        &self.entries
    }

    pub fn reload(&mut self) {
        self.entries.clear();
        let Ok(rd) = std::fs::read_dir(&self.dir) else {
            return;
        };
        for ent in rd.flatten() {
            let p = ent.path();
            if p.extension().is_some_and(|e| e == "json") {
                if let Some(txt) = store::read_text(&p) {
                    if let Ok(item) = serde_json::from_str::<SharedPresetEntry>(&txt) {
                        self.entries.push(item);
                    }
                }
            }
        }
        self.entries
            .sort_by(|a, b| a.snapshot.name.to_lowercase().cmp(&b.snapshot.name.to_lowercase()));
    }

    pub fn save_entry(
        &mut self,
        snapshot: RigSnapshot,
        native_blob: Option<PresetBlob>,
    ) -> anyhow::Result<SharedPresetEntry> {
        std::fs::create_dir_all(&self.dir)?;
        let safe_name = store::safe_file_name(&snapshot.name);
        let safe_drv = store::safe_file_name(&snapshot.source_driver);
        let id = format!("{safe_drv}_{safe_name}");
        let entry = SharedPresetEntry {
            id: id.clone(),
            snapshot,
            native_blob,
        };
        let path = self.dir.join(format!("{id}.json"));
        let json = serde_json::to_string_pretty(&entry)?;
        store::write_atomic(&path, json.as_bytes())?;
        self.reload();
        Ok(entry)
    }

    pub fn delete_entry(&mut self, id: &str) {
        let path = self.dir.join(format!("{}.json", store::safe_file_name(id)));
        let _ = std::fs::remove_file(path);
        self.reload();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use openrig_device::ChainState;

    #[test]
    fn shared_library_saves_reloads_and_deletes() {
        let tmp = std::env::temp_dir().join("openrig_test_shared_lib");
        let _ = std::fs::remove_dir_all(&tmp);

        let mut lib = SharedLibrary::open(&tmp);
        assert!(lib.entries().is_empty());

        let snap = RigSnapshot {
            source_driver: "standalone".into(),
            name: "Clean Twin".into(),
            notes: "Bridge pickup".into(),
            chain: ChainState::default(),
            globals: Vec::new(),
        };
        let saved = lib.save_entry(snap, None).unwrap();
        assert_eq!(lib.entries().len(), 1);
        assert_eq!(lib.entries()[0].snapshot.name, "Clean Twin");

        lib.delete_entry(&saved.id);
        assert!(lib.entries().is_empty());
        let _ = std::fs::remove_dir_all(&tmp);
    }
}
