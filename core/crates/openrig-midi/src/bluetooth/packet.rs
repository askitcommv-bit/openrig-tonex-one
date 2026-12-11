//! The MIDI over Bluetooth LE packet format (BLE-MIDI 1.0): what travels in the MIDI I/O
//! characteristic's notifications and writes.
//!
//! ```text
//! packet  = header (timestamp-low message)+ | header sysex-continuation
//! header  = 0b10hh_hhhh        (timestamp bits 12..7)
//! ts-low  = 0b1lll_llll        (timestamp bits 6..0), before every status byte
//! ```
//!
//! Inside a packet a message may use running status (data bytes right after a timestamp, or
//! right after the previous message with no timestamp at all). SysEx can run over several
//! packets: a continuation packet carries the header and then data bytes straight away, and the
//! closing `F7` gets its own timestamp. Real-time bytes (clock, start, stop…) can appear anywhere,
//! inside a SysEx too, each with a timestamp.
//!
//! [`Decoder`] turns notifications back into whole MIDI messages (one call per message, like
//! midir's callback); [`encode`] builds packets for one outgoing message.
//!
//! The peripheral side (a phone sending to a host, `android::peripheral`) sends many messages a
//! second over a link that takes one notification at a time: [`encode_many`] packs several
//! messages per packet, and [`OutQueue`] holds them while a notification is in flight, keeping
//! only the newest value of a fader or knob.

/// Rebuilds whole MIDI messages from BLE-MIDI packets. One per connection: running status and a
/// SysEx in progress carry over from one packet to the next.
#[derive(Debug, Default)]
pub struct Decoder {
    /// The channel-message status in force for running status.
    running: Option<u8>,
    /// The message being collected (status first).
    msg: Vec<u8>,
    /// Bytes `msg` needs to be whole.
    need: usize,
    /// A SysEx in progress (from its `F0`).
    sysex: Option<Vec<u8>>,
}

/// SysEx longer than this is dropped (a broken stream would otherwise grow without end).
const MAX_SYSEX: usize = 64 * 1024;

/// Length of a message by its status byte (`None` for SysEx start / end).
fn message_len(status: u8) -> Option<usize> {
    match status {
        0x80..=0xBF | 0xE0..=0xEF => Some(3),
        0xC0..=0xDF => Some(2),
        0xF1 | 0xF3 => Some(2),
        0xF2 => Some(3),
        0xF6 | 0xF8..=0xFF => Some(1),
        _ => None, // F0, F7 and the undefined F4/F5
    }
}

impl Decoder {
    pub fn new() -> Self {
        Self::default()
    }

    /// Feeds one notification, calling `out` for each whole message it completes. A malformed
    /// packet (no header) is dropped whole; it doesn't disturb running status.
    pub fn push(&mut self, packet: &[u8], mut out: impl FnMut(&[u8])) {
        if packet.len() < 2 || packet[0] & 0xC0 != 0x80 {
            return;
        }
        let mut after_ts = false;
        let last = packet.len() - 1;
        for (i, &b) in packet.iter().enumerate().skip(1) {
            if b == 0xF7 && !after_ts && i == last && self.sysex.is_some() {
                // Off-spec but seen in the wild: a SysEx's closing F7 with no timestamp before it.
                self.status(b, &mut out);
            } else if after_ts {
                after_ts = false;
                if b & 0x80 != 0 {
                    self.status(b, &mut out);
                } else {
                    self.data(b, &mut out);
                }
            } else if b & 0x80 != 0 {
                after_ts = true; // a timestamp-low byte; what follows is a status or running data
            } else {
                self.data(b, &mut out);
            }
        }
    }

    fn status(&mut self, b: u8, out: &mut impl FnMut(&[u8])) {
        match b {
            0xF8..=0xFF => out(&[b]), // real-time: touches neither running status nor a SysEx
            0xF0 => {
                self.running = None;
                self.msg.clear();
                self.sysex = Some(vec![0xF0]);
            }
            0xF7 => {
                if let Some(mut s) = self.sysex.take() {
                    s.push(0xF7);
                    out(&s);
                }
            }
            _ => {
                self.sysex = None;
                let Some(len) = message_len(b) else {
                    self.running = None;
                    self.msg.clear();
                    return;
                };
                self.running = (b < 0xF0).then_some(b);
                self.msg.clear();
                self.msg.push(b);
                self.need = len;
                if len == 1 {
                    out(&self.msg); // tune request
                    self.msg.clear();
                }
            }
        }
    }

