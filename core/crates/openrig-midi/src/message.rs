//! MIDI channel messages from controllers: parsing, and the bytes sent back for lights.

use crate::map::Control;

/// A CC value or note velocity at or above this counts as a press; below it, as a release.
///
/// This is the rule the OpenRig pedal firmware and apps already use, and the rule most MIDI gear
/// follows for switch CCs (sustain pedal: 0–63 off, 64–127 on). See [`crate::map::Mode`] for
/// what a press and a release do to an on/off target.
pub const PRESS_THRESHOLD: u8 = 64;

/// One decoded channel message. Channels are 0–15 (shown to people as 1–16).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Message {
    /// Pads, buttons and some footswitches. `velocity` 0 means release (Note Off arrives as 0).
    Note { channel: u8, note: u8, velocity: u8 },
    /// Faders, knobs, expression pedals and most footswitches.
    Cc { channel: u8, cc: u8, value: u8 },
    /// Program Change: foot controllers send it to pick a preset. It has no release.
    Program { channel: u8, program: u8 },
}

impl Message {
    /// Decodes the first message in `bytes`. Anything that isn't a Note On/Off, CC or Program
    /// Change (system messages, clock, SysEx, aftertouch, pitch bend) or that is cut short or has
    /// a data byte with the top bit set gives `None`.
    pub fn parse(bytes: &[u8]) -> Option<Message> {
        let (&status, rest) = bytes.split_first()?;
        if !(0x80..0xf0).contains(&status) {
            return None;
        }
        let channel = status & 0x0f;
        let data = |i: usize| rest.get(i).copied().filter(|b| *b < 0x80);
        match status & 0xf0 {
            0x90 => Some(Message::Note { channel, note: data(0)?, velocity: data(1)? }),
            0x80 => {
                let note = data(0)?;
                data(1)?;
                Some(Message::Note { channel, note, velocity: 0 })
            }
            0xb0 => Some(Message::Cc { channel, cc: data(0)?, value: data(1)? }),
            0xc0 => Some(Message::Program { channel, program: data(0)? }),
            _ => None,
        }
    }

    pub fn channel(self) -> u8 {
        match self {
            Message::Note { channel, .. } | Message::Cc { channel, .. } | Message::Program { channel, .. } => channel,
        }
    }

    /// The control this message comes from (a Program Change's own number, never
    /// [`Control::ProgramAny`]).
    pub fn control(self) -> Control {
        match self {
            Message::Note { channel, note, .. } => Control::Note { channel, note },
            Message::Cc { channel, cc, .. } => Control::Cc { channel, cc },
            Message::Program { channel, program } => Control::Program { channel, program },
        }
    }

    /// The 0–127 value it carries: velocity, CC value, or the program number.
    pub fn value(self) -> u8 {
        match self {
            Message::Note { velocity, .. } => velocity,
            Message::Cc { value, .. } => value,
            Message::Program { program, .. } => program,
        }
    }

    /// A press (`true`) or a release (`false`): a note with velocity above 0, a CC at
    /// [`PRESS_THRESHOLD`] or more. A Program Change is always a press.
    pub fn is_press(self) -> bool {
        match self {
            Message::Note { velocity, .. } => velocity > 0,
            Message::Cc { value, .. } => value >= PRESS_THRESHOLD,
            Message::Program { .. } => true,
        }
    }

    /// The raw bytes (2 for a Program Change, else 3).
    pub fn to_bytes(self) -> Vec<u8> {
        match self {
            Message::Note { channel, note, velocity } => vec![0x90 | (channel & 0x0f), note & 0x7f, velocity & 0x7f],
            Message::Cc { channel, cc, value } => vec![0xb0 | (channel & 0x0f), cc & 0x7f, value & 0x7f],
            Message::Program { channel, program } => vec![0xc0 | (channel & 0x0f), program & 0x7f],
        }
    }
}

impl Control {
    /// The message that sets this control's light to `value` on the controller: a Note On with
    /// `value` as velocity, or a CC with `value`. Program Changes have no light.
    pub fn light_message(self, value: u8) -> Option<[u8; 3]> {
        match self {
            Control::Note { channel, note } => Some([0x90 | (channel & 0x0f), note & 0x7f, value & 0x7f]),
            Control::Cc { channel, cc } => Some([0xb0 | (channel & 0x0f), cc & 0x7f, value & 0x7f]),
            Control::Program { .. } | Control::ProgramAny { .. } => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_notes_ccs_and_program_changes_with_their_channel() {
        assert_eq!(Message::parse(&[0x90, 36, 100]), Some(Message::Note { channel: 0, note: 36, velocity: 100 }));
        assert_eq!(Message::parse(&[0x9f, 36, 1]), Some(Message::Note { channel: 15, note: 36, velocity: 1 }));
        assert_eq!(Message::parse(&[0xb3, 7, 127]), Some(Message::Cc { channel: 3, cc: 7, value: 127 }));
        assert_eq!(Message::parse(&[0xc5, 12]), Some(Message::Program { channel: 5, program: 12 }));
    }

    #[test]
    fn note_off_and_note_on_velocity_zero_are_both_releases() {
        let off = Message::parse(&[0x82, 40, 64]).unwrap();
        let on0 = Message::parse(&[0x92, 40, 0]).unwrap();
        assert_eq!(off, Message::Note { channel: 2, note: 40, velocity: 0 });
        assert_eq!(off, on0);
        assert!(!off.is_press());
    }

    #[test]
    fn ignores_system_short_and_malformed_messages() {
        for bytes in [
            &[][..],
            &[0xf8],             // clock
            &[0xfe],             // active sensing
            &[0xf0, 0x7e, 0xf7], // SysEx
            &[0xe0, 0, 64],      // pitch bend
            &[0xa0, 60, 10],     // poly aftertouch
            &[0xd0, 10],         // channel pressure
            &[0x90, 36],         // cut short
            &[0xb0],
            &[0xc0],
            &[0x80, 36],
            &[0x24, 100],        // data byte without status
            &[0xb0, 0x80, 1],    // data byte with the top bit set
            &[0xc0, 0xff],
        ] {
            assert_eq!(Message::parse(bytes), None, "{bytes:02x?}");
        }
    }

    #[test]
    fn press_follows_the_64_threshold() {
        let cc = |value| Message::Cc { channel: 0, cc: 80, value };
        assert!(!cc(0).is_press());
        assert!(!cc(63).is_press());
        assert!(cc(64).is_press());
        assert!(cc(127).is_press());
        assert!(Message::Program { channel: 0, program: 0 }.is_press(), "program 0 is still a press");
    }

    #[test]
    fn round_trips_through_bytes_and_builds_light_messages() {
        for m in [
            Message::Note { channel: 9, note: 60, velocity: 90 },
            Message::Cc { channel: 1, cc: 64, value: 0 },
            Message::Program { channel: 15, program: 127 },
        ] {
            assert_eq!(Message::parse(&m.to_bytes()), Some(m));
        }
        assert_eq!(Control::Note { channel: 0, note: 56 }.light_message(21), Some([0x90, 56, 21]));
        assert_eq!(Control::Cc { channel: 2, cc: 10 }.light_message(127), Some([0xb2, 10, 127]));
        assert_eq!(Control::Program { channel: 0, program: 1 }.light_message(1), None);
        assert_eq!(Control::ProgramAny { channel: 0 }.light_message(1), None);
    }
}
