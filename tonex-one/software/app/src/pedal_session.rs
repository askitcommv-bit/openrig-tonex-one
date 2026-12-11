//! What the app knows about the pedal's side of the public SysEx protocol session
//! (`nam-a2/docs/sysex-protocol.md`): the HELLO_REPLY, the preset names stored on the pedal, and
//! which refusals were already logged. Reset on every new USB session.
//!
//! Pure state, no MIDI: `TonexManager` feeds it the pedal's events, asks it which preset name to
//! write, and shows the errors it returns.

use pod_midi::tonex::{HelloReply, PedalErrorCode, PresetEntry, PresetNameStatus, TonexEvent, TonexMidi};
use pod_midi::tonex_proto::{self as proto, FEATURE_PRESET_NAMES, PRESET_NAME_MAX, PROTO_MAJOR, SESSION_FW};
use std::collections::HashSet;
use std::time::Duration;

const SLOTS: usize = 16;

#[derive(Debug, Default)]
pub struct PedalSession {
    hello: Option<HelloReply>,
    /// The display name stored in each slot on the pedal, as far as the app knows; `None` when it
    /// doesn't (not asked yet, or a clone or upload just replaced it).
    names: [Option<String>; SLOTS],
    /// Bitmask of slots the pedal reported as filled in PRESETS (`None` until first PRESETS reply).
    filled_mask: Option<u16>,
    /// PRESET_SET_NAME writes not acknowledged yet: a PRESETS the pedal sent before handling them
    /// is older than what the app wrote, so it doesn't overwrite `names` for these slots.
    pending: [u8; SLOTS],
    /// Name writes to send again once the pedal's firmware install or backup is done: it refused
    /// them as busy, or the job's worker took their answers.
    retry: [bool; SLOTS],
    /// Refusals already logged this session, by (cmd, code).
    logged: HashSet<(u8, u8)>,
}

/// What a refusal from the pedal means for the app.
#[derive(Debug, PartialEq, Eq)]
pub struct Refusal {
    /// A line for the log, the first time this (cmd, code) is refused in a session.
    pub log: Option<String>,
    /// The error to show: a user action failed.
    pub user_error: Option<String>,
}

impl PedalSession {
    /// A new USB session (connect, reconnect, disconnect).
    pub fn reset(&mut self) {
        *self = Self::default();
    }

    /// The pedal answered HELLO. Returns whether to ask for its preset names.
    pub fn on_hello(&mut self, hello: HelloReply) -> bool {
        self.hello = Some(hello);
        self.names_supported()
    }

    /// The pedal stores display names (PRESET_SET_NAME): firmware v1.3.46 or later speaking
    /// protocol v1 with the preset-names feature. Older firmware doesn't answer HELLO at all.
    pub fn names_supported(&self) -> bool {
        self.hello.as_ref().is_some_and(|h| h.proto_major == PROTO_MAJOR && h.fw >= SESSION_FW && h.has(FEATURE_PRESET_NAMES))
    }

    /// The pedal's preset list (after PRESETS_GET, and whenever a preset was renamed, filled or
    /// cleared).
    pub fn on_presets(&mut self, slots: &[PresetEntry]) {
        let mut mask = 0u16;
        for (i, entry) in slots.iter().enumerate().take(SLOTS) {
            if entry.filled {
                mask |= 1u16 << i;
            }
            if self.pending[i] == 0 {
                self.names[i] = Some(entry.name.clone());
            }
        }
        self.filled_mask = Some(mask);
    }

    /// The display name the pedal reported for `slot`, if known and non-empty.
    pub fn name(&self, slot: u8) -> Option<&str> {
        self.names
            .get(slot as usize)
            .and_then(|o| o.as_deref())
            .map(str::trim)
            .filter(|s| !s.is_empty())
    }

    /// Number of slots the pedal reported as filled (`0` before first PRESETS reply).
    pub fn filled_count(&self) -> usize {
        self.filled_mask.map_or(0, |m| m.count_ones() as usize)
    }

