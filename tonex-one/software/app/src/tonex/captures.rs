//! Another NAM capture into the preset that's playing without the user picking a file: Reset, Undo,
//! A/B compare and unsaved edits played again. The capture and the level it needs (Input Cal,
//! Normalized / Calibrated output) are one thing: a capture heard at another one's level can be far
//! louder, so both change here, and nowhere else.

use super::*;

/// What a capture sent to the pedal is for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CaptureLoad {
    /// The user picked it: the block switches on, and takes the levels its file asks for.
    Picked,
    /// Kept in its slot with the preset's own settings; heard once the pedal is told to play them
    /// (the slot state that ends a push, or a switch to the preset).
    Stored,
    /// Into the preset that's playing, heard at once. The settings are the caller's to send after it:
    /// on the pedal, the load switches the block on.
    Played,
}

/// What [`TonexManager::change_captures`] did.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(super) struct CaptureChange {
    /// The pedal plays another capture now: it needs all the other settings again.
    pub loaded: bool,
    /// A capture couldn't be put back (its file is gone): the one that played stays, at its own level.
    pub kept: bool,
}

/// Added to the status when a capture had to stay.
pub(super) const CAPTURE_KEPT_NOTE: &str = "its NAM capture isn't a file on this computer, so the current one stays";

impl TonexManager {
    /// Changes the captures the pedal plays from those of `from` to those of `to`, each with its level.
    /// Goes before the rest of `to`. A capture that can't be loaded again stays, and `to` then holds it.
    /// The live copy (`set_from_snapshot`) is the caller's.
    pub(super) fn change_captures(&mut self, from: &SavedSnapshot, to: &mut SavedSnapshot) -> CaptureChange {
        let mut done = CaptureChange::default();
        let live = self.live_device().is_some();
        let mut cal = from.nam_cal;
        for unit in 0..2u8 {
            let u = unit as usize;
            if from.nam[u].path == to.nam[u].path {
                continue;
            }
            let there = to.nam[u].restorable(unit)
                && match to.nam[u].path.clone() {
                    Some(path) => !live || self.upload_file_unit_ex(self.active_slot, unit, &path, CaptureLoad::Played),
                    None => {
                        self.nam2_ready = false;
                        let slot = self.active_slot;
                        let there = self.pedal_lacks_slot(slot).is_none();
                        if let Some(dev) = self.live_device().filter(|_| there) {
                            let _ = dev.clear_nam2(slot);
                        }
                        true
                    }
                };
            if !there {
                to.nam[u] = from.nam[u].clone();
                to.nam_cal.units[u] = from.nam_cal.units[u];
                done.kept = true;
                continue;
            }
            cal.units[u] = to.nam_cal.units[u];
            if live && self.nam_cal_supported() {
                if let Some(dev) = self.device.as_mut() {
                    let _ = dev.set_nam_cal(0x7F, &cal);
                }
            }
            done.loaded |= live;
        }
        done
    }

    /// Plays `next` in place of `cur` on the preset that's playing, captures included; nothing is saved.
    /// Returns whether a capture had to stay.
    pub(super) fn play_snapshot(&mut self, cur: &SavedSnapshot, mut next: SavedSnapshot) -> bool {
        // A/B across two presets compares settings only.
        let kept = next.slot == self.active_slot && self.change_captures(cur, &mut next).kept;
        self.apply_snapshot_live(&next);
        kept
    }
}

#[cfg(test)]
mod tests {
    use super::undo_tests::{calibration_files, load};
    use super::*;

    const SLOT: u8 = 3;

    /// A preset saved with `saved` on a pedal that writes down what it's sent, `other` loaded over it.
    fn edited(saved: &str, other: &str) -> (TonexManager, recording_pedal::Sent) {
        let mut m = TonexManager::new(egui::Context::default());
        m.keep_bank_files = true;
        m.fw_ver = Some((1, 4, 15));
        (m.active_slot, m.selected_slot, m.draft_replayed_slot) = (SLOT, SLOT, Some(SLOT));
        load(&mut m, 0, saved);
        m.apply(TonexIntent::SaveSlot(SLOT));
        m.baseline = Some(m.preset_snapshot(SLOT));
        let (dev, sent) = recording_pedal::connect();
        m.device = Some(dev);
        m.apply(TonexIntent::ToggleAbCompare);
        load(&mut m, 0, other);
        assert!(m.is_dirty());
        assert_ne!(m.nam_cal, m.presets()[SLOT as usize].nam_cal, "the two captures need other levels");
        sent_since(&mut m, &sent);
        (m, sent)
    }