    fn data(&mut self, b: u8, out: &mut impl FnMut(&[u8])) {
        if let Some(s) = self.sysex.as_mut() {
            if s.len() < MAX_SYSEX {
                s.push(b);
            } else {
                self.sysex = None;
            }
            return;
        }
        if self.msg.is_empty() {
            let Some(status) = self.running else { return };
            self.msg.push(status);
            self.need = message_len(status).unwrap_or(1);
        }
        self.msg.push(b);
        if self.msg.len() >= self.need {
            out(&self.msg);
            self.msg.clear();
        }
    }
}

/// Packets carrying one whole MIDI message, stamped `ms` (any running millisecond clock; only its
/// low 13 bits travel). `payload` is the most bytes one packet may carry (ATT MTU − 3; 20 on a
/// default link). A message that fits goes in one packet; a long SysEx is split.
pub fn encode(message: &[u8], ms: u32, payload: usize) -> Vec<Vec<u8>> {
    encode_many([(timestamp(u64::from(ms)), message)], payload)
}

/// Payload of a packet at the default ATT MTU of 23 bytes. Hosts usually negotiate more.
pub const MIN_PAYLOAD: usize = 20;

/// The 13-bit BLE-MIDI timestamp of a millisecond clock (only the low 13 bits travel).
pub fn timestamp(ms: u64) -> u16 {
    (ms & 0x1FFF) as u16
}

fn header(ts: u16) -> u8 {
    0x80 | ((ts >> 7) & 0x3F) as u8
}

fn ts_low(ts: u16) -> u8 {
    0x80 | (ts & 0x7F) as u8
}

/// Packs whole MIDI messages (status byte first; a SysEx from `F0` to `F7`) into as few packets
/// of at most `payload` bytes (at least 5, a channel message's packet) as they fit. Each is `(timestamp,
/// bytes)`, timestamps from [`timestamp`], in send order; messages without a status byte are
/// skipped. Every message carries its own status byte (no running status), so a host that loses
/// a packet can't misread the next one. A SysEx longer than a packet continues in the next ones.
pub fn encode_many<'a>(messages: impl IntoIterator<Item = (u16, &'a [u8])>, payload: usize) -> Vec<Vec<u8>> {
    let payload = payload.max(5);
    let mut packets: Vec<Vec<u8>> = Vec::new();
    let mut cur: Vec<u8> = Vec::new();
    for (ts, msg) in messages {
        if msg.first().is_none_or(|b| b & 0x80 == 0) {
            continue;
        }
        let ts = ts & 0x1FFF;
        if msg[0] == 0xF0 {
            // F0 and the data fill packets; F7 needs a timestamp byte of its own.
            let mut rest = &msg[..msg.len() - usize::from(msg.last() == Some(&0xF7))];
            if cur.is_empty() || cur.len() + 2 > payload {
                flush(&mut packets, &mut cur);
                cur.push(header(ts));
            }
            cur.push(ts_low(ts));
            loop {
                let n = (payload - cur.len()).min(rest.len());
                cur.extend_from_slice(&rest[..n]);
                rest = &rest[n..];
                if rest.is_empty() {
                    break;
                }
                flush(&mut packets, &mut cur);
                cur.push(header(ts));
            }
            if cur.len() + 2 > payload {
                flush(&mut packets, &mut cur);
                cur.push(header(ts));
            }
            cur.extend_from_slice(&[ts_low(ts), 0xF7]);
            continue;
        }
        if cur.is_empty() || cur.len() + 1 + msg.len() > payload {
            flush(&mut packets, &mut cur);
            cur.push(header(ts));
        }
        cur.push(ts_low(ts));
        cur.extend_from_slice(msg);
    }
    flush(&mut packets, &mut cur);
    packets
}

fn flush(packets: &mut Vec<Vec<u8>>, cur: &mut Vec<u8>) {
    if cur.len() > 1 {
        packets.push(std::mem::take(cur));
    } else {
        cur.clear();
    }
}