    /// A capture was uploaded into slot `slot` (NAM 1) as `upload_name`: the pedal replaced the
    /// preset's display name with it.
    pub fn on_capture_uploaded(&mut self, slot: u8, upload_name: &str) {
        if let Some(n) = self.names.get_mut(slot as usize) {
            *n = Some(proto::pedal_name(upload_name, PRESET_NAME_MAX));
        }
    }

    /// Slot `slot` was overwritten on the pedal by a clone into it: its stored name is whatever
    /// came with that.
    pub fn forget_name(&mut self, slot: u8) {
        if let Some(n) = self.names.get_mut(slot as usize) {
            *n = None;
        }
    }

    /// The name to write to slot `slot` so the pedal shows `display_name`, if it has to be
    /// written: names are supported, the name isn't empty (an empty one leaves the pedal's
    /// upload name) and it differs from what the pedal holds. Records it as written.
    pub fn name_to_write(&mut self, slot: u8, display_name: &str) -> Option<String> {
        let i = slot as usize;
        if i >= SLOTS || !self.names_supported() {
            return None;
        }
        let name = proto::pedal_name(display_name, PRESET_NAME_MAX);
        if name.is_empty() || self.names[i].as_deref() == Some(name.as_str()) {
            return None;
        }
        self.names[i] = Some(name.clone());
        self.pending[i] = self.pending[i].saturating_add(1);
        Some(name)
    }

    /// PRESET_NAME_ACK. Returns the error to show when the name couldn't be stored.
    pub fn on_name_ack(&mut self, slot: u8, status: PresetNameStatus) -> Option<String> {
        let i = slot as usize;
        if i >= SLOTS {
            return None;
        }
        self.pending[i] = self.pending[i].saturating_sub(1);
        match status {
            // Not installed: a RAM test boot keeps it until power off, as it keeps everything.
            PresetNameStatus::Stored | PresetNameStatus::NotInstalled => None,
            PresetNameStatus::SlotEmpty => {
                self.names[i] = None;
                None
            }
            PresetNameStatus::FlashFailed => {
                self.names[i] = None;
                Some(format!(
                    "The pedal couldn't save the name of preset {} to its flash. The preset itself is unchanged; save it again to retry.",
                    i + 1
                ))
            }
            PresetNameStatus::Other(code) => {
                self.names[i] = None;
                self.log_once(proto::REPLY_PRESET_NAME_ACK, code)
                    .then(|| eprintln!("ToneX: preset name for slot {} not stored (status {code})", i + 1));
                None
            }
        }
    }

    /// The app's firmware install or backup job gave the connection back. Its worker read every
    /// event meanwhile, so name writes still waiting for their ack may have been refused as busy:
    /// they go out again ([`Self::take_retries`]).
    pub fn on_flash_job_done(&mut self) {
        self.drop_pending(true);
    }

    /// The slots whose name writes to send again, now.
    pub fn take_retries(&mut self) -> Vec<u8> {
        let slots = (0..SLOTS as u8).filter(|&i| self.retry[i as usize]).collect();
        self.retry = [false; SLOTS];
        slots
    }

    /// The pending name writes won't be acknowledged: what the pedal holds is unknown again (so
    /// the next save, rename or push writes it).
    fn drop_pending(&mut self, retry: bool) {
        for i in 0..SLOTS {
            if self.pending[i] > 0 {
                self.pending[i] = 0;
                self.names[i] = None;
                self.retry[i] |= retry;
            }
        }
    }