    /// What the pedal got since the last call.
    fn sent_since(m: &mut TonexManager, sent: &recording_pedal::Sent) -> Vec<Vec<u8>> {
        const SELECT_PRESET: u8 = 0x27;
        m.device.as_mut().unwrap().select_slot(100).unwrap(); // a mark: no test picks a preset
        crate::eventually("everything is sent", || !at(&sent.lock().unwrap(), SELECT_PRESET).is_empty());
        std::mem::take(&mut *sent.lock().unwrap())
    }

    const COMMIT: u8 = 0x12;
    const NAM_CAL: u8 = 0x59;
    const FX_ENABLE: u8 = 0x31;

    fn at(msgs: &[Vec<u8>], cmd: u8) -> Vec<usize> {
        (0..msgs.len()).filter(|&i| msgs[i].len() > 5 && msgs[i][..5] == [0xF0, 0x7D, 0x4E, 0x32, cmd]).collect()
    }

    /// One capture went out for the pedal to play now, `cal` right behind it, the settings after.
    fn assert_plays_with(msgs: &[Vec<u8>], cal: &TonexNamCalCfg, what: &str) {
        let commit = at(msgs, COMMIT);
        assert_eq!(commit.len(), 1, "{what}: one capture");
        assert_eq!(msgs[commit[0]][5], SLOT, "{what}: played at once, not kept for later (0x40)");
        let cals = at(msgs, NAM_CAL);
        assert!(!cals.is_empty() && cals[0] > commit[0], "{what}: no level before its capture");
        assert_eq!(msgs[cals[0]][5], 0x7F, "{what}: the level of what plays");
        for i in &cals {
            assert_eq!(msgs[*i][6..msgs[*i].len() - 1], cal.to_wire(), "{what}: the capture's own level");
        }
        let settings = at(msgs, FX_ENABLE);
        assert!(settings.first().is_some_and(|&i| i > cals[0]), "{what}: the settings follow the capture and its level");
    }

    /// Reset sent the saved capture for later, and its level at once: the capture loaded over it played on,
    /// at the saved one's level (+7 dB on the preset it was found on). Undo, Redo and A/B did the same.
    #[test]
    fn a_capture_put_back_is_played_with_its_own_level() {
        let (dir, plain, calibrated) = calibration_files("captures-back");
        for (saved, other) in [(&plain, &calibrated), (&calibrated, &plain)] {
            let (mut m, sent) = edited(saved, other);
            let (loaded_cal, saved_cal) = (m.nam_cal, m.presets()[SLOT as usize].nam_cal);

            m.apply(TonexIntent::Undo);
            assert_plays_with(&sent_since(&mut m, &sent), &saved_cal, "Undo");
            m.apply(TonexIntent::Redo);
            assert_plays_with(&sent_since(&mut m, &sent), &loaded_cal, "Redo");
            m.apply(TonexIntent::ToggleAbCompare);
            assert_plays_with(&sent_since(&mut m, &sent), &saved_cal, "A/B to the other side");
            m.apply(TonexIntent::ToggleAbCompare);
            assert_plays_with(&sent_since(&mut m, &sent), &loaded_cal, "A/B back");
            m.apply(TonexIntent::RevertSlot(SLOT));
            assert_plays_with(&sent_since(&mut m, &sent), &saved_cal, "Reset");
            assert_eq!(m.live_nam[0].path.as_ref(), Some(saved));
            assert_eq!(m.nam_cal, saved_cal);
            assert!(!m.is_dirty());
        }
        std::fs::remove_dir_all(dir).unwrap();
    }

    /// An unsaved capture on a pedal that has been off: it plays the saved one until the app comes back.
    #[test]
    fn an_unsaved_capture_plays_again_after_a_power_cycle() {
        let (dir, plain, calibrated) = calibration_files("captures-replay");
        let (mut m, sent) = edited(&plain, &calibrated);
        let cal = m.nam_cal;
        m.stash_active_if_dirty();
        let mut st = m.known_state_for_test();
        st.nam_cal = Some(m.presets()[SLOT as usize].nam_cal);
        st.slot = SLOT;
        m.draft_replayed_slot = None;
        m.suppress_hw_readback_until = None;
        m.apply_fx_state(st);
        assert_plays_with(&sent_since(&mut m, &sent), &cal, "the unsaved edit");
        assert_eq!(m.live_nam[0].path.as_ref(), Some(&calibrated));
        std::fs::remove_dir_all(dir).unwrap();
    }

