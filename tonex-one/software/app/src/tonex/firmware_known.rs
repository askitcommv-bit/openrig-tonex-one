//! What a connected pedal can do before it has said which firmware it runs: for a moment after
//! connecting that isn't known, and not known isn't "no". Controls are there and settings go out
//! (older firmware skips what it doesn't know); what would go another way on older firmware waits
//! for the answer, or keeps to what every firmware takes (16 slots); and only a real answer is ever
//! shown as "older" or "not connected". A pedal that never answers isn't waited for forever.

use super::*;

/// The answer comes within a second. After this long none is coming.
const PATIENCE: Duration = Duration::from_secs(5);

/// Said to an action on the firmware itself, which can't be guessed at.
const ASKING: &str = "The pedal hasn't said yet which firmware it runs. Try again in a moment.";

const SILENT: &str = "The pedal doesn't say which firmware it runs, so its presets weren't read. Load OpenRig's firmware first: Firmware > Step 1";

/// A pull that was asked for before the pedal had said which firmware it runs.
pub(super) struct WaitingPull {
    intent: TonexIntent,
    /// The setlist it was confirmed for.
    setlist: SetlistMark,
}

/// Which setlist was shown: its place among how many, and its name.
#[derive(PartialEq, Eq)]
struct SetlistMark(usize, usize, String);

impl TonexManager {
    /// Connected, and the pedal hasn't answered yet which firmware it runs.
    pub fn firmware_unknown(&self) -> bool {
        self.is_connected() && self.fw_ver.is_none()
    }

    /// [`Self::firmware_unknown`], and the answer can still come.
    pub fn firmware_asking(&self) -> bool {
        self.firmware_unknown() && self.connected_at.elapsed() < PATIENCE
    }

    /// The connected pedal runs `min` or newer, or hasn't said yet what it runs.
    pub(super) fn connected_fw_from(&self, min: (u8, u8, u8)) -> bool {
        self.fw_ver.map_or(self.is_connected(), |v| v >= min)
    }

    /// Slots the connected pedal has for certain: how far it may be written. Firmware before v1.4.0
    /// has 16 and takes slot 21 for slot 5, so until it has said what it runs there are 16. What the
    /// app shows is [`Self::slot_count`].
    pub(super) fn pedal_slot_count(&self) -> usize {
        let has_150 = self.pedal_total_slots >= MAX_NUM_SLOTS
            || self.fw_ver.is_some_and(|v| v >= pod_midi::tonex_proto::SLOTS_150_FW);
        if has_150 { MAX_NUM_SLOTS } else { LEGACY_NUM_SLOTS }
    }

    /// Why `slot` can't be written on the connected pedal, if so.
    pub(super) fn pedal_lacks_slot(&self, slot: u8) -> Option<String> {
        let there = self.is_connected() || self.fw_ver.is_some();
        (there && slot as usize >= self.pedal_slot_count()).then(|| self.why_so_few_slots())
    }

    fn why_so_few_slots(&self) -> String {
        let n = self.pedal_slot_count();
        match self.fw_ver {
            Some(_) => format!("connected firmware supports only {n} slots (update to v1.4.0+ for 150 slots)"),
            None => format!("the pedal hasn't said yet which firmware it runs, and older firmware has only {n} slots"),
        }
    }

    /// What a push says that left out `n` presets in slots the pedal may not have.
    pub(super) fn skipped_slots(&self, n: usize) -> String {
        format!("Skipped {n} preset(s) in slots > {}: {}", self.pedal_slot_count(), self.why_so_few_slots())
    }

    /// Loading a file into `slot`, or taking one out, writes the pedal's slot: says why when it can't.
    pub(super) fn refuses_load(&mut self, slot: u8) -> bool {
        let why = self.device.is_some().then(|| self.pedal_lacks_slot(slot)).flatten();
        if let Some(why) = &why {
            self.error = Some(format!("Slot {} can't be changed on the pedal: {why}", slot as usize + 1));
        }
        why.is_some()
    }

    /// Soft takeover of the knobs, a setting of the pedal.
    pub fn has_knob_pickup(&self) -> bool {
        self.firmware_unknown() || self.pedal_fw().knob_pickup()
    }

    /// The input pad, a setting of the pedal.
    pub fn has_input_pad(&self) -> bool {
        self.firmware_unknown() || self.pedal_fw().input_pad()
    }

    /// Beat 1 can be set on the pedal's clock.
    pub fn has_beat_clock(&self) -> bool {
        self.firmware_unknown() || self.pedal_fw().beat_clock()
    }