    /// ERROR from the pedal: `cmd` refused with `code`.
    pub fn on_error(&mut self, cmd: u8, code: PedalErrorCode) -> Refusal {
        if cmd == proto::CMD_PRESET_SET_NAME {
            // Refused in any role while a firmware install or backup runs: sent again when it's
            // done, never shown as an error (the preset itself was saved).
            self.drop_pending(code == PedalErrorCode::Busy);
        }
        let log = self.log_once(cmd, code.wire()).then(|| format!("ToneX refused command 0x{cmd:02X}: {}", code_text(code)));
        let user_error = match (code, user_action(cmd)) {
            (PedalErrorCode::NotAllowed, Some(action)) => Some(format!(
                "The pedal refused {action}: it didn't count this connection as its editor. OpenRig has registered again; please try once more."
            )),
            (PedalErrorCode::Busy, Some(action)) => {
                Some(format!("The pedal is busy with a firmware install or backup, so {action} didn't happen. Try again once it's done."))
            }
            _ => None,
        };
        Refusal { log, user_error }
    }

    fn log_once(&mut self, cmd: u8, code: u8) -> bool {
        self.logged.insert((cmd, code))
    }
}

fn code_text(code: PedalErrorCode) -> String {
    match code {
        PedalErrorCode::UnknownCommand => "unknown command".into(),
        PedalErrorCode::NotAllowed => "not allowed in this session's role".into(),
        PedalErrorCode::TooShort => "payload too short".into(),
        PedalErrorCode::Busy => "busy (firmware install or backup running)".into(),
        PedalErrorCode::Other(c) => format!("code {c}"),
    }
}

/// The user action a private command carries out, for commands whose refusal means something the
/// user asked for didn't happen. Background traffic (state requests, live parameter edits that
/// the next sync repeats, barriers, preset names) isn't listed: its refusal is logged only.
fn user_action(cmd: u8) -> Option<&'static str> {
    Some(match cmd {
        0x10..=0x13 => "the capture upload",
        0x15 | 0x16 => "the cab IR upload",
        0x17 => "clearing the cab IR",
        0x20 => "saving the preset",
        0x21 => "copying the preset",
        0x23 => "changing the autosave setting",
        0x35 => "writing the preset",
        0x7F => "the restart",
        _ => return None,
    })
}

/// The error a flash backup, install or restore stops with when the pedal refused one of its
/// commands (`0x40..=0x4B`), or `None` for any other event.
pub fn flash_refusal(ev: &TonexEvent) -> Option<String> {
    let TonexEvent::PedalError { cmd, code } = *ev else {
        return None;
    };
    if !(0x40..=0x4B).contains(&cmd) {
        return None;
    }
    Some(match code {
        PedalErrorCode::Busy => "The pedal is busy with another firmware install or backup. Wait for it to finish, then try again.".into(),
        PedalErrorCode::NotAllowed => {
            "The pedal refused the flash command: it didn't count this connection as its editor. OpenRig has registered again; please try once more.".into()
        }
        other => format!("The pedal refused flash command 0x{cmd:02X} ({}). Reload the firmware in Step 1 and try again.", code_text(other)),
    })
}

