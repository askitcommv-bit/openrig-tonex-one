//! MIDI Machine Control (MMC): the transport commands (Play, Stop, Rewind…) some foot
//! controllers send instead of a CC or a note. A factory-fresh Line 6 FBV Shortboard MkII on USB
//! does: only its A button sends a CC; B, C, D and Tap send MMC Play, Stop, Rewind and Fast
//! Forward.
//!
//! A command is the universal real-time SysEx `F0 7F <device id> 06 <command> F7`. The device id
//! says which device should obey (`7F` = all); OpenRig obeys every id, so a command is the same
//! control whatever id the controller sends (as a control set to "any channel"). A command is a
//! press with no release: like a program change, it has no tap / hold, no on/off by value and no
//! light.
//!
//! Hardware-agnostic: an app turns [`parse`]'s command into its own control type.

/// Device id meaning "all devices", what most controllers send.
pub const ALL_DEVICES: u8 = 0x7F;

/// The commands controllers send, in the order an app offers them.
pub const COMMANDS: [u8; 13] = [0x02, 0x01, 0x09, 0x05, 0x04, 0x06, 0x07, 0x08, 0x03, 0x0A, 0x0B, 0x0C, 0x0D];

/// The command of an MMC message (`F0 7F <any device id> 06 <command> F7`), for the commands that
/// carry no data (0x01..=0x3F). `None` for anything else, other SysEx included.
pub fn parse(bytes: &[u8]) -> Option<u8> {
    match *bytes {
        [0xF0, 0x7F, device, 0x06, cmd, 0xF7] if device < 0x80 && (0x01..=0x3F).contains(&cmd) => Some(cmd),
        _ => None,
    }
}

/// The message for `cmd` to `device` ([`ALL_DEVICES`] for every device).
pub fn message(cmd: u8, device: u8) -> [u8; 6] {
    [0xF0, 0x7F, device & 0x7F, 0x06, cmd & 0x7F, 0xF7]
}

/// The command's name, e.g. "Play"; unnamed ones as "Command 0x2A".
pub fn name(cmd: u8) -> String {
    match cmd {
        0x01 => "Stop",
        0x02 => "Play",
        0x03 => "Deferred Play",
        0x04 => "Fast Forward",
        0x05 => "Rewind",
        0x06 => "Record",
        0x07 => "Record Exit",
        0x08 => "Record Pause",
        0x09 => "Pause",
        0x0A => "Eject",
        0x0B => "Chase",
        0x0C => "Error Reset",
        0x0D => "MMC Reset",
        _ => return format!("Command 0x{cmd:02X}"),
    }
    .to_string()
}

/// How a control is named in lists and badges: "MMC Play".
pub fn label(cmd: u8) -> String {
    format!("MMC {}", name(cmd))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_transport_command_parses_for_any_device_id() {
        for (cmd, label_text) in [
            (0x01, "MMC Stop"),
            (0x02, "MMC Play"),
            (0x03, "MMC Deferred Play"),
            (0x04, "MMC Fast Forward"),
            (0x05, "MMC Rewind"),
            (0x06, "MMC Record"),
            (0x07, "MMC Record Exit"),
            (0x09, "MMC Pause"),
        ] {
            assert_eq!(parse(&message(cmd, ALL_DEVICES)), Some(cmd), "{label_text}");
            assert_eq!(parse(&message(cmd, 0x10)), Some(cmd), "a specific device id is the same command");
            assert_eq!(parse(&message(cmd, 0x00)), Some(cmd));
            assert_eq!(label(cmd), label_text);
        }
        for cmd in COMMANDS {
            assert_eq!(parse(&message(cmd, ALL_DEVICES)), Some(cmd));
            assert!(!name(cmd).starts_with("Command"), "every offered command has a name");
        }
    }

    #[test]
    fn other_sysex_is_not_mmc() {
        assert_eq!(parse(&[0xF0, 0x7F, 0x7F, 0x06, 0x02]), None, "unterminated");
        assert_eq!(parse(&[0xF0, 0x7E, 0x7F, 0x06, 0x02, 0xF7]), None, "non-real-time");
        assert_eq!(parse(&[0xF0, 0x7F, 0x7F, 0x07, 0x02, 0xF7]), None, "MMC response, not a command");
        assert_eq!(parse(&[0xF0, 0x7F, 0x7F, 0x06, 0x44, 0x06, 0x01, 0xF7]), None, "commands with data aren't buttons");
        assert_eq!(parse(&[0xF0, 0x7F, 0x7F, 0x06, 0x00, 0xF7]), None);
        assert_eq!(parse(&[0xF0, 0x7D, 0x4E, 0x32, 0x7F, 0x53, 0x44, 0x50, 0xF7]), None, "OpenRig's own SysEx");
        assert_eq!(parse(&[0xB0, 64, 127]), None);
        assert_eq!(name(0x2A), "Command 0x2A");
    }
}
