//! The public SysEx Controller Protocol v1 (`nam-a2/docs/sysex-protocol.md`): the session
//! messages (HELLO), preset names, and the replies the pedal sends from firmware v1.3.46 on.
//!
//! Everything here is pure encoding and decoding; [`crate::tonex::TonexMidi`] sends and receives.
//! Decoding follows the spec's extension rule: bytes after the known fields are ignored, and a
//! message shorter than its required fields is dropped.

use crate::tonex::TonexEvent;

const HEADER: [u8; 4] = [0xF0, 0x7D, 0x4E, 0x32];

/// Protocol version the app speaks.
pub const PROTO_MAJOR: u8 = 1;
pub const PROTO_MINOR: u8 = 0;

/// Host -> pedal.
pub const CMD_PING: u8 = 0x01;
pub const CMD_LOOPER: u8 = 0x0B;
pub const CMD_SET_PARAM: u8 = 0x26;
pub const CMD_SELECT_PRESET: u8 = 0x27;
pub const CMD_HELLO: u8 = 0x28;
pub const CMD_SUBSCRIBE: u8 = 0x29;
pub const CMD_PRESETS_GET: u8 = 0x2A;
pub const CMD_PRESET_SET_NAME: u8 = 0x2B;
pub const CMD_BLOCKS_GET: u8 = 0x2C;
pub const CMD_PARAMS_GET: u8 = 0x2D;
pub const CMD_BLOCK_SET_PARAM: u8 = 0x30;
pub const CMD_BLOCK_SET_ENABLE: u8 = 0x31;
pub const CMD_CHAIN_GET: u8 = 0x50;
pub const CMD_PRESETS_PAGE_GET: u8 = 0x52;
pub const CMD_SLOT_EXT: u8 = 0x6A;

/// Pedal -> host.
pub const REPLY_PRESETS_PAGE: u8 = 0x0F;
pub const REPLY_CHAIN: u8 = 0x4F;
pub const REPLY_ERROR: u8 = 0x5F;
pub const REPLY_HELLO: u8 = 0x65;
pub const REPLY_PRESETS: u8 = 0x66;
pub const REPLY_PRESET_NAME_ACK: u8 = 0x67;
pub const REPLY_BLOCKS: u8 = 0x70;
pub const REPLY_BLOCK: u8 = 0x71;
pub const REPLY_PARAMS: u8 = 0x77;

/// HELLO roles.
pub const ROLE_CONTROLLER: u8 = 0;
pub const ROLE_EDITOR: u8 = 1;

/// Stream subscription bits (`HELLO` / `SUBSCRIBE` `0x29`).
pub const STREAM_TUNER: u8 = 1 << 0;
pub const STREAM_METERS: u8 = 1 << 1;
pub const STREAM_LOOPER: u8 = 1 << 2;
pub const STREAMS_ALL: u8 = STREAM_TUNER | STREAM_METERS | STREAM_LOOPER;

/// Longest name a HELLO carries, and longest preset name the pedal stores.
pub const HELLO_NAME_MAX: usize = 16;
pub const PRESET_NAME_MAX: usize = 19;

/// HELLO_REPLY feature bits.
pub const FEATURE_LOOPER: u16 = 1 << 0;
pub const FEATURE_TUNER_STREAM: u16 = 1 << 1;
pub const FEATURE_METERS: u16 = 1 << 2;
pub const FEATURE_PRESET_NAMES: u16 = 1 << 3;
pub const FEATURE_BLOCKS: u16 = 1 << 4;
pub const FEATURE_CHAIN: u16 = 1 << 5;
pub const FEATURE_SLOTS_150: u16 = 1 << 6;
pub const FEATURE_BEAT: u16 = 1 << 7;
pub const FEATURE_OUT_PHASE_INV: u16 = 1 << 8;
pub const FEATURE_PEDAL_FS: u16 = 1 << 9;
pub const FEATURE_SCENES: u16 = 1 << 10;
pub const FEATURE_OUT_BAL_MONO: u16 = 1 << 11;
pub const FEATURE_MIDI_MAP_V2: u16 = 1 << 12;
/// TONEX Pedal: UAC2 capture has a third channel carrying the dry guitar DI.
pub const FEATURE_USB_DI: u16 = 1 << 13;

/// Maximum entries returned in one `PRESETS_PAGE` (`0x0F`) reply.
pub const PRESETS_PAGE_MAX: usize = 16;

/// Expected legacy length of `PARAMS` (`0x77`) values block.
pub const PROTO_PARAMS_LEN: usize = 23;

