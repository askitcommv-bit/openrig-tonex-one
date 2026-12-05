//! ToneX One USB MIDI engine and external MIDI controller surface (e.g. Akai APC mini).

pub mod device;
pub mod map;
pub mod resample;
pub mod router;
pub mod tonex;
pub mod tonex_comp;

/// Call once from the UI (main) thread before any MIDI port is opened elsewhere.
///
/// macOS: CoreMIDI delivers device add/remove notices to the run loop of the thread where the
/// process's first MIDI client was created; a worker thread has no running run loop, so its port
/// list would never refresh after a hot-plug. Creating that first client here, on the main
/// thread whose run loop the window keeps running, keeps the ToneX One's ports appearing and
/// disappearing live. Creating a client doesn't block. Elsewhere this does nothing.
pub fn init_os_midi() {
    #[cfg(target_os = "macos")]
    thread_local! {
        static FIRST_CLIENT: Option<midir::MidiInput> = midir::MidiInput::new("openrig-device-watch").ok();
    }
    #[cfg(target_os = "macos")]
    FIRST_CLIENT.with(|_| {});
}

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