/// The next event for a flash job's wait loop; `Err` when the pedal refused one of the job's
/// commands ([`flash_refusal`]), so the job stops at once instead of timing out.
pub fn poll_flash(dev: &TonexMidi, timeout: Duration) -> Result<Option<TonexEvent>, String> {
    match dev.poll_timeout(timeout) {
        Some(ev) => flash_refusal(&ev).map_or(Ok(Some(ev)), Err),
        None => Ok(None),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hello(fw: (u8, u8, u8), features: u16) -> HelloReply {
        HelloReply { proto_major: 1, proto_minor: 0, role: 1, fw, slots: 16, active_slot: 0, blocks: 14, features, installed: true }
    }

    fn entry(name: &str) -> PresetEntry {
        PresetEntry { filled: !name.is_empty(), unsaved: false, name: name.into() }
    }

    fn ready() -> PedalSession {
        let mut s = PedalSession::default();
        assert!(s.on_hello(hello((1, 3, 46), FEATURE_PRESET_NAMES)));
        s
    }

    #[test]
    fn names_need_a_hello_with_the_feature_on_new_enough_firmware() {
        let mut s = PedalSession::default();
        assert_eq!(s.name_to_write(0, "Lead"), None, "no HELLO_REPLY: older firmware");
        assert!(!s.on_hello(hello((1, 3, 45), FEATURE_PRESET_NAMES)));
        assert!(!s.on_hello(hello((1, 3, 46), 0)));
        assert!(!s.on_hello(HelloReply { proto_major: 2, ..hello((1, 3, 46), FEATURE_PRESET_NAMES) }));
        assert_eq!(s.name_to_write(0, "Lead"), None);
        assert!(s.on_hello(hello((1, 3, 46), FEATURE_PRESET_NAMES)));
        assert_eq!(s.name_to_write(0, "Lead").as_deref(), Some("Lead"));
        s.reset();
        assert_eq!(s.name_to_write(0, "Lead"), None, "a new session starts unknown");
    }

    #[test]
    fn a_name_is_written_only_when_it_changed() {
        let mut s = ready();
        s.on_presets(&[entry("Lead"), entry("Crunch.namb")]);
        assert_eq!(s.name_to_write(0, "Lead"), None);
        assert_eq!(s.name_to_write(0, "  Lead  "), None, "compared as the pedal stores it");
        assert_eq!(s.name_to_write(1, "Crunch").as_deref(), Some("Crunch"));
        assert_eq!(s.name_to_write(1, "Crunch"), None, "already sent");
        assert_eq!(s.name_to_write(2, "A very long preset name indeed").as_deref(), Some("A very long preset"));
        assert_eq!(s.name_to_write(3, "   "), None, "empty: the pedal keeps its upload name");
        assert_eq!(s.name_to_write(16, "x"), None);
    }

    #[test]
    fn clones_make_the_name_unknown() {
        let mut s = ready();
        s.on_presets(&[entry("Lead")]);
        s.forget_name(0);
        assert_eq!(s.name_to_write(0, "Lead").as_deref(), Some("Lead"));
    }

    /// A NAM 1 upload replaces the display name with the upload name: written back only when the
    /// app's name differs.
    #[test]
    fn a_capture_upload_replaces_the_name() {
        let mut s = ready();
        s.on_presets(&[entry("Lead")]);
        s.on_capture_uploaded(0, "Plexi Crunch.namb");
        assert_eq!(s.name_to_write(0, "Lead").as_deref(), Some("Lead"));
        s.on_capture_uploaded(1, "Crème Lead");
        assert_eq!(s.name_to_write(1, "Creme Lead"), None, "same name as uploaded");
        s.on_capture_uploaded(2, "A very long capture file name");
        assert_eq!(s.name_to_write(2, "A very long capture"), None, "compared as the pedal cut it");
    }

    #[test]
    fn a_presets_list_older_than_a_write_does_not_undo_it() {
        let mut s = ready();
        s.on_presets(&[entry("Old")]);
        assert!(s.name_to_write(0, "New").is_some());
        s.on_presets(&[entry("Old")]); // sent before the pedal handled the write
        assert_eq!(s.name_to_write(0, "New"), None);
        assert_eq!(s.on_name_ack(0, PresetNameStatus::Stored), None);
        s.on_presets(&[entry("New")]);
        assert_eq!(s.name_to_write(0, "New"), None);
        s.on_presets(&[entry("Renamed on the pedal")]);
        assert_eq!(s.name_to_write(0, "New").as_deref(), Some("New"));
    }

    #[test]
    fn acks() {
        let mut s = ready();
        assert!(s.name_to_write(0, "A").is_some());
        assert_eq!(s.on_name_ack(0, PresetNameStatus::NotInstalled), None, "RAM test boot: fine, silently");
        assert!(s.name_to_write(1, "B").is_some());
        let err = s.on_name_ack(1, PresetNameStatus::FlashFailed).expect("the user sees a flash failure");
        assert!(err.contains("preset 2"), "{err}");
        assert_eq!(s.name_to_write(1, "B").as_deref(), Some("B"), "and the next save retries");
        assert!(s.name_to_write(2, "C").is_some());
        assert_eq!(s.on_name_ack(2, PresetNameStatus::SlotEmpty), None);
        assert_eq!(s.name_to_write(2, "C").as_deref(), Some("C"));
    }

    #[test]
    fn refusals_are_logged_once_and_shown_when_a_user_action_failed() {
        let mut s = ready();
        let first = s.on_error(0x20, PedalErrorCode::NotAllowed);
        assert_eq!(first.log.as_deref(), Some("ToneX refused command 0x20: not allowed in this session's role"));
        assert!(first.user_error.as_deref().is_some_and(|e| e.contains("saving the preset")));
        let again = s.on_error(0x20, PedalErrorCode::NotAllowed);
        assert_eq!(again.log, None, "once per (cmd, code)");
        assert!(again.user_error.is_some(), "but every failed action is reported");
        assert!(s.on_error(0x20, PedalErrorCode::Busy).log.is_some(), "another code logs again");
        let background = s.on_error(0x33, PedalErrorCode::NotAllowed);
        assert!(background.log.is_some() && background.user_error.is_none(), "a state request is no user action");
        assert_eq!(s.on_error(0x20, PedalErrorCode::TooShort).user_error, None);
        s.reset();
        assert!(s.on_error(0x20, PedalErrorCode::NotAllowed).log.is_some(), "logged again in a new session");
    }

    #[test]
    fn a_refused_name_write_leaves_the_name_unknown_and_is_no_error() {
        let mut s = ready();
        s.on_presets(&[entry("Old")]);
        assert!(s.name_to_write(0, "New").is_some());
        assert_eq!(s.on_error(proto::CMD_PRESET_SET_NAME, PedalErrorCode::NotAllowed).user_error, None);
        assert!(s.take_retries().is_empty(), "the next save writes it");
        s.on_presets(&[entry("Old")]);
        assert_eq!(s.name_to_write(0, "New").as_deref(), Some("New"));
    }

    #[test]
    fn a_busy_name_write_goes_out_again_after_the_flash_job() {
        let mut s = ready();
        assert!(s.name_to_write(0, "A").is_some());
        assert!(s.name_to_write(3, "B").is_some());
        assert!(s.on_name_ack(3, PresetNameStatus::Stored).is_none());
        let r = s.on_error(proto::CMD_PRESET_SET_NAME, PedalErrorCode::Busy);
        assert_eq!(r.user_error, None, "busy during an install or backup is not an error");
        assert_eq!(s.take_retries(), vec![0]);
        assert!(s.take_retries().is_empty(), "once");
        assert_eq!(s.name_to_write(0, "A").as_deref(), Some("A"));
    }

    #[test]
    fn name_writes_whose_answers_the_flash_job_took_go_out_again() {
        let mut s = ready();
        assert!(s.name_to_write(5, "A").is_some());
        s.on_flash_job_done();
        assert_eq!(s.take_retries(), vec![5]);
        assert_eq!(s.name_to_write(5, "A").as_deref(), Some("A"));
        s.on_flash_job_done();
        assert_eq!(s.take_retries(), vec![5], "still unacknowledged");
        assert!(s.on_name_ack(5, PresetNameStatus::Stored).is_none());
        s.on_flash_job_done();
        assert!(s.take_retries().is_empty());
    }

    #[test]
    fn flash_jobs_stop_on_a_refusal_of_their_own_commands() {
        let busy = TonexEvent::PedalError { cmd: 0x45, code: PedalErrorCode::Busy };
        assert!(flash_refusal(&busy).is_some_and(|e| e.contains("busy")));
        assert!(flash_refusal(&TonexEvent::PedalError { cmd: 0x40, code: PedalErrorCode::NotAllowed }).is_some());
        assert_eq!(flash_refusal(&TonexEvent::PedalError { cmd: 0x20, code: PedalErrorCode::Busy }), None);
        assert_eq!(flash_refusal(&TonexEvent::SlotSelected(1)), None);
    }
}