/// First firmware with HELLO, roles, preset names and errors.
pub const SESSION_FW: (u8, u8, u8) = (1, 3, 46);
/// First firmware with 150 preset slots and extended slot addressing.
pub const SLOTS_150_FW: (u8, u8, u8) = (1, 4, 0);

/// Encodes a preset slot index as two 7-bit MIDI bytes `(lo7, hi7)`.
#[inline]
pub const fn encode_slot_u14(slot: usize) -> (u8, u8) {
    ((slot & 0x7F) as u8, ((slot >> 7) & 0x7F) as u8)
}

/// Decodes a preset slot index from two 7-bit MIDI bytes `(lo7, hi7)`.
#[inline]
pub const fn decode_slot_u14(lo7: u8, hi7: u8) -> usize {
    ((hi7 & 0x7F) as usize) << 7 | ((lo7 & 0x7F) as usize)
}

/// Wraps a slot-targeted command in the stateless `PROTO_CMD_SLOT_EXT` (`0x6A`) envelope:
/// `<slot_lo7> <slot_hi7> <inner_cmd> <inner_payload...>`.
pub fn wrap_slot_ext(slot: usize, inner_cmd: u8, inner_payload: &[u8]) -> Vec<u8> {
    let (lo, hi) = encode_slot_u14(slot);
    let mut payload = Vec::with_capacity(3 + inner_payload.len());
    payload.push(lo);
    payload.push(hi);
    payload.push(inner_cmd & 0x7F);
    payload.extend_from_slice(inner_payload);
    sysex(CMD_SLOT_EXT, &payload)
}

/// The legacy PING: the private info request, and the editor declaration every firmware knows.
pub fn ping_msg() -> Vec<u8> {
    sysex(CMD_PING, &[])
}

/// HELLO (`0x28`): declares the session's role. `name` is made pedal-safe and cut to 16 characters.
pub fn hello_msg(role: u8, streams: u8, name: &str) -> Vec<u8> {
    let name = pedal_name(name, HELLO_NAME_MAX);
    let mut payload = vec![PROTO_MAJOR, PROTO_MINOR, role & 0x7F, streams & 0x7F, name.len() as u8];
    payload.extend_from_slice(name.as_bytes());
    sysex(CMD_HELLO, &payload)
}

/// What opens every editor session, in order: HELLO with the editor role (firmware v1.3.46+),
/// then PING, which older firmware takes as the editor declaration and which feeds telemetry.
/// Both go out before anything else on a new USB session; firmware without HELLO ignores it.
pub fn editor_opening(name: &str) -> [Vec<u8>; 2] {
    [hello_msg(ROLE_EDITOR, 0, name), ping_msg()]
}

/// PRESETS_GET (`0x2A`): asks for legacy slots 0..15's name and state.
pub fn presets_get_msg() -> Vec<u8> {
    sysex(CMD_PRESETS_GET, &[])
}

/// PRESETS_PAGE_GET (`0x52`): asks for up to `16` preset names starting at `start`.
pub fn presets_page_get_msg(start: usize, count: usize) -> Vec<u8> {
    let (lo, hi) = encode_slot_u14(start);
    let count = count.clamp(1, PRESETS_PAGE_MAX) as u8;
    sysex(CMD_PRESETS_PAGE_GET, &[lo, hi, count])
}

/// SUBSCRIBE (`0x29`): sets the host's live stream bitmask (`STREAM_TUNER | STREAM_METERS | STREAM_LOOPER`, or `0` to pause all streams).
pub fn subscribe_msg(streams: u8) -> Vec<u8> {
    sysex(CMD_SUBSCRIBE, &[streams & STREAMS_ALL])
}

/// PRESET_SET_NAME (`0x2B`, editor only): `name` is made pedal-safe and cut to 19 characters.
pub fn preset_set_name_msg(slot: u8, name: &str) -> Vec<u8> {
    let name = pedal_name(name, PRESET_NAME_MAX);
    let (lo, _hi) = encode_slot_u14(slot as usize);
    let mut payload = vec![lo, name.len() as u8];
    payload.extend_from_slice(name.as_bytes());
    if slot >= 128 {
        wrap_slot_ext(slot as usize, CMD_PRESET_SET_NAME, &payload)
    } else {
        sysex(CMD_PRESET_SET_NAME, &payload)
    }
}

fn sysex(cmd: u8, payload: &[u8]) -> Vec<u8> {
    let mut m = Vec::with_capacity(6 + payload.len());
    m.extend_from_slice(&HEADER);
    m.push(cmd);
    m.extend(payload.iter().map(|b| b & 0x7F));
    m.push(0xF7);
    m
}