    /// Why nothing about the pedal's firmware can start yet, if so. Not said any more to a pedal that
    /// never answers: what it needs then is Step 1, by the footswitch.
    pub fn firmware_not_heard(&self) -> Option<&'static str> {
        self.firmware_asking().then_some(ASKING)
    }

    fn setlist_mark(&self) -> SetlistMark {
        SetlistMark(self.active_setlist, self.setlists.len(), self.setlists[self.active_setlist].name.clone())
    }

    /// Reading presets from the pedal waits for its firmware version: whether captures and IRs can
    /// be read back too depends on it. Gives the intent back when it can go ahead now.
    pub(super) fn wait_for_firmware(&mut self, intent: TonexIntent) -> Option<TonexIntent> {
        let reads = matches!(
            intent,
            TonexIntent::PullSlotFromPedal(_) | TonexIntent::PullAllFromPedal | TonexIntent::PullAllFromPedalOverwrite
        );
        if !reads || !self.firmware_unknown() {
            return Some(intent);
        }
        self.pull_prompt = None;
        if !self.firmware_asking() {
            self.error = Some(SILENT.into());
            return None;
        }
        self.waits_for_fw = Some(WaitingPull { intent, setlist: self.setlist_mark() });
        self.status = Some("Reading the presets as soon as the pedal has said which firmware it runs".into());
        if let Some(dev) = self.device.as_mut() {
            let _ = dev.ping();
        }
        None
    }

    /// The pedal said which firmware it runs: what waited for it goes ahead, unless it would now
    /// replace presets of another setlist than the one it was confirmed for.
    pub(super) fn firmware_heard(&mut self) {
        // Set while it wasn't known, on a pedal that turns out not to have them.
        self.knob_pickup &= self.pedal_fw().knob_pickup();
        self.input_pad &= self.pedal_fw().input_pad();
        let Some(WaitingPull { intent, setlist }) = self.waits_for_fw.take() else { return };
        let into_shown = !matches!(intent, TonexIntent::PullAllFromPedal);
        if into_shown && setlist != self.setlist_mark() {
            self.status = None;
            self.error = Some(format!(
                "Nothing was read from the pedal: you asked for it in \"{}\", and now \"{}\" is shown. Pull again if you want it here",
                setlist.2, self.setlists[self.active_setlist].name
            ));
            return;
        }
        self.apply(intent);
    }

    /// Every frame while connected: gives up on a pedal that doesn't say which firmware it runs.
    pub(super) fn stop_waiting_for_firmware(&mut self) {
        if self.firmware_asking() {
            self.ctx.request_repaint_after(PATIENCE.saturating_sub(self.connected_at.elapsed()));
        } else if self.firmware_unknown() && self.waits_for_fw.take().is_some() {
            self.status = None;
            self.error = Some(SILENT.into());
        }
    }
}

