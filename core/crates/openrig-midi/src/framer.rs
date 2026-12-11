//! Turns a raw MIDI byte stream into whole messages.
//!
//! midir hands over one complete message per callback. Some OS MIDI layers don't: Android's
//! `android.media.midi` delivers whatever bytes arrived, so a long SysEx can come in several
//! pieces, and one delivery can hold several messages. [`MidiFramer`] puts them back together,
//! so everything above the port layer sees the same whole messages on every OS.
//!
//! Rules (MIDI 1.0):
//! - Real-time bytes (`F8`..`FF`) are messages of their own, delivered at once, even in the middle
//!   of a SysEx or a channel message, which they don't disturb.
//! - A SysEx runs from `F0` to `F7`. A status byte other than real-time before the `F7` ends it
//!   unfinished; the unfinished part is dropped.
//! - Channel messages may use running status (data bytes without a repeated status byte).
//! - System common messages (`F1`..`F6`) cancel running status.

/// Longest SysEx kept. Anything longer is dropped whole rather than growing without limit on a
/// stream that never sends its `F7`.
pub const MAX_SYSEX: usize = 1 << 20;

/// See the [module docs](self).
#[derive(Debug, Default)]
pub struct MidiFramer {
    /// The message being collected: a SysEx from `F0`, or a channel / system common message.
    buf: Vec<u8>,
    /// Data bytes the message in `buf` still needs (channel / system common only).
    need: usize,
    in_sysex: bool,
    /// The SysEx in progress grew past [`MAX_SYSEX`]: skip to its end.
    overflow: bool,
    /// The last channel status byte, for running status.
    running: Option<u8>,
}

/// Data bytes after status byte `status` (`None`: not a status that starts a counted message).
fn data_len(status: u8) -> Option<usize> {
    match status {
        0x80..=0xBF | 0xE0..=0xEF => Some(2),
        0xC0..=0xDF => Some(1),
        0xF1 | 0xF3 => Some(1),
        0xF2 => Some(2),
        0xF6 => Some(0),
        _ => None,
    }
}

impl MidiFramer {
    pub fn new() -> Self {
        Self::default()
    }

    /// Feeds the next piece of the stream; `emit` gets every message it completes, in order.
    pub fn push(&mut self, bytes: &[u8], mut emit: impl FnMut(&[u8])) {
        for &b in bytes {
            if b >= 0xF8 {
                emit(&[b]);
                continue;
            }
            if b == 0xF0 {
                self.buf.clear();
                self.buf.push(b);
                self.in_sysex = true;
                self.overflow = false;
                self.running = None;
                continue;
            }
            if b == 0xF7 {
                if self.in_sysex && !self.overflow {
                    self.buf.push(b);
                    emit(&self.buf);
                }
                self.buf.clear();
                self.in_sysex = false;
                self.overflow = false;
                continue;
            }
            if b >= 0x80 {
                // Any other status byte: ends an unfinished SysEx, starts a new message.
                self.in_sysex = false;
                self.overflow = false;
                self.buf.clear();
                self.running = (b < 0xF0).then_some(b);
                match data_len(b) {
                    Some(0) => emit(&[b]),
                    Some(n) => {
                        self.buf.push(b);
                        self.need = n;
                    }
                    None => {} // F4 / F5: undefined, ignored.
                }
                continue;
            }
            // A data byte.
            if self.in_sysex {
                if self.overflow {
                    continue;
                }
                if self.buf.len() >= MAX_SYSEX {
                    self.overflow = true;
                    self.buf = Vec::new();
                    continue;
                }
                self.buf.push(b);
                continue;
            }
            if self.buf.is_empty() {
                // Running status: the data starts a new message with the last channel status.
                let Some(status) = self.running else { continue };
                self.buf.push(status);
                self.need = data_len(status).unwrap_or(0);
            }
            self.buf.push(b);
            self.need = self.need.saturating_sub(1);
            if self.need == 0 {
                emit(&self.buf);
                self.buf.clear();
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn frame(pieces: &[&[u8]]) -> Vec<Vec<u8>> {
        let mut f = MidiFramer::new();
        let mut out = Vec::new();
        for p in pieces {
            f.push(p, |m| out.push(m.to_vec()));
        }
        out
    }

    #[test]
    fn sysex_split_across_deliveries() {
        let msg: Vec<u8> = std::iter::once(0xF0).chain((0..1200).map(|i| (i % 128) as u8)).chain([0xF7]).collect();
        let pieces: Vec<&[u8]> = msg.chunks(37).collect();
        assert_eq!(frame(&pieces), vec![msg.clone()]);
        // One byte at a time too.
        let singles: Vec<&[u8]> = msg.chunks(1).collect();
        assert_eq!(frame(&singles), vec![msg]);
    }

    #[test]
    fn several_messages_in_one_delivery() {
        let out = frame(&[&[0xF0, 0x7D, 1, 0xF7, 0xC0, 5, 0xB0, 7, 100, 0xF0, 0x7D, 2, 0xF7]]);
        assert_eq!(out, vec![vec![0xF0, 0x7D, 1, 0xF7], vec![0xC0, 5], vec![0xB0, 7, 100], vec![0xF0, 0x7D, 2, 0xF7]]);
    }

    #[test]
    fn real_time_inside_sysex_and_channel_messages() {
        let out = frame(&[&[0xF0, 1, 0xF8, 2], &[0xFE, 0xF7, 0x90, 60, 0xF8, 100]]);
        assert_eq!(out, vec![vec![0xF8], vec![0xFE], vec![0xF0, 1, 2, 0xF7], vec![0xF8], vec![0x90, 60, 100]]);
    }

    #[test]
    fn running_status() {
        let out = frame(&[&[0xB0, 1, 10, 2, 20], &[3], &[30, 0xC1, 4, 5]]);
        assert_eq!(out, vec![vec![0xB0, 1, 10], vec![0xB0, 2, 20], vec![0xB0, 3, 30], vec![0xC1, 4], vec![0xC1, 5]]);
    }

    #[test]
    fn unfinished_sysex_is_dropped() {
        let out = frame(&[&[0xF0, 1, 2, 0xB0, 7, 9, 0xF7, 5]]);
        assert_eq!(out, vec![vec![0xB0, 7, 9]]);
    }

    #[test]
    fn system_common_cancels_running_status() {
        let out = frame(&[&[0x90, 60, 1, 0xF3, 4, 61, 2, 0xF6]]);
        assert_eq!(out, vec![vec![0x90, 60, 1], vec![0xF3, 4], vec![0xF6]]);
    }

    #[test]
    fn stray_data_and_f7_are_ignored() {
        assert!(frame(&[&[1, 2, 0xF7, 3]]).is_empty());
    }
}
