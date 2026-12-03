//! ToneX One USB MIDI engine and external MIDI controller surface (e.g. Akai APC mini).

pub mod device;
pub mod map;
pub mod resample;
pub mod router;
pub mod tonex;

/// One decoded MIDI message from an external controller.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Message {
    /// Pads and buttons. `velocity` 0 means release.
    Note { channel: u8, note: u8, velocity: u8 },
    /// Faders and knobs.
    Cc { channel: u8, cc: u8, value: u8 },
}

impl Message {
    pub fn parse(bytes: &[u8]) -> Option<Message> {
        let (&status, rest) = bytes.split_first()?;
        let channel = status & 0x0f;
        match (status & 0xf0, rest) {
            (0x90, [note, velocity, ..]) => Some(Message::Note { channel, note: *note, velocity: *velocity }),
            (0x80, [note, _, ..]) => Some(Message::Note { channel, note: *note, velocity: 0 }),
            (0xb0, [cc, value, ..]) => Some(Message::Cc { channel, cc: *cc, value: *value }),
            _ => None,
        }
    }

    pub fn control(self) -> map::Control {
        match self {
            Message::Note { channel, note, .. } => map::Control::Note { channel, note },
            Message::Cc { channel, cc, .. } => map::Control::Cc { channel, cc },
        }
    }
}