/// `s` as the pedal stores names: printable 7-bit ASCII (0x20..0x7E), at most `max` characters.
/// Accented letters lose their accents ("Crème" -> "Creme"), typographic quotes and dashes become
/// their ASCII forms, any other whitespace a space; runs of spaces collapse; anything else is left
/// out. The result is trimmed, also after the cut.
pub fn pedal_name(s: &str, max: usize) -> String {
    let mut out = String::with_capacity(s.len().min(64));
    let push = |piece: &str, out: &mut String| {
        for c in piece.chars() {
            if c == ' ' && (out.is_empty() || out.ends_with(' ')) {
                continue;
            }
            out.push(c);
        }
    };
    let mut buf = [0u8; 4];
    for c in s.chars() {
        let piece: &str = match c {
            ' '..='~' => c.encode_utf8(&mut buf),
            c if c.is_whitespace() => " ",
            c => match ascii_for(c) {
                Some(a) => a,
                None => continue,
            },
        };
        push(piece, &mut out);
    }
    let mut out = out.trim_end().to_string();
    if out.len() > max {
        out.truncate(max); // ASCII only: every byte is a character
        out.truncate(out.trim_end().len());
    }
    out
}

/// The ASCII a non-ASCII character is written as, if it has an obvious one.
fn ascii_for(c: char) -> Option<&'static str> {
    Some(match c {
        'À' | 'Á' | 'Â' | 'Ã' | 'Ä' | 'Å' | 'Ā' | 'Ă' | 'Ą' => "A",
        'à' | 'á' | 'â' | 'ã' | 'ä' | 'å' | 'ā' | 'ă' | 'ą' => "a",
        'Æ' => "AE",
        'æ' => "ae",
        'Ç' | 'Ć' | 'Ĉ' | 'Ċ' | 'Č' => "C",
        'ç' | 'ć' | 'ĉ' | 'ċ' | 'č' => "c",
        'Ď' | 'Đ' | 'Ð' => "D",
        'ď' | 'đ' | 'ð' => "d",
        'È' | 'É' | 'Ê' | 'Ë' | 'Ē' | 'Ĕ' | 'Ė' | 'Ę' | 'Ě' => "E",
        'è' | 'é' | 'ê' | 'ë' | 'ē' | 'ĕ' | 'ė' | 'ę' | 'ě' => "e",
        'Ĝ' | 'Ğ' | 'Ġ' | 'Ģ' => "G",
        'ĝ' | 'ğ' | 'ġ' | 'ģ' => "g",
        'Ĥ' | 'Ħ' => "H",
        'ĥ' | 'ħ' => "h",
        'Ì' | 'Í' | 'Î' | 'Ï' | 'Ĩ' | 'Ī' | 'Ĭ' | 'Į' | 'İ' => "I",
        'ì' | 'í' | 'î' | 'ï' | 'ĩ' | 'ī' | 'ĭ' | 'į' | 'ı' => "i",
        'Ĵ' => "J",
        'ĵ' => "j",
        'Ķ' => "K",
        'ķ' => "k",
        'Ĺ' | 'Ļ' | 'Ľ' | 'Ŀ' | 'Ł' => "L",
        'ĺ' | 'ļ' | 'ľ' | 'ŀ' | 'ł' => "l",
        'Ñ' | 'Ń' | 'Ņ' | 'Ň' => "N",
        'ñ' | 'ń' | 'ņ' | 'ň' => "n",
        'Ò' | 'Ó' | 'Ô' | 'Õ' | 'Ö' | 'Ø' | 'Ō' | 'Ŏ' | 'Ő' => "O",
        'ò' | 'ó' | 'ô' | 'õ' | 'ö' | 'ø' | 'ō' | 'ŏ' | 'ő' => "o",
        'Œ' => "OE",
        'œ' => "oe",
        'Ŕ' | 'Ŗ' | 'Ř' => "R",
        'ŕ' | 'ŗ' | 'ř' => "r",
        'Ś' | 'Ŝ' | 'Ş' | 'Š' => "S",
        'ś' | 'ŝ' | 'ş' | 'š' => "s",
        'ß' => "ss",
        'Ţ' | 'Ť' | 'Ŧ' => "T",
        'ţ' | 'ť' | 'ŧ' => "t",
        'Þ' => "Th",
        'þ' => "th",
        'Ù' | 'Ú' | 'Û' | 'Ü' | 'Ũ' | 'Ū' | 'Ŭ' | 'Ů' | 'Ű' | 'Ų' => "U",
        'ù' | 'ú' | 'û' | 'ü' | 'ũ' | 'ū' | 'ŭ' | 'ů' | 'ű' | 'ų' => "u",
        'Ŵ' => "W",
        'ŵ' => "w",
        'Ý' | 'Ÿ' | 'Ŷ' => "Y",
        'ý' | 'ÿ' | 'ŷ' => "y",
        'Ź' | 'Ż' | 'Ž' => "Z",
        'ź' | 'ż' | 'ž' => "z",
        '‘' | '’' | '‚' | '‛' | '′' | '´' => "'",
        '“' | '”' | '„' | '‟' | '″' | '«' | '»' => "\"",
        '‐' | '‑' | '‒' | '–' | '—' | '―' | '−' | '•' | '·' => "-",
        '…' => "...",
        '×' => "x",
        '÷' => "/",
        '½' => "1/2",
        '¼' => "1/4",
        '¾' => "3/4",
        '¹' => "1",
        '²' => "2",
        '³' => "3",
        '♯' => "#",
        '♭' => "b",
        '©' => "(c)",
        '®' => "(R)",
        '™' => "TM",
        _ => return None,
    })
}