/// Messages waiting for the link, sent a packet at a time as the link confirms the last one
/// (Android's GATT server wants each notification confirmed before the next).
///
/// A continuous control (a fader, a knob) only needs its newest value: [`OutQueue::push`] with
/// `coalesce` replaces a queued message of the same kind (status byte and, for CC and poly
/// pressure, the controller or note) instead of queueing another, so a fast fader never builds a
/// backlog. Presses (`coalesce = false`) always go out, each one, in order.
#[derive(Debug, Default)]
pub struct OutQueue {
    queue: Vec<(u16, Vec<u8>, bool)>,
}

impl OutQueue {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn is_empty(&self) -> bool {
        self.queue.is_empty()
    }

    pub fn len(&self) -> usize {
        self.queue.len()
    }

    pub fn clear(&mut self) {
        self.queue.clear();
    }

    fn same_kind(a: &[u8], b: &[u8]) -> bool {
        if a.is_empty() || a[0] != b.first().copied().unwrap_or(0) {
            return false;
        }
        match a[0] & 0xF0 {
            0xB0 | 0xA0 => a.get(1) == b.get(1),
            0xE0 | 0xD0 => true,
            _ => false,
        }
    }

    /// Queues one whole message at timestamp `ts`. Only CC, poly pressure, channel pressure and
    /// pitch bend ever merge (each keeps its own status byte); a SysEx or a note never does, and
    /// nothing merges across one.
    pub fn push(&mut self, ts: u16, msg: &[u8], coalesce: bool) {
        let coalesce = coalesce && matches!(msg.first().map(|b| b & 0xF0), Some(0xA0 | 0xB0 | 0xD0 | 0xE0));
        if coalesce {
            // Only past the last press: a press and the values around it keep their order.
            let start = self.queue.iter().rposition(|(_, _, c)| !c).map_or(0, |i| i + 1);
            if let Some(slot) = self.queue[start..].iter_mut().find(|(_, m, _)| Self::same_kind(m, msg)) {
                slot.0 = ts;
                slot.1.clear();
                slot.1.extend_from_slice(msg);
                return;
            }
        }
        self.queue.push((ts, msg.to_vec(), coalesce));
    }