#[cfg(test)]
impl TonexManager {
    /// As if it had been connected `ago`, without a word about its firmware.
    pub fn silent_for(&mut self, ago: Duration) {
        self.demo_connected = true;
        self.connected_at = Instant::now() - ago;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn just_connected() -> (TonexManager, recording_pedal::Sent) {
        let mut m = TonexManager::new(egui::Context::default());
        m.keep_bank_files = true;
        let (dev, sent) = recording_pedal::connect();
        m.finish_connect(dev);
        assert!(m.is_connected() && m.fw_ver.is_none());
        (m, sent)
    }

    fn answers(m: &mut TonexManager, (fw_major, fw_minor, fw_patch): (u8, u8, u8)) {
        m.apply_telemetry(tonex::TonexTelemetry {
            fw_major,
            fw_minor,
            fw_patch,
            num_slots: 16,
            active_slot: 0,
            cpu_pct: 20,
            valid_mask: 0xFFFF,
            gain: 64,
            bass: 64,
            mid: 64,
            treble: 64,
            volume: 64,
            bypass: false,
            route_mode: 0,
            color_idx: 0,
            booted_from_flash: Some(true),
            board: tonex::Board::ToneXOne,
            board_build: 0,
            board_variant: 0,
            chip_uid: None,
            temp_c: None,
        });
    }

    #[test]
    fn settings_made_right_after_connecting_reach_the_pedal() {
        let (mut m, sent) = just_connected();
        m.apply(TonexIntent::SetCc { cc: tonex::CC_KNOB_PICKUP, value: 127 });
        m.apply(TonexIntent::SetCc { cc: tonex::CC_INPUT_PAD, value: 127 });
        m.apply(TonexIntent::SetV16LooperPos(tonex::LOOPER_POS_PRE));
        m.apply(TonexIntent::BeatOne);
        assert!(m.knob_pickup && m.input_pad && m.looper_has_tone() && m.looper_has_modes());
        assert_eq!(m.status.as_deref(), Some("Beat 1 synced"));
        let msg = |cc: u8| vec![0xF0, 0x7D, 0x4E, 0x32, 0x26, cc, 127, 0xF7];
        let v16 = TonexMidi::v16_set_looper_pos_msg(None, tonex::LOOPER_POS_PRE);
        crate::eventually("all of them are sent", || {
            let sent = sent.lock().unwrap();
            [msg(tonex::CC_KNOB_PICKUP), msg(tonex::CC_INPUT_PAD), v16.clone()].iter().all(|b| sent.contains(b))
        });

        // An older pedal has neither, once it has said so.
        answers(&mut m, (1, 4, 5));
        assert!(!m.knob_pickup && !m.input_pad);
        m.apply(TonexIntent::BeatOne);
        assert_eq!(m.status.as_deref(), Some("Beat 1 needs firmware v1.4.7 or newer on the pedal"));
    }

    #[test]
    fn presets_asked_for_right_after_connecting_are_read_once_the_firmware_is_known() {
        let (mut m, _sent) = just_connected();
        m.apply(TonexIntent::PullAllFromPedal);
        assert!(m.pedal_pull_job.is_none() && m.error.is_none());
        assert!(m.status.as_deref().is_some_and(|s| s.starts_with("Reading the presets as soon as")));
        answers(&mut m, (1, 4, 15));
        assert!(m.pedal_pull_job.is_some(), "it goes ahead by itself");
        assert!(m.waits_for_fw.is_none());
    }

    #[test]
    fn nothing_waits_for_a_pedal_that_is_gone() {
        let (mut m, _sent) = just_connected();
        m.apply(TonexIntent::PullAllFromPedal);
        m.handle_disconnect();
        assert!(m.waits_for_fw.is_none());
    }

    #[test]
    fn a_long_setlist_keeps_its_slots_until_the_pedal_says_it_has_16() {
        let (mut m, _sent) = just_connected();
        m.ensure_active_setlist_len(MAX_NUM_SLOTS);
        assert_eq!(m.slot_count(), MAX_NUM_SLOTS);
        answers(&mut m, (1, 3, 60));
        assert_eq!(m.slot_count(), LEGACY_NUM_SLOTS);
    }

    /// Slot 21 of a long setlist, on a pedal that would take it for slot 5.
    #[test]
    fn nothing_is_written_past_slot_16_before_the_pedal_says_it_has_more() {
        const HIGH: u8 = 20;
        let (dir, a, b) = undo_tests::capture_files("fw-high-slot");
        let (mut m, sent) = just_connected();
        m.ensure_active_setlist_len(30);
        let names = |m: &TonexManager| m.presets().iter().map(|p| p.name.clone()).collect::<Vec<_>>();
        {
            let p = &mut m.presets_mut()[HIGH as usize];
            p.name = "High".into();
            p.capture_path = Some(a.clone());
        }
        m.active_slot = HIGH;
        m.selected_slot = HIGH;
        let before = names(&m);
        for intent in [
            TonexIntent::PushSlotToPedal(HIGH),
            TonexIntent::SaveSlot(HIGH),
            TonexIntent::RevertSlot(HIGH),
            TonexIntent::UploadCaptureFile { slot: HIGH, nam_unit: 0, path: b.clone() },
            TonexIntent::ClearNam2(HIGH),
            TonexIntent::ClearIr { slot: HIGH, cab_unit: 0 },
            TonexIntent::RenameSlot { slot: HIGH, name: "High".into() },
            TonexIntent::SaveRigHere(HIGH + 1),
            TonexIntent::SelectSlot(HIGH + 2),
            TonexIntent::PushAllSaved,
        ] {
            m.apply(intent);
        }
        assert!(m.error.as_deref().is_some_and(|e| e.starts_with("Skipped 1 preset(s) in slots > 16: the pedal hasn't said yet")), "{:?}", m.error);
        assert_eq!((names(&m), m.slot_count()), (before, 30), "the long list stays");
        // Only what reads or plays a slot may name one that high. (0x26 is a setting, not a slot.)
        let high = |sent: &recording_pedal::Sent| {
            let slot_at = |cmd: u8| match cmd {
                0x21 => 6,        // copy: the slot it goes to
                0x6B => 7,        // v1.4 settings
                _ => 5,
            };
            let all = sent.lock().unwrap();
            let named = |b: &Vec<u8>| Some((*b.get(4)?, *b.get(slot_at(b[4]))?));
            all.iter().filter_map(named).filter(|(cmd, slot)| ![0x25, 0x26, 0x27].contains(cmd) && (16..30).contains(slot)).collect::<Vec<_>>()
        };
        m.device.as_mut().unwrap().select_slot(99).unwrap();
        crate::eventually("everything is sent", || sent.lock().unwrap().iter().any(|b| b.len() > 5 && b[4] == 0x27 && b[5] == 99));
        assert_eq!(high(&sent), []);

        answers(&mut m, (1, 4, 15));
        m.apply(TonexIntent::PushSlotToPedal(HIGH));
        crate::eventually("it goes out once the pedal has 150 slots", || high(&sent).iter().any(|&(_, slot)| slot == HIGH));
        let _ = std::fs::remove_dir_all(dir);
    }

    /// The pedal turns out to play Gig, so the app shows Gig: what was confirmed for Main isn't
    /// done to it.
    #[test]
    fn a_pull_confirmed_for_one_setlist_never_lands_in_another() {
        for pull in [TonexIntent::PullAllFromPedalOverwrite, TonexIntent::PullSlotFromPedal(2)] {
            let (mut m, _sent) = just_connected();
            m.setlists.truncate(1);
            m.setlists[0].name = "Main".into();
            m.setlists.push(TonexSetlist::empty("Gig"));
            m.active_setlist = 0;
            m.pedal_setlist = PedalSetlist::Known(1);
            m.is_fresh_bank = false;
            m.apply(pull);
            m.pull_prompt = Some(PullPrompt::Slot(3));
            answers(&mut m, (1, 4, 15));
            assert_eq!(m.active_setlist, 1);
            assert!(m.pedal_pull_job.is_none() && m.waits_for_fw.is_none());
            assert!(m.pull_prompt.is_none(), "nor is a question about Main answered for Gig");
            assert!(m.error.as_deref().is_some_and(|e| e.contains("\"Main\"") && e.contains("\"Gig\"")), "{:?}", m.error);
        }
    }

    #[test]
    fn without_a_pedal_nothing_is_said_about_its_slots() {
        let mut m = TonexManager::new(egui::Context::default());
        m.ensure_active_setlist_len(30);
        m.presets_mut()[20].name = "High".into();
        m.apply(TonexIntent::PushAllSaved);
        assert_eq!(m.error, None);
    }

    #[test]
    fn a_slot_the_pedal_turns_out_not_to_have_is_not_read_from_another() {
        let (mut m, _sent) = just_connected();
        m.ensure_active_setlist_len(30);
        m.apply(TonexIntent::PullSlotFromPedal(20));
        answers(&mut m, (1, 3, 60));
        assert!(m.pedal_pull_job.is_none());
        assert!(m.error.as_deref().is_some_and(|e| e.starts_with("Can't pull slot 21")), "{:?}", m.error);
    }

    #[test]
    fn a_pedal_that_never_says_its_firmware_is_not_waited_for_forever() {
        let (mut m, _sent) = just_connected();
        m.apply(TonexIntent::PullAllFromPedal);
        m.pump();
        assert!(m.waits_for_fw.is_some() && m.firmware_not_heard().is_some());
        m.connected_at = Instant::now() - PATIENCE;
        m.pump();
        assert!(m.waits_for_fw.is_none() && m.status.is_none());
        assert_eq!(m.error.as_deref(), Some(SILENT));
        // Step 1 goes on to how the footswitch does it.
        assert!(m.firmware_not_heard().is_none() && !m.can_reboot_to_sdp());
        m.error = None;
        m.apply(TonexIntent::PullSlotFromPedal(2));
        assert_eq!((m.waits_for_fw.is_none(), m.error.as_deref()), (true, Some(SILENT)));
        // It answers after all.
        answers(&mut m, (1, 4, 15));
        m.apply(TonexIntent::PullAllFromPedal);
        assert!(m.pedal_pull_job.is_some());
    }

    #[test]
    fn it_never_says_the_firmware_is_missing_or_old_before_it_knows() {
        let (mut m, _sent) = just_connected();
        for refused in [m.start_stock_backup(), m.start_install_openrig(), m.start_restore_stock("x.bin".into())] {
            assert_eq!(refused.unwrap_err(), ASKING);
        }
        assert!(!m.needs_other_firmware());
        answers(&mut m, (1, 3, 60));
        assert!(m.needs_other_firmware() && m.firmware_not_heard().is_none());
    }
}