/// HELLO_REPLY (`0x65`): what the pedal granted and what it runs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HelloReply {
    pub proto_major: u8,
    pub proto_minor: u8,
    pub role: u8,
    pub fw: (u8, u8, u8),
    pub slots: u8,
    pub active_slot: u8,
    pub blocks: u8,
    /// [`FEATURE_LOOPER`] ...
    pub features: u16,
    /// Running from flash (`false`: loaded into RAM for a test).
    pub installed: bool,
}

impl HelloReply {
    pub fn has(&self, feature: u16) -> bool {
        self.features & feature != 0
    }
}

/// One slot in PRESETS (`0x66`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PresetEntry {
    /// Holds a capture.
    pub filled: bool,
    /// The live preset differs from the stored one (active slot only).
    pub unsaved: bool,
    pub name: String,
}

/// PRESET_NAME_ACK (`0x67`) status.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PresetNameStatus {
    Stored,
    SlotEmpty,
    FlashFailed,
    /// Firmware loaded into RAM for a test: the name lasts until power off.
    NotInstalled,
    Other(u8),
}

impl PresetNameStatus {
    fn from_wire(b: u8) -> Self {
        match b {
            0 => Self::Stored,
            1 => Self::SlotEmpty,
            2 => Self::FlashFailed,
            3 => Self::NotInstalled,
            n => Self::Other(n),
        }
    }
}

/// ERROR (`0x5F`) code.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum PedalErrorCode {
    UnknownCommand,
    /// Not allowed in this session's role: a private command outside an editor session.
    NotAllowed,
    TooShort,
    /// A firmware install or backup is running.
    Busy,
    Other(u8),
}

impl PedalErrorCode {
    fn from_wire(b: u8) -> Self {
        match b {
            1 => Self::UnknownCommand,
            2 => Self::NotAllowed,
            3 => Self::TooShort,
            4 => Self::Busy,
            n => Self::Other(n),
        }
    }

    pub fn wire(self) -> u8 {
        match self {
            Self::UnknownCommand => 1,
            Self::NotAllowed => 2,
            Self::TooShort => 3,
            Self::Busy => 4,
            Self::Other(n) => n,
        }
    }
}

/// One effect block as BLOCKS (`0x70`) and BLOCK (`0x71`) report it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BlockRecord {
    /// Block slot 0..13.
    pub id: u8,
    pub on: bool,
    /// Amp / Cab: holds a capture or IR (always true for effects).
    pub loaded: bool,
    /// Category byte: `FXCAT_*`, 32 Amp, 33 Cab.
    pub category: u8,
    pub model: u8,
    pub p: [u8; 4],
}

impl BlockRecord {
    const LEN: usize = 8;

    fn from_wire(b: &[u8]) -> Option<Self> {
        let b = b.get(..Self::LEN)?;
        Some(BlockRecord {
            id: b[0],
            on: b[1] & 1 != 0,
            loaded: b[1] & 2 != 0,
            category: b[2],
            model: b[3],
            p: [b[4], b[5], b[6], b[7]],
        })
    }
}

