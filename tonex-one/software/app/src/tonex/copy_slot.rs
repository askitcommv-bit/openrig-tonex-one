//! A whole preset into another slot of the setlist shown: settings, captures and cab IRs, in the
//! app and on the pedal. "Duplicate to Slot…" and "Save Current Rig Here" both end here.
//!
//! The two differ in what follows: a duplicate starts playing, "Save Current Rig Here" leaves the
//! player on the preset they were on, with its unsaved edits (#167).

use super::*;

/// Where a copy went.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Copied {
    /// The app's setlist only: no pedal, or it plays another setlist.
    InApp,
    /// The pedal has it too.
    OnPedal,
}

impl TonexManager {
    /// Puts `preset`, what `src` plays now, into `dst`. On `Err` nothing has changed in the app.
    pub(super) fn copy_preset_to_slot(&mut self, src: u8, dst: u8, preset: TonexPreset) -> Result<Copied, String> {
        let on_pedal = self.device.is_some() && !self.is_browsing_other_setlist();
        if !on_pedal {
            self.keep_copy(dst, preset);
            return Ok(Copied::InApp);
        }
        if let Some(why) = self.pedal_lacks_slot(dst) {
            return Err(format!("Can't copy to slot {}: {why}", dst as usize + 1));
        }
        self.slots_read(&[src, dst])?;
        if self.slot_is_loaded(src as usize) {
            // The pedal copies its own captures and IRs, a just loaded one too; the live settings follow.
            self.clone_on_pedal(src, dst)?;
            self.keep_copy(dst, preset);
            let snap = self.preset_snapshot(dst);
            self.write_snapshot_to_slot(dst, &snap);
            self.set_slot_loaded(dst as usize, true);
            self.sync_pedal_name(dst);
        } else {
            self.keep_copy(dst, preset);
            if !self.push_preset_to_hw(dst, true) {
                return Ok(Copied::InApp);
            }
        }
        if self.supports_flush_persist() {
            if let Some(dev) = self.device.as_mut() {
                let _ = dev.flush_persist();
            }
        }
        Ok(Copied::OnPedal)
    }

    /// The app's side of a copy: `dst` holds `preset` and has no unsaved edits left.
    fn keep_copy(&mut self, dst: u8, preset: TonexPreset) {
        let idx = self.clamp_setlist_slot(dst) as usize;
        self.unsaved_drafts[idx] = None;
        if let Some(p) = self.presets_mut().get_mut(idx) {
            *p = preset;
        }
        self.save_bank();
    }

    /// "Save Current Rig Here": a filled slot asks first, an empty one is filled at once.
    pub(super) fn ask_save_rig_here(&mut self, slot: u8) {
        let slot = self.clamp_setlist_slot(slot);
        let filled = self.presets().get(slot as usize).is_some_and(preset_holds_something)
            || (self.is_active_setlist_on_pedal() && self.slot_is_loaded(slot as usize));
        if slot != self.active_slot && filled {
            self.save_here_prompt = Some(slot);
        } else {
            self.save_rig_here(slot);
        }
    }