    /// The next packet: as many queued messages as fit `payload` bytes, taken off the queue. A
    /// SysEx longer than a packet goes out whole, as several packets, in order.
    pub fn take_packets(&mut self, payload: usize) -> Vec<Vec<u8>> {
        if self.queue.is_empty() {
            return Vec::new();
        }
        let payload = payload.max(5);
        let mut used = 1;
        let mut n = 0;
        for (_, m, _) in &self.queue {
            let need = if m.first() == Some(&0xF0) { m.len() + 2 } else { m.len() + 1 };
            if n > 0 && used + need > payload {
                break;
            }
            used += need;
            n += 1;
        }
        let batch: Vec<_> = self.queue.drain(..n).collect();
        encode_many(batch.iter().map(|(ts, m, _)| (*ts, m.as_slice())), payload)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn decode(packets: &[&[u8]]) -> Vec<Vec<u8>> {
        let mut d = Decoder::new();
        let mut out = Vec::new();
        for p in packets {
            d.push(p, |m| out.push(m.to_vec()));
        }
        out
    }

    #[test]
    fn one_message_per_packet() {
        assert_eq!(decode(&[&[0x80, 0x80, 0xB0, 20, 127]]), vec![vec![0xB0, 20, 127]]);
        assert_eq!(decode(&[&[0xA5, 0xC3, 0xC0, 3]]), vec![vec![0xC0, 3]]);
    }

    #[test]
    fn several_messages_with_and_without_running_status() {
        // CC, then running status with a timestamp, then running status without one, then a note.
        let p: &[u8] = &[0x80, 0x81, 0xB0, 20, 127, 0x82, 21, 0, 22, 64, 0x83, 0x90, 60, 100];
        assert_eq!(decode(&[p]), vec![vec![0xB0, 20, 127], vec![0xB0, 21, 0], vec![0xB0, 22, 64], vec![0x90, 60, 100]]);
    }

    #[test]
    fn running_status_carries_into_the_next_packet() {
        assert_eq!(
            decode(&[&[0x80, 0x80, 0x90, 60, 100], &[0x80, 0x81, 60, 0]]),
            vec![vec![0x90, 60, 100], vec![0x90, 60, 0]]
        );
    }

    #[test]
    fn sysex_over_several_packets_with_real_time_inside() {
        let out = decode(&[&[0x80, 0x80, 0xF0, 0x7E, 0x7F], &[0x80, 0x06, 0x81, 0xF8, 0x01], &[0x80, 0x02, 0x82, 0xF7]]);
        assert_eq!(out, vec![vec![0xF8], vec![0xF0, 0x7E, 0x7F, 0x06, 0x01, 0x02, 0xF7]]);
    }

    #[test]
    fn an_end_of_sysex_without_its_timestamp_still_closes_it() {
        assert_eq!(decode(&[&[0x80, 0x80, 0xF0, 1, 2, 0xF7], &[0x80, 0x80, 0xB0, 1, 2]]), vec![vec![0xF0, 1, 2, 0xF7], vec![0xB0, 1, 2]]);
    }

    #[test]
    fn real_time_does_not_break_running_status() {
        let p: &[u8] = &[0x80, 0x80, 0xB0, 1, 2, 0x81, 0xF8, 0x82, 3, 4];
        assert_eq!(decode(&[p]), vec![vec![0xB0, 1, 2], vec![0xF8], vec![0xB0, 3, 4]]);
    }

    #[test]
    fn junk_is_dropped() {
        assert!(decode(&[&[0x00, 0x90, 60, 1], &[0x80], &[0x80, 0x80, 1, 2]]).is_empty(), "no header / no running status");
        // A system common message cancels running status.
        assert_eq!(decode(&[&[0x80, 0x80, 0xB0, 1, 2, 0x80, 0xF3, 5, 9, 9]]), vec![vec![0xB0, 1, 2], vec![0xF3, 5]]);
    }

    #[test]
    fn encode_short_messages_in_one_packet() {
        assert_eq!(encode(&[0xB0, 20, 127], 0, 20), vec![vec![0x80, 0x80, 0xB0, 20, 127]]);
        let ms = 0x1ABC; // 13 bits: high 6 = 0x35, low 7 = 0x3C
        assert_eq!(encode(&[0xC0, 1], ms, 20), vec![vec![0x80 | 0x35, 0x80 | 0x3C, 0xC0, 1]]);
        assert_eq!(encode(&[0xF0, 1, 2, 0xF7], 0, 20), vec![vec![0x80, 0x80, 0xF0, 1, 2, 0x80, 0xF7]]);
        assert!(encode(&[], 0, 20).is_empty());
    }

    #[test]
    fn long_sysex_is_split_and_decodes_back() {
        let mut sx = vec![0xF0];
        sx.extend((0..100u8).map(|i| i & 0x7F));
        sx.push(0xF7);
        for payload in [5, 20, 23, 64, 101, 102, 103, 104, 244] {
            let packets = encode(&sx, 1234, payload);
            assert!(packets.iter().all(|p| p.len() <= payload && p[0] & 0xC0 == 0x80), "payload {payload}: {packets:?}");
            let refs: Vec<&[u8]> = packets.iter().map(|p| p.as_slice()).collect();
            assert_eq!(decode(&refs), vec![sx.clone()], "payload {payload}");
        }
    }

    #[test]
    fn round_trip_of_every_channel_message_kind() {
        let msgs: Vec<Vec<u8>> = vec![vec![0x80, 1, 2], vec![0x9F, 3, 4], vec![0xA0, 5, 6], vec![0xB3, 7, 8], vec![0xC4, 9], vec![0xD5, 10], vec![0xE6, 11, 12], vec![0xF8], vec![0xF2, 1, 2]];
        let mut d = Decoder::new();
        for (i, m) in msgs.iter().enumerate() {
            let mut got = Vec::new();
            for p in encode(m, i as u32 * 37, 20) {
                d.push(&p, |x| got.push(x.to_vec()));
            }
            assert_eq!(got, vec![m.clone()]);
        }
    }

    fn decode_vecs(packets: &[Vec<u8>]) -> Vec<Vec<u8>> {
        let refs: Vec<&[u8]> = packets.iter().map(|p| p.as_slice()).collect();
        decode(&refs)
    }

    #[test]
    fn encode_many_one_message_is_header_timestamp_message() {
        let p = encode_many([(0x1ABC, &[0xB0u8, 20, 127][..])], 20);
        assert_eq!(p, vec![vec![0x80 | 0x35, 0x80 | 0x3C, 0xB0, 20, 127]]);
        assert_eq!(p, encode(&[0xB0, 20, 127], 0x1ABC, 20), "same bytes as encode");
    }

    #[test]
    fn encode_many_shares_packets_until_full() {
        let msgs: Vec<[u8; 3]> = (0..10).map(|i| [0xB0, 20 + i, 64]).collect();
        let p = encode_many(msgs.iter().map(|m| (5u16, &m[..])), 20);
        // 1 header + 4 per message: 4 fit in 20 bytes.
        assert_eq!(p.len(), 3);
        assert!(p.iter().all(|x| x.len() <= 20));
        assert_eq!(decode_vecs(&p), msgs.iter().map(|m| m.to_vec()).collect::<Vec<_>>());
    }

    #[test]
    fn encode_many_long_sysex_then_a_note() {
        let mut sx = vec![0xF0u8];
        sx.extend((0..100u8).map(|i| i & 0x7F));
        sx.push(0xF7);
        let note = [0x90u8, 60, 100];
        for payload in [20, 23, 64, 101, 102, 103, 104, 244] {
            let p = encode_many([(100u16, &sx[..]), (101, &note[..])], payload);
            assert!(p.iter().all(|x| x.len() <= payload && x[0] & 0xC0 == 0x80), "payload {payload}: {p:?}");
            assert_eq!(decode_vecs(&p), vec![sx.clone(), note.to_vec()], "payload {payload}");
        }
    }

    #[test]
    fn encode_many_skips_messages_without_status() {
        let p = encode_many([(1u16, &[][..]), (1, &[5u8, 6][..]), (2, &[0xC3u8, 9][..]), (3, &[0xE0u8, 0, 0x40][..])], 64);
        assert_eq!(decode_vecs(&p), vec![vec![0xC3, 9], vec![0xE0, 0, 0x40]]);
    }

    #[test]
    fn timestamp_wraps_at_13_bits() {
        assert_eq!(timestamp(8192 + 5), 5);
        assert_eq!(timestamp(8191), 8191);
    }

    #[test]
    fn queue_keeps_only_the_newest_fader_value() {
        let mut q = OutQueue::new();
        for v in 0..50u8 {
            q.push(1, &[0xB0, 7, v], true);
        }
        q.push(1, &[0xB0, 8, 3], true);
        assert_eq!(q.len(), 2);
        assert_eq!(decode_vecs(&q.take_packets(20)), vec![vec![0xB0, 7, 49], vec![0xB0, 8, 3]]);
        assert!(q.is_empty());
    }

    #[test]
    fn queue_never_merges_presses_and_keeps_their_order() {
        let mut q = OutQueue::new();
        q.push(1, &[0xB0, 7, 1], true);
        q.push(1, &[0xB0, 20, 127], false);
        q.push(1, &[0xB0, 20, 0], false);
        q.push(1, &[0xB0, 7, 2], true);
        q.push(1, &[0xB0, 7, 3], true);
        assert_eq!(decode_vecs(&q.take_packets(64)), vec![vec![0xB0, 7, 1], vec![0xB0, 20, 127], vec![0xB0, 20, 0], vec![0xB0, 7, 3]]);
    }

    #[test]
    fn queue_never_merges_notes_even_when_asked() {
        let mut q = OutQueue::new();
        q.push(1, &[0x90, 60, 100], true);
        q.push(1, &[0x90, 60, 0], true);
        assert_eq!(q.len(), 2);
    }

    #[test]
    fn queue_sends_a_packet_at_a_time() {
        let mut q = OutQueue::new();
        for i in 0..10u8 {
            q.push(1, &[0x90, 60 + i, 100], false);
        }
        let first = q.take_packets(20);
        assert_eq!(first.len(), 1);
        assert_eq!(decode_vecs(&first).len(), 4);
        assert_eq!(q.len(), 6);
    }
}