/// Decodes the protocol's pedal -> host messages; `None` for anything else (or too short).
pub fn parse_reply(bytes: &[u8]) -> Option<TonexEvent> {
    if bytes.len() < 6 || bytes[..4] != HEADER {
        return None;
    }
    let end = bytes.len() - usize::from(bytes.last() == Some(&0xF7));
    let p = bytes.get(5..end)?;
    match bytes[4] {
        REPLY_ERROR => match p {
            [cmd, code, ..] => Some(TonexEvent::PedalError { cmd: *cmd, code: PedalErrorCode::from_wire(*code) }),
            _ => None,
        },
        REPLY_PRESET_NAME_ACK => match p {
            [slot_lo, status, slot_hi, ..] => {
                let slot = decode_slot_u14(*slot_lo, *slot_hi);
                Some(TonexEvent::PresetNameAck {
                    slot: slot.min(u8::MAX as usize) as u8,
                    status: PresetNameStatus::from_wire(*status),
                })
            }
            [slot, status] => Some(TonexEvent::PresetNameAck {
                slot: slot & 0x7F,
                status: PresetNameStatus::from_wire(*status),
            }),
            _ => None,
        },
        REPLY_HELLO => {
            let p = p.get(..12)?;
            Some(TonexEvent::HelloReply(HelloReply {
                proto_major: p[0],
                proto_minor: p[1],
                role: p[2],
                fw: (p[3], p[4], p[5]),
                slots: p[6],
                active_slot: p[7],
                blocks: p[8],
                features: u16::from(p[9] & 0x7F) | (u16::from(p[10] & 0x7F) << 7),
                installed: p[11] & 1 != 0,
            }))
        }
        REPLY_PRESETS => {
            let (&active, rest) = p.split_first()?;
            let (&count, mut rest) = rest.split_first()?;
            let mut slots = Vec::with_capacity(count as usize);
            for _ in 0..count {
                let [flags, len, tail @ ..] = rest else { return None };
                let name = tail.get(..*len as usize)?;
                slots.push(PresetEntry {
                    filled: flags & 1 != 0,
                    unsaved: flags & 2 != 0,
                    name: name.iter().map(|&b| b & 0x7F).filter(|b| (0x20..=0x7E).contains(b)).map(char::from).collect(),
                });
                rest = &tail[*len as usize..];
            }
            Some(TonexEvent::Presets { active_slot: active, slots })
        }
        REPLY_PRESETS_PAGE => {
            // Payload: <active_lo7> <active_hi7> <total_lo7> <total_hi7> <start_lo7> <start_hi7> <count> { <flags> <name_len> <name...> }*
            if p.len() < 7 {
                return None;
            }
            let active = decode_slot_u14(p[0], p[1]);
            let total = decode_slot_u14(p[2], p[3]);
            let start = decode_slot_u14(p[4], p[5]);
            let count = p[6] as usize;
            if total == 0 || total > crate::tonex::MAX_NUM_SLOTS || active >= total || start > total || count > PRESETS_PAGE_MAX {
                return None;
            }
            let mut rest = &p[7..];
            let mut slots = Vec::with_capacity(count);
            for _ in 0..count {
                let [flags, len, tail @ ..] = rest else { return None };
                let len = *len as usize;
                let name_bytes = tail.get(..len)?;
                slots.push(PresetEntry {
                    filled: flags & 1 != 0,
                    unsaved: flags & 2 != 0,
                    name: name_bytes
                        .iter()
                        .map(|&b| b & 0x7F)
                        .filter(|b| (0x20..=0x7E).contains(b))
                        .map(char::from)
                        .collect(),
                });
                rest = &tail[len..];
            }
            Some(TonexEvent::PresetsPage {
                active_slot: active.min(u8::MAX as usize) as u8,
                total_slots: total.min(u8::MAX as usize) as u8,
                start_slot: start.min(u8::MAX as usize) as u8,
                slots,
            })
        }
        REPLY_BLOCKS => {
            let (&active, rest) = p.split_first()?;
            let (&count, rest) = rest.split_first()?;
            let blocks = (0..count as usize)
                .map(|i| BlockRecord::from_wire(rest.get(i * BlockRecord::LEN..)?))
                .collect::<Option<Vec<_>>>()?;
            Some(TonexEvent::Blocks { active_slot: active, blocks })
        }
        REPLY_BLOCK => BlockRecord::from_wire(p).map(TonexEvent::Block),
        REPLY_PARAMS => {
            let [first, count, rest @ ..] = p else { return None };
            let count = *count as usize;
            let values = rest.get(..count)?.to_vec();
            let ab_hi_bits = rest.get(count).copied().map_or(0, |b| b & 0x03);
            Some(TonexEvent::Params { first: *first, values, ab_hi_bits })
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hello_matches_the_spec_example() {
        // §5: HELLO, controller, tuner + looper. The spec's bytes spell "TonexCtrl 2" (0x78 'x');
        // its label says "ToneXCtrl 2". The bytes are the contract.
        let m = hello_msg(ROLE_CONTROLLER, 0x05, "TonexCtrl 2");
        assert_eq!(
            m,
            [0xF0, 0x7D, 0x4E, 0x32, 0x28, 0x01, 0x00, 0x00, 0x05, 0x0B, 0x54, 0x6F, 0x6E, 0x65, 0x78, 0x43, 0x74, 0x72, 0x6C, 0x20, 0x32, 0xF7]
        );
    }

    #[test]
    fn editor_opening_is_hello_editor_then_ping() {
        let [hello, ping] = editor_opening("OpenRig 1.4.66");
        assert_eq!(&hello[..10], &[0xF0, 0x7D, 0x4E, 0x32, CMD_HELLO, PROTO_MAJOR, PROTO_MINOR, ROLE_EDITOR, 0, 14]);
        assert_eq!(&hello[10..24], b"OpenRig 1.4.66");
        assert_eq!(ping, [0xF0, 0x7D, 0x4E, 0x32, 0x01, 0xF7]);
        // A long name is cut to 16 characters.
        let [hello, _] = editor_opening("OpenRig 1.4.66-beta.12+build7");
        assert_eq!(hello[9], 16);
        assert_eq!(hello.len(), 10 + 16 + 1);
    }

    #[test]
    fn preset_names_are_pedal_safe() {
        assert_eq!(pedal_name("Crème Brûlée Lead", 19), "Creme Brulee Lead");
        assert_eq!(pedal_name("  Plexi  —  ‘Crunch’  ", 19), "Plexi - 'Crunch'");
        assert_eq!(pedal_name("Straße\tØ蛇🎸 Fuzz", 19), "Strasse O Fuzz");
        assert_eq!(pedal_name("Fundamental · Hold", 19), "Fundamental - Hold");
        // Cut to 19, never ending on a space.
        assert_eq!(pedal_name("A Rather Long Name Indeed", 19), "A Rather Long Name");
        assert_eq!(pedal_name("123456789012345678901", 19).len(), 19);
        assert_eq!(pedal_name("🎸🎸", 19), "");
        for b in pedal_name("Ünïcödé “test” ½ × ™", 19).bytes() {
            assert!((0x20..=0x7E).contains(&b));
        }
    }

    #[test]
    fn preset_set_name_message() {
        assert_eq!(preset_set_name_msg(3, "Lead"), [0xF0, 0x7D, 0x4E, 0x32, 0x2B, 3, 4, b'L', b'e', b'a', b'd', 0xF7]);
        let long = preset_set_name_msg(15, "Twenty Characters!!!");
        assert_eq!(long[6], 19);
        assert_eq!(long.len(), 7 + 19 + 1);
        assert_eq!(preset_set_name_msg(0, ""), [0xF0, 0x7D, 0x4E, 0x32, 0x2B, 0, 0, 0xF7]);
    }

    #[test]
    fn hello_reply_matches_the_spec_example() {
        // §5: v1.0, fw 1.3.47, 16 slots, preset 4, 14 blocks, features 0x1F, installed.
        let b = [0xF0, 0x7D, 0x4E, 0x32, 0x65, 0x01, 0x00, 0x00, 0x01, 0x03, 0x2F, 0x10, 0x03, 0x0E, 0x1F, 0x00, 0x01, 0xF7];
        let Some(TonexEvent::HelloReply(h)) = parse_reply(&b) else { panic!("not decoded") };
        assert_eq!((h.proto_major, h.proto_minor, h.role), (1, 0, 0));
        assert_eq!(h.fw, (1, 3, 47));
        assert_eq!((h.slots, h.active_slot, h.blocks), (16, 3, 14));
        assert!(h.has(FEATURE_PRESET_NAMES) && h.has(FEATURE_BLOCKS) && h.installed);
        // Longer (a later minor version) still decodes; shorter is dropped.
        let mut longer = b[..17].to_vec();
        longer.extend_from_slice(&[0x55, 0x66, 0xF7]);
        assert!(matches!(parse_reply(&longer), Some(TonexEvent::HelloReply(x)) if x == h));
        assert_eq!(parse_reply(&[0xF0, 0x7D, 0x4E, 0x32, 0x65, 0x01, 0x00, 0xF7]), None);
    }

    #[test]
    fn errors_acks_and_presets_decode() {
        assert_eq!(
            parse_reply(&[0xF0, 0x7D, 0x4E, 0x32, 0x5F, 0x20, 0x02, 0xF7]),
            Some(TonexEvent::PedalError { cmd: 0x20, code: PedalErrorCode::NotAllowed })
        );
        assert_eq!(
            parse_reply(&[0xF0, 0x7D, 0x4E, 0x32, 0x5F, 0x45, 0x04, 0x09, 0xF7]),
            Some(TonexEvent::PedalError { cmd: 0x45, code: PedalErrorCode::Busy })
        );
        assert_eq!(parse_reply(&[0xF0, 0x7D, 0x4E, 0x32, 0x5F, 0x20, 0xF7]), None);
        assert_eq!(
            parse_reply(&[0xF0, 0x7D, 0x4E, 0x32, 0x67, 0x05, 0x02, 0xF7]),
            Some(TonexEvent::PresetNameAck { slot: 5, status: PresetNameStatus::FlashFailed })
        );

        let mut m = vec![0xF0, 0x7D, 0x4E, 0x32, 0x66, 0x02, 0x03];
        m.extend_from_slice(&[0x01, 4, b'L', b'e', b'a', b'd']);
        m.extend_from_slice(&[0x00, 0]);
        m.extend_from_slice(&[0x03, 2, b'A', b'B']);
        m.push(0xF7);
        let Some(TonexEvent::Presets { active_slot, slots }) = parse_reply(&m) else { panic!("not decoded") };
        assert_eq!(active_slot, 2);
        assert_eq!(slots.len(), 3);
        assert_eq!(slots[0], PresetEntry { filled: true, unsaved: false, name: "Lead".into() });
        assert_eq!(slots[1], PresetEntry { filled: false, unsaved: false, name: String::new() });
        assert_eq!(slots[2], PresetEntry { filled: true, unsaved: true, name: "AB".into() });
        // A name running past the end: dropped, not misread.
        let cut = [0xF0, 0x7D, 0x4E, 0x32, 0x66, 0x00, 0x01, 0x01, 9, b'x', 0xF7];
        assert_eq!(parse_reply(&cut), None);
    }

    #[test]
    fn blocks_and_params_decode() {
        let rec = [3, 0x03, 32, 0, 10, 20, 30, 40];
        let mut m = vec![0xF0, 0x7D, 0x4E, 0x32, 0x70, 0x04, 0x02];
        m.extend_from_slice(&rec);
        m.extend_from_slice(&[9, 0x01, 9, 6, 1, 2, 3, 4]);
        m.push(0xF7);
        let Some(TonexEvent::Blocks { active_slot, blocks }) = parse_reply(&m) else { panic!("not decoded") };
        assert_eq!(active_slot, 4);
        assert_eq!(blocks[0], BlockRecord { id: 3, on: true, loaded: true, category: 32, model: 0, p: [10, 20, 30, 40] });
        assert_eq!(blocks[1].category, 9);
        assert!(blocks[1].on && !blocks[1].loaded);

        let mut one = vec![0xF0, 0x7D, 0x4E, 0x32, 0x71];
        one.extend_from_slice(&rec);
        one.push(0xF7);
        assert!(matches!(parse_reply(&one), Some(TonexEvent::Block(b)) if b.id == 3));

        let mut params = vec![0xF0, 0x7D, 0x4E, 0x32, 0x77, 14, 23];
        params.extend((0..23).map(|i| i as u8));
        params.push(0xF7);
        assert!(matches!(parse_reply(&params), Some(TonexEvent::Params { first: 14, values, ab_hi_bits: 0 }) if values.len() == 23 && values[4] == 4));
        // Extended PARAMS (PROTO_PARAMS_LEN + 1) carrying trailing <ab_hi_bits>.
        let mut params_ext = vec![0xF0, 0x7D, 0x4E, 0x32, 0x77, 14, PROTO_PARAMS_LEN as u8];
        params_ext.extend((0..PROTO_PARAMS_LEN).map(|i| i as u8));
        params_ext.push(0x03); // bit 0 = ab_slot_a >> 7, bit 1 = ab_slot_b >> 7
        params_ext.push(0xF7);
        assert!(matches!(parse_reply(&params_ext), Some(TonexEvent::Params { first: 14, values, ab_hi_bits: 0x03 }) if values.len() == PROTO_PARAMS_LEN));
        // v1.4.43 PARAMS (35 values: 14..=48 including PARAM_OUT_BAL_MONO) + trailing <ab_hi_bits>.
        let mut params_v1443 = vec![0xF0, 0x7D, 0x4E, 0x32, 0x77, 14, 35];
        params_v1443.extend((0..35).map(|i| if i == 34 { 127 } else { i as u8 }));
        params_v1443.push(0x03);
        params_v1443.push(0xF7);
        assert!(matches!(
            parse_reply(&params_v1443),
            Some(TonexEvent::Params { first: 14, values, ab_hi_bits: 0x03 })
                if values.len() == 35 && values[34] == 127
        ));
        params.truncate(20);
        params.push(0xF7);
        assert_eq!(parse_reply(&params), None);
    }

    #[test]
    fn other_messages_are_not_protocol_replies() {
        assert_eq!(parse_reply(&[0xF0, 0x7D, 0x4E, 0x32, 0x41, 1, 2, 3, 0xF7]), None);
        assert_eq!(parse_reply(&[0xF0, 0x7E, 0x4E, 0x32, 0x5F, 0x20, 0x02, 0xF7]), None);
    }

    #[test]
    fn subscribe_message_masks_stream_bits() {
        assert_eq!(subscribe_msg(0), [0xF0, 0x7D, 0x4E, 0x32, CMD_SUBSCRIBE, 0x00, 0xF7]);
        assert_eq!(
            subscribe_msg(0xFF),
            [0xF0, 0x7D, 0x4E, 0x32, CMD_SUBSCRIBE, STREAMS_ALL, 0xF7]
        );
    }

    #[test]
    fn slot_u14_roundtrip_and_ext_wrap() {
        for slot in [0usize, 15, 16, 63, 64, 127, 128, 149] {
            let (lo, hi) = encode_slot_u14(slot);
            assert!(lo < 0x80 && hi < 0x80);
            assert_eq!(decode_slot_u14(lo, hi), slot);
        }
        let wrapped = wrap_slot_ext(149, CMD_PRESET_SET_NAME, &[21, 2, b'H', b'i']);
        assert_eq!(
            wrapped,
            [0xF0, 0x7D, 0x4E, 0x32, CMD_SLOT_EXT, 21, 1, CMD_PRESET_SET_NAME, 21, 2, b'H', b'i', 0xF7]
        );
        let name_msg = preset_set_name_msg(149, "Hi");
        assert_eq!(name_msg, wrapped);
    }

    #[test]
    fn presets_page_get_and_reply_decode() {
        assert_eq!(
            presets_page_get_msg(128, 16),
            [0xF0, 0x7D, 0x4E, 0x32, CMD_PRESETS_PAGE_GET, 0, 1, 16, 0xF7]
        );
        assert_eq!(
            presets_page_get_msg(0, 99),
            [0xF0, 0x7D, 0x4E, 0x32, CMD_PRESETS_PAGE_GET, 0, 0, 16, 0xF7]
        );
        let mut m = vec![0xF0, 0x7D, 0x4E, 0x32, REPLY_PRESETS_PAGE, 21, 1, 22, 1, 0, 1, 2];
        m.extend_from_slice(&[0x01, 4, b'P', b'l', b'e', b'x']);
        m.extend_from_slice(&[0x03, 0]);
        m.push(0xF7);
        let Some(TonexEvent::PresetsPage { active_slot, total_slots, start_slot, slots }) =
            parse_reply(&m)
        else {
            panic!("presets page not decoded");
        };
        assert_eq!((active_slot, total_slots, start_slot), (149, 150, 128));
        assert_eq!(slots.len(), 2);
        assert_eq!(slots[0], PresetEntry { filled: true, unsaved: false, name: "Plex".into() });
        assert_eq!(slots[1], PresetEntry { filled: true, unsaved: true, name: String::new() });

        // Extended preset name ack with trailing slot_hi7
        assert_eq!(
            parse_reply(&[0xF0, 0x7D, 0x4E, 0x32, REPLY_PRESET_NAME_ACK, 21, 0, 1, 0xF7]),
            Some(TonexEvent::PresetNameAck { slot: 149, status: PresetNameStatus::Stored })
        );
    }

    #[test]
    fn presets_page_uses_dedicated_0x52_and_0x0f() {
        assert_eq!(CMD_PRESETS_PAGE_GET, 0x52);
        assert_eq!(REPLY_PRESETS_PAGE, 0x0F);
        assert_eq!(CMD_SLOT_EXT, 0x6A);
    }
}
