//! Two presets trade places: in the setlist shown (a drag, or "Swap with…"), or with one of another
//! setlist. Notes, captures, IRs and unsaved edits go along. The pedal follows when it plays the
//! setlist shown; another setlist never writes to it before Push to Pedal.

use super::*;

/// The capture `p` plays can be sent again: its file is there, or it has none of its own.
fn capture_is_here(p: &TonexPreset) -> bool {
    match &p.capture_path {
        Some(path) => Path::new(path).exists(),
        None => p.nam1_name.is_empty(),
    }
}

/// `"Clean"`, or `Slot 3` for one without a name.
fn title(p: &TonexPreset, slot: u8) -> String {
    match p.name.trim() {
        "" => format!("Slot {}", slot + 1),
        name => format!("\"{name}\""),
    }
}

impl TonexManager {
    /// Why presets can't trade places now, if so: what has the pedal, or waits for it, still reads or
    /// writes the slots as they are, and would land on a preset moved meanwhile.
    pub fn swap_blocked(&self) -> Option<&'static str> {
        let busy = self.job_has_pedal() || self.pedal_pull.is_some() || self.waits_for_fw.is_some();
        busy.then_some("The pedal is busy with an import, a push, a backup or an install. Swap when it has finished")
    }

    /// The pedal plays the setlist shown: a swap in it goes there too.
    fn swaps_on_pedal(&self) -> bool {
        self.device.is_some() && !self.is_browsing_other_setlist()
    }

    /// Slots `a` and `b` of the setlist shown. The preset playing plays on in its new slot.
    pub(super) fn swap_slots(&mut self, a: u8, b: u8) {
        let a = self.clamp_slot(a);
        let b = self.clamp_slot(b);
        if a == b {
            return;
        }
        let on_pedal = self.swaps_on_pedal();
        // Checked before anything changes, so an abort never leaves the app's slots swapped and
        // the pedal's not.
        let scratch = match on_pedal.then(|| self.scratch_for_swap(a, b)).transpose() {
            Ok(scratch) => scratch.flatten(),
            Err(why) => {
                self.error = Some(why);
                return;
            }
        };
        self.stash_active_if_dirty();
        self.presets_mut().swap(a as usize, b as usize);
        self.unsaved_drafts.swap(a as usize, b as usize);
        for slot in [a, b] {
            if let Some(d) = self.unsaved_drafts[slot as usize].as_mut() {
                d.slot = slot;
            }
        }
        self.save_bank();
        let moved = |slot: u8| if slot == a { b } else if slot == b { a } else { slot };
        let playing = moved(self.active_slot);
        self.selected_slot = moved(self.selected_slot);
        if let Some(base) = self.baseline.as_mut() {
            base.slot = moved(base.slot);
        }
        if on_pedal {
            if let Err(e) = self.swap_on_pedal(a, b, scratch) {
                self.error = Some(e);
                return;
            }
        }
        if playing != self.active_slot {
            self.active_slot = playing;
            if on_pedal {
                self.play_again(playing);
            }
        }
        self.status = Some(format!("Swapped Slot {:02} ↔ Slot {:02}", a + 1, b + 1));
    }

    /// The free pedal slot a swap of `a` and `b` goes through, when it needs one: both are on the
    /// pedal and not both captures are files here. `Err`: why they can't be swapped.
    fn scratch_for_swap(&mut self, a: u8, b: u8) -> Result<Option<u8>, String> {
        self.slots_read(&[a, b])?;
        let both_loaded = self.slot_is_loaded(a as usize) && self.slot_is_loaded(b as usize);
        if !both_loaded || self.both_have_files(a, b) {
            return Ok(None);
        }
        if !self.pedal_fw().clears_slots() {
            return Err("Cannot swap hardware-only presets: connected firmware cannot clear scratch slot".into());
        }
        (1..self.pedal_slot_count() as u8)
            .find(|&t| t != a && t != b && !self.slot_is_loaded(t as usize) && self.slot_occupancy_confirmed(t as usize))
            .map(Some)
            .ok_or_else(|| "Cannot swap hardware-only presets: no confirmed free scratch slot available on pedal".into())
    }

    fn both_have_files(&self, a: u8, b: u8) -> bool {
        [a, b].iter().all(|&s| self.presets()[s as usize].capture_path.is_some())
    }

    /// The pedal's side of [`Self::swap_slots`]; the app's slots are swapped already.
    fn swap_on_pedal(&mut self, a: u8, b: u8, scratch: Option<u8>) -> Result<(), String> {
        for slot in [a, b] {
            self.pedal_stored[slot as usize] = None; // read again when it is needed
        }
        let hw_a = self.slot_is_loaded(a as usize);
        let hw_b = self.slot_is_loaded(b as usize);
        let has_capture = |m: &Self, s: u8| {
            let p = &m.presets()[s as usize];
            p.capture_path.is_some() || p.nam2_capture_path.is_some()
        };
        if hw_a && hw_b && self.both_have_files(a, b) {
            let _ = self.push_preset_to_hw(a, true);
            let _ = self.push_preset_to_hw(b, true);
        } else if let Some(tmp) = scratch {
            self.clone_on_pedal(a, tmp)?;
            self.clone_on_pedal(b, a)?;
            self.clone_on_pedal(tmp, b)?;
            if let Err(e) = self.clear_scratch_on_pedal(tmp) {
                self.error = Some(e);
            }
        } else if hw_a != hw_b {
            let (from, to) = if hw_a { (a, b) } else { (b, a) };
            self.clone_on_pedal(from, to)?;
            self.set_slot_loaded(to as usize, true);
            if has_capture(self, from) {
                let _ = self.push_preset_to_hw(from, true);
            }
        } else {
            for slot in [a, b] {
                if has_capture(self, slot) {
                    let _ = self.push_preset_to_hw(slot, true);
                }
            }
        }
        self.sync_pedal_name(a);
        self.sync_pedal_name(b);
        Ok(())
    }

    /// The pedal plays `slot`, whose preset has just changed, from the start: its unsaved edits
    /// follow once the pedal answers, as after any switch.
    fn play_again(&mut self, slot: u8) {
        self.clear_pending_slot_sends();
        let snap = self.unsaved_drafts[slot as usize].clone().unwrap_or_else(|| self.preset_snapshot(slot));
        self.set_from_snapshot(&snap);
        self.pedal_stored[slot as usize] = None;
        self.baseline = None;
        self.draft_replayed_slot = None;
        self.arm_readback_suppression(500);
        if let Some(dev) = self.device.as_mut() {
            let _ = dev.select_slot(slot);
            let _ = dev.request_fx_state();
            let _ = dev.ping();
            let _ = dev.request_slot_state(slot);
            if self.fw_ver.is_some_and(|v| v.0 != 2 && v >= pod_midi::tonex_scenes::SCENES_FW) {
                let _ = dev.get_scenes_meta(Some(slot));
            }
        }
    }

    /// `slot` of the setlist shown and slot `with` of `setlist`. The player stays on `slot`. On
    /// `Err` nothing has changed.
    pub(super) fn swap_with_setlist(&mut self, slot: u8, setlist: usize, with: u8) -> Result<(), String> {
        if setlist == self.active_setlist {
            self.swap_slots(slot, with);
            return Ok(());
        }
        let slot = self.clamp_slot(slot);
        let Some(theirs) = self.setlists.get(setlist).and_then(|s| s.slots.get(with as usize)).cloned() else {
            return Err(format!("There is no slot {} in that setlist", with + 1));
        };
        let ours = self.presets()[slot as usize].clone();
        let on_pedal = self.swaps_on_pedal();
        // A capture that only the pedal has would be gone once the other preset takes its slot.
        let only_there = |m: &Self, s: u8, p: &TonexPreset| {
            m.slot_is_loaded(s as usize) && !p.capture_path.as_deref().is_some_and(|file| Path::new(file).exists())
        };
        let other_on_pedal = self.is_connected() && self.pedal_setlist == PedalSetlist::Known(setlist);
        if on_pedal {
            self.slots_read(&[slot])?;
        }
        for (held, s, p) in [(on_pedal, slot, &ours), (other_on_pedal, with, &theirs)] {
            if held && only_there(self, s, p) {
                return Err(format!(
                    "The capture of {} is only on the pedal, and a swap would lose it. Right-click it > Pull Slot from Pedal first",
                    title(p, s)
                ));
            }
        }
        let edited = self.setlist_drafts.get(&setlist).is_some_and(|d| d.get(with as usize).is_some_and(Option::is_some));
        let theirs_empty = !preset_holds_something(&theirs) && !edited;
        if on_pedal && theirs_empty && slot == 0 {
            return Err("Slot 1 can't be left empty on the pedal: pick a slot with a preset in it".into());
        }
        if on_pedal && !capture_is_here(&theirs) {
            return Err(format!("The capture file of {} isn't on this computer any more, so the pedal can't play it", title(&theirs, with)));
        }

        self.stash_active_if_dirty();
        let edits = self.unsaved_drafts[slot as usize].take();
        let mut their_drafts = self.setlist_drafts.remove(&setlist).unwrap_or_else(|| vec![None; MAX_NUM_SLOTS]);
        let their_edits = std::mem::replace(&mut their_drafts[with as usize], edits.map(|d| SavedSnapshot { slot: with, ..d }));
        if their_drafts.iter().any(Option::is_some) {
            self.setlist_drafts.insert(setlist, their_drafts);
        }
        self.unsaved_drafts[slot as usize] = their_edits.map(|d| SavedSnapshot { slot, ..d });
        self.setlists[setlist].slots[with as usize] = ours.clone();
        self.presets_mut()[slot as usize] = theirs.clone();
        self.save_bank();

        let gig = self.setlists[setlist].name.clone();
        let mut done = format!("Swapped {} with {} of \"{gig}\"", title(&ours, slot), title(&theirs, with));
        if other_on_pedal {
            done.push_str(&format!(". The pedal gets it when you push \"{gig}\" to it"));
        }
        if slot == self.active_slot {
            self.ab_compare = None;
        }
        if on_pedal && theirs_empty {
            self.clear_slot(slot);
            if !self.pedal_fw().clears_slots() {
                return Ok(()); // what it says about the pedal's older firmware stays
            }
        } else if on_pedal {
            self.put_on_pedal(slot);
        } else if slot == self.active_slot {
            let base = self.preset_snapshot(slot);
            let snap = self.unsaved_drafts[slot as usize].clone().unwrap_or_else(|| base.clone());
            self.set_from_snapshot(&snap);
            self.baseline = Some(base);
        }
        self.status = Some(done);
        Ok(())
    }

    /// Another preset took `slot`: the pedal gets it, and plays it if it was on that slot.
    fn put_on_pedal(&mut self, slot: u8) {
        // Nothing of the preset that was there counts as loaded.
        self.pedal_stored[slot as usize] = None;
        self.set_slot_loaded(slot as usize, false);
        if !self.push_preset_to_hw(slot, true) {
            return;
        }
        if self.supports_flush_persist() {
            if let Some(dev) = self.device.as_mut() {
                let _ = dev.flush_persist();
            }
        }
        if slot == self.active_slot {
            self.play_again(slot);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::*;

    const A: u8 = 1;
    const B: u8 = 4;

    /// Its capture file, gone with it.
    struct Files(PathBuf);

    impl Drop for Files {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    /// The first of two setlists is shown, both have presets in slots 1 to 8, and `A` plays. The
    /// pedal writes down what it is sent.
    fn two_setlists(tag: &str, on_pedal: usize) -> (TonexManager, recording_pedal::Sent, Files) {
        let mut m = TonexManager::new(egui::Context::default());
        m.keep_bank_files = true;
        m.fw_ver = Some((1, 4, 15));
        let (dir, capture, _) = undo_tests::calibration_files(tag);
        m.setlists.truncate(1);
        m.setlists.push(TonexSetlist::empty("Gig"));
        for (i, sl) in m.setlists.iter_mut().enumerate() {
            sl.slots = vec![TonexPreset::default(); LEGACY_NUM_SLOTS];
            for (s, p) in sl.slots.iter_mut().enumerate().take(8) {
                p.name = format!("P{i}{s}");
                p.capture_path = Some(capture.clone());
                p.notes = format!("notes {i}{s}");
            }
        }
        m.active_setlist = 0;
        m.pedal_setlist = PedalSetlist::Known(on_pedal);
        m.valid_mask = 0xFF;
        let (dev, sent) = recording_pedal::connect();
        m.device = Some(dev);
        m.active_slot = A;
        m.selected_slot = A;
        let base = m.preset_snapshot(A);
        m.set_from_snapshot(&base);
        m.baseline = Some(base);
        m.draft_replayed_slot = Some(A);
        sent_since(&mut m, &sent);
        (m, sent, Files(dir))
    }

    fn sent_since(m: &mut TonexManager, sent: &recording_pedal::Sent) -> Vec<Vec<u8>> {
        let mark = [0xF0, 0x7D, 0x4E, 0x32, 0x27, 100, 0xF7];
        m.device.as_mut().unwrap().select_slot(100).unwrap();
        crate::eventually("everything is sent", || sent.lock().unwrap().iter().any(|b| b[..] == mark));
        let mut all = std::mem::take(&mut *sent.lock().unwrap());
        all.retain(|b| b[..] != mark);
        all
    }

    /// The pedal answers that `slot` plays as it is stored.
    fn pedal_plays(m: &mut TonexManager, slot: u8) {
        same_preset::plays(m, slot, false, false);
    }

    #[test]
    fn a_swap_in_a_setlist_the_pedal_doesnt_play_leaves_the_pedal_alone() {
        let (mut m, sent, _files) = two_setlists("swap-browse", 1);
        m.apply(TonexIntent::SwapSlots { a: 2, b: 3 });
        assert_eq!(m.setlists[0].slots[2].name, "P03");
        let msgs = sent_since(&mut m, &sent);
        assert!(msgs.is_empty(), "{} messages went to the pedal", msgs.len());
    }

    /// All of the edits, not only the knobs of the chain.
    #[test]
    fn the_preset_playing_takes_all_its_unsaved_edits_along() {
        let (mut m, _sent, _files) = two_setlists("swap-edits", 0);
        let mut mic = m.cab_mics[0];
        mic.mic1_dist ^= 0x11;
        m.apply(TonexIntent::SetCabMic { unit: 0, cfg: mic });
        m.apply(TonexIntent::SetFxParam { block: FX_COMP, pidx: 1, value: 99 });
        assert!(m.is_dirty());
        m.apply(TonexIntent::SwapSlots { a: A, b: B });
        assert_eq!((m.active_slot, m.error.clone()), (B, None));
        pedal_plays(&mut m, B);
        assert_eq!((m.fx[FX_COMP].p[1], m.cab_mics[0].mic1_dist), (99, mic.mic1_dist));
        assert!(m.is_slot_dirty(B) && !m.is_slot_dirty(A));
    }

    #[test]
    fn a_swap_with_another_setlist_takes_notes_and_edits_along_and_reaches_the_pedal() {
        let (mut m, sent, _files) = two_setlists("swap-across", 0);
        m.apply(TonexIntent::SetFxParam { block: FX_COMP, pidx: 1, value: 99 });
        let mut draft = snapshot_of(&m.setlists[1].slots[B as usize], B);
        draft.fx[FX_COMP].p[1] = 11;
        let mut drafts = vec![None; MAX_NUM_SLOTS];
        drafts[B as usize] = Some(draft);
        m.setlist_drafts.insert(1, drafts);
        sent_since(&mut m, &sent);

        m.apply(TonexIntent::SwapWithSetlist { slot: A, setlist: 1, with: B });
        assert_eq!(m.error, None);
        let here = &m.setlists[0].slots[A as usize];
        assert_eq!((here.name.as_str(), here.notes.as_str()), ("P14", "notes 14"));
        let there = &m.setlists[1].slots[B as usize];
        assert_eq!((there.name.as_str(), there.notes.as_str()), ("P01", "notes 01"));
        assert_eq!((m.active_setlist, m.active_slot), (0, A), "the player stays where they are");
        let kept = m.setlist_drafts[&1][B as usize].as_ref().expect("its unsaved edits went along");
        assert_eq!((kept.slot, kept.fx[FX_COMP].p[1]), (B, 99));

        let msgs = sent_since(&mut m, &sent);
        let to = |cmd: u8| msgs.iter().filter(|b| b.len() > 5 && b[4] == cmd).map(|b| b[5]).collect::<Vec<_>>();
        assert!(!to(0x12).is_empty(), "the capture went to the pedal");
        assert_eq!(to(pod_midi::tonex_proto::CMD_SELECT_PRESET), [A], "which plays it");
        pedal_plays(&mut m, A);
        assert_eq!(m.fx[FX_COMP].p[1], 11, "with the edits it had");
        assert!(m.is_slot_dirty(A));

        // And back: everything is as it was.
        m.apply(TonexIntent::SwapWithSetlist { slot: A, setlist: 1, with: B });
        pedal_plays(&mut m, A);
        assert_eq!((m.presets()[A as usize].name.as_str(), m.fx[FX_COMP].p[1]), ("P01", 99));
        assert_eq!(m.setlist_drafts[&1][B as usize].as_ref().unwrap().fx[FX_COMP].p[1], 11);
    }

    /// The pull that lands afterwards would replace the preset that moved there.
    #[test]
    fn nothing_trades_places_while_a_pull_has_the_pedal_or_waits_for_it() {
        for waiting in [false, true] {
            let (mut m, _sent, _files) = two_setlists(if waiting { "swap-wait" } else { "swap-pull" }, 0);
            if waiting {
                m.fw_ver = None;
                m.connected_at = Instant::now();
            }
            m.apply(TonexIntent::PullSlotFromPedal(2));
            assert_eq!((m.pedal_pull_job.is_some(), m.waits_for_fw.is_some()), (!waiting, waiting));
            let before = serde_json::to_string(&m.setlists).unwrap();
            for swap in [TonexIntent::SwapSlots { a: 2, b: 3 }, TonexIntent::SwapWithSetlist { slot: 2, setlist: 1, with: 3 }] {
                m.error = None;
                m.apply(swap);
                assert_eq!(m.error.as_deref(), m.swap_blocked());
                assert!(m.error.is_some());
            }
            assert_eq!(serde_json::to_string(&m.setlists).unwrap(), before);
        }
    }

    #[test]
    fn a_swap_with_the_setlist_on_the_pedal_waits_for_a_push() {
        let (mut m, sent, _files) = two_setlists("swap-shown", 1);
        m.apply(TonexIntent::SwapWithSetlist { slot: A, setlist: 1, with: B });
        assert_eq!(m.presets()[A as usize].name, "P14");
        assert!(sent_since(&mut m, &sent).is_empty());
        assert!(m.status.as_deref().unwrap().contains("when you push \"Gig\""));
        assert_eq!(m.gain, m.presets()[A as usize].gain);
        assert!(!m.is_dirty());
    }

    #[test]
    fn an_empty_slot_of_another_setlist_takes_the_preset_and_leaves_an_empty_one() {
        let (mut m, _sent, _files) = two_setlists("swap-empty", 0);
        m.apply(TonexIntent::SwapWithSetlist { slot: A, setlist: 1, with: 12 });
        assert_eq!(m.setlists[1].slots[12].name, "P01");
        assert!(!preset_holds_something(&m.presets()[A as usize]) && !m.slot_is_loaded(A as usize));
        assert_ne!(m.active_slot, A, "an empty slot doesn't play");

        m.apply(TonexIntent::SwapWithSetlist { slot: 0, setlist: 1, with: 13 });
        assert!(m.error.as_deref().is_some_and(|e| e.starts_with("Slot 1 can't be left empty")));
        assert_eq!(m.presets()[0].name, "P00");
    }

    /// Nothing changes in either place when a capture would be lost or is missing.
    #[test]
    fn a_capture_that_would_be_lost_or_is_gone_stops_the_swap() {
        let (mut m, sent, _files) = two_setlists("swap-lost", 0);
        m.setlists[0].slots[A as usize].capture_path = None;
        m.setlists[1].slots[B as usize].capture_path = Some("C:/gone/x.nam".into());
        let before = serde_json::to_string(&m.setlists).unwrap();
        for (slot, with, says) in [(A, 5, "is only on the pedal"), (2, B, "isn't on this computer")] {
            m.error = None;
            m.apply(TonexIntent::SwapWithSetlist { slot, setlist: 1, with });
            assert!(m.error.as_deref().is_some_and(|e| e.contains(says)), "{:?}", m.error);
        }
        assert_eq!(serde_json::to_string(&m.setlists).unwrap(), before);
        assert!(sent_since(&mut m, &sent).is_empty());
    }
}
