//! "Import Full Backup…": a backup takes the place of everything in the app, so it says first what
//! goes, and keeps a copy of what is here now before it touches anything.

use super::*;
use crate::tonex_bundle::BundlePayload;

/// A backup that has been read and waits for Replace / Cancel.
pub struct RestorePrompt {
    backup: BundlePayload,
    /// NAM / IR files it brought along.
    files: usize,
    /// "backup-2026-12-23.txbackup"
    pub file_name: String,
    pub brings: Holds,
    pub replaces: Holds,
}

/// How much a set of setlists holds.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Holds {
    pub setlists: usize,
    pub presets: usize,
}

impl Holds {
    fn of(setlists: &[TonexSetlist]) -> Self {
        let filled = |s: &TonexSetlist| s.slots.iter().filter(|p| preset_holds_something(p)).count();
        Self { setlists: setlists.len(), presets: setlists.iter().map(filled).sum() }
    }
}

impl std::fmt::Display for Holds {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let s = |n: usize| if n == 1 { "" } else { "s" };
        write!(f, "{} setlist{} with {} preset{}", self.setlists, s(self.setlists), self.presets, s(self.presets))
    }
}

impl TonexManager {
    /// Reads the backup and asks. An app with nothing in it is filled at once.
    pub(super) fn ask_restore_backup(&mut self, path: &Path) {
        let (backup, files) = match crate::tonex_bundle::import_bundle(path) {
            Ok(read) => read,
            Err(e) => return self.error = Some(format!("Import backup failed: {e:#}")),
        };
        let BundlePayload::FullBackup { setlists, .. } = &backup else {
            return self.error = Some("That file is not a Full Backup bundle.".into());
        };
        if setlists.is_empty() {
            return self.error = Some("Backup contains no setlists".into());
        }
        let replaces = Holds::of(&self.setlists);
        self.restore_prompt = Some(RestorePrompt {
            brings: Holds::of(setlists),
            replaces,
            file_name: path.file_name().unwrap_or_default().to_string_lossy().into_owned(),
            backup,
            files,
        });
        if replaces.presets == 0 {
            self.restore_backup();
        }
    }

    /// Presets with edits that aren't saved: those are gone after a restore. Edits go on while the
    /// question is open (the pedal's knobs), so this is counted as it is now.
    pub fn unsaved_preset_count(&self) -> usize {
        let drafts = |d: &[Option<SavedSnapshot>]| d.iter().flatten().count();
        let playing = self.is_dirty() && self.unsaved_drafts.get(self.active_slot as usize).is_none_or(Option::is_none);
        drafts(&self.unsaved_drafts) + self.setlist_drafts.values().map(|d| drafts(d)).sum::<usize>() + usize::from(playing)
    }

    /// The answer was Replace. Without a copy of what is here now, nothing is replaced.
    pub(super) fn restore_backup(&mut self) {
        let Some(RestorePrompt { backup, files, .. }) = self.restore_prompt.take() else { return };
        if let Err(e) = self.back_up_now("pre-backup-import") {
            self.error = Some(format!("Nothing was replaced: a copy of what you have now couldn't be made first ({e})"));
            return;
        }
        self.take_over(backup);
        self.save_bank();
        self.error = None;
        let holds = Holds::of(&self.setlists);
        self.status = Some(format!("Restored {holds} ({files} NAM/IR file(s) unpacked). \"Push to Pedal\" puts a setlist on the pedal"));
    }

