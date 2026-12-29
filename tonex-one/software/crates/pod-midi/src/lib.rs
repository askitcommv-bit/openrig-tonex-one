//! ToneX One USB MIDI engine, and the maps and router of the external MIDI controller surface
//! (e.g. Akai APC mini; the ports themselves are openrig-midi's).

// External controllers are opened by openrig-midi's `MidiService` (every OS, Bluetooth included);
// the app's `midi_surface` runs them. This crate keeps the ToneX map, router and pedal protocol.
pub mod map;
pub mod quick_setup;
pub mod resample;
pub mod router;
pub mod tonex;
pub mod tonex_backup;
pub mod tonex_flash;
pub mod tonex_models;
pub mod tonex_out;
pub mod tonex_tempo;
pub mod tonex_proto;
pub mod tonex_cpu;
pub mod tonex_comp;
pub mod tonex_extras;
pub mod tonex_scenes;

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
    /// Program Change (preset buttons on many foot controllers).
    Pc { channel: u8, program: u8 },
    /// A MIDI Machine Control transport command (Play, Stop, Rewind…; `openrig_midi::mmc`), as a
    /// factory-fresh Line 6 FBV Shortboard MkII sends from its B, C, D and Tap buttons. From any
    /// device id. A press with no release.
    Mmc { cmd: u8 },
}

impl Message {
    pub fn parse(bytes: &[u8]) -> Option<Message> {
        if let Some(cmd) = openrig_midi::mmc::parse(bytes) {
            return Some(Message::Mmc { cmd });
        }
        let (&status, rest) = bytes.split_first()?;
        let channel = status & 0x0f;
        match (status & 0xf0, rest) {
            (0x90, [note, velocity, ..]) => Some(Message::Note { channel, note: *note, velocity: *velocity }),
            (0x80, [note, _, ..]) => Some(Message::Note { channel, note: *note, velocity: 0 }),
            (0xb0, [cc, value, ..]) => Some(Message::Cc { channel, cc: *cc, value: *value }),
            (0xc0, [program, ..]) => Some(Message::Pc { channel, program: *program }),
            _ => None,
        }
    }

    pub fn control(self) -> map::Control {
        match self {
            Message::Note { channel, note, .. } => map::Control::Note { channel, note },
            Message::Cc { channel, cc, .. } => map::Control::Cc { channel, cc },
            Message::Pc { channel, program } => map::Control::Pc { channel, program },
            Message::Mmc { cmd } => map::Control::Mmc { cmd },
        }
    }

    /// A press (Note On, CC value 64 and up, any program change or MMC command) rather than a release.
    pub fn is_press(self) -> bool {
        match self {
            Message::Note { velocity, .. } => velocity > 0,
            Message::Cc { value, .. } => value >= 64,
            Message::Pc { .. } | Message::Mmc { .. } => true,
        }
    }
}
