//! Unsaved preset edits kept across restarts (v1.5.14).
//!
//! An edit is unsaved until Save, and the pedal keeps playing it after the app closes. Without a
//! record of it, the app reopened would take what the pedal plays for the saved preset. This file
//! holds every preset with unsaved edits as a whole preset next to the bank
//! (`tonex_drafts.json`); the bank itself only ever holds saved presets.
//!
//! The app hands over the drafts it has now; `openrig_core::store::FileKeeper` writes them only
//! when they changed, on one background writer, and removes the file when there are none.

use std::path::PathBuf;

use openrig_core::store::FileKeeper;
use serde::{Deserialize, Serialize};

use crate::tonex::TonexPreset;

/// The unsaved presets of one setlist.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SetlistDrafts {
    /// Index into the bank's setlists.
    pub setlist: usize,
    pub slots: Vec<SlotDraft>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SlotDraft {
    pub slot: u8,
    /// The preset as it plays with its unsaved edits.
    pub preset: TonexPreset,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct DraftFile {
    #[serde(default)]
    pub version: u32,
    #[serde(default)]
    pub setlists: Vec<SetlistDrafts>,
}

impl DraftFile {
    pub fn is_empty(&self) -> bool {
        self.setlists.iter().all(|s| s.slots.is_empty())
    }

    /// The file's bytes; none when there's nothing unsaved (the file goes).
    fn bytes(&self) -> Vec<u8> {
        if self.is_empty() {
            return Vec::new();
        }
        serde_json::to_vec_pretty(self).unwrap_or_default()
    }
}

pub struct DraftStore(FileKeeper);

impl DraftStore {
    /// Reads the drafts kept at `path`; a missing or unreadable file is no drafts.
    pub fn open(path: PathBuf) -> (Self, DraftFile) {
        let (keeper, bytes) = FileKeeper::open(path);
        let file = serde_json::from_slice(&bytes).unwrap_or_default();
        (DraftStore(keeper), file)
    }

    /// Writes `file` in the background if it changed.
    pub fn store(&mut self, file: &DraftFile) {
        self.0.keep(file.bytes());
    }

    /// Writes `file` now (closing).
    pub fn store_now(&mut self, file: &DraftFile) {
        self.0.keep_now(file.bytes());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn file_with(slot: u8, name: &str) -> DraftFile {
        let preset = TonexPreset { name: name.into(), ..TonexPreset::default() };
        DraftFile { version: 1, setlists: vec![SetlistDrafts { setlist: 0, slots: vec![SlotDraft { slot, preset }] }] }
    }

    #[test]
    fn drafts_are_kept_and_none_left_removes_the_file() {
        let dir = std::env::temp_dir().join(format!("openrig-drafts-{}", std::process::id()));
        let _ = std::fs::create_dir_all(&dir);
        let path = dir.join("tonex_drafts.json");
        let _ = std::fs::remove_file(&path);

        let (mut store, loaded) = DraftStore::open(path.clone());
        assert!(loaded.is_empty());
        for i in 0..20u8 {
            store.store(&file_with(i % 16, &format!("edit {i}")));
        }
        store.store_now(&file_with(1, "Dirty (unsaved)"));
        let kept = || DraftStore::open(path.clone()).1;
        let newest = || kept().setlists.first().is_some_and(|s| s.slots[0].preset.name == "Dirty (unsaved)");
        crate::eventually("the newest drafts are on disk", newest);
        let back = kept();
        assert_eq!(back.setlists[0].slots[0].slot, 1);
        assert_eq!(back.setlists[0].slots[0].preset.name, "Dirty (unsaved)");

        store.store_now(&DraftFile::default());
        crate::eventually("no drafts, no file", || !path.exists());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