    /// The saved capture's file is gone: Reset says so, and the one that plays keeps its level.
    #[test]
    fn a_reset_without_the_file_keeps_the_capture_and_its_level() {
        let (dir, plain, calibrated) = calibration_files("captures-gone");
        let (mut m, sent) = edited(&calibrated, &plain);
        let cal = m.nam_cal;
        m.apply(TonexIntent::SetFxParam { block: FX_DELAY, pidx: 1, value: 99 });
        std::fs::remove_file(&calibrated).unwrap();
        m.apply(TonexIntent::RevertSlot(SLOT));
        let msgs = sent_since(&mut m, &sent);
        assert!(at(&msgs, COMMIT).is_empty());
        assert_eq!((m.nam_cal, m.live_nam[0].path.as_ref()), (cal, Some(&plain)));
        assert_ne!(m.fx[FX_DELAY].p[1], 99, "everything else is reset");
        assert!(m.status.as_deref().unwrap_or("").contains(CAPTURE_KEPT_NOTE));
        assert!(m.is_dirty(), "it isn't the saved preset yet");
        std::fs::remove_dir_all(dir).unwrap();
    }

    /// On a real pedal, with `fw/capture_change_probe.py` recording it (it starts this test and says what it
    /// heard): every way another capture gets into the preset that's playing.
    #[test]
    #[ignore = "run by fw/capture_change_probe.py: needs a live ToneX One running OpenRig from RAM"]
    fn live_captures_put_back() {
        const AWAY: u8 = 12;
        const HERE: u8 = 13;
        let file = |var: &str| std::env::var(var).unwrap_or_else(|_| panic!("set {var} to a capture file"));
        let (saved, other, ir) = (file("OPENRIG_SAVED_NAM"), file("OPENRIG_OTHER_NAM"), file("OPENRIG_PROBE_IR"));
        fn pump(m: &mut TonexManager, secs: f32, done: impl Fn(&TonexManager) -> bool) -> bool {
            let end = Instant::now() + Duration::from_secs_f32(secs);
            while Instant::now() < end {
                m.pump();
                if done(m) {
                    return true;
                }
                std::thread::sleep(Duration::from_millis(5));
            }
            false
        }
        // What should be heard once it has settled: the first step with a name is what the later ones are held against.
        fn step(m: &mut TonexManager, name: &str, hear: &str, act: impl FnOnce(&mut TonexManager)) {
            pump(m, 1.2, |_| false);
            println!("\nDO {name}");
            act(m);
            pump(m, 3.5, |_| false);
            let block = |b: usize| (m.fx[b].enabled, m.fx[b].model);
            println!("\nHEAR {hear} dirty={} nam={:?} cab={:?} error={:?}", m.is_dirty(), block(FX_NAM1), block(FX_CAB1), m.error);
        }
        let mut m = TonexManager::new(egui::Context::default());
        m.keep_bank_files = true;
        m.try_connect();
        assert!(pump(&mut m, 15.0, |m| m.device.is_some() && m.synced_after_connect), "no pedal");
        assert_eq!(m.fw_from_flash, Some(false), "this pedal runs its installed firmware: the presets would be stored");
        assert!(pump(&mut m, 30.0, |m| m.slot_occupancy_confirmed(AWAY as usize) && m.slot_occupancy_confirmed(HERE as usize)));
        // Connecting turned these back: the pedal plays the computer's sound, at the preset's own volume.
        m.audio.input_send_enabled = true;
        m.set_di_reamp(false);
        m.device.as_mut().unwrap().set_param(CC_VOL_FOLLOW, 0).unwrap();
        for slot in [AWAY, HERE] {
            let mut p = TonexPreset { name: format!("Probe {slot}"), ..Default::default() };
            for b in p.fx.iter_mut() {
                b.enabled = false;
            }
            m.presets_mut()[slot as usize] = p;
            m.push_preset_to_hw(slot, true);
        }
        let select = |slot: u8| move |m: &mut TonexManager| m.apply(TonexIntent::SelectSlot(slot));
        let save = |m: &mut TonexManager| m.apply(TonexIntent::SaveSlot(HERE));
        let reset = |m: &mut TonexManager| m.apply(TonexIntent::RevertSlot(HERE));
        let (saved, other) = (saved.as_str(), other.as_str());
        let load_other = |m: &mut TonexManager| load(m, 0, other);
        select(HERE)(&mut m);
        pump(&mut m, 2.0, |_| false);
        load(&mut m, 0, saved);
        save(&mut m);
        step(&mut m, "the saved preset", "saved", |_| ());
        println!("levels {:?}", m.nam_cal.units[0]);
        m.apply(TonexIntent::ToggleAbCompare);
        step(&mut m, "another capture loaded", "other", load_other);
        println!("levels {:?}", m.nam_cal.units[0]);
        step(&mut m, "Reset", "saved", reset);
        step(&mut m, "loaded again", "other", load_other);
        step(&mut m, "Undo", "saved", |m| m.apply(TonexIntent::Undo));
        step(&mut m, "Redo", "other", |m| m.apply(TonexIntent::Redo));
        step(&mut m, "A/B", "saved", |m| m.apply(TonexIntent::ToggleAbCompare));
        step(&mut m, "A/B back", "other", |m| m.apply(TonexIntent::ToggleAbCompare));
        select(AWAY)(&mut m);
        pump(&mut m, 2.0, |_| false);
        step(&mut m, "back to the unsaved edit", "other", select(HERE));
        select(AWAY)(&mut m);
        pump(&mut m, 2.0, |_| false);
        m.push_preset_to_hw(HERE, true); // as after a power cycle: the pedal has the saved one again
        step(&mut m, "back to it after a power cycle", "other", select(HERE));
        step(&mut m, "Reset after that", "saved", reset);
        select(AWAY)(&mut m);
        pump(&mut m, 2.0, |_| false);
        step(&mut m, "away and back", "saved", select(HERE));
        m.apply(TonexIntent::SetFxEnable { block: FX_NAM1, enabled: false });
        save(&mut m);
        step(&mut m, "saved with the block off", "off", |_| ());
        step(&mut m, "a capture loaded into it", "other", load_other);
        step(&mut m, "Reset to off", "off", reset);
        select(AWAY)(&mut m);
        pump(&mut m, 2.0, |_| false);
        step(&mut m, "away and back, off", "off", select(HERE));
        m.apply(TonexIntent::SetFxEnable { block: FX_NAM1, enabled: true });
        m.apply(TonexIntent::SetCc { cc: CC_VOLUME, value: 32 }); // a cab's lows would run into the output limiter
        m.apply(TonexIntent::SetFxModel { block: FX_CAB1, model: 3 });
        pump(&mut m, 1.0, |_| false); // the pedal answers with that model's own settings
        m.apply(TonexIntent::SetFxEnable { block: FX_CAB1, enabled: true });
        pump(&mut m, 0.5, |_| false);
        save(&mut m);
        let load_ir = |m: &mut TonexManager| m.apply(TonexIntent::LoadIrFile { slot: HERE, cab_unit: 0, path: ir.clone() });
        step(&mut m, "saved with a factory cab", "cab", |_| ());
        step(&mut m, "an IR loaded", "ir", load_ir);
        step(&mut m, "Reset to the cab", "cab", reset);
        select(AWAY)(&mut m);
        pump(&mut m, 2.0, |_| false);
        step(&mut m, "away and back, cab", "cab", select(HERE));
        step(&mut m, "the IR again", "ir", load_ir);
        select(AWAY)(&mut m);
        pump(&mut m, 2.0, |_| false);
        step(&mut m, "back to the unsaved IR", "ir", select(HERE));
        save(&mut m);
        step(&mut m, "the IR removed", "none", |m| m.apply(TonexIntent::ClearIr { slot: HERE, cab_unit: 0 }));
        step(&mut m, "Reset to the IR", "ir", reset);
        select(AWAY)(&mut m);
        pump(&mut m, 2.0, |_| false);
        step(&mut m, "away and back, IR", "ir", select(HERE));
        println!("\nDONE");
    }
}