    fn take_over(&mut self, backup: BundlePayload) {
        let BundlePayload::FullBackup {
            mut setlists,
            active_setlist,
            fx_favorites,
            vol_follow_knob,
            hp_boost_cc,
            input_trim_cc,
            stomp_mode,
            ab_slot_a,
            ab_slot_b,
            ext_count,
            ext_led_mode,
            ext_bank_colors,
            ext_slots,
            trails_enabled,
            tuner_hold_enabled,
            tuner_mute,
            auto_level_nam,
            stomp_hold_action,
            stomp_lock_mask,
            global_knobs,
        } = backup
        else {
            return;
        };
        for sl in &mut setlists {
            let slots = sl.slots.len().clamp(LEGACY_NUM_SLOTS, MAX_NUM_SLOTS);
            sl.slots.resize_with(slots, TonexPreset::default);
        }
        self.setlists = setlists;
        self.waits_for_fw = None; // a pull confirmed for one of the setlists that are gone
        self.active_setlist = active_setlist.min(self.setlists.len() - 1);
        self.fit_active_setlist_to_pedal();
        self.active_slot = 0;
        self.selected_slot = 0;
        self.follow_bank_for_slot(0);
        self.pedal_setlist = if self.is_connected() {
            PedalSetlist::Replaced
        } else {
            PedalSetlist::Unknown
        };
        self.unsaved_drafts = vec![None; MAX_NUM_SLOTS];
        self.setlist_drafts.clear(); // they belong to the setlists that are gone
        self.undo = (0..MAX_NUM_SLOTS).map(|_| UndoHistory::default()).collect();
        self.undo_setlist = self.active_setlist;
        self.clear_pending_slot_sends();
        self.scene_rx_parts.clear();
        self.draft_replayed_slot = None;
        self.pending_jump_scene = None;
        self.scenes_hydrated_slot = None;
        let base = self.preset_snapshot(0);
        self.set_from_snapshot(&base);
        self.baseline = Some(base);
        for fav in fx_favorites {
            self.fx_favorites.add(fav.block, fav.name, fav.model, fav.p, fav.extras);
        }
        let last_slot = (MAX_NUM_SLOTS - 1) as u8;
        self.vol_follow_knob = vol_follow_knob;
        self.hp_boost_cc = hp_boost_cc.min(127);
        self.input_trim_cc = input_trim_cc.min(127);
        self.stomp_mode = stomp_mode.min(4);
        self.ab_slot_a = ab_slot_a.min(last_slot);
        self.ab_slot_b = ab_slot_b.min(last_slot);
        self.ext_count = ext_count.clamp(2, NUM_SLOTS as u8);
        self.ext_led_mode = ext_led_mode.min(tonex::EXT_LED_MODE_MAX);
        self.ext_bank_colors = ext_bank_colors;
        self.ext_slots = ext_slots;
        self.trails_enabled = trails_enabled;
        self.tuner_hold_enabled = tuner_hold_enabled;
        self.tuner_mute = tuner_mute;
        self.auto_level_nam = auto_level_nam;
        self.stomp_hold_action = stomp_hold_action.min(2);
        self.stomp_lock_mask = stomp_lock_mask;
        self.global_knobs = global_knobs;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn with_presets(names: &[&str]) -> TonexManager {
        let mut m = TonexManager::new(egui::Context::default());
        m.setlists.truncate(1);
        m.active_setlist = 0;
        m.setlists[0].slots = vec![TonexPreset::default(); LEGACY_NUM_SLOTS];
        for (slot, name) in names.iter().enumerate() {
            m.setlists[0].slots[slot].name = name.to_string();
        }
        m
    }

    fn backup_file(tag: &str, m: &TonexManager) -> PathBuf {
        let path = std::env::temp_dir().join(format!("openrig-restore-{tag}-{}.txbackup", std::process::id()));
        crate::tonex_bundle::export_full_backup(&path, m.build_full_backup_payload(false)).unwrap();
        path
    }

    #[test]
    fn it_says_what_goes_and_replaces_only_after_yes() {
        let file = backup_file("asks", &with_presets(&["Old Clean", "Old Lead", "Old Solo"]));
        let mut m = with_presets(&["Mine", "Mine too"]);
        let draft = m.preset_snapshot(1);
        m.unsaved_drafts[1] = Some(draft.clone());
        m.setlist_drafts.insert(4, vec![Some(draft)]);

        m.apply(TonexIntent::FilePicked(PickedFile::ImportFullBackup(file.clone())));
        let asked = m.restore_prompt.as_ref().expect("asks first");
        assert_eq!(asked.brings, Holds { setlists: 1, presets: 3 });
        assert_eq!(asked.replaces.to_string(), "1 setlist with 2 presets");
        assert_eq!(m.unsaved_preset_count(), 2);
        m.baseline = Some(m.preset_snapshot(0));
        m.fx[FX_COMP].p[1] ^= 0x20; // a knob turned on the pedal while it asks
        assert_eq!((m.unsaved_preset_count(), m.restore_prompt.is_some()), (3, true));
        assert_eq!(m.setlists[0].slots[0].name, "Mine", "nothing replaced yet");

        m.apply(TonexIntent::CancelRestoreBackup);
        assert!(m.restore_prompt.is_none());
        assert_eq!(m.setlists[0].slots[0].name, "Mine");

        m.apply(TonexIntent::FilePicked(PickedFile::ImportFullBackup(file.clone())));
        m.apply(TonexIntent::RestoreBackup);
        assert_eq!(m.setlists[0].slots[2].name, "Old Solo");
        assert!(m.unsaved_drafts.iter().all(Option::is_none) && m.setlist_drafts.is_empty(), "no old edits in the new setlists");
        let _ = std::fs::remove_file(file);
    }

    #[test]
    fn an_empty_app_is_filled_without_a_question() {
        let file = backup_file("empty", &with_presets(&["Old Clean"]));
        let mut m = with_presets(&[]);
        m.apply(TonexIntent::FilePicked(PickedFile::ImportFullBackup(file.clone())));
        assert!(m.restore_prompt.is_none());
        assert_eq!(m.setlists[0].slots[0].name, "Old Clean");
        let _ = std::fs::remove_file(file);
    }

    #[test]
    fn restored_backup_active_setlist_expands_on_150_slot_pedal() {
        let mut src = with_presets(&["Old Clean"]);
        src.setlists[0].slots[0].gain = 42;
        let payload = src.build_full_backup_payload(false);
        let mut m = with_presets(&[]);
        m.demo_connected = true;
        m.fw_ver = Some(pod_midi::tonex_proto::SLOTS_150_FW);
        m.synced_after_connect = true;
        m.ensure_active_setlist_len(MAX_NUM_SLOTS);
        m.active_slot = 105;
        m.selected_slot = 105;
        m.preset_bank = 7;
        m.take_over(payload);
        assert_eq!(m.presets().len(), MAX_NUM_SLOTS);
        assert_eq!((m.active_slot, m.selected_slot, m.preset_bank), (0, 0, 0));
        assert_eq!(m.presets()[0].name, "Old Clean");
        assert!(m.presets()[16].name.is_empty());
        assert!(!m.is_dirty());
        assert_eq!(m.gain, 42);

        // Subsequent periodic telemetry from the still-connected pedal (same slot with different
        // gain, or a different slot 40) must NOT clobber the restored browse view or dirty it.
        for (slot, gain) in [(0u8, 111u8), (40u8, 99u8)] {
            m.apply_telemetry(tonex::TonexTelemetry {
                fw_major: 1,
                fw_minor: 4,
                fw_patch: 44,
                num_slots: 16,
                active_slot: slot,
                cpu_pct: 20,
                valid_mask: 0xFFFF,
                gain,
                bass: 64,
                mid: 64,
                treble: 64,
                volume: 64,
                bypass: false,
                route_mode: 0,
                color_idx: 0,
                booted_from_flash: Some(true),
                board: tonex::Board::ToneXPedal,
                board_build: 0,
                board_variant: 0,
                chip_uid: None,
                temp_c: None,
            });
            assert_eq!((m.active_slot, m.selected_slot, m.preset_bank), (0, 0, 0), "slot {slot} telemetry stays in browse mode");
            assert_eq!(m.gain, 42, "restored slot 0 gain untouched by pedal telemetry");
            assert!(!m.is_dirty(), "restored backup stays clean before Push to Pedal");
        }
    }
}