    /// The rig as it plays now, unsaved edits included, goes into `dst`. The preset playing plays on
    /// and keeps its edits. On the preset playing it is a plain Save.
    pub(super) fn save_rig_here(&mut self, dst: u8) {
        self.save_here_prompt = None;
        let dst = self.clamp_setlist_slot(dst);
        let src = self.active_slot;
        if dst == src {
            return self.apply(TonexIntent::SaveSlot(dst));
        }
        let mut rig = self.live_preset(src);
        // The slot keeps the name and notes the player gave it; one without a name takes the rig's.
        if let Some(there) = self.presets().get(dst as usize).filter(|p| !p.name.trim().is_empty()) {
            rig.name = there.name.clone();
            rig.notes = there.notes.clone();
        }
        let name = if rig.name.trim().is_empty() { format!("Slot {}", src + 1) } else { format!("\"{}\"", rig.name.trim()) };
        match self.copy_preset_to_slot(src, dst, rig) {
            Ok(_) => self.status = Some(format!("Saved the current rig to slot {} as {name}", dst + 1)),
            Err(e) => self.error = Some(e),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Slot 1 plays with a capture and a cab IR loaded but not saved, and a knob turned.
    fn edited_rig() -> TonexManager {
        let mut m = TonexManager::new(egui::Context::default());
        let sl = m.active_setlist;
        m.setlists[sl].slots = vec![TonexPreset::default(); LEGACY_NUM_SLOTS];
        m.setlists[sl].slots[0].name = "Clean".into();
        m.setlists[sl].slots[0].capture_path = Some("C:/caps/saved.nam".into());
        m.apply(TonexIntent::SelectSlot(0));
        m.sync_live_ir_from_preset(0);
        let saved = m.preset_snapshot(0);
        m.set_from_snapshot(&saved);
        m.baseline = Some(saved);
        m.put_nam(0, 0, NamAsset { path: Some("C:/caps/new.nam".into()), name: "new".into(), ..Default::default() });
        m.live_cab_ir[0] = Some("C:/irs/v30.wav".into());
        m.live_cab_ir_name[0] = "v30".into();
        m.fx[FX_DELAY].p[1] = 99;
        assert!(m.is_dirty());
        m
    }

    /// #167: the slot got the settings, not the capture and the cab IR: "sounds flat".
    #[test]
    fn save_current_rig_here_takes_captures_and_irs_and_leaves_the_edited_preset() {
        let mut m = edited_rig();
        m.apply(TonexIntent::AskSaveRigHere(9));
        assert_eq!(m.save_here_prompt, None, "an empty slot needs no question");
        let p = &m.presets()[9];
        assert_eq!(p.capture_path.as_deref(), Some("C:/caps/new.nam"), "the capture that plays, not the saved one");
        assert_eq!(p.cab1_ir_path.as_deref(), Some("C:/irs/v30.wav"));
        assert_eq!(p.fx[FX_DELAY].p[1], 99);
        assert_eq!(p.name, "Clean", "a slot without a name takes the rig's");
        assert_eq!(m.active_slot, 0, "the preset playing stays on");
        assert!(m.is_dirty(), "with its unsaved edits");
        assert_eq!(m.presets()[0].capture_path.as_deref(), Some("C:/caps/saved.nam"), "its saved version is untouched");
    }

    #[test]
    fn a_filled_slot_asks_first_and_keeps_its_name() {
        let mut m = edited_rig();
        let sl = m.active_setlist;
        m.setlists[sl].slots[3].name = "Mesa".into();
        m.setlists[sl].slots[3].capture_path = Some("C:/caps/mesa.nam".into());
        m.apply(TonexIntent::AskSaveRigHere(3));
        assert_eq!(m.save_here_prompt, Some(3));
        assert_eq!(m.presets()[3].capture_path.as_deref(), Some("C:/caps/mesa.nam"), "nothing replaced yet");
        m.apply(TonexIntent::CancelSaveRigHere);
        assert_eq!((m.save_here_prompt, m.presets()[3].name.as_str()), (None, "Mesa"));
        m.apply(TonexIntent::AskSaveRigHere(3));
        m.apply(TonexIntent::SaveRigHere(3));
        assert_eq!(m.save_here_prompt, None);
        assert_eq!(m.presets()[3].capture_path.as_deref(), Some("C:/caps/new.nam"));
        assert_eq!(m.presets()[3].name, "Mesa");
    }

    /// The slot's own kept draft used to be saved instead of the rig.
    #[test]
    fn the_rig_wins_over_the_slots_own_draft() {
        let mut m = edited_rig();
        let mut draft = m.preset_snapshot(3);
        draft.fx[FX_DELAY].p[1] = 11;
        m.unsaved_drafts[3] = Some(draft);
        m.apply(TonexIntent::SaveRigHere(3));
        assert_eq!(m.presets()[3].fx[FX_DELAY].p[1], 99);
        assert!(m.unsaved_drafts[3].is_none());
    }

    #[test]
    fn on_the_preset_playing_it_is_a_plain_save() {
        let mut m = edited_rig();
        m.apply(TonexIntent::AskSaveRigHere(0));
        assert_eq!(m.presets()[0].capture_path.as_deref(), Some("C:/caps/new.nam"));
        assert!(!m.is_dirty());
    }

    /// On a real pedal: slot 2 with three knobs turned goes into slot 14, and slot 14 then plays that rig. What it
    /// sounds like, `fw/preset_walk_probe.py --slots 13 --out <folder>` records.
    #[test]
    #[ignore = "requires live ToneX One running OpenRig from RAM over USB (its slot 14 is overwritten in RAM); set APPDATA to a scratch folder"]
    fn live_save_current_rig_here() {
        const SRC: u8 = 1;
        const DST: u8 = 13;
        fn pump_until(m: &mut TonexManager, secs: u64, done: impl Fn(&TonexManager) -> bool) -> bool {
            let end = Instant::now() + Duration::from_secs(secs);
            while Instant::now() < end {
                m.pump();
                if done(m) {
                    return true;
                }
                std::thread::sleep(Duration::from_millis(5));
            }
            false
        }
        let mut m = TonexManager::new(egui::Context::default());
        m.try_connect();
        assert!(pump_until(&mut m, 15, |m| m.device.is_some() && m.synced_after_connect), "no pedal");
        assert_eq!(m.fw_from_flash, Some(false), "this pedal runs its installed firmware: the copy would be stored");
        assert!(pump_until(&mut m, 30, |m| m.slot_occupancy_confirmed(DST as usize) && m.slot_occupancy_confirmed(SRC as usize)));
        m.apply(TonexIntent::SelectSlot(SRC));
        pump_until(&mut m, 3, |_| false);
        m.apply(TonexIntent::SetFxEnable { block: FX_EQ, enabled: true });
        for (block, value) in [(FX_EQ, 100), (FX_COMP, 33), (FX_NAM1, 70)] {
            m.apply(TonexIntent::SetFxParam { block, pidx: 0, value });
        }
        pump_until(&mut m, 1, |_| false);
        let rig = m.fx;
        assert_eq!([rig[FX_EQ].p[0], rig[FX_COMP].p[0], rig[FX_NAM1].p[0]], [100, 33, 70], "the edits stay");

        m.apply(TonexIntent::AskSaveRigHere(DST));
        if m.save_here_prompt == Some(DST) {
            m.apply(TonexIntent::SaveRigHere(DST));
        }
        assert_eq!(m.error, None);
        println!("{:?}", m.status);
        pump_until(&mut m, 3, |_| false);
        assert_eq!(m.active_slot, SRC, "the preset playing stays on");

        m.apply(TonexIntent::SelectSlot(DST));
        for f in m.fx.iter_mut() {
            f.p = [0; 4]; // what follows has to come from the pedal
        }
        if let Some(dev) = m.device.as_mut() {
            let _ = dev.request_fx_state();
        }
        pump_until(&mut m, 3, |_| false);
        assert_eq!(m.active_slot, DST);
        assert_eq!(m.fx, rig);
    }
}
