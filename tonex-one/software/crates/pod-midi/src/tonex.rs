//! Live control and capture upload for a ToneX One, or a full-size TONEX Pedal ([`Board`]), running
//! the open NAM A2-Lite firmware.
//!
//! Speaks standard USB MIDI (Program Change + CC + 7-bit SysEx `F0 7D 4E 32 ... F7`) over `midir`,
//! so it works natively in Windows alongside DAWs and the existing APC mini MIDI surface.
//!
//! The protocol doesn't care which MIDI layer carries it: [`TonexMidi::connect_via`] opens the
//! pedal through any `openrig_midi` port [`Backend`](openrig_midi::Backend). Android has no midir
//! backend, so there [`TonexMidi::connect`] goes through Android's MIDI API that way.

pub use crate::tonex_proto::{BlockRecord, HelloReply, PedalErrorCode, PresetEntry, PresetNameStatus};
use crate::tonex_proto::{self as proto, PRESET_NAME_MAX};
use anyhow::{anyhow, bail, Context, Result};
#[cfg(not(target_os = "android"))]
use midir::{MidiInput, MidiOutput, MidiOutputConnection};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{channel, sync_channel, Receiver, Sender, SyncSender, TrySendError};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// Which pedal the Open Firmware runs on: PING reply byte 23 (the firmware's `board.h` `BOARD_ID_*`),
/// and the name it enumerates under over USB (MIDI ports, audio devices).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Board {
    /// ToneX One (id 1). Also every firmware older than the board byte: only the ToneX One ran it.
    #[default]
    ToneXOne,
    /// The full-size TONEX Pedal (id 2): RAM-only, never installs or saves to flash.
    ToneXPedal,
    /// ToneX One+ (id 3): reserved, no firmware yet.
    ToneXOnePlus,
    /// An id this app doesn't know (a newer firmware's board): treated as RAM-only.
    Other(u8),
}

impl Board {
    /// Every board with a USB name, for port matching.
    pub const KNOWN: [Board; 3] = [Board::ToneXOne, Board::ToneXPedal, Board::ToneXOnePlus];

    /// The board for PING byte 23; `None` (firmware without the byte) is the ToneX One.
    pub fn from_id(id: Option<u8>) -> Self {
        match id {
            None | Some(1) => Board::ToneXOne,
            Some(2) => Board::ToneXPedal,
            Some(3) => Board::ToneXOnePlus,
            Some(n) => Board::Other(n),
        }
    }

    /// Its USB product name: what MIDI ports, audio devices and the OS show.
    pub const fn usb_name(self) -> &'static str {
        match self {
            Board::ToneXOne => "ToneX One",
            Board::ToneXPedal => "ToneX Pedal",
            Board::ToneXOnePlus => "ToneX One+",
            Board::Other(_) => "ToneX",
        }
    }

    /// Can its firmware install itself, restore the stock backup and save to flash? Before that
    /// it runs from RAM only: everything that writes flash (install, restore, preset saves,
    /// auto-save) is off for it. The TONEX Pedal's can in a release build (0, v1.3.75+: its firmware
    /// only ever came as test builds before) and from test build 6 (v1.3.74-pedal.6).
    pub const fn can_install(self, board_build: u8) -> bool {
        match self {
            // A ToneX One test build (the hardware check, pedal.8) is for RAM only.
            Board::ToneXOne | Board::ToneXOnePlus => board_build == 0,
            Board::ToneXPedal => board_build == 0 || board_build >= 6,
            Board::Other(_) => false,
        }
    }

    /// Can its firmware read the boot flash for a stock backup? The TONEX Pedal's can from
    /// board build 2 (v1.3.74-pedal.2): read-only, with no erase or program code in it.
    /// The board version the firmware reported (PING byte 25), for testers: TONEX Pedal boards
    /// come with or without the MCP4451 volume chip at I2C 0x2C. `None` = one version or not checked.
    pub const fn variant_label(self, variant: u8) -> Option<&'static str> {
        match (self, variant) {
            (Board::ToneXPedal, 1) => Some("Board without 0x2C (no MCP4451 volume chip)"),
            (Board::ToneXPedal, 2) => Some("Board with 0x2C (MCP4451 volume chip)"),
            _ => None,
        }
    }

    pub const fn can_back_up(self, board_build: u8) -> bool {
        match self {
            Board::ToneXOne | Board::ToneXOnePlus => true,
            Board::ToneXPedal => board_build == 0 || board_build >= 2,
            Board::Other(_) => false,
        }
    }

    /// Its stock backups' file names start with this (`tonex_one_stock_EF4018_16MB_…`).
    pub const fn backup_stem(self) -> &'static str {
        match self {
            Board::ToneXOne => "tonex_one",
            Board::ToneXPedal => "tonex_pedal",
            Board::ToneXOnePlus => "tonex_one_plus",
            Board::Other(_) => "tonex",
        }
    }
}

/// Returns the raw byte-stream GATT profile for OpenRig firmware running on TONEX ONE+
/// (`CYBT-343026-01`, stock IK BLE bridge). Case-sensitive `"ToneX One+"` matching ensures
/// stock `"TONEX ONE+"` firmware is rejected cleanly.
pub fn tonex_one_plus_raw_gatt_profile() -> openrig_midi::bluetooth::RawGattProfile {
    openrig_midi::bluetooth::RawGattProfile {
        service_uuid: 0x19438AC1_3F08_4E1A_86B8_8B4E9B6D0DB5,
        write_uuid: 0x9A47E9D3_9059_4A42_8B00_CFBACB7DA421,
        notify_uuid: 0x7C600189_2966_4519_AE4B_CEC7D308B5B3,
        adv_name_contains: "ToneX One+".into(),
        gap_name_contains: "ToneX One+".into(),
        incompatible_fw_error: "not running OpenRig firmware (stock TONEX ONE+ detected)".into(),
    }
}

/// The pedal a MIDI port or audio device belongs to, by the USB name in it ([`Board::usb_name`],
/// case-sensitive): the longest match, so "ToneX One+" is never taken for a "ToneX One".
pub fn pedal_of_port(name: &str) -> Option<Board> {
    Board::KNOWN.into_iter().filter(|b| name.contains(b.usb_name())).max_by_key(|b| b.usb_name().len())
}

/// Every pedal's MIDI port pair: the k-th input of a name with the k-th output of the same name,
/// in input order. Two pedals of one model show up as "ToneX Pedal" and "2- ToneX Pedal" on Windows,
/// and can share the very same name on macOS, so a name alone never picks the output: an input is
/// always paired with its own pedal's output. Which pedal a pair is, PING tells (`chip_uid`).
/// Should a driver ever name a pedal's output unlike its input, the input takes the first output of
/// the same model nobody else took, as before pairs existed.
pub fn pedal_port_pairs(inputs: &[String], outputs: &[String]) -> Vec<(usize, usize, Board)> {
    let mut pairs: Vec<(usize, usize, Board)> = Vec::new();
    for (i, name) in inputs.iter().enumerate() {
        let Some(board) = pedal_of_port(name) else { continue };
        let k = inputs[..i].iter().filter(|n| *n == name).count();
        let same_name = outputs.iter().enumerate().filter(|(_, n)| *n == name).nth(k).map(|(o, _)| o);
        let taken = |o: usize| pairs.iter().any(|p| p.1 == o);
        let o = same_name.filter(|&o| !taken(o)).or_else(|| {
            let any_name = |&(o, n): &(usize, &String)| !taken(o) && !inputs.contains(n) && pedal_of_port(n) == Some(board);
            outputs.iter().enumerate().find(any_name).map(|(o, _)| o)
        });
        if let Some(o) = o {
            pairs.push((i, o, board));
        }
    }
    pairs
}

struct PortGuard {
    input: Option<Box<dyn Send>>,
    redeclare_tx: SharedTx,
    armed: bool,
}

impl PortGuard {
    fn new(input: Option<Box<dyn Send>>, redeclare_tx: SharedTx) -> Self {
        Self { input, redeclare_tx, armed: true }
    }

    fn into_parts(mut self) -> (Option<Box<dyn Send>>, SharedTx) {
        self.armed = false;
        (self.input.take(), Arc::clone(&self.redeclare_tx))
    }
}

impl Drop for PortGuard {
    fn drop(&mut self) {
        if !self.armed {
            return;
        }
        if let Ok(mut tx) = self.redeclare_tx.lock() {
            tx.take();
        }
        if let Some(input) = self.input.take() {
            detach_input_drop(input);
        }
    }
}

/// Drops a MIDI input connection on its own detached worker thread so one wedged WinMM driver can
/// never stall the UI thread or block subsequent handle closes. If spawning fails, leaks the handle
/// safely instead of blocking WinMM cleanup on the calling thread (AGENTS.md Rule 5).
fn detach_input_drop(input: Box<dyn Send>) {
    let holder = std::sync::Arc::new(std::sync::Mutex::new(Some(input)));
    let for_thread = std::sync::Arc::clone(&holder);
    if let Err(e) = std::thread::Builder::new()
        .name("tonex-midi-close".into())
        .spawn(move || {
            let inp = for_thread.lock().ok().and_then(|mut g| g.take());
            drop(inp);
        })
    {
        eprintln!("tonex-midi-close: spawn failed ({e}); detaching leaked MIDI handle off-thread");
        if let Ok(mut g) = holder.lock() {
            if let Some(inp) = g.take() {
                std::mem::forget(inp);
            }
        }
    }
}

/// One pedal's MIDI ports, open, before any session ([`TonexMidi::ports_nth`]): nothing has been
/// sent yet. [`Self::identify`] asks which pedal it is with a bare PING (public, answered without a
/// session); [`Self::open`] declares the editor and makes the connection. Dropping it closes the
/// ports off-thread and the pedal has heard nothing but that PING.
pub struct PedalPorts {
    port_name: String,
    output: AsyncMidiOut,
    events: Receiver<TonexEvent>,
    opening: [Vec<u8>; 2],
    guard: Option<PortGuard>,
    is_ble: bool,
}

impl PedalPorts {
    /// The pedal's chip ID from its PING reply (`None`: firmware without one, or no reply within
    /// `wait`), and every event that came in up to it, for [`TonexMidi`]'s user to handle after
    /// [`Self::open`]. Blocks up to `wait`: off the UI thread.
    pub fn identify(&mut self, wait: Duration) -> (Option<u64>, Vec<TonexEvent>) {
        let _ = self.output.send(&proto::ping_msg());
        let deadline = Instant::now() + wait;
        let mut events = Vec::new();
        while let Some(left) = deadline.checked_duration_since(Instant::now()) {
            let Ok(ev) = self.events.recv_timeout(left) else { break };
            let uid = match &ev {
                TonexEvent::Telemetry(t) => Some(t.chip_uid),
                _ => None,
            };
            events.push(ev);
            if let Some(uid) = uid {
                return (uid, events);
            }
        }
        (None, events)
    }

    /// Opens the editor session on these ports (HELLO first: see [`TonexMidi::connect`]).
    pub fn open(mut self) -> TonexMidi {
        let (input, redeclare_tx) = self
            .guard
            .take()
            .expect("PedalPorts::open holds guard until open or drop")
            .into_parts();
        TonexMidi::open_session(self.port_name, input, self.output, self.events, redeclare_tx, self.opening, self.is_ble)
    }
}

/// Length of the codec diagnostic reply that carries the board check (Firmware v1.3.74+).
const BOARD_CHECK_REPLY_LEN: usize = 138;

/// Is this MIDI port or audio device one of the pedal's (any [`Board`])?
pub fn is_pedal_port(name: &str) -> bool {
    pedal_of_port(name).is_some()
}
pub const LEGACY_NUM_SLOTS: usize = 16;
pub const MAX_NUM_SLOTS: usize = 150;
pub const NUM_SLOTS: usize = LEGACY_NUM_SLOTS;
pub use crate::tonex_proto::{decode_slot_u14, encode_slot_u14, wrap_slot_ext};
/// [`TonexMidi::connect_nth`]'s error when there is no `nth` pedal (none at all for 0).
pub const NO_SUCH_PEDAL: &str = "OpenRig pedal MIDI input not found";
pub const A2LITE_WEIGHT_COUNT: usize = 1871;
/// The app's own MIDI client names for the pedal connection (ALSA lists them as ports too).
pub const MIDI_IN_CLIENT: &str = "pod-tonex-in";
pub const MIDI_OUT_CLIENT: &str = "pod-tonex-out";

pub const FX_GATE: usize = 0;
pub const FX_COMP: usize = 1;
pub const FX_DRIVE: usize = 2;
pub const FX_NAM1: usize = 3;
pub const FX_NAM2: usize = 4;
pub const FX_EQ: usize = 5;
pub const FX_MOD: usize = 6;
pub const FX_DELAY: usize = 7;
pub const FX_REVERB: usize = 8;
pub const FX_PITCH: usize = 9;
pub const FX_FILTER: usize = 10;
pub const FX_MOD2: usize = 11;
pub const FX_CAB1: usize = 12;
pub const FX_CAB2: usize = 13;
pub const FX_NUM_BLOCKS: usize = 14;

/// Assignable FX category codes encoded in bits 3..6 of `TonexFxBlock.model` (FW v1.2.6+).
/// `0` means "use this slot's classic default category" (100% backwards-compatible with existing presets).
pub const FXCAT_GATE: u8 = 1;
pub const FXCAT_COMP: u8 = 2;
pub const FXCAT_DRIVE: u8 = 3;
pub const FXCAT_EQ: u8 = 4;
pub const FXCAT_FILTER: u8 = 5;
/// Filter sub-model 5: Ring Modulator (`RING_MOD_FW`).
pub const FXFLT_RINGMOD: u8 = 5;
pub const FXCAT_MOD: u8 = 6;
/// Mod 1 sub-models 5..7: stereo expanding blocks (per-slot SDRAM in fx_v16).
pub const FXMOD_MODERN_STEREO: u8 = 5;
pub const FXMOD_CLASSIC_STEREO: u8 = 6;
pub const FXMOD_STEREO_EXPANDER: u8 = 7;
pub const FXCAT_MOD2: u8 = 7;
/// Mod 2 sub-model 6: Pattern Slicer (FW v1.4.0 / app v1.6.0).
pub const FXMOD2_SLICER: u8 = 6;
pub const FXCAT_PITCH: u8 = 8;
pub const FXCAT_DELAY: u8 = 9;
pub const FXCAT_REVERB: u8 = 10;
pub const FXCAT_ACOUSTIC: u8 = 11;
pub const FXCAT_FREEZE: u8 = 12;
/// Freeze sub-models 2..3 (FW v1.4.0 / app v1.6.0).
pub const FXFRZ_AUTO_SWELL: u8 = 2;
pub const FXFRZ_GRABBER: u8 = 3;
/// Boost / Fuzz (FW v1.3.46): 0 = RC Booster, 1 = Fuzz Face (germanium), 2 = Fuzz Face (silicon),
/// plus v1.4.0 (app v1.6.0) sub-models 3 = Bitcrusher, 4 = Tape Cassette, 5 = Voltage Sag.
pub const FXCAT_DRIVE2: u8 = 13;
pub const FXDRV2_BITCRUSH: u8 = 3;
pub const FXDRV2_TAPE: u8 = 4;
pub const FXDRV2_SAG: u8 = 5;
/// Feedbacker (FW v1.3.46): sub bits 0..1 = harmonic (fundamental, octave, octave + fifth, two
/// octaves), bit 2 = Hold (only while the Freeze trigger is held). See [`FEEDBACK_HOLD`].
pub const FXCAT_FEEDBACK: u8 = 14;
pub const FEEDBACK_HOLD: u8 = 4;
/// Extended FX category (FW v1.3.61, #33): sub-model 0 = Dynamic EQ (`FXEXT_DYNEQ`),
/// plus v1.4.0 (app v1.6.0) sub-models 1..6.
pub const FXCAT_EXT: u8 = 15;
pub const FXEXT_DYNEQ: u8 = 0;
pub const FXEXT_AW_GALACTIC: u8 = 1;
pub const FXEXT_AW_CYBERCITY: u8 = 2;
pub const FXEXT_LOFI_DELAY: u8 = 3;
pub const FXEXT_LOFI_REVERB: u8 = 4;
pub const FXEXT_RESONATOR: u8 = 5;
pub const FXEXT_FB_LOOPER: u8 = 6;
pub const FXEXT_DOUBLER: u8 = 7;
pub const FX_MODEL_DYNEQ: u8 = (FXCAT_EXT << 3) | FXEXT_DYNEQ;
/// The Twin Echo's model byte, in every slot. A category has room for eight types and the Delay's
/// eight are taken, so its ninth goes by a number no Gate uses (fw fx.h). Only [`fx_type_parts`]
/// and [`fx_type_byte`] know: to everything else it's Delay sub-model [`DELAY_TWIN`].
pub const FX_MODEL_TWIN_ECHO: u8 = (FXCAT_GATE << 3) | 3;
/// Gate sub-model 4: Soft Gate (sub 3 is reserved for [`FX_MODEL_TWIN_ECHO`]).
pub const FXGATE_SOFT: u8 = 4;
/// UI-only category ids. Not chain slots. Firmware v1.3.19+/v1.3.26+/v1.3.61+ runs them in any assignable slot.
pub const FX_ACOUSTIC: usize = 14;
pub const FX_FREEZE: usize = 15;
pub const FX_DRIVE2: usize = 16;
pub const FX_FEEDBACK: usize = 17;
pub const FX_DYNEQ: usize = 18;
/// First firmware that runs the Boost / Fuzz category (`FXCAT_DRIVE2`).
pub const DRIVE2_FW: (u8, u8, u8) = (1, 3, 46);
/// First firmware that runs Dynamic EQ (`FXCAT_EXT / FXEXT_DYNEQ`, #33).
pub const DYNEQ_FW: (u8, u8, u8) = (1, 3, 61);
/// Firmware with Dynamic EQ settings per block (#79): `0x57` / `0x58` / `0x4C` carry a block, the
/// preset state lists each Dynamic EQ block's own settings and the meters every block's band gains.
pub const DYNEQ_BLOCK_FW: (u8, u8, u8) = (1, 3, 73);
/// Firmware with per-block Multi-Band EQ settings (#92, SysEx 0x3B trailing block byte) and
/// optional compressor hiss guard (#72, `FX_TONE_FLAG_COMP_NO_HISS`).
pub const EQ_BLOCK_FW: (u8, u8, u8) = (1, 3, 77);
pub const COMP_NO_HISS_FW: (u8, u8, u8) = (1, 3, 77);
/// First firmware with separated per-block NAM metadata calibration (`0x59`/`0x5A` -> `0x4D`)
/// and per-slot independent EQ HP/LP cuts (`0x5B`/`0x5C` -> `0x4E`).
pub const NAM_CAL_FW: (u8, u8, u8) = (1, 3, 62);

/// Noise gate / downward expander threshold curve matching firmware `fx_curve_gate_thresh_db`.
/// Maps MIDI `0..=127` to `-96.0..=-20.0 dB` with a knee at `32` (`-65.0 dB`).
pub fn gate_thresh_db(v: u8) -> f32 {
    let p0 = v & 0x7F;
    if p0 < 32 {
        -96.0 + p0 as f32 * (31.0 / 32.0)
    } else {
        -65.0 + (p0 - 32) as f32 * (45.0 / 95.0)
    }
}

/// Ordered list of the 10 assignable FX categories (as canonical block IDs) for UI menus.
pub const ASSIGNABLE_FX_CATEGORIES: [usize; 10] = [
    FX_GATE,
    FX_COMP,
    FX_PITCH,
    FX_FILTER,
    FX_DRIVE,
    FX_EQ,
    FX_MOD,
    FX_MOD2,
    FX_DELAY,
    FX_REVERB,
];

/// True if `blk` is one of the 10 assignable general FX slots (all blocks except NAM 1/2 and CAB 1/2).
#[inline]
pub const fn fx_is_assignable(blk: usize) -> bool {
    !matches!(blk, FX_NAM1 | FX_NAM2 | FX_CAB1 | FX_CAB2) && blk < FX_NUM_BLOCKS
}

/// The firmware's dense index of an assignable slot (`fx_slot_index` in fx.h): the order of its
/// per-slot state and of per-slot telemetry such as the compressor meters. `None` for Amp / Cab.
pub const fn fx_slot_index(blk: usize) -> Option<usize> {
    match blk {
        FX_GATE => Some(0),
        FX_COMP => Some(1),
        FX_DRIVE => Some(2),
        FX_EQ => Some(3),
        FX_MOD => Some(4),
        FX_DELAY => Some(5),
        FX_REVERB => Some(6),
        FX_PITCH => Some(7),
        FX_FILTER => Some(8),
        FX_MOD2 => Some(9),
        _ => None,
    }
}

/// How many copies of an effect type one preset can hold, when limited: Delay, Reverb and Pitch
/// keep their own memory on the pedal, two of each (Firmware v1.3.3; before it, one Delay, Reverb
/// and Pitch). Mod 1 Chorus/Flanger/Vibrato (subs 0..4) also share a 2-ring pool
/// ([`mod1_uses_pool`] / [`MOD1_POOL_LIMIT`]), while subs 5..7 use per-slot SDRAM with no limit.
pub const fn fx_category_limit(cat_block: usize) -> Option<usize> {
    match cat_block {
        FX_DELAY | FX_REVERB | FX_PITCH => Some(2),
        _ => None,
    }
}

/// Mod 1 sub-models 0..4 (Chorus, Tri-Chorus, Flanger, Jet, Vibrato) share a 2-ring pool;
/// sub-models 5..7 (Modern Stereo Widener, Classic Haas Widener, Stereo Expander) use per-slot SDRAM.
pub const MOD1_POOL_LIMIT: usize = 2;

#[inline]
pub const fn mod1_uses_pool(sub: u8) -> bool {
    (sub & 7) < FXMOD_MODERN_STEREO
}

/// Exact-midpoint 0..1 curve (`64 -> 0.5`) shared by Modern/Classic Stereo Widener knobs.
pub fn stereo_unit_cc(cc: u8) -> f32 {
    let v = cc & 0x7F;
    if v <= 64 {
        v as f32 * (0.5 / 64.0)
    } else {
        0.5 + (v - 64) as f32 * (0.5 / 63.0)
    }
}

/// Stereo widener delay in ms (`modern`: 2.00..20.00 ms, `classic`: 0.00..20.00 ms).
pub fn stereo_delay_ms(modern: bool, cc: u8) -> f32 {
    let u = stereo_unit_cc(cc);
    if modern { 2.0 + 18.0 * u } else { 20.0 * u }
}

/// Modern Stereo Widener High Cut frequency in Hz (`20.0 kHz -> 2.00 kHz`).
pub fn stereo_hicut_hz(cc: u8) -> f32 {
    let hi = stereo_unit_cc(cc).clamp(0.0, 1.0).sqrt();
    2000.0 + 18_000.0 * (1.0 - hi)
}

/// Stereo Expander Width (`0..300%`, anchored at 0/21/42/85/127 -> 0/50/100/200/300%).
pub fn stereo_expander_width_pct(cc: u8) -> f32 {
    let v = cc & 0x7F;
    if v <= 42 {
        v as f32 * (100.0 / 42.0)
    } else if v <= 85 {
        100.0 + (v - 42) as f32 * (100.0 / 43.0)
    } else {
        200.0 + (v - 85) as f32 * (100.0 / 42.0)
    }
}

/// Attack Doubler Spread (`3.00..20.00 ms`).
pub fn doubler_spread_ms(cc: u8) -> f32 {
    3.0 + (cc & 0x7F) as f32 * (17.0 / 127.0)
}

/// Attack Doubler Doubled Level (`-12.0..+6.0 dB`).
pub fn doubler_level_db(cc: u8) -> f32 {
    -12.0 + (cc & 0x7F) as f32 * (18.0 / 127.0)
}

/// Rotary Speaker (Mod 2 model 5) needs one of two buffers: at most two per preset.
pub const MOD2_ROTARY_MODEL: u8 = 5;
pub const ROTARY_LIMIT: usize = 2;

/// The pedal's delay line, in samples at 48 kHz (21,000 x 2 channels x 16 bit = 84 KB: 437.5 ms).
/// Two delays share it (Firmware v1.3.5): delay A from the start, delay B from the end, each
/// using what its own Time needs, so together they get up to 435 ms.
pub const DELAY_LINE_SAMPLES: u32 = 21000;
const DELAY_MARGIN: u32 = 128;

/// The delay Time a model's `p0` stands for, in ms (Slapback: 35..150 ms; legacy OCRAM: 40..435 ms).
pub fn delay_time_ms(sub_model: u8, p0: u8) -> f32 {
    if sub_model == 5 {
        35.0 + p0 as f32 * (115.0 / 127.0)
    } else {
        40.0 + p0 as f32 * (395.0 / 127.0)
    }
}

/// The span of the SDRAM Time curve above its 20 ms start: Reverse needs twice its Time in the
/// line, so it reaches 1000 ms; the other delays 2000 ms.
const fn sdram_time_span(sub_model: u8) -> f32 {
    if sub_model == DELAY_REVERSE { 980.0 } else { 1980.0 }
}

/// Delay sub-model 7: each chunk of Time played backwards (firmware v1.3.53+).
pub const DELAY_REVERSE: u8 = 7;
/// Delay sub-model 8: Twin Echo ([`TWIN_ECHO_FW`]). In a model byte it is [`FX_MODEL_TWIN_ECHO`].
pub const DELAY_TWIN: u8 = 8;
/// The Twin Echo's Mod Rate and Saturation when they were never set (fw `TWIN_RATE_DEFAULT`,
/// `TWIN_SAT_DEFAULT`).
pub const TWIN_RATE_DEFAULT: u8 = openrig_fx::dsp::twin::RATE_DEFAULT;
pub const TWIN_SAT_DEFAULT: u8 = openrig_fx::dsp::twin::SAT_DEFAULT;

/// SDRAM Long Delay Time curve (Firmware v1.3.28+: Slapback 35..150 ms; Reverse 20..1000 ms
/// (v1.3.53+); others 20..2000 ms).
pub fn delay_time_ms_sdram(sub_model: u8, p0: u8) -> f32 {
    if sub_model == 5 {
        35.0 + p0 as f32 * (115.0 / 127.0)
    } else {
        let t = (p0 & 0x7F) as f32 / 127.0;
        20.0 + sdram_time_span(sub_model) * (0.20 * t + 0.80 * t * t)
    }
}

/// Nearest `p0` (`0..=127`) for `ms` under the SDRAM Long Delay curve (or Slapback).
pub fn delay_p0_for_ms_sdram(sub_model: u8, ms: f32) -> u8 {
    if sub_model == 5 {
        return (((ms - 35.0) / 115.0).clamp(0.0, 1.0) * 127.0).round() as u8;
    }
    // Invert y = 0.20*t + 0.80*t^2  =>  t = (-0.20 + sqrt(0.04 + 3.20*y)) / 1.60
    let y = ((ms - 20.0) / sdram_time_span(sub_model)).clamp(0.0, 1.0);
    let t = ((-0.20 + (0.04 + 3.20 * y).sqrt()) / 1.60).clamp(0.0, 1.0);
    (t * 127.0).round() as u8
}

/// Delay line samples a delay with this model and Time needs, counted like the firmware
/// (`fx_delay_need`: its time + a margin for modulation and interpolation; Reverse plays a whole
/// chunk backwards, so twice its time).
pub fn delay_need_samples(sub_model: u8, p0: u8) -> u32 {
    let t = (delay_time_ms(sub_model, p0) * 48.0) as u32;
    (if sub_model == DELAY_REVERSE { 2 * t } else { t }) + DELAY_MARGIN
}

/// The largest Time (`p0`) that fits in `avail` samples, or `None` when not even the shortest does.
pub fn delay_max_p0(sub_model: u8, avail: u32) -> Option<u8> {
    (0..=127u8).rev().find(|&p| delay_need_samples(sub_model, p) <= avail)
}

/// How the firmware splits the delay line when two delays together need more than it holds (a
/// controller turned both up): the shorter keeps its time, the longer gets the rest (both half
/// when both are long). Returns each one's ring length, mirroring `fx_set_delay_needs`.
pub fn delay_split(n0: u32, n1: u32) -> (u32, u32) {
    let l = DELAY_LINE_SAMPLES;
    let (n0, n1) = (n0.min(l), n1.min(l));
    if n0 == 0 || n1 == 0 || n0 + n1 <= l {
        return (n0, n1);
    }
    let half = l / 2;
    if n0 <= half {
        (n0, l - n0)
    } else if n1 <= half {
        (l - n1, n1)
    } else {
        (half, l - half)
    }
}

/// The time a delay set to `need` samples actually plays when its ring is `len` samples long.
pub fn delay_plays_ms(sub_model: u8, p0: u8, len: u32) -> f32 {
    let dly = (delay_time_ms(sub_model, p0) * 48.0) as u32;
    let max = len.saturating_sub(64);
    dly.min(max) as f32 / 48.0
}

/// True for every effect type an assignable slot can run: all but Amp and Cab. Whatever the Type
/// menus offer must pass this, or choosing it does nothing.
#[inline]
pub const fn fx_slot_can_run(eff_blk: usize) -> bool {
    fx_block_to_cat(eff_blk).is_some()
}

/// Maps a canonical FX block ID to its `FXCAT_*` code (`None` for NAM/CAB).
#[inline]
pub const fn fx_block_to_cat(blk: usize) -> Option<u8> {
    match blk {
        FX_GATE => Some(FXCAT_GATE),
        FX_COMP => Some(FXCAT_COMP),
        FX_DRIVE => Some(FXCAT_DRIVE),
        FX_EQ => Some(FXCAT_EQ),
        FX_FILTER => Some(FXCAT_FILTER),
        FX_MOD => Some(FXCAT_MOD),
        FX_MOD2 => Some(FXCAT_MOD2),
        FX_PITCH => Some(FXCAT_PITCH),
        FX_DELAY => Some(FXCAT_DELAY),
        FX_REVERB => Some(FXCAT_REVERB),
        FX_ACOUSTIC => Some(FXCAT_ACOUSTIC),
        FX_FREEZE => Some(FXCAT_FREEZE),
        FX_DRIVE2 => Some(FXCAT_DRIVE2),
        FX_FEEDBACK => Some(FXCAT_FEEDBACK),
        FX_DYNEQ => Some(FXCAT_EXT),
        _ => None,
    }
}

/// Maps an `FXCAT_*` code (`1..=10`) back to its canonical block ID.
#[inline]
pub const fn fx_cat_to_block(cat: u8) -> Option<usize> {
    match cat {
        FXCAT_GATE => Some(FX_GATE),
        FXCAT_COMP => Some(FX_COMP),
        FXCAT_DRIVE => Some(FX_DRIVE),
        FXCAT_EQ => Some(FX_EQ),
        FXCAT_FILTER => Some(FX_FILTER),
        FXCAT_MOD => Some(FX_MOD),
        FXCAT_MOD2 => Some(FX_MOD2),
        FXCAT_PITCH => Some(FX_PITCH),
        FXCAT_DELAY => Some(FX_DELAY),
        FXCAT_REVERB => Some(FX_REVERB),
        FXCAT_ACOUSTIC => Some(FX_ACOUSTIC),
        FXCAT_FREEZE => Some(FX_FREEZE),
        FXCAT_DRIVE2 => Some(FX_DRIVE2),
        FXCAT_FEEDBACK => Some(FX_FEEDBACK),
        FXCAT_EXT => Some(FX_DYNEQ),
        _ => None,
    }
}

/// The model byte that names a type in any slot, its category spelled out (`FXCAT_*` and
/// sub-model). [`fx_encode_model`] gives the byte a slot stores. A Gate sub-model without a type plays as the
/// Classic Gate, so it is that (fw `fx_type_of`): only the Twin Echo itself has [`FX_MODEL_TWIN_ECHO`].
#[inline]
pub const fn fx_type_byte(category: u8, sub_model: u8) -> u8 {
    if category == FXCAT_DELAY && sub_model == DELAY_TWIN {
        FX_MODEL_TWIN_ECHO
    } else if category == FXCAT_GATE && sub_model > 2 && sub_model != FXGATE_SOFT {
        FXCAT_GATE << 3
    } else {
        ((category & 0x0F) << 3) | (sub_model & 0x07)
    }
}

/// The category (0 = the slot's own) and sub-model a model byte stands for.
#[inline]
pub const fn fx_type_parts(raw_model: u8) -> (u8, u8) {
    if raw_model == FX_MODEL_TWIN_ECHO {
        (FXCAT_DELAY, DELAY_TWIN)
    } else {
        ((raw_model >> 3) & 0x0F, raw_model & 0x07)
    }
}

/// Returns the effective canonical block category currently running in slot `blk`.
#[inline]
pub const fn fx_effective_block(blk: usize, raw_model: u8) -> usize {
    if !fx_is_assignable(blk) {
        return blk;
    }
    match fx_cat_to_block(fx_type_parts(raw_model).0) {
        Some(c) => c,
        None => blk,
    }
}

/// Returns the sub-model index (`0..7` for assignable FX slots, [`DELAY_TWIN`] for the Delay's ninth;
/// `0..16` for NAM/CAB).
#[inline]
pub const fn fx_sub_model(blk: usize, raw_model: u8) -> u8 {
    if fx_is_assignable(blk) {
        fx_type_parts(raw_model).1
    } else {
        raw_model & 0x7F
    }
}

/// Encodes `(eff_blk, sub_model)` into the 7-bit `model` byte for slot `blk`.
#[inline]
pub const fn fx_encode_model(blk: usize, eff_blk: usize, sub_model: u8) -> u8 {
    if !fx_is_assignable(blk) {
        return sub_model & 0x7F;
    }
    match fx_block_to_cat(eff_blk) {
        // the slot's own category stays 0, but the Twin Echo has one number everywhere
        Some(cat) if eff_blk != blk || (cat == FXCAT_DELAY && sub_model == DELAY_TWIN) => fx_type_byte(cat, sub_model),
        _ => sub_model & 0x07,
    }
}

/// Boost / Fuzz knobs mean different things across circuits (RC Booster, Fuzz Faces, Bitcrusher,
/// Tape Cassette, Voltage Sag), so switching between them loads these defaults.
pub const fn drive2_circuit_defaults(sub: u8) -> [u8; 4] {
    match sub {
        0 => [40, 64, 64, 64],  // RC Booster: +5 dB, tone flat
        FXDRV2_BITCRUSH => [48, 36, 100, 96],
        FXDRV2_TAPE => [56, 32, 72, 127],
        FXDRV2_SAG => [56, 72, 48, 127],
        _ => [100, 64, 60, 127], // Fuzz Face: Bias at the sweet spot, guitar volume full up
    }
}

/// Circuit group for `FXCAT_DRIVE2`: Germanium (1) and Silicon (2) share a circuit.
const fn drive2_circuit(sub: u8) -> u8 {
    match sub {
        0 => 0,
        1 | 2 => 1,
        FXDRV2_BITCRUSH => 2,
        FXDRV2_TAPE => 3,
        FXDRV2_SAG => 4,
        _ => 1,
    }
}

/// Circuit group for `FXCAT_FREEZE`: Latch (0) and Momentary (1) share a circuit.
const fn freeze_circuit(sub: u8) -> u8 {
    match sub {
        0 | 1 => 0,
        FXFRZ_AUTO_SWELL => 1,
        FXFRZ_GRABBER => 2,
        _ => 0,
    }
}

pub const fn freeze_circuit_defaults(sub: u8) -> [u8; 4] {
    match sub {
        FXFRZ_AUTO_SWELL => [56, 52, 96, 127],
        FXFRZ_GRABBER => [64, 64, 48, 72],
        1 => [100, 32, 60, 82],
        _ => [96, 24, 56, 86],
    }
}

pub const fn ext_circuit_defaults(sub: u8) -> [u8; 4] {
    match sub {
        FXEXT_DYNEQ => [127, 64, 64, 0],
        FXEXT_AW_GALACTIC => [76, 82, 48, 56],
        FXEXT_AW_CYBERCITY => [72, 76, 44, 52],
        FXEXT_LOFI_DELAY => [54, 58, 48, 52],
        FXEXT_LOFI_REVERB => [72, 52, 48, 56],
        FXEXT_RESONATOR => [80, 48, 64, 56],
        FXEXT_FB_LOOPER => [76, 48, 64, 52],
        FXEXT_DOUBLER => [22, 94, 0, 0],
        _ => [64, 64, 64, 64],
    }
}

/// Pitch sub-model 7: glides to its Interval while on, back to unison when switched off (v1.3.53+).
pub const PITCH_GLIDE: u8 = 7;

/// Pitch Glide's knobs: +12 st, 150 ms rise, 300 ms fall, 100 % glide (no dry).
pub const PITCH_GLIDE_DEFAULTS: [u8; 4] = [95, 34, 49, 127];

/// Mod 1 circuit groups: Chorus/Flanger/Vibrato (0..4), Modern Stereo Widener (5),
/// Classic Haas Widener (6), Stereo Expander (7).
const fn mod1_circuit(sub: u8) -> u8 {
    match sub {
        FXMOD_MODERN_STEREO => 1,
        FXMOD_CLASSIC_STEREO => 2,
        FXMOD_STEREO_EXPANDER => 3,
        _ => 0,
    }
}

pub const fn mod1_circuit_defaults(sub: u8) -> [u8; 4] {
    match sub {
        FXMOD_MODERN_STEREO => [127, 64, 64, 64],
        FXMOD_CLASSIC_STEREO => [64, 42, 64, 64],
        FXMOD_STEREO_EXPANDER => [85, 0, 0, 0],
        _ => default_fx_params_for_category(FX_MOD).1,
    }
}

/// Mod 2 Pattern Slicer defaults: Rate, Depth, Mix, Pattern.
pub const MOD2_SLICER_DEFAULTS: [u8; 4] = [44, 100, 127, 0];

/// Filter Ring Modulator defaults: Frequency, unused, Level (0 dB), Mix (100%).
pub const FILTER_RINGMOD_DEFAULTS: [u8; 4] = [64, 64, 64, 127];

/// The knobs a model switch loads when the old and the new model's knobs mean different things
/// (another circuit); `None` keeps them.
pub const fn circuit_switch_defaults(eff_blk: usize, prev_sub: u8, sub: u8) -> Option<[u8; 4]> {
    match eff_blk {
        FX_DRIVE2 if drive2_circuit(prev_sub) != drive2_circuit(sub) => Some(drive2_circuit_defaults(sub)),
        FX_FREEZE if freeze_circuit(prev_sub) != freeze_circuit(sub) => Some(freeze_circuit_defaults(sub)),
        FX_MOD if mod1_circuit(prev_sub) != mod1_circuit(sub) => Some(mod1_circuit_defaults(sub)),
        FX_MOD2 if (prev_sub == FXMOD2_SLICER) != (sub == FXMOD2_SLICER) => {
            Some(if sub == FXMOD2_SLICER { MOD2_SLICER_DEFAULTS } else { default_fx_params_for_category(FX_MOD2).1 })
        }
        FX_DYNEQ if prev_sub != sub => Some(ext_circuit_defaults(sub)),
        FX_PITCH if (prev_sub == PITCH_GLIDE) != (sub == PITCH_GLIDE) => {
            Some(if sub == PITCH_GLIDE { PITCH_GLIDE_DEFAULTS } else { default_fx_params_for_category(FX_PITCH).1 })
        }
        FX_FILTER if (prev_sub == FXFLT_RINGMOD) != (sub == FXFLT_RINGMOD) => {
            Some(if sub == FXFLT_RINGMOD { FILTER_RINGMOD_DEFAULTS } else { default_fx_params_for_category(FX_FILTER).1 })
        }
        _ => None,
    }
}

/// Musical out-of-the-box default `(sub_model, params)` when switching an FX slot to `eff_blk`.
pub const fn default_fx_params_for_category(eff_blk: usize) -> (u8, [u8; 4]) {
    match eff_blk {
        FX_GATE => (0, [38, 32, 24, 0]),
        FX_COMP => (0, crate::tonex_comp::COMP_MODELS[0].defaults),
        FX_PITCH => (1, [62, 112, 98, 44]),   // Musical 12-string / Octave Up default
        FX_FILTER => (0, [68, 76, 68, 96]),
        FX_DRIVE => (0, [48, 72, 82, 0]),
        FX_EQ => (0, [64, 64, 64, 64]),
        FX_MOD => (0, [32, 54, 48, 16]),
        FX_MOD2 => (0, [28, 70, 56, 48]),
        FX_DELAY => (1, [46, 46, 36, 72]),
        FX_REVERB => (0, [62, 44, 34, 90]),
        FX_ACOUSTIC => (0, [110, 64, 28, 64]),
        FX_FREEZE => (0, [96, 24, 56, 86]),
        FX_DRIVE2 => (0, drive2_circuit_defaults(0)),
        FX_FEEDBACK => (0, [96, 64, 90, 30]), // Auto, fundamental: blooms after ~0.6 s, a little drift
        FX_DYNEQ => (0, [127, 64, 64, 0]),    // Amount 100%, Level 0 dB, Threshold 0 dB (matches fw type_table)
        _ => (0, [64, 64, 64, 64]),
    }
}

pub const CAB_IR_SAMPLES: usize = 1024;

pub const LANE_PRE: u8 = 0;
pub const LANE_A: u8 = 1;
pub const LANE_B: u8 = 2;
pub const LANE_POST: u8 = 3;

pub const DEFAULT_CHAIN_ORDER: [u8; FX_NUM_BLOCKS] = [
    FX_GATE as u8,
    FX_COMP as u8,
    FX_PITCH as u8,
    FX_FILTER as u8,
    FX_DRIVE as u8,
    FX_NAM2 as u8,
    FX_NAM1 as u8,
    FX_CAB1 as u8,
    FX_CAB2 as u8,
    FX_EQ as u8,
    FX_MOD as u8,
    FX_MOD2 as u8,
    FX_DELAY as u8,
    FX_REVERB as u8,
];

pub fn default_block_lanes() -> [u8; FX_NUM_BLOCKS] {
    let mut lanes = [LANE_PRE; FX_NUM_BLOCKS];
    lanes[FX_GATE] = LANE_PRE;
    lanes[FX_COMP] = LANE_PRE;
    lanes[FX_PITCH] = LANE_PRE;
    lanes[FX_FILTER] = LANE_PRE;
    lanes[FX_DRIVE] = LANE_PRE;
    lanes[FX_NAM1] = LANE_A;
    lanes[FX_CAB1] = LANE_A;
    lanes[FX_EQ] = LANE_A;
    lanes[FX_NAM2] = LANE_B;
    lanes[FX_CAB2] = LANE_B;
    lanes[FX_MOD] = LANE_POST;
    lanes[FX_MOD2] = LANE_POST;
    lanes[FX_DELAY] = LANE_POST;
    lanes[FX_REVERB] = LANE_POST;
    lanes
}

/// A block setting a pedal knob is assigned to (Firmware v1.2.10+).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct TonexKnobTarget {
    pub block: u8,
    pub pidx: u8,
}

/// The pedal's knobs whose job a preset can reassign (indices 0..3 keep legacy wire/JSON order).
pub const KNOB_NAMES: [&str; 4] = ["Bass", "Mid", "Treble", "Main"];
/// Knob layers: Main, and ALT (after pressing the ALT button).
pub const KNOB_LAYER_NAMES: [&str; 2] = ["Main", "ALT"];
/// What each knob does when not reassigned, per layer (current firmware).
pub const KNOB_BUILTIN_JOBS: [[&str; 4]; 2] = [
    ["Bass", "Mid", "Treble", "Volume"],
    ["Gate threshold", "Compressor", "Reverb mix", "Amp gain"],
];
/// First firmware whose ALT Mid is the compressor amount, as printed on the pedal and as on the
/// stock firmware; older OpenRig firmware put the delay mix there.
pub const ALT_MID_COMP_FW: (u8, u8, u8) = (1, 3, 43);
/// First firmware with per-preset EXT CONTROL expression pedal assignment (`0x6B 0x0B`, #183).
pub const EXT_CTRL_FW: (u8, u8, u8) = (1, 4, 32);
/// First firmware with TONEX Pedal per-preset Stomp Mode FS A/B/C assignments (`0x6B 0x0D`).
pub const PEDAL_FS_FW: (u8, u8, u8) = (1, 4, 39);
/// First firmware with 256-entry scoped (Global + Per-Preset) standalone MIDI map (`0x6B 0x0F`)
/// and standalone Bank MIDI actions (`MM_ACT_NEXT_BANK` / `PREV_BANK` / `SELECT_BANK`, #178).
pub const MIDI_MAP_V2_FW: (u8, u8, u8) = (1, 4, 44);

/// First firmware whose Pedalboard mode lights show where the focused block is in the chain
/// (older firmware showed the previous, focused and next block on or off).
pub const PB_POSITION_LEDS_FW: (u8, u8, u8) = (1, 3, 45);

/// Pedalboard mode's Bass / Mid / Treble lights for the block at chain position `pos` (0-based), as
/// the firmware draws them (`pb_position_leds` in fw/pedal_ui.c): each group of four lights Bass,
/// Mid, Treble, then all three, in the group's colour. Returns the lit lights (bit 0 Bass, 1 Mid,
/// 2 Treble) and the pedal's colour index (0 green for 1-4, 3 yellow 5-8, 5 magenta 9-12, 1 blue 13-14).
pub fn pb_position_leds(pos: usize) -> (u8, u8) {
    const GROUP_COLOR: [u8; 4] = [0, 3, 5, 1];
    let step = pos % 4;
    let lit = if step == 3 { 0b111 } else { 1u8 << step };
    (lit, GROUP_COLOR[(pos / 4) % 4])
}

/// Extended Cycle's highest 4-LED indicator mode: 0 off (level meter), 1 1-of-4 + bank colour
/// (4/bank), 2 1-of-4 + all four (5/bank), 3 binary, 4 three lights + the preset's colour on ALT.
pub const EXT_LED_MODE_MAX: u8 = 4;
/// First firmware with Extended Cycle indicator mode 4 (older firmware drops it: the indicator goes off).
pub const EXT_PRESET_ALT_FW: (u8, u8, u8) = (1, 3, 46);

/// From this firmware the app sets parameters and presets through SysEx only (0x26 / 0x27), the
/// pedal reports its own changes through SysEx (0x5D / 0x5E), and the pedal has no built-in CC
/// chart or Program Change preset select: a controller does only what is mapped (fw param_sysex.h).
pub const SYSEX_PARAMS_FW: (u8, u8, u8) = (1, 3, 46);
/// First firmware whose MIDI map runs MMC transport commands (`Control::Mmc`) from a controller
/// plugged into the pedal or from the computer. Older firmware never matches them: app only there.
pub const MMC_MAP_FW: (u8, u8, u8) = (1, 3, 47);
/// First firmware whose MIDI map moves a block's settings besides its four knobs
/// ([`PEDAL_ACT_SET_FX_EXTRA`]). Older firmware stores such a mapping and does nothing: app only there.
pub const FX_EXTRA_MAP_FW: (u8, u8, u8) = (1, 4, 15);
/// First firmware that empties a preset slot on request (SysEx 0x4D CLEAR_SLOT, GitHub #26). Older
/// firmware ignores the command: the slot stays filled on the pedal until it is overwritten.
pub const CLEAR_SLOT_FW: (u8, u8, u8) = (1, 3, 49);
/// First firmware with 24-bit High-Speed USB audio (UAC2) and the USB audio setting (SysEx 0x51 /
/// 0x58). Older firmware streams 16-bit Full-Speed (UAC1) only and ignores the setting.
pub const USB_AUDIO_FW: (u8, u8, u8) = (1, 3, 53);
/// The first test build with the hardware check (SysEx 0x0E: report + LED colour order, #25), on
/// both boards: board build 8 (v1.3.74-pedal.8). A release build has it from [`HW_CHECK_FW`].
pub const HW_CHECK_BOARD_BUILD: u8 = 8;
/// The first release firmware with the hardware check (the exp/tonex-pedal work, once released).
pub const HW_CHECK_FW: (u8, u8, u8) = (1, 3, 74);
/// The hardware report's word count (fw hw_report.h, layout 1).
pub const HW_REPORT_WORDS: usize = 47;

/// First firmware that analyses a block's input and output for the EQ graph (SysEx 0x53 /
/// 0x7A, fw spectrum.h). Older firmware answers ERROR 1 and the graph shows no live signal.
pub const SPECTRUM_FW: (u8, u8, u8) = (1, 3, 54);
/// Bands in a spectrum frame: 20 Hz .. 20 kHz on a log axis (`openrig_core` eq_spectrum::BANDS).
pub const SPECTRUM_BANDS: usize = 64;
/// First firmware that owns the type switch and remembers each type's settings per preset (SysEx
/// 0x18 / 0x19 / 0x1A, answers 0x1C / 0x1B / 0x1D; MIDI map action 25; fw ptype.c). Older firmware
/// takes the raw model (0x37) and the app applies the type rules itself.
pub const TYPE_FW: (u8, u8, u8) = (1, 3, 55);
/// The live preset in the type-memory messages (a slot is 0..15).
pub const TYPE_MEM_LIVE: u8 = 0x7F;
/// Record bytes in one TYPE_MEM_PUT part: the pedal's SysEx buffer is 320 bytes.
pub const TYPE_MEM_PART_MAX: usize = 288;

/// What a block remembers about one type it played in a preset (fw ptype.c). The payload is the
/// pedal's own (`<sections><p0..p3><tempo div>` and the sections the type owns): the app keeps
/// it as it is, so it goes with the preset through undo, A/B, copy-paste, backups and exports.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TypeMemRecord {
    pub block: u8,
    /// The type in the memory: [`fx_type_byte`] in an effect slot, the model for amps
    /// and cabs.
    pub key: u8,
    pub payload: Vec<u8>,
}

/// The pedal's answer to a type switch ([`TonexEvent::TypeSwitched`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TypeSwitchStatus {
    /// Switched: the block plays the new type with its own settings.
    Switched,
    /// It already played that type (a mode such as the Feedbacker's Hold may have changed).
    Same,
    /// The preset already holds two of that category (delay, reverb, pitch, Mod 1).
    CategoryLimit,
    /// The preset already holds two Rotary Speakers.
    RotaryLimit,
    /// No such block or type.
    Refused,
}

impl TypeSwitchStatus {
    fn from_byte(b: u8) -> Self {
        match b {
            0 => Self::Switched,
            1 => Self::Same,
            2 => Self::CategoryLimit,
            3 => Self::RotaryLimit,
            _ => Self::Refused,
        }
    }
}

/// Splits `bytes` (`<block> <key> <len> <payload>` records) into records; `None` if one runs
/// past the end or holds an 8-bit byte.
pub fn parse_type_records(bytes: &[u8]) -> Option<Vec<TypeMemRecord>> {
    let mut out = Vec::new();
    let mut i = 0;
    while i < bytes.len() {
        let (block, key, n) = (*bytes.get(i)?, *bytes.get(i + 1)?, *bytes.get(i + 2)? as usize);
        let payload = bytes.get(i + 3..i + 3 + n)?;
        if block > 0x7F || key > 0x7F || payload.iter().any(|b| *b > 0x7F) {
            return None;
        }
        out.push(TypeMemRecord { block, key, payload: payload.to_vec() });
        i += 3 + n;
    }
    Some(out)
}

/// TYPE_MEM_PUT (0x1A) messages for `slot` (`None`: the live preset): part 0 replaces what the
/// pedal holds there, so an empty memory is one empty part.
pub fn type_mem_put_msgs(slot: Option<u8>, records: &[TypeMemRecord]) -> Vec<Vec<u8>> {
    let wire = slot.map_or(TYPE_MEM_LIVE, |s| s & 0x7F);
    let mut parts: Vec<Vec<u8>> = vec![Vec::new()];
    for r in records {
        let mut rec = vec![r.block & 0x7F, r.key & 0x7F, r.payload.len().min(0x7F) as u8];
        rec.extend(r.payload.iter().take(0x7F).map(|b| b & 0x7F));
        if !parts.last().unwrap().is_empty() && parts.last().unwrap().len() + rec.len() > TYPE_MEM_PART_MAX {
            parts.push(Vec::new());
        }
        parts.last_mut().unwrap().extend(rec);
    }
    let last = parts.len() - 1;
    parts
        .into_iter()
        .enumerate()
        .map(|(k, body)| {
            if let Some(s) = slot.filter(|&s| s >= 127) {
                let mut payload = vec![wire, (k as u8) & 0x7F, u8::from(k < last)];
                payload.extend(body);
                proto::wrap_slot_ext(s as usize, 0x1A, &payload)
            } else {
                let mut m = vec![0xF0, 0x7D, 0x4E, 0x32, 0x1A, wire, (k as u8) & 0x7F, u8::from(k < last)];
                m.extend(body);
                m.push(0xF7);
                m
            }
        })
        .collect()
}

/// SET_BLOCK_TYPE (0x18): `by_category` picks the type of that category the block played last in
/// the preset (the effect type menu), else exactly `model`.
pub fn set_block_type_msg(block: u8, model: u8, by_category: bool) -> Vec<u8> {
    vec![0xF0, 0x7D, 0x4E, 0x32, 0x18, block & 0x0F, model & 0x7F, u8::from(by_category), 0xF7]
}

/// TYPE_MEM_GET (0x19): the memory of `slot`, or of the live preset.
pub fn type_mem_get_msg(slot: Option<u8>) -> Vec<u8> {
    match slot {
        Some(s) if s >= 127 => proto::wrap_slot_ext(s as usize, 0x19, &[s & 0x7F]),
        Some(s) => vec![0xF0, 0x7D, 0x4E, 0x32, 0x19, s & 0x7F, 0xF7],
        None => vec![0xF0, 0x7D, 0x4E, 0x32, 0x19, TYPE_MEM_LIVE, 0xF7],
    }
}

/// A spectrum byte in dBFS: 0 = -96 dBFS or less, 127 = 0 dBFS (fw spectrum_byte_to_db).
pub fn spectrum_byte_to_db(b: u8) -> f32 {
    (b & 0x7F) as f32 * (96.0 / 127.0) - 96.0
}

/// The USB audio device the pedal offers the computer (saved on the pedal; UAC2 by default).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UsbAudioMode {
    /// 24-bit / 48 kHz over High-Speed USB (USB Audio Class 2).
    Uac2 = 0,
    /// 16-bit / 48 kHz over Full-Speed USB (USB Audio Class 1): driverless everywhere, the
    /// pedal's audio before v1.3.53.
    Uac1 = 1,
}

/// The USB audio link the pedal runs right now.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UsbLink {
    /// Not configured by the computer (yet), or the pedal is the USB host.
    None,
    /// 16-bit, Full-Speed.
    Uac1,
    /// 24-bit, High-Speed.
    Uac2,
}

/// The pedal's answer to [`TonexMidi::request_usb_audio`] / [`TonexMidi::set_usb_audio_mode`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct UsbAudioReport {
    /// The saved setting.
    pub mode: UsbAudioMode,
    /// What runs now. UAC1 with `mode` UAC2 means the port or hub is Full-Speed only, or
    /// `uac2_possible` is false.
    pub link: UsbLink,
    /// The firmware can offer UAC2 (its SDRAM / ITCM code loaded).
    pub uac2_possible: bool,
    /// UAC2 stream counters (`usb_uac2_stats_t` in fw/usb_uac2.h; zeros on a UAC1 link).
    pub stats: UsbAudioStats,
}

/// UAC2 stream counters, for diagnostics (fw/usb_uac2.h).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct UsbAudioStats {
    pub sofs: u32,
    pub in_pkts: u32,
    /// Packets sent while the DSP had fewer frames ready than the packet needed (a dropout).
    pub in_short: u32,
    pub in_trims: u32,
    pub out_pkts: u32,
    pub errs: u32,
    /// Explicit feedback the pedal sends, Q16.16 frames per microframe (6.0 nominal).
    pub feedback_q16: u32,
    pub in_target: u32,
    pub sof_missed: u32,
    pub in_q_empty: u32,
}

/// The connected pedal's firmware version, as far as its MIDI map goes: what the pedal can run by
/// itself ([`pedal_can_store`]) and how the app talks to it. `None` = not known yet, taken to be
/// the bundled firmware.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct PedalFw(pub Option<(u8, u8, u8)>);

impl PedalFw {
    /// Unknown: as the bundled firmware.
    pub const CURRENT: PedalFw = PedalFw(None);

    /// Older than [`SYSEX_PARAMS_FW`]: set with CC / Program Change on channel 1, which it keeps
    /// for itself ([`pedal_reserved`]).
    pub fn legacy_cc(self) -> bool {
        self.0.is_some_and(|v| v < SYSEX_PARAMS_FW)
    }

    /// Runs MMC commands from its MIDI map ([`MMC_MAP_FW`]).
    pub fn runs_mmc(self) -> bool {
        self.0.is_none_or(|v| v >= MMC_MAP_FW)
    }

    /// Has output modes: USB and Headphones, Global / Per preset ([`crate::tonex_out::OUT_MODES_FW`]).
    pub fn out_modes(self) -> bool {
        self.0.is_none_or(|v| v >= crate::tonex_out::OUT_MODES_FW)
    }

    /// Has global Output Limiter on the output stage ([`crate::tonex_out::OUT_LIMITER_FW`]).
    pub fn out_limiter(self) -> bool {
        self.0.is_none_or(|v| v >= crate::tonex_out::OUT_LIMITER_FW)
    }

    /// Has per-preset OUTPUT block 180 deg Phase Invert ([`crate::tonex_out::OUT_PHASE_FW`]).
    pub fn out_phase(self) -> bool {
        self.0.is_none_or(|v| v >= crate::tonex_out::OUT_PHASE_FW)
    }

    /// Has global TRS Balanced Mono output ([`crate::tonex_out::OUT_BAL_MONO_FW`]).
    pub fn out_bal_mono(self) -> bool {
        self.0.is_none_or(|v| v >= crate::tonex_out::OUT_BAL_MONO_FW)
    }

    /// Has optional separate global Left & Right analog output levels ([`crate::tonex_out::OUT_LR_LEVELS_FW`]).
    pub fn out_lr_levels(self) -> bool {
        self.0.is_none_or(|v| v >= crate::tonex_out::OUT_LR_LEVELS_FW)
    }

    /// Has Harmonizer optional 2nd voice (`fx_ext_p[b][0..=2]`, [`HARMONY2_FW`]).
    pub fn harmony2(self) -> bool {
        self.0.is_none_or(|v| v >= HARMONY2_FW)
    }

    /// LFO Auto-Filter (`FX_FILTER / 4`) follows the pedal's tempo ([`crate::tonex_tempo::FILTER_TEMPO_FW`]).
    pub fn filter_tempo(self) -> bool {
        self.0.is_none_or(|v| v >= crate::tonex_tempo::FILTER_TEMPO_FW)
    }

    /// Has TONEX Pedal `Toggle Preset / Stomp Mode` footswitch action ([`PEDAL_FS_TOGGLE_STOMP_FW`]).
    pub fn pedal_fs_toggle_stomp(self) -> bool {
        self.0.is_none_or(|v| v >= PEDAL_FS_TOGGLE_STOMP_FW)
    }

    /// Has 256-entry scoped (Global + Per-Preset) standalone MIDI map (`0x6B 0x0F`) and standalone
    /// Bank MIDI actions ([`MIDI_MAP_V2_FW`]).
    pub fn midi_map_v2(self) -> bool {
        self.0.is_none_or(|v| v >= MIDI_MAP_V2_FW)
    }

    /// Has per-preset gapless Scenes / Snapshots ([`crate::tonex_scenes::SCENES_FW`]).
    pub fn scenes(self) -> bool {
        self.0.is_none_or(|v| v >= crate::tonex_scenes::SCENES_FW)
    }

    /// Has atomic Preset+Scene jump, Startup Scene setter, and onboard `MM_ACT_SELECT_SLOT_SCENE`
    /// ([`crate::tonex_scenes::SCENES_SLOT_JUMP_FW`]).
    pub fn scenes_slot_jump(self) -> bool {
        self.0.is_none_or(|v| v >= crate::tonex_scenes::SCENES_SLOT_JUMP_FW)
    }

    /// Has the 6 x 200 ms (9600-sample) Acoustic IR slot bank ([`AC200_IR_FW`]).
    pub fn ac200_ir(self) -> bool {
        self.0.is_none_or(|v| v >= AC200_IR_FW)
    }

    /// Keeps the tempo and counts taps itself; a tap mapping runs on the pedal
    /// ([`crate::tonex_tempo::TEMPO_FW`]).
    pub fn tempo(self) -> bool {
        self.0.is_none_or(|v| v >= crate::tonex_tempo::TEMPO_FW)
    }

    /// Can follow a 1/16 division: firmware that knows it, or firmware so old the app works the
    /// Time / Rate out itself ([`crate::tonex_tempo::SIXTEENTH_FW`], #36).
    pub fn tempo_sixteenth(self) -> bool {
        use crate::tonex_tempo::{SIXTEENTH_FW, TEMPO_FW};
        self.0.is_none_or(|v| v >= SIXTEENTH_FW || v < TEMPO_FW)
    }

    /// Empties a preset slot when asked ([`CLEAR_SLOT_FW`]).
    pub fn clears_slots(self) -> bool {
        self.0.is_none_or(|v| v >= CLEAR_SLOT_FW)
    }

    /// Has the hardware check (SysEx 0x0E): a release from [`HW_CHECK_FW`], or a test build from
    /// [`HW_CHECK_BOARD_BUILD`] (the pedal.1..7 builds report v1.3.74 without it).
    pub fn hw_check(self, board_build: u8) -> bool {
        self.0.is_some_and(|v| {
            if board_build > 0 { board_build >= HW_CHECK_BOARD_BUILD } else { v >= HW_CHECK_FW }
        })
    }

    /// Has the USB audio setting: 24-bit UAC2 or 16-bit UAC1 ([`USB_AUDIO_FW`]).
    pub fn usb_audio_modes(self) -> bool {
        self.0.is_none_or(|v| v >= USB_AUDIO_FW)
    }

    /// Sends the live spectrum of a block for the EQ graph ([`SPECTRUM_FW`]).
    pub fn spectrum(self) -> bool {
        self.0.is_some_and(|v| v >= SPECTRUM_FW)
    }

    /// Switches types itself and remembers each type's settings per preset ([`TYPE_FW`]).
    pub fn type_switch(self) -> bool {
        self.0.is_none_or(|v| v >= TYPE_FW)
    }

    /// Can lock its own knobs ([`PEDAL_LOCK_FW`]; before [`KNOB_LOCK_FW`] also ALT, and the
    /// footswitch at 86-127).
    pub fn pedal_lock(self) -> bool {
        self.0.is_none_or(|v| v >= PEDAL_LOCK_FW)
    }

    /// Locks only the knobs, toggles the lock on a 3 s ALT hold and runs a knob-lock mapping
    /// itself ([`KNOB_LOCK_FW`]).
    pub fn knob_lock(self) -> bool {
        self.0.is_none_or(|v| v >= KNOB_LOCK_FW)
    }

    /// Runs a mapping to a block's setting besides its four knobs itself ([`FX_EXTRA_MAP_FW`]).
    pub fn fx_extra_map(self) -> bool {
        self.0.is_none_or(|v| v >= FX_EXTRA_MAP_FW)
    }

    pub fn at_least(self, major: u8, minor: u8, patch: u8) -> bool {
        self.0.is_none_or(|v| v >= (major, minor, patch))
    }

    /// Optional compressor low-level hiss guard (`FX_TONE_FLAG_COMP_NO_HISS`, #72).
    pub fn comp_hiss_guard(self) -> bool {
        self.at_least(1, 3, 77)
    }

    /// Global knob pickup / soft takeover ([`CC_KNOB_PICKUP`], [`V146_FW`]).
    /// Requires confirmed firmware >= v1.4.6 (returns `false` when offline / unknown).
    pub fn knob_pickup(self) -> bool {
        matches!(self.0, Some(v) if v >= V146_FW)
    }

    /// Global pre-ADC hardware analog input pad ([`CC_INPUT_PAD`], [`V146_FW`]).
    /// Requires confirmed firmware >= v1.4.6 (returns `false` when offline / unknown).
    pub fn input_pad(self) -> bool {
        matches!(self.0, Some(v) if v >= V146_FW)
    }

    /// Exact beat-clock downbeat sync (`0x4F 04` Beat One, [`crate::tonex_tempo::BEAT_CLOCK_FW`]).
    /// Requires confirmed firmware >= v1.4.7 (returns `false` when offline / unknown).
    pub fn beat_clock(self) -> bool {
        matches!(self.0, Some(v) if v >= crate::tonex_tempo::BEAT_CLOCK_FW)
    }

    /// Separate Multi-Band EQ settings per EQ block (SysEx 0x3B trailing block byte, #92).
    pub fn eq_per_block(self) -> bool {
        self.at_least(1, 3, 77)
    }
}
const SYSEX_SET_PARAM: u8 = 0x26;
const SYSEX_SELECT_SLOT: u8 = 0x27;
const SYSEX_REPORT_PARAM: u8 = 0x5D;
const SYSEX_REPORT_SLOT: u8 = 0x5E;

/// Encodes `SET_ALL_EXT_FS` (`0x6B 0x0D 0x02`): atomically applies `ext_switches[0..2]`
/// to the live preset and every occupied slot in firmware `preset_store` without touching
/// per-preset FS A/B/C switches (`FW >= v1.4.45`).
pub fn set_all_ext_fs_msg(ext_switches: &[(u8, u8); 2]) -> Vec<u8> {
    vec![
        0xF0,
        0x7D,
        0x4E,
        0x32,
        SYSEX_V16_CMD,
        V16_SUB_PEDAL_FS,
        0x02,
        ext_switches[0].0 & 0x7F,
        ext_switches[0].1 & 0x7F,
        ext_switches[1].0 & 0x7F,
        ext_switches[1].1 & 0x7F,
        0xF7,
    ]
}

/// Sets pedal parameter `id`: SysEx SET_PARAM, or a CC on channel 1 for firmware before `SYSEX_PARAMS_FW`.
/// `CC_AB_SLOT_A` / `CC_AB_SLOT_B` with `value >= 128` wrap in `PROTO_CMD_SLOT_EXT` (`0x6A`).
fn set_param_msg(legacy_cc: bool, id: u8, value: u8) -> Vec<u8> {
    if legacy_cc {
        vec![0xB0, id & 0x7F, value & 0x7F]
    } else if matches!(id, CC_AB_SLOT_A | CC_AB_SLOT_B) && value >= 128 {
        let (lo, _hi) = proto::encode_slot_u14(value as usize);
        proto::wrap_slot_ext(value as usize, SYSEX_SET_PARAM, &[id & 0x7F, lo])
    } else {
        vec![0xF0, 0x7D, 0x4E, 0x32, SYSEX_SET_PARAM, id & 0x7F, value & 0x7F, 0xF7]
    }
}

/// Selects preset `slot`: SysEx SELECT_SLOT (1 byte for `slot < 128`, 2 bytes `<lo7> <hi7>` for
/// `slot >= 128`), or a Program Change for firmware before `SYSEX_PARAMS_FW`.
fn select_slot_msg(legacy_cc: bool, slot: u8) -> Vec<u8> {
    if legacy_cc {
        vec![0xC0, slot & 0x7F]
    } else if slot >= 128 {
        let (lo, hi) = proto::encode_slot_u14(slot as usize);
        vec![0xF0, 0x7D, 0x4E, 0x32, SYSEX_SELECT_SLOT, lo, hi, 0xF7]
    } else {
        vec![0xF0, 0x7D, 0x4E, 0x32, SYSEX_SELECT_SLOT, slot & 0x7F, 0xF7]
    }
}

/// Builds a slot-targeted SysEx command, wrapping in `PROTO_CMD_SLOT_EXT` (`0x6A`) when
/// `slot >= 128`.
fn slot_cmd_msg(slot: u8, inner_cmd: u8, rest_payload: &[u8]) -> Vec<u8> {
    let (lo, _hi) = proto::encode_slot_u14(slot as usize);
    let mut payload = Vec::with_capacity(1 + rest_payload.len());
    payload.push(lo);
    payload.extend_from_slice(rest_payload);
    if slot >= 128 {
        proto::wrap_slot_ext(slot as usize, inner_cmd, &payload)
    } else {
        let mut msg = Vec::with_capacity(6 + payload.len());
        msg.extend_from_slice(&[0xF0, 0x7D, 0x4E, 0x32, inner_cmd]);
        msg.extend_from_slice(&payload);
        msg.push(0xF7);
        msg
    }
}

/// Builds a `CLONE_SLOT` (`0x21`) message: 2-byte `<src> <dst>` for slots `< 128`, or 4-byte
/// `<src_lo7> <dst_lo7> <src_hi7> <dst_hi7>` when either slot is `>= 128`.
fn clone_slot_msg(src_slot: u8, dst_slot: u8) -> Vec<u8> {
    let (src_lo, src_hi) = proto::encode_slot_u14(src_slot as usize);
    let (dst_lo, dst_hi) = proto::encode_slot_u14(dst_slot as usize);
    if src_slot >= 128 || dst_slot >= 128 {
        vec![0xF0, 0x7D, 0x4E, 0x32, 0x21, src_lo, dst_lo, src_hi, dst_hi, 0xF7]
    } else {
        vec![0xF0, 0x7D, 0x4E, 0x32, 0x21, src_lo, dst_lo, 0xF7]
    }
}

#[inline]
pub(crate) fn slot_with_opt_hi(slot_lo: u8, opt_hi: Option<u8>) -> u8 {
    match opt_hi {
        Some(hi) if hi != 0xF7 => {
            proto::decode_slot_u14(slot_lo, hi).min(u8::MAX as usize) as u8
        }
        _ => slot_lo & 0x7F,
    }
}

/// Extended Cycle's lights for cycle step `step` (0-based) in indicator mode `led_mode`, as the
/// firmware draws them (`draw_normal_leds` in fw/pedal_ui.c, test fw/tests/test_ext_cycle_leds.c).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ExtLights {
    /// Lit lights: bit 0 Bass, 1 Mid, 2 Treble, 3 ALT.
    pub mask: u8,
    /// Which bank colour (`ext_bank_colors` index) the lit lights show.
    pub bank: usize,
    /// ALT shows the preset's own colour, not the bank colour (mode 4).
    pub alt_preset: bool,
}

pub fn ext_step_lights(step: usize, led_mode: u8) -> ExtLights {
    let (mask, bank, alt_preset) = match led_mode {
        1 => (1u8 << (step % 4), step / 4, false),
        2 => (if step % 5 < 4 { 1u8 << (step % 5) } else { 0x0F }, step / 5, false),
        3 if step < 15 => (((step + 1) as u8) & 0x0F, 0, false),
        3 => (0x0F, 1, false),
        4 => ((if step % 4 < 3 { 1u8 << (step % 4) } else { 0x07 }) | 0x08, step / 4, true),
        _ => (0, 0, false),
    };
    ExtLights { mask, bank: bank.min(3), alt_preset }
}

/// What knob `knob` on `layer` does when not reassigned, on firmware `fw` (`None`: not known yet,
/// the current firmware's).
pub fn knob_builtin_job(layer: usize, knob: usize, fw: Option<(u8, u8, u8)>) -> &'static str {
    if layer == 1 && knob == 1 && fw.is_some_and(|v| v < ALT_MID_COMP_FW) {
        return "Delay mix";
    }
    KNOB_BUILTIN_JOBS[layer][knob]
}

fn deserialize_knob_layers<'de, D>(deserializer: D) -> std::result::Result<[[Option<TonexKnobTarget>; 4]; 2], D::Error>
where
    D: serde::Deserializer<'de>,
{
    let raw: Vec<Vec<Option<TonexKnobTarget>>> = serde::Deserialize::deserialize(deserializer)?;
    let mut out = [[None; 4]; 2];
    for (l, row) in raw.into_iter().take(2).enumerate() {
        for (k, val) in row.into_iter().take(4).enumerate() {
            out[l][k] = val;
        }
    }
    Ok(out)
}

/// Extended virtual knob target block (`block = 14`, `pidx = 0..32`) for binding any
/// non-FX parameter (Input Trim, Headphone Boost, Split Blend/Xover/Levels/Pans, EQ Cuts,
/// Cab Mics, Multi-band EQ bands) to the physical pedal knobs (Firmware v1.3.27+).
pub const KNOB_BLK_EXT: u8 = 14;
pub const KNOB_EXT_COUNT: u8 = 36;
pub const KNOB_EXT_VOLUME: u8 = 0;
pub const KNOB_EXT_INPUT_TRIM: u8 = 1;
pub const KNOB_EXT_HP_BOOST: u8 = 2;
pub const KNOB_EXT_SPLIT_BLEND: u8 = 3;
pub const KNOB_EXT_SPLIT_XOVER: u8 = 4;
pub const KNOB_EXT_SPLIT_LVL_A: u8 = 5;
pub const KNOB_EXT_SPLIT_LVL_B: u8 = 6;
pub const KNOB_EXT_SPLIT_PAN_A: u8 = 7;
pub const KNOB_EXT_SPLIT_PAN_B: u8 = 8;
pub const KNOB_EXT_EQ_LOCUT: u8 = 9;
pub const KNOB_EXT_EQ_HICUT: u8 = 10;
pub const KNOB_EXT_CAB1_MIC1_POS: u8 = 11;
pub const KNOB_EXT_CAB1_MIC1_DIST: u8 = 12;
pub const KNOB_EXT_CAB1_MIC2_POS: u8 = 13;
pub const KNOB_EXT_CAB1_MIC2_DIST: u8 = 14;
pub const KNOB_EXT_CAB1_MIC_BLEND: u8 = 15;
pub const KNOB_EXT_CAB1_ROOM: u8 = 16;
pub const KNOB_EXT_CAB2_MIC1_POS: u8 = 17;
pub const KNOB_EXT_CAB2_MIC1_DIST: u8 = 18;
pub const KNOB_EXT_CAB2_MIC2_POS: u8 = 19;
pub const KNOB_EXT_CAB2_MIC2_DIST: u8 = 20;
pub const KNOB_EXT_CAB2_MIC_BLEND: u8 = 21;
pub const KNOB_EXT_CAB2_ROOM: u8 = 22;
pub const KNOB_EXT_SCENE: u8 = 33;
pub const KNOB_EXT_OUT_LEVEL_L: u8 = 34;
pub const KNOB_EXT_OUT_LEVEL_R: u8 = 35;

#[inline]
pub const fn knob_target_valid(block: u8, pidx: u8) -> bool {
    ((block as usize) < FX_NUM_BLOCKS && pidx < 4)
        || (block == KNOB_BLK_EXT && pidx < KNOB_EXT_COUNT)
}

pub fn knob_ext_label(pidx: u8) -> &'static str {
    match pidx {
        0 => "Output · Master Volume",
        1 => "Input · Input Trim",
        2 => "Output · Headphone Boost",
        3 => "Merge · A/B Blend",
        4 => "Split · Crossover Freq",
        5 => "Merge · Path A Level",
        6 => "Merge · Path B Level",
        7 => "Merge · Path A Pan",
        8 => "Merge · Path B Pan",
        9 => "EQ · Low Cut (HPF)",
        10 => "EQ · High Cut (LPF)",
        11 => "Cab 1 · Mic 1 Position",
        12 => "Cab 1 · Mic 1 Distance",
        13 => "Cab 1 · Mic 2 Position",
        14 => "Cab 1 · Mic 2 Distance",
        15 => "Cab 1 · Mic 1↔2 Blend",
        16 => "Cab 1 · Room Ambience",
        17 => "Cab 2 · Mic 1 Position",
        18 => "Cab 2 · Mic 1 Distance",
        19 => "Cab 2 · Mic 2 Position",
        20 => "Cab 2 · Mic 2 Distance",
        21 => "Cab 2 · Mic 1↔2 Blend",
        22 => "Cab 2 · Room Ambience",
        23 => "EQ · Band 1 Gain",
        24 => "EQ · Band 2 Gain",
        25 => "EQ · Band 3 Gain",
        26 => "EQ · Band 4 Gain",
        27 => "EQ · Band 5 Gain",
        28 => "EQ · Band 6 Gain",
        29 => "EQ · Band 7 Gain",
        30 => "EQ · Band 8 Gain",
        31 => "EQ · Band 9 Gain",
        32 => "EQ · Band 10 Gain",
        33 => "Preset · Scene (1-4)",
        34 => "Output · Left Level",
        35 => "Output · Right Level",
        _ => "Extended Param",
    }
}

/// A preset's knob assignments: per layer (Main, ALT) and knob (Bass, Mid, Treble, Main), the block
/// setting it controls, or `None` for its built-in job.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct TonexKnobMap {
    #[serde(deserialize_with = "deserialize_knob_layers")]
    pub layers: [[Option<TonexKnobTarget>; 4]; 2],
    /// Optional full-size TONEX Pedal EXT CONTROL expression pedal target (`0x6B 0x0B`, #183).
    /// `None` = built-in default (Output block Master Volume). Kept outside the 16-byte `0x3C` wire map.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ext_ctrl: Option<TonexKnobTarget>,
}

impl TonexKnobMap {
    /// Wire value of a knob left on its built-in job.
    const BUILTIN: u8 = 0x7F;

    /// Assigns `target` to `layer`/`knob`; a setting sits on one rotary knob at most, so it leaves any other.
    pub fn assign(&mut self, layer: usize, knob: usize, target: TonexKnobTarget) {
        for l in &mut self.layers {
            for k in l.iter_mut() {
                if *k == Some(target) {
                    *k = None;
                }
            }
        }
        self.layers[layer][knob] = Some(target);
    }

    /// Assigns `target` to EXT CONTROL (does not clear rotary knobs).
    pub fn assign_ext_ctrl(&mut self, target: TonexKnobTarget) {
        self.ext_ctrl = knob_target_valid(target.block, target.pidx).then_some(target);
    }

    /// Returns EXT CONTROL to its built-in default (Output block Master Volume).
    pub fn clear_ext_ctrl(&mut self) {
        self.ext_ctrl = None;
    }

    /// True if EXT CONTROL is explicitly assigned to `target`.
    pub fn is_ext_ctrl(&self, target: TonexKnobTarget) -> bool {
        self.ext_ctrl == Some(target)
    }

    /// Puts `layer`/`knob` back on its built-in job.
    pub fn clear(&mut self, layer: usize, knob: usize) {
        self.layers[layer][knob] = None;
    }

    /// The (layer, knob) controlling `target`, if any.
    pub fn knob_of(&self, target: TonexKnobTarget) -> Option<(usize, usize)> {
        (0..2).flat_map(|l| (0..4).map(move |k| (l, k))).find(|&(l, k)| self.layers[l][k] == Some(target))
    }

    /// Encodes all 8 knob jobs: bytes 0..12 = Bass/Mid/Treble x 2 layers (legacy prefix),
    /// bytes 12..16 = Main knob (Main layer), Main knob (ALT layer) (Firmware v1.3.10+).
    pub fn to_wire(&self) -> [u8; 16] {
        let mut w = [0u8; 16];
        for l in 0..2 {
            for k in 0..3 {
                let i = (l * 3 + k) * 2;
                match self.layers[l][k] {
                    Some(t) if knob_target_valid(t.block, t.pidx) => {
                        w[i] = t.block;
                        w[i + 1] = t.pidx;
                    }
                    _ => w[i] = Self::BUILTIN,
                }
            }
            let mi = 12 + l * 2;
            match self.layers[l][3] {
                Some(t) if knob_target_valid(t.block, t.pidx) => {
                    w[mi] = t.block;
                    w[mi + 1] = t.pidx;
                }
                _ => w[mi] = Self::BUILTIN,
            }
        }
        w
    }

    /// Decodes a 12-byte (Firmware v1.2.10..v1.3.9) or 16-byte (v1.3.10+) wire knob map.
    pub fn from_wire(w: &[u8]) -> Self {
        let mut m = Self::default();
        if w.len() < 12 {
            return m;
        }
        for l in 0..2 {
            for k in 0..3 {
                let i = (l * 3 + k) * 2;
                let (block, pidx) = (w[i] & 0x7F, w[i + 1] & 0x7F);
                if knob_target_valid(block, pidx) {
                    m.layers[l][k] = Some(TonexKnobTarget { block, pidx });
                }
            }
        }
        if w.len() >= 16 {
            for l in 0..2 {
                let mi = 12 + l * 2;
                let (block, pidx) = (w[mi] & 0x7F, w[mi + 1] & 0x7F);
                if knob_target_valid(block, pidx) {
                    m.layers[l][3] = Some(TonexKnobTarget { block, pidx });
                }
            }
        }
        m
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct TonexSplitCfg {
    pub enabled: bool,
    /// 0 = Y-Split (full range to both), 1 = Crossover (Lows -> Path A, Highs -> Path B)
    pub split_type: u8,
    /// 0..127 -> 80 Hz .. 4000 Hz crossover split point
    pub xover_cc: u8,
    /// 0..127 Path A output level (96 = 0 dB)
    pub level_a: u8,
    /// 0..127 Path B output level (96 = 0 dB)
    pub level_b: u8,
    /// 0..127 Path A stereo pan (0=L, 64=C, 127=R)
    pub pan_a: u8,
    /// 0..127 Path B stereo pan (0=L, 64=C, 127=R)
    pub pan_b: u8,
    /// bit 0 = invert_phase_b (180 deg)
    pub flags: u8,
    /// 0..127 A/B blend (0=100% A, 64=100% A + 100% B, 127=100% B)
    pub blend_cc: u8,
}

impl Default for TonexSplitCfg {
    fn default() -> Self {
        TonexSplitCfg {
            enabled: false,
            split_type: 0,
            xover_cc: 44,
            level_a: 96,
            level_b: 96,
            pan_a: 64,
            pan_b: 64,
            flags: 0,
            blend_cc: 64,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct TonexFxBlock {
    pub enabled: bool,
    #[serde(default)]
    pub model: u8,
    pub p: [u8; 4],
}

impl Default for TonexFxBlock {
    fn default() -> Self {
        TonexFxBlock { enabled: false, model: 0, p: [64, 64, 64, 64] }
    }
}

pub fn default_fx_blocks() -> [TonexFxBlock; FX_NUM_BLOCKS] {
    [
        TonexFxBlock { enabled: false, model: 0, p: [38, 32, 24, 0] },   // Gate (Classic)
        TonexFxBlock { enabled: false, model: 0, p: [56, 48, 20, 56] },  // Comp (Optical)
        TonexFxBlock { enabled: false, model: 0, p: [42, 68, 72, 0] },   // Drive (TS808)
        TonexFxBlock { enabled: true,  model: 0, p: [64, 64, 127, 0] },  // NAM 1 (Amp)
        TonexFxBlock { enabled: false, model: 0, p: [64, 64, 127, 0] },  // NAM 2 (Pedal / 2nd Amp)
        TonexFxBlock { enabled: true,  model: 0, p: [64, 64, 64, 64] },  // EQ (3-Band Amp Stack)
        TonexFxBlock { enabled: false, model: 0, p: [28, 52, 48, 24] },  // Mod 1 (Stereo Chorus)
        TonexFxBlock { enabled: false, model: 1, p: [46, 46, 36, 72] },  // Delay (Ping-Pong, ~371 ms)
        TonexFxBlock { enabled: false, model: 0, p: [62, 54, 34, 96] },  // Reverb (Hall)
        TonexFxBlock { enabled: false, model: 0, p: [72, 108, 92, 48] }, // Pitch (Octave Down)
        TonexFxBlock { enabled: false, model: 0, p: [68, 78, 64, 108] }, // Filter (Auto-Wah Up)
        TonexFxBlock { enabled: false, model: 0, p: [34, 72, 64, 56] },  // Mod 2 (4-Stage Phaser)
        TonexFxBlock { enabled: false, model: 1, p: [36, 98, 64, 0] },   // Cab IR 1 (4x12 V30)
        TonexFxBlock { enabled: false, model: 2, p: [36, 98, 64, 0] },   // Cab IR 2 (2x12 Greenback)
    ]
}

pub const FX_TONE_FLAG_KILL_DRY: u8 = 0x01;
pub const FX_TONE_FLAG_GATE_SC: u8 = 0x02;
pub const FX_TONE_EQ_LO_SLOPE_SH: u8 = 2;
pub const FX_TONE_EQ_HI_SLOPE_SH: u8 = 4;
/// Compressor hiss guard disabled (bit 6 clear = ON by default, FW v1.3.77+, #72).
pub const FX_TONE_FLAG_COMP_NO_HISS: u8 = 0x40;

/// Per-preset Delay/Reverb Low & High Cut + Delay Kill Dry + Gate Clean-Input Sidechain
/// + EQ Low/High Cut Slopes (FW v1.3.28+ / v1.3.32+).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct TonexFxToneCfg {
    pub dly_lo_cc: u8, // 0 = Off, 1..127 -> 20..1000 Hz
    pub dly_hi_cc: u8, // 127 = Off, 0..126 -> 800..16000 Hz
    pub rev_lo_cc: u8, // 0 = Off, 1..127 -> 20..1000 Hz
    pub rev_hi_cc: u8, // 127 = Off, 0..126 -> 800..16000 Hz
    pub flags: u8,     // bit 0 = dly_kill_dry, bit 1 = gate_sidechain, bits 2..3 = eq_lo_slope, bits 4..5 = eq_hi_slope, bit 6 = comp_no_hiss
    #[serde(default)]
    pub dly_duck_cc: u8, // 0 = Off, 1..127 -> 0..100% Delay wet ducking (FW v1.3.67+)
    #[serde(default)]
    pub frz_motion_cc: u8, // 0 = default (25 %), 1..127 -> 0..100% Audio Freeze Motion (FW v1.3.68+)
    /// Reverb extras (FW v1.3.71+): bits 0..1 the Shimmer Plate's interval
    /// (`openrig_fx::block::SHIMMER_INTERVALS`), bits 2..3 reserved. 0 = +1 octave.
    #[serde(default)]
    pub rev_ext: u8,
}

impl Default for TonexFxToneCfg {
    fn default() -> Self {
        Self {
            dly_lo_cc: 0,
            dly_hi_cc: 127,
            rev_lo_cc: 0,
            rev_hi_cc: 127,
            flags: 0,
            dly_duck_cc: 0,
            frz_motion_cc: 0,
            rev_ext: 0,
        }
    }
}

/// Audio Freeze Motion when the preset byte is 0 (presets made before FW v1.3.68).
pub const FRZ_MOTION_DEFAULT_PCT: u8 = 25;

impl TonexFxToneCfg {
    /// Audio Freeze Motion in percent: 0 = still, like a held chord; 100 = lush, chorus-like.
    pub fn frz_motion_pct(&self) -> u8 {
        match self.frz_motion_cc & 0x7F {
            0 => FRZ_MOTION_DEFAULT_PCT,
            cc => (((u32::from(cc) - 1) * 100 + 63) / 126) as u8,
        }
    }
    pub fn set_frz_motion_pct(&mut self, pct: u8) {
        let pct = u32::from(pct.min(100));
        self.frz_motion_cc = (1 + (pct * 126 + 50) / 100) as u8;
    }
    /// Whether both sound the same: Audio Freeze Motion counts by its percentage, where 0 is the default.
    pub fn same_sound(&self, other: &Self) -> bool {
        self.frz_motion_pct() == other.frz_motion_pct() && Self { frz_motion_cc: 0, ..*self } == Self { frz_motion_cc: 0, ..*other }
    }
    /// The Shimmer Plate's interval (0 +1 octave, 1 +5th, 2 +1 octave & +5th, 3 -1 octave).
    pub fn shimmer_interval(&self) -> u8 {
        self.rev_ext & 3
    }
    pub fn set_shimmer_interval(&mut self, i: u8) {
        self.rev_ext = (self.rev_ext & !3) | (i & 3);
    }
    pub fn dly_kill_dry(&self) -> bool {
        (self.flags & FX_TONE_FLAG_KILL_DRY) != 0
    }
    pub fn set_dly_kill_dry(&mut self, on: bool) {
        if on { self.flags |= FX_TONE_FLAG_KILL_DRY; } else { self.flags &= !FX_TONE_FLAG_KILL_DRY; }
    }
    pub fn gate_sidechain(&self) -> bool {
        (self.flags & FX_TONE_FLAG_GATE_SC) != 0
    }
    pub fn set_gate_sidechain(&mut self, on: bool) {
        if on { self.flags |= FX_TONE_FLAG_GATE_SC; } else { self.flags &= !FX_TONE_FLAG_GATE_SC; }
    }
    /// EQ Low Cut slope bits (`0=12 dB, 1=6 dB, 2=18 dB, 3=24 dB`).
    pub fn eq_lo_slope(&self) -> u8 {
        (self.flags >> FX_TONE_EQ_LO_SLOPE_SH) & 3
    }
    pub fn set_eq_lo_slope(&mut self, slope_bits: u8) {
        self.flags = (self.flags & !(3 << FX_TONE_EQ_LO_SLOPE_SH)) | ((slope_bits & 3) << FX_TONE_EQ_LO_SLOPE_SH);
    }
    /// EQ High Cut slope bits (`0=12 dB, 1=6 dB, 2=18 dB, 3=24 dB`).
    pub fn eq_hi_slope(&self) -> u8 {
        (self.flags >> FX_TONE_EQ_HI_SLOPE_SH) & 3
    }
    pub fn set_eq_hi_slope(&mut self, slope_bits: u8) {
        self.flags = (self.flags & !(3 << FX_TONE_EQ_HI_SLOPE_SH)) | ((slope_bits & 3) << FX_TONE_EQ_HI_SLOPE_SH);
    }
    /// Compressor low-level hiss guard (ON by default when `FX_TONE_FLAG_COMP_NO_HISS` is clear).
    pub fn comp_hiss_guard(&self) -> bool {
        (self.flags & FX_TONE_FLAG_COMP_NO_HISS) == 0
    }
    pub fn set_comp_hiss_guard(&mut self, on: bool) {
        if on {
            self.flags &= !FX_TONE_FLAG_COMP_NO_HISS;
        } else {
            self.flags |= FX_TONE_FLAG_COMP_NO_HISS;
        }
    }
}

/// 4-Tap Modulated delay: per-tap settings (Firmware v1.3.46+). Mirrors the firmware's
/// `mtap_cfg_t`: two units (one per delay the DSP can run), each tied to one FX block.
pub const MTAP_TAPS: usize = 4;
/// `block` of a unit nobody uses.
pub const MTAP_BLOCK_NONE: u8 = 0x7F;
/// Unit flag: tap times in milliseconds (Free) instead of shares of the block's Time (Sync).
pub const MTAP_FLAG_FREE: u8 = 0x01;
/// Unit flag (#90, FW v1.4.0+): level 127 = `MTAP_LEVEL_LOUD_MAX` (2.0) instead of `MTAP_LEVEL_MAX` (0.6).
pub const MTAP_FLAG_LOUD: u8 = 0x02;
/// Sync time value meaning "100 % of Time" (the 14-bit value runs to ~200 %).
pub const MTAP_SYNC_ONE: u16 = 8192;
/// Free time value 16383 = this many milliseconds.
pub const MTAP_FREE_MS_MAX: f32 = 2000.0;
/// Level 127 = this linear gain per side (legacy scale, without `MTAP_FLAG_LOUD`).
pub const MTAP_LEVEL_MAX: f32 = 0.6;
/// Level 127 = this linear gain per side (FW v1.4.0+ loud scale, with `MTAP_FLAG_LOUD`).
pub const MTAP_LEVEL_LOUD_MAX: f32 = 2.0;
/// The DSP's original fixed taps: share of Time, left gain, right gain.
pub const MTAP_ORIGINAL: [(f32, f32, f32); MTAP_TAPS] = [(0.25, 0.42, 0.16), (0.50, 0.16, 0.42), (0.75, 0.46, 0.14), (1.00, 0.14, 0.46)];

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct TonexMtapTap {
    /// 14-bit: Sync = share of Time (`MTAP_SYNC_ONE` = 100 %), Free = `0..16383` -> `0..2000 ms`.
    pub time: u16,
    /// Share of the block's Feedback this tap sends back (127 = all of it).
    pub fb: u8,
    /// 0 = left, 64 = centre, 127 = right.
    pub pan: u8,
    /// 0..127 -> 0 .. `MTAP_LEVEL_MAX`.
    pub lvl: u8,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct TonexMtapUnit {
    pub block: u8,
    pub flags: u8,
    pub taps: [TonexMtapTap; MTAP_TAPS],
}

impl Default for TonexMtapUnit {
    fn default() -> Self {
        Self { block: MTAP_BLOCK_NONE, flags: 0, taps: [TonexMtapTap { time: 0, fb: 0, pan: 64, lvl: 0 }; MTAP_TAPS] }
    }
}

impl TonexMtapUnit {
    /// The original fixed taps as editable settings (sounds the same as no settings).
    pub fn original(block: u8) -> Self {
        let mut u = Self { block, flags: 0, ..Self::default() };
        for (t, &(rat, l, r)) in u.taps.iter_mut().zip(MTAP_ORIGINAL.iter()) {
            let g = l + r;
            t.time = (rat * MTAP_SYNC_ONE as f32) as u16;
            t.fb = 127;
            t.pan = ((r / g) * 127.0 + 0.5) as u8;
            t.lvl = ((g / MTAP_LEVEL_MAX) * 127.0 + 0.5).min(127.0) as u8;
        }
        u
    }
    /// 1-click Dual Delay starter (2 active stereo taps at 75% L and 100% R; taps 3 & 4 off so the DSP skips them).
    pub fn dual_delay(block: u8) -> Self {
        Self {
            block,
            flags: 0,
            taps: [
                TonexMtapTap { time: (MTAP_SYNC_ONE as f32 * 0.75) as u16, fb: 127, pan: 12, lvl: 120 },
                TonexMtapTap { time: MTAP_SYNC_ONE, fb: 127, pan: 115, lvl: 120 },
                TonexMtapTap { time: 0, fb: 0, pan: 64, lvl: 0 },
                TonexMtapTap { time: 0, fb: 0, pan: 64, lvl: 0 },
            ],
        }
    }
    pub fn is_free(&self) -> bool {
        self.flags & MTAP_FLAG_FREE != 0
    }
    pub fn is_loud(&self) -> bool {
        self.flags & MTAP_FLAG_LOUD != 0
    }
    /// Maximum linear gain per side for `lvl = 127` under this unit's current scale flag.
    pub fn level_max(&self) -> f32 {
        if self.is_loud() { MTAP_LEVEL_LOUD_MAX } else { MTAP_LEVEL_MAX }
    }
    /// Migrates a legacy 4-Tap unit to `MTAP_FLAG_LOUD` (#90) without changing audible tap levels.
    /// Returns `true` if the flag was newly set and tap levels were rescaled by `0.6 / 2.0`.
    pub fn adopt_loud(&mut self) -> bool {
        if self.is_loud() {
            return false;
        }
        let scale = MTAP_LEVEL_MAX / MTAP_LEVEL_LOUD_MAX;
        self.flags |= MTAP_FLAG_LOUD;
        for t in &mut self.taps {
            t.lvl = ((t.lvl as f32) * scale).round().clamp(0.0, 127.0) as u8;
        }
        true
    }
    /// Switches Sync <-> Free, keeping every tap where it is now in time (`time_ms` = the block's Time).
    pub fn set_free(&mut self, free: bool, time_ms: f32) {
        if free == self.is_free() {
            return;
        }
        let ms: [f32; MTAP_TAPS] = std::array::from_fn(|i| self.tap_ms(i, time_ms));
        self.flags = if free { self.flags | MTAP_FLAG_FREE } else { self.flags & !MTAP_FLAG_FREE };
        for (i, m) in ms.into_iter().enumerate() {
            self.set_tap_ms(i, m, time_ms);
        }
    }
    /// Tap `i`'s delay in milliseconds, given the block's Time.
    pub fn tap_ms(&self, i: usize, time_ms: f32) -> f32 {
        let v = self.taps[i].time.min(16383) as f32;
        if self.is_free() { v * MTAP_FREE_MS_MAX / 16383.0 } else { v / MTAP_SYNC_ONE as f32 * time_ms }
    }
    /// Tap `i`'s time as a share of the block's Time (Sync; Free taps are converted).
    pub fn tap_share(&self, i: usize, time_ms: f32) -> f32 {
        if self.is_free() { self.tap_ms(i, time_ms) / time_ms.max(1.0) } else { self.taps[i].time.min(16383) as f32 / MTAP_SYNC_ONE as f32 }
    }
    pub fn set_tap_ms(&mut self, i: usize, ms: f32, time_ms: f32) {
        let v = if self.is_free() { ms / MTAP_FREE_MS_MAX * 16383.0 } else { ms / time_ms.max(1.0) * MTAP_SYNC_ONE as f32 };
        self.taps[i].time = v.round().clamp(0.0, 16383.0) as u16;
    }
    pub fn set_tap_share(&mut self, i: usize, share: f32, time_ms: f32) {
        if self.is_free() {
            self.set_tap_ms(i, share * time_ms, time_ms);
        } else {
            self.taps[i].time = (share * MTAP_SYNC_ONE as f32).round().clamp(0.0, 16383.0) as u16;
        }
    }
    /// 22 wire bytes: block, flags, 4 x (time hi7, time lo7, fb, pan, lvl).
    pub fn to_wire(&self) -> [u8; 22] {
        let mut w = [0u8; 22];
        w[0] = self.block & 0x7F;
        w[1] = self.flags & 0x7F;
        for (i, t) in self.taps.iter().enumerate() {
            let o = 2 + i * 5;
            let v = t.time.min(16383);
            w[o] = ((v >> 7) & 0x7F) as u8;
            w[o + 1] = (v & 0x7F) as u8;
            w[o + 2] = t.fb & 0x7F;
            w[o + 3] = t.pan & 0x7F;
            w[o + 4] = t.lvl & 0x7F;
        }
        w
    }
    pub fn from_wire(w: &[u8]) -> Option<Self> {
        if w.len() < 22 {
            return None;
        }
        let mut u = Self { block: w[0] & 0x7F, flags: w[1] & 0x7F, ..Self::default() };
        for (i, t) in u.taps.iter_mut().enumerate() {
            let o = 2 + i * 5;
            *t = TonexMtapTap {
                time: ((w[o] as u16 & 0x7F) << 7) | (w[o + 1] as u16 & 0x7F),
                fb: w[o + 2] & 0x7F,
                pan: w[o + 3] & 0x7F,
                lvl: w[o + 4] & 0x7F,
            };
        }
        Some(u)
    }
}

/// A preset's 4-Tap per-tap settings: up to two delay blocks with their own taps.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct TonexMtapCfg {
    pub units: [TonexMtapUnit; 2],
}

impl TonexMtapCfg {
    /// No block has its own taps: every 4-Tap plays the original ones.
    pub fn is_empty(&self) -> bool {
        self.units.iter().all(|u| u.block == MTAP_BLOCK_NONE)
    }
    pub fn for_block(&self, block: u8) -> Option<&TonexMtapUnit> {
        self.units.iter().find(|u| u.block == block)
    }
    /// Gives `block` these taps (`Some`) or the original ones back (`None`). A block takes the
    /// unit it already has, else a free one; with both in use by other blocks the second is
    /// reused (the DSP runs two delays at most).
    pub fn set_for_block(&mut self, block: u8, unit: Option<TonexMtapUnit>) {
        let at = self.units.iter().position(|u| u.block == block);
        match unit {
            None => {
                if let Some(i) = at {
                    self.units[i] = TonexMtapUnit::default();
                }
            }
            Some(mut u) => {
                u.block = block;
                let i = at.or_else(|| self.units.iter().position(|u| u.block == MTAP_BLOCK_NONE)).unwrap_or(1);
                self.units[i] = u;
            }
        }
    }
    /// Order-independent semantic equality: ignores which internal unit slot (0 vs 1) holds each block.
    pub fn semantically_eq(&self, other: &Self) -> bool {
        (0..FX_NUM_BLOCKS as u8).all(|b| self.for_block(b) == other.for_block(b))
    }
    /// `<1 = stored> 2 x 22 bytes`, as the firmware's FX state dump carries it.
    pub fn from_dump(w: &[u8]) -> Option<Self> {
        if w.len() < 45 {
            return None;
        }
        Some(Self { units: [TonexMtapUnit::from_wire(&w[1..23])?, TonexMtapUnit::from_wire(&w[23..45])?] })
    }
}

/// Dynamic EQ (`dyneq_cfg_t`, FW v1.3.61, #33; contributed by @ikaridubwarrior-prog, MIT).
pub const DYNEQ_BANDS: usize = 4;
pub const DYNEQ_BAND_ON: u8 = 0x01;
pub const DYNEQ_KNEE_SH: u8 = 1;
pub const DYNEQ_WIRE_LEN: usize = DYNEQ_BANDS * 8;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct TonexDynEqBand {
    /// 0..127 -> 20 Hz .. 20 kHz logarithmic.
    pub freq_cc: u8,
    /// 0..127 -> Q 0.40 .. 10.00 logarithmic.
    pub q_cc: u8,
    /// 0..127 -> -12 .. +12 dB (64 = 0.0 dB), static gain.
    pub gain_cc: u8,
    /// 0..127 -> -24 .. +24 dB (64 = 0.0 dB), dynamic range above threshold.
    pub range_cc: u8,
    /// 0..127 -> -60 .. 0 dBFS band detector threshold.
    pub thr_cc: u8,
    /// 0..127 -> 0.5 .. 100 ms logarithmic attack.
    pub att_cc: u8,
    /// 0..127 -> 10 .. 1000 ms logarithmic release.
    pub rel_cc: u8,
    /// Bit 0 = ON, bits 1..6 = knee raw (Knee dB = 1.0 + 0.5 * raw).
    pub flags: u8,
}

impl TonexDynEqBand {
    pub const fn new(freq_cc: u8, q_cc: u8, gain_cc: u8, range_cc: u8, thr_cc: u8, att_cc: u8, rel_cc: u8, flags: u8) -> Self {
        Self { freq_cc, q_cc, gain_cc, range_cc, thr_cc, att_cc, rel_cc, flags }
    }
    pub fn enabled(&self) -> bool {
        self.flags & DYNEQ_BAND_ON != 0
    }
    pub fn set_enabled(&mut self, on: bool) {
        if on {
            self.flags |= DYNEQ_BAND_ON;
        } else {
            self.flags &= !DYNEQ_BAND_ON;
        }
    }
    pub fn knee_raw(&self) -> u8 {
        (self.flags >> DYNEQ_KNEE_SH) & 0x3F
    }
    pub fn set_knee_raw(&mut self, raw: u8) {
        self.flags = (self.flags & DYNEQ_BAND_ON) | ((raw & 0x3F) << DYNEQ_KNEE_SH);
    }
    pub fn freq_hz(&self) -> f32 {
        (20.0 * 2.0f32.powf((self.freq_cc & 0x7F) as f32 * (9.965_784 / 127.0))).min(21_000.0)
    }
    pub fn q_val(&self) -> f32 {
        (0.4 * 2.0f32.powf((self.q_cc & 0x7F) as f32 * (4.643_856 / 127.0))).clamp(0.4, 10.0)
    }
    pub fn gain_db(&self) -> f32 {
        let v = self.gain_cc & 0x7F;
        if v == 64 { 0.0 } else if v < 64 { (v as i32 - 64) as f32 * (12.0 / 64.0) } else { (v as i32 - 64) as f32 * (12.0 / 63.0) }
    }
    pub fn range_db(&self) -> f32 {
        let v = self.range_cc & 0x7F;
        if v == 64 { 0.0 } else if v < 64 { (v as i32 - 64) as f32 * (24.0 / 64.0) } else { (v as i32 - 64) as f32 * (24.0 / 63.0) }
    }
    pub fn thr_db(&self) -> f32 {
        -60.0 + (self.thr_cc & 0x7F) as f32 * (60.0 / 127.0)
    }
    pub fn att_ms(&self) -> f32 {
        0.5 * 2.0f32.powf((self.att_cc & 0x7F) as f32 * (7.643_856 / 127.0))
    }
    pub fn rel_ms(&self) -> f32 {
        10.0 * 2.0f32.powf((self.rel_cc & 0x7F) as f32 * (6.643_856 / 127.0))
    }
    pub fn knee_db(&self) -> f32 {
        1.0 + 0.5 * self.knee_raw() as f32
    }
    pub fn to_wire(&self) -> [u8; 8] {
        [
            self.freq_cc & 0x7F,
            self.q_cc & 0x7F,
            self.gain_cc & 0x7F,
            self.range_cc & 0x7F,
            self.thr_cc & 0x7F,
            self.att_cc & 0x7F,
            self.rel_cc & 0x7F,
            self.flags & 0x7F,
        ]
    }
    pub fn from_wire(w: &[u8]) -> Option<Self> {
        if w.len() < 8 {
            return None;
        }
        Some(Self {
            freq_cc: w[0] & 0x7F,
            q_cc: w[1] & 0x7F,
            gain_cc: w[2] & 0x7F,
            range_cc: w[3] & 0x7F,
            thr_cc: w[4] & 0x7F,
            att_cc: w[5] & 0x7F,
            rel_cc: w[6] & 0x7F,
            flags: w[7] & 0x7F,
        })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct TonexDynEqCfg {
    pub bands: [TonexDynEqBand; DYNEQ_BANDS],
}

impl Default for TonexDynEqCfg {
    /// Matches firmware `dyneq_cfg_default` (`fw/dyneq.c`).
    fn default() -> Self {
        Self {
            bands: [
                TonexDynEqBand::new(31, 36, 64, 48, 97, 50, 61, 29), // ON  ~108 Hz Q1.0 -6 dB thr -14
                TonexDynEqBand::new(65, 91, 64, 53, 70, 60, 49, 20), // off ~690 Hz Q4.0 -4 dB thr -27
                TonexDynEqBand::new(98, 52, 64, 51, 78, 33, 44, 12), // off ~4.1 kHz Q1.5 -5 dB thr -23
                TonexDynEqBand::new(46, 43, 64, 53, 80, 55, 57, 28), // off ~245 Hz Q1.2 -4 dB thr -22
            ],
        }
    }
}

impl TonexDynEqCfg {
    pub fn is_default(&self) -> bool {
        *self == Self::default()
    }
    pub fn to_wire(&self) -> [u8; DYNEQ_WIRE_LEN] {
        let mut out = [0u8; DYNEQ_WIRE_LEN];
        for (i, b) in self.bands.iter().enumerate() {
            out[i * 8..i * 8 + 8].copy_from_slice(&b.to_wire());
        }
        out
    }
    pub fn from_wire(w: &[u8]) -> Option<Self> {
        if w.len() < DYNEQ_WIRE_LEN {
            return None;
        }
        Some(Self {
            bands: [
                TonexDynEqBand::from_wire(&w[0..8])?,
                TonexDynEqBand::from_wire(&w[8..16])?,
                TonexDynEqBand::from_wire(&w[16..24])?,
                TonexDynEqBand::from_wire(&w[24..32])?,
            ],
        })
    }
}

/// A preset's Dynamic EQ settings (#79, firmware v1.3.73): the preset's own (`preset`, what firmware
/// before v1.3.73 plays on every Dynamic EQ block) and each block's own (`blocks`, by `FX_*` index).
/// A block without its own plays the preset's. Serialized flat (`bands` + `blocks`), so presets saved
/// before keep loading and older apps read the preset's settings.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct TonexDynEqSet {
    #[serde(flatten)]
    pub preset: TonexDynEqCfg,
    #[serde(default, skip_serializing_if = "TonexDynEqSet::no_blocks")]
    pub blocks: [Option<TonexDynEqCfg>; FX_NUM_BLOCKS],
}

impl From<TonexDynEqCfg> for TonexDynEqSet {
    fn from(preset: TonexDynEqCfg) -> Self {
        Self { preset, blocks: [None; FX_NUM_BLOCKS] }
    }
}

/// Block `b` plays a Dynamic EQ (`FXCAT_EXT` sub-model 0 only).
pub fn fx_is_dyneq(fx: &[TonexFxBlock; FX_NUM_BLOCKS], b: usize) -> bool {
    b < FX_NUM_BLOCKS
        && fx_is_assignable(b)
        && fx_effective_block(b, fx[b].model) == FX_DYNEQ
        && fx_sub_model(b, fx[b].model) == FXEXT_DYNEQ
}

/// Block `b` plays a Multi-Band EQ (3-Band Parametric, 10-Band Graphic, 5 / 10-Band Parametric, or
/// 5-Band Mark Graphic).
pub fn fx_is_multiband_eq(fx: &[TonexFxBlock; FX_NUM_BLOCKS], b: usize) -> bool {
    b < FX_NUM_BLOCKS
        && fx_is_assignable(b)
        && fx_effective_block(b, fx[b].model) == FX_EQ
        && (4..=7).contains(&fx_sub_model(b, fx[b].model))
}

impl TonexDynEqSet {
    fn no_blocks(blocks: &[Option<TonexDynEqCfg>; FX_NUM_BLOCKS]) -> bool {
        blocks.iter().all(Option::is_none)
    }
    pub fn is_default(&self) -> bool {
        *self == Self::default()
    }
    /// What block `b` plays.
    pub fn for_block(&self, b: usize) -> TonexDynEqCfg {
        self.blocks.get(b).copied().flatten().unwrap_or(self.preset)
    }
    pub fn set_block(&mut self, b: usize, cfg: TonexDynEqCfg) {
        if let Some(slot) = self.blocks.get_mut(b) {
            *slot = Some(cfg);
        }
    }
    /// Every block plays `cfg` (an editor or firmware before v1.3.73).
    pub fn set_all(&mut self, cfg: TonexDynEqCfg) {
        *self = cfg.into();
    }
    /// The one setting firmware before v1.3.73 can play: its first Dynamic EQ block's, in chain order.
    pub fn shared(&self, order: &[u8; FX_NUM_BLOCKS], fx: &[TonexFxBlock; FX_NUM_BLOCKS]) -> TonexDynEqCfg {
        order
            .iter()
            .map(|&b| b as usize)
            .find(|&b| fx_is_dyneq(fx, b))
            .map_or(self.preset, |b| self.for_block(b))
    }
    /// Plays the same as `other`: every block that is a Dynamic EQ in either chain plays the same
    /// settings (what the other blocks keep only matters once they become one, and the pedal
    /// reports it then).
    pub fn same_sound(&self, other: &Self, fx_a: &[TonexFxBlock; FX_NUM_BLOCKS], fx_b: &[TonexFxBlock; FX_NUM_BLOCKS]) -> bool {
        (0..FX_NUM_BLOCKS)
            .filter(|&b| fx_is_dyneq(fx_a, b) || fx_is_dyneq(fx_b, b))
            .all(|b| self.for_block(b) == other.for_block(b))
    }
}

/// Starter presets from `fw/dyneq_presets.h` (`(name, [amount, level, thr], cfg)`).
pub const DYNEQ_STARTER_PRESETS: &[(&str, [u8; 3], TonexDynEqCfg)] = &[
    (
        "Palm-Mute Low Tighten",
        [127, 64, 64],
        TonexDynEqCfg {
            bands: [
                TonexDynEqBand::new(31, 36, 64, 48, 97, 50, 61, 29),
                TonexDynEqBand::new(44, 43, 64, 56, 93, 55, 57, 21),
                TonexDynEqBand::new(65, 91, 64, 53, 70, 60, 49, 20),
                TonexDynEqBand::new(98, 52, 64, 51, 78, 33, 44, 12),
            ],
        },
    ),
    (
        "Cab Fizz Tame",
        [127, 64, 64],
        TonexDynEqCfg {
            bands: [
                TonexDynEqBand::new(106, 36, 64, 48, 74, 26, 38, 13),
                TonexDynEqBand::new(97, 52, 64, 53, 80, 33, 44, 13),
                TonexDynEqBand::new(31, 36, 64, 48, 97, 50, 61, 28),
                TonexDynEqBand::new(65, 91, 64, 53, 70, 60, 49, 20),
            ],
        },
    ),
    (
        "Midrange Resonance",
        [127, 64, 64],
        TonexDynEqCfg {
            bands: [
                TonexDynEqBand::new(65, 91, 64, 53, 70, 60, 49, 21),
                TonexDynEqBand::new(77, 91, 64, 56, 68, 60, 49, 12),
                TonexDynEqBand::new(31, 36, 64, 48, 97, 50, 61, 28),
                TonexDynEqBand::new(98, 52, 64, 51, 78, 33, 44, 12),
            ],
        },
    ),
];

pub const CAB_FLAG_MIC1_MUTE: u8 = 0x01;
pub const CAB_FLAG_MIC2_MUTE: u8 = 0x02;
pub const CAB_FLAG_LO_SLOPE_SH: u8 = 2;
pub const CAB_FLAG_HI_SLOPE_SH: u8 = 4;
pub const CAB_FLAG_DUAL_IR_MIX: u8 = 0x40;

/// The ToneX One's reference levels at 0 dB Input Trim / unity Output (FW v1.3.58+ lab-calibrated).
pub const TONEX_INPUT_REF_DBU: f32 = 12.0;
pub const TONEX_OUTPUT_REF_DBU: f32 = 12.0;

/// A pedal's analog reference levels, what NAM Input / Output Cal measure a capture's
/// `input_level_dbu` / `output_level_dbu` against: the input level that reaches digital full scale
/// at 0 dB Input Trim, and the output level of digital full scale at unity.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct LevelRef {
    pub input_dbu: f32,
    pub output_dbu: f32,
    /// Measured on this pedal; `false` while it borrows the ToneX One's (shown in the app).
    pub measured: bool,
}

impl Board {
    /// This pedal's [`LevelRef`]. The full-size TONEX Pedal's (PCM1863 input, its own output
    /// stage) aren't measured yet: until then it uses the ToneX One's, so Input / Output Cal there
    /// are only as right as the two pedals are alike.
    pub const fn level_ref(self) -> LevelRef {
        match self {
            Board::ToneXOne => LevelRef { input_dbu: TONEX_INPUT_REF_DBU, output_dbu: TONEX_OUTPUT_REF_DBU, measured: true },
            _ => LevelRef { input_dbu: TONEX_INPUT_REF_DBU, output_dbu: TONEX_OUTPUT_REF_DBU, measured: false },
        }
    }
}
pub const NAM_NORM_TARGET_LUFS: f32 = -18.0;
pub const NAM_CAL_WIRE_LEN: usize = 9;
pub const NAM_CAL_DB10_MAX: i16 = 240;
pub const EQ_CUT_EXT_MAX: usize = 3;
pub const EQ_CUT_EXT_WIRE_LEN: usize = EQ_CUT_EXT_MAX * 4;

/// Per-block NAM metadata output level mode (FW v1.3.62+, separate from manual Block Level knob).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[repr(u8)]
pub enum TonexNamOutMode {
    #[default]
    Raw = 0,
    Normalized = 1,
    Calibrated = 2,
}

impl TonexNamOutMode {
    pub fn from_u8(v: u8) -> Self {
        match v & 3 {
            1 => Self::Normalized,
            2 => Self::Calibrated,
            _ => Self::Raw,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Raw => "Raw",
            Self::Normalized => "Normalized",
            Self::Calibrated => "Calibrated",
        }
    }

    pub fn short_label(self) -> &'static str {
        match self {
            Self::Raw => "Raw",
            Self::Normalized => "Norm",
            Self::Calibrated => "Cal",
        }
    }
}

/// Metadata calibration state for one NAM unit (NAM 1 or NAM 2).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct TonexNamCalUnit {
    #[serde(default)]
    pub in_cal_on: bool,
    #[serde(default)]
    pub out_mode: TonexNamOutMode,
    /// Applied input calibration delta in tenths of a dB (`-240..=240`, `0` when metadata missing).
    #[serde(default)]
    pub in_db10: i16,
    /// Applied output compensation delta in tenths of a dB (`-240..=240`, `0` when Raw or missing).
    #[serde(default)]
    pub out_db10: i16,
}

/// Per-preset metadata calibration for both NAM units (`0` = NAM 1, `1` = NAM 2; FW v1.3.62+).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct TonexNamCalCfg {
    pub units: [TonexNamCalUnit; 2],
}

impl TonexNamCalCfg {
    pub fn is_default(&self) -> bool {
        *self == Self::default()
    }

    pub fn to_wire(&self) -> [u8; NAM_CAL_WIRE_LEN] {
        let mut flags = 0u8;
        if self.units[0].in_cal_on {
            flags |= 0x01;
        }
        if self.units[1].in_cal_on {
            flags |= 0x02;
        }
        flags |= ((self.units[0].out_mode as u8) & 3) << 2;
        flags |= ((self.units[1].out_mode as u8) & 3) << 4;
        let vals = [
            self.units[0].in_db10,
            self.units[0].out_db10,
            self.units[1].in_db10,
            self.units[1].out_db10,
        ];
        let mut out = [0u8; NAM_CAL_WIRE_LEN];
        out[0] = flags & 0x3F;
        for (i, &v) in vals.iter().enumerate() {
            let clamped = v.clamp(-NAM_CAL_DB10_MAX, NAM_CAL_DB10_MAX);
            let u = (clamped as i32 + NAM_CAL_DB10_MAX as i32) as u16;
            out[1 + i * 2] = ((u >> 7) & 0x7F) as u8;
            out[1 + i * 2 + 1] = (u & 0x7F) as u8;
        }
        out
    }

    pub fn from_wire(w: &[u8]) -> Option<Self> {
        if w.len() < NAM_CAL_WIRE_LEN {
            return None;
        }
        let flags = w[0] & 0x3F;
        let mut vals = [0i16; 4];
        for i in 0..4 {
            let u = (((w[1 + i * 2] & 0x7F) as i32) << 7) | ((w[1 + i * 2 + 1] & 0x7F) as i32);
            vals[i] = (u - NAM_CAL_DB10_MAX as i32).clamp(-NAM_CAL_DB10_MAX as i32, NAM_CAL_DB10_MAX as i32) as i16;
        }
        Some(Self {
            units: [
                TonexNamCalUnit {
                    in_cal_on: (flags & 0x01) != 0,
                    out_mode: TonexNamOutMode::from_u8(flags >> 2),
                    in_db10: vals[0],
                    out_db10: vals[1],
                },
                TonexNamCalUnit {
                    in_cal_on: (flags & 0x02) != 0,
                    out_mode: TonexNamOutMode::from_u8(flags >> 4),
                    in_db10: vals[2],
                    out_db10: vals[3],
                },
            ],
        })
    }
}

/// Input calibration gain in tenths of a dB (`r.input_dbu - input_level_dbu`, clamped to `±24.0 dB`).
pub fn nam_in_cal_db10(r: LevelRef, input_level_dbu: f32) -> i16 {
    ((r.input_dbu - input_level_dbu) * 10.0)
        .round()
        .clamp(-NAM_CAL_DB10_MAX as f32, NAM_CAL_DB10_MAX as f32) as i16
}

/// Normalized output compensation in tenths of a dB (`-18.0 - loudness_db`, clamped to `±24.0 dB`).
pub fn nam_out_norm_db10(loudness_db: f32) -> i16 {
    ((NAM_NORM_TARGET_LUFS - loudness_db) * 10.0)
        .round()
        .clamp(-NAM_CAL_DB10_MAX as f32, NAM_CAL_DB10_MAX as f32) as i16
}

/// Calibrated output compensation in tenths of a dB (`output_level_dbu - r.output_dbu`, clamped to `±24.0 dB`).
pub fn nam_out_cal_db10(r: LevelRef, output_level_dbu: f32) -> i16 {
    ((output_level_dbu - r.output_dbu) * 10.0)
        .round()
        .clamp(-NAM_CAL_DB10_MAX as f32, NAM_CAL_DB10_MAX as f32) as i16
}

/// Independent HP/LP cut config for an additional EQ block beyond primary `FX_EQ` (FW v1.3.62+).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct TonexEqBlockCut {
    pub blk: u8,
    pub lo_cc: u8,
    pub hi_cc: u8,
    pub lo_slope: u8,
    pub hi_slope: u8,
}

impl TonexEqBlockCut {
    pub const fn empty() -> Self {
        Self { blk: 0x7F, lo_cc: 0, hi_cc: 127, lo_slope: 0, hi_slope: 0 }
    }

    pub const fn off(blk: u8) -> Self {
        Self { blk, lo_cc: 0, hi_cc: 127, lo_slope: 0, hi_slope: 0 }
    }

    pub const fn is_empty(&self) -> bool {
        self.blk as usize >= FX_NUM_BLOCKS || self.blk as usize == FX_EQ
    }

    pub const fn is_off(&self) -> bool {
        self.lo_cc == 0 && self.hi_cc >= 127 && self.lo_slope == 0 && self.hi_slope == 0
    }
}

/// Per-preset extra EQ block HP/LP cut table (up to 3 extra EQ blocks; FW v1.3.62+).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct TonexEqCutExt {
    pub entries: [TonexEqBlockCut; EQ_CUT_EXT_MAX],
}

impl Default for TonexEqCutExt {
    fn default() -> Self {
        Self { entries: [TonexEqBlockCut::empty(); EQ_CUT_EXT_MAX] }
    }
}

impl TonexEqCutExt {
    pub fn is_empty(&self) -> bool {
        self.entries.iter().all(|e| e.is_empty() || e.is_off())
    }

    pub fn from_wire(w: &[u8]) -> Self {
        let mut out = Self::default();
        let mut n = 0usize;
        for chunk in w.chunks_exact(4).take(EQ_CUT_EXT_MAX) {
            let blk = chunk[0] & 0x7F;
            if (blk as usize) < FX_NUM_BLOCKS && blk as usize != FX_EQ {
                let c = TonexEqBlockCut {
                    blk,
                    lo_cc: chunk[1] & 0x7F,
                    hi_cc: chunk[2] & 0x7F,
                    lo_slope: chunk[3] & 3,
                    hi_slope: (chunk[3] >> 2) & 3,
                };
                if !c.is_off() && n < EQ_CUT_EXT_MAX {
                    out.entries[n] = c;
                    n += 1;
                }
            }
        }
        out
    }

    pub fn get(&self, blk: u8) -> TonexEqBlockCut {
        self.entries
            .iter()
            .copied()
            .find(|e| !e.is_empty() && e.blk == blk)
            .unwrap_or_else(|| TonexEqBlockCut::off(blk))
    }

    /// Order-independent semantic equality across all blocks (matches `unsaved_changes()`).
    pub fn semantically_eq(&self, other: &Self) -> bool {
        (0..FX_NUM_BLOCKS as u8).all(|b| self.get(b) == other.get(b))
    }

    pub fn set(&mut self, cut: TonexEqBlockCut) {
        let mut idx = None;
        let mut free = None;
        for (i, e) in self.entries.iter().enumerate() {
            if !e.is_empty() && e.blk == cut.blk {
                idx = Some(i);
                break;
            }
            if (e.is_empty() || e.is_off()) && free.is_none() {
                free = Some(i);
            }
        }
        if cut.is_empty() || cut.is_off() {
            if let Some(i) = idx {
                // Shift remaining entries left so array representation stays canonical with `from_wire`.
                for j in i..EQ_CUT_EXT_MAX - 1 {
                    self.entries[j] = self.entries[j + 1];
                }
                self.entries[EQ_CUT_EXT_MAX - 1] = TonexEqBlockCut::empty();
            }
        } else {
            let slot = idx.or(free).unwrap_or(EQ_CUT_EXT_MAX - 1);
            self.entries[slot] = cut;
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct TonexCabMicCfg {
    pub mic1_type: u8,   // 0..7 (SM57, R-121, MD421, U87, e906, C414, SM7B, M160)
    pub mic1_pos: u8,    // 0..127 (Cap -> Edge -> Cone)
    pub mic1_angle: u8,  // 0=0 deg, 1=45 deg, 2=90 deg
    pub mic1_dist: u8,   // 0..127 (Close -> Room)
    pub mic2_type: u8,   // 0=Off, 1..8 (SM57..M160)
    pub mic2_pos: u8,    // 0..127
    pub mic2_angle: u8,  // 0=0 deg, 1=45 deg, 2=90 deg
    pub mic2_dist: u8,   // 0..127
    pub mic_blend: u8,   // 0..127 (0=100% Mic1, 64=50/50, 127=100% Mic2)
    pub mic2_phase: u8,  // 0=Normal, 1=180 deg Invert
    pub room_mix: u8,    // 0..127 Studio Room Early Reflections
    /// Bit 0 = mute Mic 1/IR 1, Bit 1 = mute Mic 2/IR 2, Bits 2..3 = Low Cut slope,
    /// Bits 4..5 = High Cut slope, Bit 6 = Dual 1024-sample Custom IR Mix on Cab 1.
    #[serde(default)]
    pub flags: u8,
}

impl TonexCabMicCfg {
    pub fn lo_slope(&self) -> u8 {
        (self.flags >> CAB_FLAG_LO_SLOPE_SH) & 3
    }
    pub fn set_lo_slope(&mut self, slope_bits: u8) {
        self.flags = (self.flags & !(3 << CAB_FLAG_LO_SLOPE_SH)) | ((slope_bits & 3) << CAB_FLAG_LO_SLOPE_SH);
    }
    pub fn hi_slope(&self) -> u8 {
        (self.flags >> CAB_FLAG_HI_SLOPE_SH) & 3
    }
    pub fn set_hi_slope(&mut self, slope_bits: u8) {
        self.flags = (self.flags & !(3 << CAB_FLAG_HI_SLOPE_SH)) | ((slope_bits & 3) << CAB_FLAG_HI_SLOPE_SH);
    }
    pub fn dual_ir_mix(&self) -> bool {
        (self.flags & CAB_FLAG_DUAL_IR_MIX) != 0
    }
    pub fn set_dual_ir_mix(&mut self, on: bool) {
        if on { self.flags |= CAB_FLAG_DUAL_IR_MIX; } else { self.flags &= !CAB_FLAG_DUAL_IR_MIX; }
    }
    pub fn default_for(unit: usize) -> Self {
        if unit == 0 {
            TonexCabMicCfg {
                mic1_type: 0,  // Shure SM57
                mic1_pos: 32,  // Cap Edge
                mic1_angle: 0, // Straight 0 deg
                mic1_dist: 8,  // Close
                mic2_type: 2,  // Royer R-121 (index 1 + 1)
                mic2_pos: 72,  // Cone
                mic2_angle: 1, // Angled 45 deg
                mic2_dist: 24, // ~2"
                mic_blend: 44, // 65% SM57 / 35% R-121
                mic2_phase: 0,
                room_mix: 18,
                flags: 0,
            }
        } else {
            TonexCabMicCfg {
                mic1_type: 2,  // Sennheiser MD421
                mic1_pos: 44,
                mic1_angle: 0,
                mic1_dist: 12,
                mic2_type: 0,  // Off
                mic2_pos: 64,
                mic2_angle: 1,
                mic2_dist: 32,
                mic_blend: 48,
                mic2_phase: 0,
                room_mix: 18,
                flags: 0,
            }
        }
    }
}

impl Default for TonexCabMicCfg {
    fn default() -> Self {
        Self::default_for(0)
    }
}

pub fn default_cab_mics() -> [TonexCabMicCfg; 2] {
    [TonexCabMicCfg::default_for(0), TonexCabMicCfg::default_for(1)]
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TonexFxState {
    pub slot: u8,
    pub nam1_ready: bool,
    pub nam2_ready: bool,
    pub cab1_ir_ready: bool,
    pub cab2_ir_ready: bool,
    /// Cab 1 custom IR mode byte: 0 = 1024-sample, 1 = 2048-sample long IR, 2..=7 = 200 ms Acoustic IR slot 0..=5.
    pub cab1_ir_mode: u8,
    pub order: [u8; FX_NUM_BLOCKS],
    pub lanes: [u8; FX_NUM_BLOCKS],
    pub split: TonexSplitCfg,
    pub cab_mics: [TonexCabMicCfg; 2],
    pub eq_ext: Option<[u8; 32]>,
    /// Per-block Multi-Band EQ configs beyond the preset default `eq_ext` (Firmware v1.3.77+, #92).
    pub eq_ext_blocks: [Option<[u8; 32]>; FX_NUM_BLOCKS],
    /// Knob assignments (Firmware v1.2.10+; bytes 12..16 Main knob on v1.3.10+; `None` from older firmware).
    pub knobs: Option<[u8; 16]>,
    /// EQ block Low Cut / High Cut (Firmware v1.2.11+; `None` from older firmware).
    pub eq_cuts: Option<[u8; 2]>,
    /// Delay/Reverb cuts + Kill Dry + Gate Clean-Input Sidechain (Firmware v1.3.28+; `None` from older).
    pub fx_tone: Option<TonexFxToneCfg>,
    /// 4-Tap per-tap settings (Firmware v1.3.46+; `None` from older firmware).
    pub mtap: Option<TonexMtapCfg>,
    /// Tempo sync and the pedal's BPM (Firmware v1.3.52+).
    pub tempo: Option<crate::tonex_tempo::TonexTempoState>,
    /// Dynamic EQ 4-band config (Firmware v1.3.61+, #33).
    /// The preset's Dynamic EQ settings; each Dynamic EQ block's own from firmware v1.3.73.
    pub dyneq: Option<TonexDynEqSet>,
    /// Per-block NAM metadata calibration & 3-mode output (Firmware v1.3.62+).
    pub nam_cal: Option<TonexNamCalCfg>,
    /// Extra per-EQ-slot HP/LP cuts beyond primary `FX_EQ` (Firmware v1.3.62+).
    pub eq_cut_ext: Option<TonexEqCutExt>,
    pub blocks: [TonexFxBlock; FX_NUM_BLOCKS],
}

/// Pedal parameter ids. They are the CC numbers firmware before v1.3.46 took on channel 1 (its
/// built-in chart); from v1.3.46 they travel in SysEx 0x26 SET_PARAM / 0x5D reports instead, and a
/// controller reaches them only through a mapping (`Target::TonexParam`, pedal action 7).
pub const CC_GAIN: u8 = 14;
pub const CC_BASS: u8 = 15;
pub const CC_MID: u8 = 16;
pub const CC_TREBLE: u8 = 17;
pub const CC_VOLUME: u8 = 18;
pub const CC_BYPASS: u8 = 19;
pub const CC_ROUTE: u8 = 20;
pub const CC_COLOR: u8 = 21;
pub const CC_USB_REAMP: u8 = 22;
pub const CC_VOL_FOLLOW: u8 = 23;
pub const CC_HP_BOOST: u8 = 24;
pub const CC_INPUT_TRIM: u8 = 25;
pub const CC_STOMP_MODE: u8 = 26;
pub const CC_AB_SLOT_A: u8 = 27;
pub const CC_AB_SLOT_B: u8 = 28;
pub const CC_TRAILS: u8 = 29;
pub const CC_TUNER: u8 = 30;
pub const CC_TUNER_HOLD: u8 = 31;
pub const CC_TUNER_MUTE: u8 = 32;
pub const CC_FREEZE: u8 = 33;
pub const CC_STOMP_HOLD_ACT: u8 = 34;
pub const CC_PB_FOCUS: u8 = 35;
pub const CC_KILL_DRY: u8 = 36;
/// Every pedal parameter id: the old built-in CC chart, CC 14..=36.
pub const PARAM_IDS: std::ops::RangeInclusive<u8> = CC_GAIN..=CC_KILL_DRY;
/// Pedal Lock, a knob lock since Firmware v1.3.74: 0-42 off, 43-127 the 4 knobs do nothing (ALT and
/// the footswitch work). The pedal keeps it (saved, survives a power cycle) and is the one source of
/// truth: the app shows and sets it but never sends a stored value back. On the pedal, holding ALT
/// 3 s turns it on or off. Firmware v1.3.70-v1.3.73 also locked ALT at 43-85 and the footswitch at
/// 86-127, so the app sends 64 for on: the knob level on every firmware.
/// Not in the classic chart ([`PARAM_IDS`]): that chart is CC 14..=36.
pub const CC_PEDAL_LOCK: u8 = 44;
/// Global knob soft takeover (pickup mode, Firmware v1.4.6+): 0-63 jump immediately, 64-127 pickup
/// (a knob must cross its target parameter value before it begins adjusting). Persisted globally on
/// the pedal (pedal is source of truth; not in [`PARAM_IDS`]).
pub const CC_KNOB_PICKUP: u8 = 45;
/// Global pre-ADC hardware codec analog input pad (Firmware v1.4.6+): 0-63 off (0 dB), 64-127 on
/// (`-12 dB` on TONEX Pedal PCM1863, `-6 dB` on ToneX One AK4619VN). Persisted globally on the pedal
/// (pedal is source of truth; not in [`PARAM_IDS`]).
pub const CC_INPUT_PAD: u8 = 46;
/// First firmware with [`CC_KNOB_PICKUP`] and [`CC_INPUT_PAD`].
pub const V146_FW: (u8, u8, u8) = (1, 4, 6);
/// Per-block Delay Kill Dry override stored in `fx_ext_p[b][0]` (Firmware v1.4.8+, #90).
pub const DLY_KILL_DRY_INHERIT: u8 = 0;
pub const DLY_KILL_DRY_OFF: u8 = 1;
pub const DLY_KILL_DRY_ON: u8 = 2;
/// First firmware with per-block Delay Kill Dry (#90) and Spring Reverb Drip (#76).
pub const V148_FW: (u8, u8, u8) = (1, 4, 8);
/// The Harmonizer's second voice in `fx_ext_p[b]`: `[0]` its interval (0 = off, 1..=8 as
/// [`HARMONY_INTERVALS`]), `[1]` Balance (0 / 64 = both full), `[2]` Spread.
pub const PITCH_HARMONIZER: u8 = 6;
pub const HARMONY_INTERVALS: [&str; 8] = ["-6th", "-5th", "-4th", "-3rd", "+3rd", "+4th", "+5th", "+6th"];
/// First firmware with the Harmonizer's second voice.
pub const HARMONY2_FW: (u8, u8, u8) = (1, 4, 45);
/// First firmware with Stereo Expanders (Mod 1 subs 5..7) and Attack Doubler (Extended FX sub 7).
pub const STEREO_EXPANDERS_FW: (u8, u8, u8) = (1, 4, 18);
/// First firmware with [`CC_PEDAL_LOCK`].
pub const PEDAL_LOCK_FW: (u8, u8, u8) = (1, 3, 70);
/// First firmware whose codec diagnostic ends with its board check ([`TonexEvent::BoardCheck`]).
pub const BOARD_CHECK_FW: (u8, u8, u8) = (1, 3, 74);
/// First firmware where it locks only the knobs, holding ALT 3 s toggles it, and a mapping on the
/// pedal can flip it ([`PEDAL_ACT_KNOB_LOCK`]).
pub const KNOB_LOCK_FW: (u8, u8, u8) = (1, 3, 74);
/// Reverb type 7 Shimmer Plate and its interval (the reverb extras byte of `0x3F` / the dump).
/// Older firmware plays type 7 as Hall.
pub const SHIMMER_PLATE_FW: (u8, u8, u8) = (1, 3, 71);

/// Delay type Twin Echo ([`FX_MODEL_TWIN_ECHO`]). Older firmware plays that number as a Gate.
pub const TWIN_ECHO_FW: (u8, u8, u8) = (1, 4, 16);

/// Filter sub-model 5 Ring Modulator ([`FXFLT_RINGMOD`]). Older firmware plays it as Auto-Wah.
pub const RING_MOD_FW: (u8, u8, u8) = (1, 4, 22);

/// Gate sub-model 4 Soft Gate ([`FXGATE_SOFT`]). Older firmware plays it as Classic Gate.
pub const SOFT_GATE_FW: (u8, u8, u8) = (1, 4, 34);

/// Is the pedal's knob lock ([`CC_PEDAL_LOCK`]) on?
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord)]
pub enum PedalLock {
    #[default]
    Off,
    /// The 4 knobs do nothing.
    Knobs,
}

impl PedalLock {
    pub fn from_value(v: u8) -> Self {
        if v < 43 { Self::Off } else { Self::Knobs }
    }

    /// The value the pedal reports for it, and the one the app sends.
    pub fn value(self) -> u8 {
        match self {
            Self::Off => 0,
            Self::Knobs => 64,
        }
    }

    pub fn is_on(self) -> bool {
        self == Self::Knobs
    }

    /// The other state.
    pub fn flipped(self) -> Self {
        if self.is_on() { Self::Off } else { Self::Knobs }
    }
}

/// What pedal parameter `id` sets, and how its value 0..127 reads, as the release notes and the
/// "Restore the classic CC chart" list say it. `None` outside [`PARAM_IDS`] and global v1.3.70+/v1.4.6+ params.
pub fn param_name(id: u8) -> Option<(&'static str, &'static str)> {
    Some(match id {
        CC_GAIN => ("Gain", "0-127"),
        CC_BASS => ("Bass", "0-127"),
        CC_MID => ("Mid", "0-127"),
        CC_TREBLE => ("Treble", "0-127"),
        CC_VOLUME => ("Volume", "0-127"),
        CC_BYPASS => ("Bypass", "64-127 bypassed, 0-63 playing"),
        CC_ROUTE => ("Output", "0-31 stereo wet, 32-95 wet left / dry right"),
        CC_COLOR => ("Preset colour", "0-7"),
        CC_USB_REAMP => ("USB reamp", "64-127 on"),
        CC_VOL_FOLLOW => ("Volume follows the knob", "64-127 on"),
        CC_HP_BOOST => ("Headphone boost", "0-127"),
        CC_INPUT_TRIM => ("Input trim", "0-127"),
        CC_STOMP_MODE => ("Footswitch mode", "0-29 A/B, 30-59 Stomp, 60-87 Extended Cycle, 88-113 Looper, 114-127 Pedalboard"),
        CC_AB_SLOT_A => ("A/B preset A", "0-15 = preset 1-16"),
        CC_AB_SLOT_B => ("A/B preset B", "0-15 = preset 1-16"),
        CC_TRAILS => ("Trails", "64-127 on"),
        CC_TUNER => ("Tuner", "64-127 on"),
        CC_TUNER_HOLD => ("3-second hold", "64-127 on"),
        CC_TUNER_MUTE => ("Mute while tuning", "64-127 on"),
        CC_FREEZE => ("Audio Freeze trigger", "64-127 pressed"),
        CC_STOMP_HOLD_ACT => ("3-second hold does", "0-63 tuner, 64-127 bypass"),
        CC_PB_FOCUS => ("Pedalboard focus", "block 0-13"),
        CC_KILL_DRY => ("Delay Kill Dry", "64-127 on"),
        CC_PEDAL_LOCK => ("Knob lock", "0-42 off, 43-127 the 4 knobs do nothing"),
        CC_KNOB_PICKUP => ("Knob pickup", "0-63 jump, 64-127 soft takeover"),
        CC_INPUT_PAD => ("Input pad", "0-63 off, 64-127 analog pad on"),
        crate::tonex_out::PARAM_OUT_LR_SPLIT => ("Output L/R Split", "0-63 linked, 64-127 separate L/R levels"),
        crate::tonex_out::PARAM_OUT_LEVEL_L => ("Output Level L", "0 mute, 1-95 -36..0 dB, 96 0.0 dB, 97-127 0..+6 dB"),
        crate::tonex_out::PARAM_OUT_LEVEL_R => ("Output Level R", "0 mute, 1-95 -36..0 dB, 96 0.0 dB, 97-127 0..+6 dB"),
        _ => return None,
    })
}

pub type Waker = Arc<dyn Fn() + Send + Sync>;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct TonexTelemetry {
    pub fw_major: u8,
    pub fw_minor: u8,
    pub fw_patch: u8,
    pub num_slots: u8,
    pub active_slot: u8,
    pub cpu_pct: u8,
    pub valid_mask: u16,
    pub gain: u8,
    pub bass: u8,
    pub mid: u8,
    pub treble: u8,
    pub volume: u8,
    pub bypass: bool,
    pub route_mode: u8,
    pub color_idx: u8,
    /// Firmware v1.2.13+: started from flash (it is the installed firmware) or loaded into RAM.
    pub booted_from_flash: Option<bool>,
    /// The pedal it runs on (PING byte 23; absent before `exp/tonex-pedal` = ToneX One).
    #[serde(default)]
    pub board: Board,
    /// The board's own test build (PING byte 24): 0 = a regular release; 1 on a TONEX Pedal running
    /// v1.3.74 is "v1.3.74-pedal.1".
    #[serde(default)]
    pub board_build: u8,
    /// Which version of the board the firmware found (PING byte 25; see [`Board::variant_label`]).
    #[serde(default)]
    pub board_variant: u8,
    /// The chip's unique ID (PING bytes 26..41, one hex digit each; `{:016X}` is the text in the
    /// USB serial): tells two pedals of the same model apart. `None` from firmware before it.
    #[serde(default)]
    pub chip_uid: Option<u64>,
    /// Die temperature in degrees C (PING byte 42). `None` before v1.3.80 or for sentinel `127`.
    #[serde(default)]
    pub temp_c: Option<u8>,
}

impl TonexTelemetry {
    /// Number of preset slots supported by the connected pedal (`150` on firmware `>= v1.4.0`,
    /// otherwise `16`).
    pub fn slot_count(&self) -> usize {
        if (self.fw_major, self.fw_minor, self.fw_patch) >= proto::SLOTS_150_FW {
            MAX_NUM_SLOTS
        } else if self.num_slots > 0 {
            (self.num_slots as usize).clamp(LEGACY_NUM_SLOTS, MAX_NUM_SLOTS)
        } else {
            LEGACY_NUM_SLOTS
        }
    }

    /// Returns true if `slot` is known to be populated from the legacy 16-bit telemetry mask.
    /// For slots `>= 16` on v1.4.0+ pedals, use paged preset state (`PRESETS_PAGE` `0x69`).
    pub fn slot_is_valid(&self, slot: usize) -> bool {
        slot < LEGACY_NUM_SLOTS && (self.valid_mask & (1u16 << slot)) != 0
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TonexFlashInfo {
    pub ok: bool,
    pub rom_version: u32,
    pub flash_size: u32,
    pub page_size: u16,
    pub jedec_mfg: u8,
    pub jedec_type: u8,
    pub jedec_cap: u8,
    pub openrig_installed: bool,
}

impl TonexFlashInfo {
    pub fn mfg_name(&self) -> &'static str {
        match self.jedec_mfg {
            0xEF => "Winbond",
            0xC2 => "Macronix",
            0xC8 => "GigaDevice",
            0x9D => "ISSI",
            0x20 => "Micron",
            0x01 => "Infineon/Spansion",
            0x1F => "Adesto/Renesas",
            0xBF => "Microchip/SST",
            _ => "Serial NOR",
        }
    }

    pub fn jedec_hex(&self) -> String {
        format!("{:02X}{:02X}{:02X}", self.jedec_mfg, self.jedec_type, self.jedec_cap)
    }

    pub fn summary(&self) -> String {
        let mb = self.flash_size as f64 / (1024.0 * 1024.0);
        if self.jedec_mfg == 0 || self.jedec_mfg == 0xFF {
            format!("QSPI Flash · {mb:.0} MB")
        } else {
            format!("{} ({}) · {mb:.0} MB", self.mfg_name(), self.jedec_hex())
        }
    }
}

/// Metadata for one asset stored in a hardware slot (`0x1E` `SLOT_ASSET_INFO`, FW v1.3.60+).
#[derive(Debug, Clone, PartialEq)]
pub struct SlotAssetMeta {
    pub present: bool,
    pub long_ir: bool,
    pub ac200_slot: Option<u8>,
    pub len: u16,
    pub scale: f32,
    pub name: String,
}

impl Default for SlotAssetMeta {
    fn default() -> Self {
        Self { present: false, long_ir: false, ac200_slot: None, len: 0, scale: 0.0, name: String::new() }
    }
}

/// One verified 512-byte chunk of the Step 2 backup (`0x2F`, FW v1.3.70+, #31).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FlashVChunk {
    /// 0 ok, 1 read error, 3 the sector reads too inconsistently (a bad read mode, not weak cells)
    pub status: u8,
    pub offset: u32,
    pub len: u16,
    /// CRC-32 of the chunk's bytes (also when they came as one repeated byte)
    pub crc32: u32,
    pub data: Vec<u8>,
    /// Bits the pedal's reads disagreed on: (byte in the 4 KB sector, bit 0..7 or 0xFF for the
    /// whole sector, reads of 17 that gave 1). `data` holds the value most reads gave.
    pub weak: Vec<(u16, u8, u8)>,
}

impl FlashVChunk {
    /// `raw`: off32 len16 crc32 kind val nweak {idx16 bit ones} x nweak [data when kind 0].
    pub fn parse(status: u8, raw: &[u8]) -> Option<Self> {
        if raw.len() < 13 {
            return None;
        }
        let offset = u32::from_le_bytes([raw[0], raw[1], raw[2], raw[3]]);
        let len = u16::from_le_bytes([raw[4], raw[5]]);
        let crc32 = u32::from_le_bytes([raw[6], raw[7], raw[8], raw[9]]);
        let (kind, val, nweak) = (raw[10], raw[11], raw[12] as usize);
        if status != 0 {
            return Some(Self { status, offset, len, crc32, data: Vec::new(), weak: Vec::new() });
        }
        let body = raw.get(13..)?;
        let weak_bytes = body.get(..nweak * 4)?;
        let weak = weak_bytes.chunks_exact(4).map(|w| (u16::from_le_bytes([w[0], w[1]]), w[2], w[3])).collect();
        let data = match kind {
            1 => vec![val; len as usize],
            _ => body.get(nweak * 4..nweak * 4 + len as usize)?.to_vec(),
        };
        Some(Self { status, offset, len, crc32, data, weak })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FlashProbeDiag {
    pub sr: [u8; 3],
    pub diff_off: u32,
    pub w1: u32,
    pub w2: u32,
}

// ── Firmware v1.6 (`0x6B` host -> pedal, `0x53` pedal -> host) ───────────────

pub const SYSEX_V16_CMD: u8 = 0x6B;
pub const SYSEX_V16_REP: u8 = 0x53;

pub const V16_SUB_PRESET_FLAGS: u8 = 0x01;
pub const V16_SUB_FX_OUT_VOL: u8 = 0x02;
pub const V16_SUB_FX_EXT_P: u8 = 0x03;
pub const V16_SUB_LOOPER_POS: u8 = 0x04;
pub const V16_SUB_FS_MODE_CFG: u8 = 0x05;
pub const V16_SUB_FS_HOLD_CFG: u8 = 0x06;
pub const V16_SUB_BULK_EXTRAS: u8 = 0x07;
pub const V16_SUB_ENV_TRIG: u8 = 0x08;
pub const V16_SUB_FS_OPTS: u8 = 0x09;
pub const V16_SUB_AUDIO_MODE: u8 = 0x0A;
pub const V16_SUB_EXT_CTRL: u8 = 0x0B;
pub const V16_SUB_AC200_IR: u8 = 0x0C;
pub const V16_SUB_PEDAL_FS: u8 = 0x0D;
pub const V16_SUB_MIDI_MAP: u8 = 0x0F;

pub const PEDAL_FS_COUNT: usize = 3;
pub const PEDAL_FS_WIRE_LEN: usize = PEDAL_FS_COUNT * 2;
pub const EXT_FS_COUNT: usize = 2;
pub const EXT_FS_WIRE_LEN: usize = EXT_FS_COUNT * 2;
pub const PEDAL_FS_WIRE_V2: usize = PEDAL_FS_WIRE_LEN + EXT_FS_WIRE_LEN;
/// First firmware with EXT CONTROL Single/Dual external footswitch mode & per-preset Ext FS 1/2.
pub const EXT_FS_FW: (u8, u8, u8) = (1, 4, 41);
pub const PEDAL_FS_NONE: u8 = 0;
pub const PEDAL_FS_TOGGLE_BLOCK: u8 = 1;
pub const PEDAL_FS_BYPASS: u8 = 2;
pub const PEDAL_FS_TUNER: u8 = 3;
pub const PEDAL_FS_TRAILS: u8 = 4;
pub const PEDAL_FS_TAP_TEMPO: u8 = 5;
pub const PEDAL_FS_FREEZE: u8 = 6;
pub const PEDAL_FS_SPLIT: u8 = 7;
pub const PEDAL_FS_KILL_DRY: u8 = 8;
pub const PEDAL_FS_OUT_PHASE: u8 = 9;
pub const PEDAL_FS_PREV_PRESET: u8 = 10;
pub const PEDAL_FS_NEXT_PRESET: u8 = 11;
pub const PEDAL_FS_SAVE: u8 = 12;
pub const PEDAL_FS_SCENE: u8 = 13;
pub const PEDAL_FS_NEXT_SCENE: u8 = 14;
pub const PEDAL_FS_PREV_SCENE: u8 = 15;
pub const PEDAL_FS_TOGGLE_STOMP_MODE: u8 = 16;
pub const PEDAL_FS_ACT_MAX: u8 = 16;
/// First firmware with TONEX Pedal `Toggle Preset / Stomp Mode` footswitch action (#200).
pub const PEDAL_FS_TOGGLE_STOMP_FW: (u8, u8, u8) = (1, 4, 45);

/// One footswitch assignment for full-size TONEX Pedal Stomp Mode (FS A / B / C).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct TonexPedalFsSlot {
    pub act: u8,
    #[serde(default)]
    pub arg: u8,
}

impl TonexPedalFsSlot {
    pub const fn toggle_block(blk: u8) -> Self {
        Self { act: PEDAL_FS_TOGGLE_BLOCK, arg: blk }
    }
    pub const fn select_scene(scene: u8) -> Self {
        Self { act: PEDAL_FS_SCENE, arg: scene }
    }
    pub const fn simple(act: u8) -> Self {
        Self { act, arg: 0 }
    }
    pub fn sanitized(self) -> Self {
        let act = self.act & 0x7F;
        let arg = self.arg & 0x7F;
        if act > PEDAL_FS_ACT_MAX {
            Self { act: PEDAL_FS_NONE, arg: 0 }
        } else if act == PEDAL_FS_TOGGLE_BLOCK {
            if (arg as usize) >= FX_NUM_BLOCKS {
                Self { act: PEDAL_FS_NONE, arg: 0 }
            } else {
                Self { act, arg }
            }
        } else if act == PEDAL_FS_SCENE {
            if (arg as usize) >= crate::tonex_scenes::SCENE_MAX_COUNT {
                Self { act: PEDAL_FS_NONE, arg: 0 }
            } else {
                Self { act, arg }
            }
        } else {
            Self { act, arg: 0 }
        }
    }
}

/// Per-preset TONEX Pedal Stomp Mode assignments for FS A / B / C (`0x6B 0x0D`, FW v1.4.39+)
/// and EXT CONTROL external footswitches Ext FS 1 (Tip) / Ext FS 2 (Ring) (FW v1.4.41+).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct TonexPedalFsCfg {
    pub switches: [TonexPedalFsSlot; PEDAL_FS_COUNT],
    #[serde(default)]
    pub ext_switches: [TonexPedalFsSlot; EXT_FS_COUNT],
}

impl Default for TonexPedalFsCfg {
    fn default() -> Self {
        Self {
            switches: [
                TonexPedalFsSlot::toggle_block(FX_DRIVE as u8),
                TonexPedalFsSlot::toggle_block(FX_DELAY as u8),
                TonexPedalFsSlot::toggle_block(FX_REVERB as u8),
            ],
            ext_switches: [
                TonexPedalFsSlot::simple(PEDAL_FS_NONE),
                TonexPedalFsSlot::simple(PEDAL_FS_NONE),
            ],
        }
    }
}

impl TonexPedalFsCfg {
    pub fn sanitized(self) -> Self {
        Self {
            switches: [
                self.switches[0].sanitized(),
                self.switches[1].sanitized(),
                self.switches[2].sanitized(),
            ],
            ext_switches: [
                self.ext_switches[0].sanitized(),
                self.ext_switches[1].sanitized(),
            ],
        }
    }
    pub fn to_wire(&self) -> [u8; PEDAL_FS_WIRE_LEN] {
        let s = self.sanitized();
        [
            s.switches[0].act & 0x7F,
            s.switches[0].arg & 0x7F,
            s.switches[1].act & 0x7F,
            s.switches[1].arg & 0x7F,
            s.switches[2].act & 0x7F,
            s.switches[2].arg & 0x7F,
        ]
    }
    pub fn to_wire_v2(&self) -> [u8; PEDAL_FS_WIRE_V2] {
        let s = self.sanitized();
        [
            s.switches[0].act & 0x7F,
            s.switches[0].arg & 0x7F,
            s.switches[1].act & 0x7F,
            s.switches[1].arg & 0x7F,
            s.switches[2].act & 0x7F,
            s.switches[2].arg & 0x7F,
            s.ext_switches[0].act & 0x7F,
            s.ext_switches[0].arg & 0x7F,
            s.ext_switches[1].act & 0x7F,
            s.ext_switches[1].arg & 0x7F,
        ]
    }
    pub fn from_wire(bytes: &[u8]) -> Self {
        if bytes.len() < PEDAL_FS_WIRE_LEN {
            return Self::default();
        }
        let ext_switches = if bytes.len() >= PEDAL_FS_WIRE_V2 {
            [
                TonexPedalFsSlot { act: bytes[6], arg: bytes[7] },
                TonexPedalFsSlot { act: bytes[8], arg: bytes[9] },
            ]
        } else {
            [
                TonexPedalFsSlot::simple(PEDAL_FS_NONE),
                TonexPedalFsSlot::simple(PEDAL_FS_NONE),
            ]
        };
        Self {
            switches: [
                TonexPedalFsSlot { act: bytes[0], arg: bytes[1] },
                TonexPedalFsSlot { act: bytes[2], arg: bytes[3] },
                TonexPedalFsSlot { act: bytes[4], arg: bytes[5] },
            ],
            ext_switches,
        }
        .sanitized()
    }
}

/// First firmware with 6 x 200 ms (9600-sample) Acoustic IR slots (`0x6B 0x0C`).
pub const AC200_IR_FW: (u8, u8, u8) = (1, 4, 37);
/// Number of persistent 200 ms Acoustic IR slots on the pedal.
pub const CAB_AC200_SLOTS: usize = 6;
/// Length of a 200 ms Acoustic IR at 48 kHz (9,600 samples).
pub const CAB_IR_AC200_SAMPLES: usize = 9600;

pub const FS_TRIG_RELEASE: u8 = 0;
pub const FS_TRIG_PRESS_CHORD: u8 = 1;
pub const FS_TRIG_PRESS_INSTANT: u8 = 2;

pub const FS_ACTIVE_BYPASS: u8 = 0;
pub const FS_ACTIVE_NO_BYPASS: u8 = 1;
pub const FS_ACTIVE_RELOAD: u8 = 2;

pub const FS_CYCLE_CUSTOM: u8 = 0;
pub const FS_CYCLE_CURRENT_BANK: u8 = 1;
pub const FS_CYCLE_BANK_MIN: u8 = 2;
pub const FS_CYCLE_BANK_MAX: u8 = 15;

/// Per-preset Envelope / Level Trigger wire constants (`fw/env_trig.h`, FW v1.4.4+).
pub const ENV_TRIG_WIRE_LEN: usize = 11;
pub const ENV_FLAG_ENABLED: u8 = 0x01;
pub const ENV_FLAG_INVERT: u8 = 0x02;
pub const ENV_FLAG_LATCH: u8 = 0x04;
pub const ENV_FLAG_SRC_POST: u8 = 0x08;
pub const ENV_TGT_BLOCK_ENABLE: u8 = 0;
pub const ENV_TGT_BLOCK_PARAM: u8 = 1;
pub const ENV_TGT_SPLIT_BLEND: u8 = 2;

/// Per-preset Envelope / Level Trigger configuration (`env_trig_cfg_t`, 11 bytes on wire).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct TonexEnvTrigCfg {
    pub flags: u8,
    pub target_kind: u8,
    pub target_blk: u8,
    pub target_param: u8,
    pub thresh_cc: u8,
    pub sens_cc: u8,
    pub attack_cc: u8,
    pub release_cc: u8,
    pub min_cc: u8,
    pub max_cc: u8,
    pub rsv: u8,
}

impl TonexEnvTrigCfg {
    pub fn enabled(&self) -> bool {
        (self.flags & ENV_FLAG_ENABLED) != 0
    }
    pub fn invert(&self) -> bool {
        (self.flags & ENV_FLAG_INVERT) != 0
    }
    pub fn latch(&self) -> bool {
        (self.flags & ENV_FLAG_LATCH) != 0
    }
    pub fn src_post(&self) -> bool {
        (self.flags & ENV_FLAG_SRC_POST) != 0
    }
    pub fn set_flag(&mut self, bit: u8, on: bool) {
        if on {
            self.flags |= bit & 0x0F;
        } else {
            self.flags &= !(bit & 0x0F);
        }
    }
    pub fn sanitize(&mut self) {
        self.flags &= 0x0F;
        self.target_kind = if self.target_kind <= ENV_TGT_SPLIT_BLEND {
            self.target_kind
        } else {
            0
        };
        self.target_blk = if (self.target_blk as usize) < FX_NUM_BLOCKS {
            self.target_blk
        } else {
            0
        };
        self.target_param &= 0x03;
        self.thresh_cc &= 0x7F;
        self.sens_cc &= 0x7F;
        self.attack_cc &= 0x7F;
        self.release_cc &= 0x7F;
        self.min_cc &= 0x7F;
        self.max_cc &= 0x7F;
        self.rsv = 0;
    }
    pub fn to_wire(&self) -> [u8; ENV_TRIG_WIRE_LEN] {
        let mut c = *self;
        c.sanitize();
        [
            c.flags,
            c.target_kind,
            c.target_blk,
            c.target_param,
            c.thresh_cc,
            c.sens_cc,
            c.attack_cc,
            c.release_cc,
            c.min_cc,
            c.max_cc,
            0,
        ]
    }
    pub fn from_wire(b: &[u8]) -> Option<Self> {
        if b.len() < ENV_TRIG_WIRE_LEN {
            return None;
        }
        let mut c = Self {
            flags: b[0],
            target_kind: b[1],
            target_blk: b[2],
            target_param: b[3],
            thresh_cc: b[4],
            sens_cc: b[5],
            attack_cc: b[6],
            release_cc: b[7],
            min_cc: b[8],
            max_cc: b[9],
            rsv: b[10],
        };
        c.sanitize();
        Some(c)
    }
    pub fn with_musical_defaults(target_blk: u8) -> Self {
        let mut c = Self {
            flags: ENV_FLAG_ENABLED,
            target_kind: ENV_TGT_BLOCK_ENABLE,
            target_blk,
            target_param: 0,
            thresh_cc: 64,
            sens_cc: 38,
            attack_cc: 20,
            release_cc: 55,
            min_cc: 0,
            max_cc: 127,
            rsv: 0,
        };
        c.sanitize();
        c
    }
    pub fn is_uninitialized(&self) -> bool {
        *self == Self::default()
    }
}

/// Delay/Reverb audio log mix taper (#95).
pub const PRESET_V2_FLAG_LOG_MIX: u16 = 0x0001;
/// Drive/Drive2 unity output scale (#84).
pub const PRESET_V2_FLAG_UNITY_DRIVE: u16 = 0x0002;
/// 4-Tap delay loud output range (#90).
pub const PRESET_V2_FLAG_MTAP_LOUD: u16 = 0x0004;
/// Per-preset OUTPUT block 180 deg phase invert (FW v1.4.37).
pub const PRESET_V2_FLAG_PHASE_INV: u16 = 0x0008;
/// Default preset v2 flags for newly created presets.
pub const PRESET_V2_FLAGS_NEW_DEFAULT: u16 = PRESET_V2_FLAG_LOG_MIX | PRESET_V2_FLAG_UNITY_DRIVE;

/// Neutral `fx_out_vol` byte representing `0 dB` (`0` and `64` both decode to `0.0 dB` unity).
pub const FX_OUT_VOL_UNITY: u8 = 0;

pub const LOOPER_POS_POST: u8 = 0;
pub const LOOPER_POS_PRE: u8 = 1;

/// Footswitch hold actions (`fs_hold_cfg.action`).
pub const FS_HOLD_TUNER: u8 = 0;
pub const FS_HOLD_BYPASS: u8 = 1;
pub const FS_HOLD_CLEAR_LOOPER: u8 = 2;
pub const FS_HOLD_FREEZE: u8 = 3;
pub const FS_HOLD_TAP_TEMPO: u8 = 4;
pub const FS_HOLD_TOGGLE_BLOCK: u8 = 5;
pub const FS_HOLD_STUTTER: u8 = 6;
pub const FS_HOLD_OFF: u8 = 7;

pub fn fx_out_vol_to_db(v: u8) -> f32 {
    let v = v.min(127);
    if v == 0 || v == 64 {
        0.0
    } else if v < 64 {
        (v as f32 - 64.0) * (18.0 / 63.0)
    } else {
        (v as f32 - 64.0) * (12.0 / 63.0)
    }
}

pub fn fx_out_vol_from_db(db: f32) -> u8 {
    let db = db.clamp(-18.0, 12.0);
    if db == 0.0 {
        0
    } else if db < 0.0 {
        (64.0 + db * (63.0 / 18.0)).round().clamp(1.0, 64.0) as u8
    } else {
        (64.0 + db * (63.0 / 12.0)).round().clamp(64.0, 127.0) as u8
    }
}

fn default_fx_out_vol() -> [u8; FX_NUM_BLOCKS] {
    [FX_OUT_VOL_UNITY; FX_NUM_BLOCKS]
}

fn default_fx_ext_p() -> [[u8; 4]; FX_NUM_BLOCKS] {
    [[0u8; 4]; FX_NUM_BLOCKS]
}

/// Per-preset v1.6 extras stored in `preset_v2_body_t` and synced via `0x6B`/`0x53`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct TonexV16PresetExtras {
    #[serde(default)]
    pub flags: u16,
    #[serde(default)]
    pub looper_pos: u8,
    #[serde(default = "default_fx_out_vol")]
    pub fx_out_vol: [u8; FX_NUM_BLOCKS],
    #[serde(default = "default_fx_ext_p")]
    pub fx_ext_p: [[u8; 4]; FX_NUM_BLOCKS],
    #[serde(default)]
    pub env_trig: TonexEnvTrigCfg,
    #[serde(default)]
    pub pedal_fs: TonexPedalFsCfg,
}

impl Default for TonexV16PresetExtras {
    fn default() -> Self {
        Self {
            flags: 0,
            looper_pos: LOOPER_POS_POST,
            fx_out_vol: default_fx_out_vol(),
            fx_ext_p: default_fx_ext_p(),
            env_trig: TonexEnvTrigCfg::default(),
            pedal_fs: TonexPedalFsCfg::default(),
        }
    }
}

impl TonexV16PresetExtras {
    /// Defaults for a newly created preset (`LOG_MIX | UNITY_DRIVE`, `0 dB` block output levels).
    pub fn new_preset_default() -> Self {
        Self {
            flags: PRESET_V2_FLAGS_NEW_DEFAULT,
            ..Self::default()
        }
    }
    pub fn is_default(&self) -> bool {
        self.flags == 0
            && self.looper_pos == LOOPER_POS_POST
            && self.fx_out_vol.iter().all(|&v| v == 0 || v == 64)
            && self.fx_ext_p == default_fx_ext_p()
            && self.env_trig == TonexEnvTrigCfg::default()
            && self.pedal_fs.sanitized() == TonexPedalFsCfg::default()
    }
    pub fn log_mix(&self) -> bool {
        self.flags & PRESET_V2_FLAG_LOG_MIX != 0
    }
    pub fn set_log_mix(&mut self, on: bool) {
        if on { self.flags |= PRESET_V2_FLAG_LOG_MIX; } else { self.flags &= !PRESET_V2_FLAG_LOG_MIX; }
    }
    pub fn unity_drive(&self) -> bool {
        self.flags & PRESET_V2_FLAG_UNITY_DRIVE != 0
    }
    pub fn set_unity_drive(&mut self, on: bool) {
        if on { self.flags |= PRESET_V2_FLAG_UNITY_DRIVE; } else { self.flags &= !PRESET_V2_FLAG_UNITY_DRIVE; }
    }
    pub fn mtap_loud(&self) -> bool {
        self.flags & PRESET_V2_FLAG_MTAP_LOUD != 0
    }
    pub fn set_mtap_loud(&mut self, on: bool) {
        if on { self.flags |= PRESET_V2_FLAG_MTAP_LOUD; } else { self.flags &= !PRESET_V2_FLAG_MTAP_LOUD; }
    }
    pub fn out_phase_inv(&self) -> bool {
        self.flags & PRESET_V2_FLAG_PHASE_INV != 0
    }
    pub fn set_out_phase_inv(&mut self, on: bool) {
        if on { self.flags |= PRESET_V2_FLAG_PHASE_INV; } else { self.flags &= !PRESET_V2_FLAG_PHASE_INV; }
    }
}

/// Global footswitch mode rotation config (`0x6B 0x05` / `0x53 0x05`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct TonexFsModeCfg {
    pub mask: u8,
    pub order: [u8; 5],
}

impl Default for TonexFsModeCfg {
    fn default() -> Self {
        Self { mask: 0x1F, order: [0, 1, 2, 3, 4] }
    }
}

/// Global footswitch hold action config (`0x6B 0x06` / `0x53 0x06`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct TonexFsHoldCfg {
    pub action: u8,
    pub arg0: u8,
}

pub const EXT_JACK_EXP_PEDAL: u8 = 0;
pub const EXT_JACK_SW1_NO: u8 = 1;
pub const EXT_JACK_SW1_NC: u8 = 2;
pub const EXT_JACK_SW1_LATCH: u8 = 3;
pub const EXT_JACK_SW2_NO: u8 = 4;
pub const EXT_JACK_SW2_NC: u8 = 5;
pub const EXT_JACK_SW2_LATCH: u8 = 6;
pub const EXT_JACK_MODE_MAX: u8 = 6;

/// Global footswitch ergonomics options (`0x6B 0x09` / `0x53 0x09`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct TonexFsOptsCfg {
    pub trigger_mode: u8,
    pub active_action: u8,
    pub ext_cycle_bank: u8,
    /// Full-size TONEX Pedal `EXT CONTROL` jack hardware mode (`EXT_JACK_*`, FW v1.4.41+).
    #[serde(default)]
    pub ext_ctrl_mode: u8,
}

impl TonexFsOptsCfg {
    pub fn sanitized(self) -> Self {
        Self {
            trigger_mode: if self.trigger_mode <= FS_TRIG_PRESS_INSTANT { self.trigger_mode } else { FS_TRIG_RELEASE },
            active_action: if self.active_action <= FS_ACTIVE_RELOAD { self.active_action } else { FS_ACTIVE_BYPASS },
            ext_cycle_bank: match self.ext_cycle_bank {
                FS_CYCLE_CURRENT_BANK | FS_CYCLE_BANK_MAX => FS_CYCLE_CURRENT_BANK,
                FS_CYCLE_BANK_MIN..=14 => self.ext_cycle_bank,
                _ => FS_CYCLE_CUSTOM,
            },
            ext_ctrl_mode: if self.ext_ctrl_mode <= EXT_JACK_MODE_MAX { self.ext_ctrl_mode } else { EXT_JACK_EXP_PEDAL },
        }
    }

    /// Number of active external footswitches on the `EXT CONTROL` jack (0 = Expression Pedal, 1 = Single, 2 = Dual).
    pub fn ext_switch_count(self) -> usize {
        match self.sanitized().ext_ctrl_mode {
            EXT_JACK_EXP_PEDAL => 0,
            EXT_JACK_SW1_NO..=EXT_JACK_SW1_LATCH => 1,
            _ => 2,
        }
    }

    /// Slot limit inside the active 15-slot bank (`None` = Custom List, `Some(2..=15)` = First N / All 15).
    pub fn bank_cycle_limit(self) -> Option<usize> {
        match self.sanitized().ext_cycle_bank {
            FS_CYCLE_CUSTOM => None,
            FS_CYCLE_CURRENT_BANK => Some(FS_CYCLE_BANK_MAX as usize),
            n => Some(n as usize),
        }
    }
}

/// Global runtime DSP audio mode (`0x6B 0x0A` / `0x53 0x0A`): trades latency for extra CPU
/// headroom on heavy dual-NAM + reverb chains without reflashing.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum DspAudioMode {
    /// 12-sample DSP blocks, 192 kHz codec oversampling (`OSR=4`), lowest latency.
    #[default]
    LowLatency = 0,
    /// 48-sample DSP blocks, 48 kHz codec (`OSR=1`), ~15% extra CPU headroom (~2-3 ms extra latency).
    HighHeadroom = 1,
}

impl DspAudioMode {
    pub fn from_wire(b: u8) -> Option<Self> {
        match b & 0x7F {
            0 => Some(Self::LowLatency),
            1 => Some(Self::HighHeadroom),
            _ => None,
        }
    }

    pub const fn wire(self) -> u8 {
        self as u8
    }

    pub const fn mask_bit(self) -> u8 {
        1u8 << (self as u8)
    }
}

/// The pedal's answer to [`TonexMidi::get_v16_audio_mode`] / [`TonexMidi::set_v16_audio_mode`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DspAudioModeReport {
    pub mode: DspAudioMode,
    pub block_size: u8,
    pub codec_osr: u8,
    pub tx_target_frames: u16,
    /// Bitmask of modes compiled into this firmware (`bit 0` = Low Latency, `bit 1` = High Headroom).
    pub supported_mask: u8,
    /// Flash persist status from SET (`0` saved, `1` unchanged, `2` RAM boot, `3` failed), or `None` on GET / unsaved.
    pub saved: Option<u8>,
}

impl DspAudioModeReport {
    pub const fn supports(self, mode: DspAudioMode) -> bool {
        (self.supported_mask & mode.mask_bit()) != 0
    }

    pub const fn can_switch(self) -> bool {
        (self.supported_mask & 0x03) == 0x03
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum TonexEvent {
    Telemetry(TonexTelemetry),
    /// The firmware's board check ([`TonexMidi::request_board_check`], Firmware v1.3.74+): its own
    /// audio chip answered, so it runs on the pedal it was built for. `false` = the wrong pedal for
    /// this build: it stays silent and never writes flash.
    BoardCheck { confirmed: bool },
    FxState(TonexFxState),
    /// Live levels, 25 times a second. `comp`: the compressor meters of each assignable slot
    /// (fx_slot_index order: Gate, Comp, Drive, EQ, Mod, Delay, Reverb, Pitch, Filter, Mod 2
    /// slots) as sent: `[gain, in, out]`, decoded by `tonex_comp::CompMeter::from_wire`; all
    /// neutral (`[64, 0, 0]`) from firmware before v1.3.8; `looper` holds per-loop peak dB7
    /// (0..127) from FW v1.3.36+ (`[0; 3]` on older firmware); `block_peaks` holds post-block
    /// output peak dB7 for each chain block `0..FX_NUM_BLOCKS` from FW v1.3.59+ (`None` on older).
    Meters {
        in_db7: u8,
        out_db7: u8,
        comp: [[u8; 3]; 10],
        looper: [u8; 3],
        block_peaks: Option<[u8; FX_NUM_BLOCKS]>,
        /// Global Output Limiter gain reduction in 0.5 dB steps (0 = 0 dB, 127 = 63.5 dB; FW v1.3.60+).
        out_lim_gr_half_db: u8,
        /// Live Dynamic EQ per-band gain (`64 + 2 dB`, 0.5 dB/step; FW v1.3.61+, #33).
        dyneq_gain_half_db: Option<[u8; DYNEQ_BANDS]>,
        /// Firmware v1.3.73+: every Dynamic EQ block's band gains (64 + 2 per dB), by `FX_*` block
        /// (64 for the blocks that aren't one).
        dyneq_block_half_db: Option<[[u8; DYNEQ_BANDS]; FX_NUM_BLOCKS]>,
        /// Firmware v1.4.4+: Envelope / Level Trigger output meter (0..127).
        env_trig_cc: u8,
        /// Firmware v1.4.29+: wide-range compressor `[in, out]` peaks per assignable slot
        /// (`0` = silent, `1..=127` = `-94.5..=0.0 dBFS` at `0.75 dB/step`; `None` on older FW).
        comp_wide: Option<[[u8; 2]; 10]>,
    },
    Tuner { active: bool, note: u8, cents: i8, locked: bool },
    /// The pedal changed one of its parameters (`CC_*` id): SysEx 0x5D from v1.3.46, a CC on
    /// channel 1 from older firmware.
    Param { id: u8, value: u8 },
    /// A preset was selected on the pedal: SysEx 0x5E from v1.3.46, a Program Change from older firmware.
    SlotSelected(u8),
    /// Answer to `UPLOAD_BEGIN` (`0x11` / `0x13`) (`0x50`): byte 6 is `nam_unit` (`0` = NAM1, `1` = NAM2),
    /// NOT an error status.
    UploadBeginAck { slot: u8, nam_unit: u8, ok: bool },
    UploadCommitAck { slot: u8, ok: bool },
    IrCommitAck { slot: u8, unit: u8, ok: bool },
    SaveAck { slot: u8, ok: bool },
    CloneAck { slot: u8, ok: bool },
    /// Answer to CLEAR_SLOT: `status` 0 emptied and saved, 1 refused, 2 emptied until power-off
    /// (firmware running from RAM), 3 emptied but the flash write failed.
    ClearAck { slot: u8, status: u8 },
    ExtStompAck,
    FlashInfo(TonexFlashInfo),
    /// Live progress emitted by FW v1.3.60+ during hardware full-chip SHA-256 verification (`0x4A`).
    FlashVerifyProgress { pass: u8, mode: u8, pct: u8 },
    /// Answer to [`TonexMidi::flush_persist`] (`0x4B`, FW v1.3.60+): 0 = saved to flash,
    /// 1 = RAM-only (stock firmware still in flash), 2 = flash write failed.
    FlushPersistAck { status: u8 },
    /// Answer to `MTAP_SET` (`0x4B`) / `MTAP_GET` (`0x4C`) (`0x64`, FW v1.3.46+).
    /// `slot` is `None` for the live preset, or `Some(slot)` for a stored preset (including `Some(127)`).
    MtapState { slot: Option<u8>, cfg: TonexMtapCfg },
    /// Answer to `DYNEQ_SET` (`0x57`) / `DYNEQ_GET` (`0x58`) (`0x4C`, FW v1.3.61+, #33).
    /// `block`: the `FX_*` block whose own settings these are (firmware v1.3.73+), `None` = the preset's.
    /// `target` is `None` for the live preset, or `Some(slot)` for a stored preset (including `Some(127)`).
    DynEqState { target: Option<u8>, block: Option<u8>, cfg: TonexDynEqCfg },
    /// Answer to `NAM_CAL_SET` (`0x59`) / `NAM_CAL_GET` (`0x5A`) (`0x4D`, FW v1.3.62+).
    /// `target` is `None` for the live preset, or `Some(slot)` for a stored preset (including `Some(127)`).
    NamCalState { target: Option<u8>, cfg: TonexNamCalCfg },
    /// Answer to `EQ_CUT_BLK_SET` (`0x5B`) / `EQ_CUT_BLK_GET` (`0x5C`) (`0x4E`, FW v1.3.62+).
    /// `target` is `None` for the live preset, or `Some(slot)` for a stored preset (including `Some(127)`).
    EqCutBlkState { target: Option<u8>, ext: TonexEqCutExt },
    /// Answer to [`TonexMidi::request_slot_asset_info`] (`0x1E`, FW v1.3.60+): NAM1, NAM2, CAB1, CAB2.
    SlotAssetInfo { slot: u8, assets: [SlotAssetMeta; 4] },
    /// Answer to [`TonexMidi::request_slot_asset_chunk`] (`0x1F`, FW v1.3.60+): CRC32-checked chunk.
    SlotAssetChunk { ok: bool, slot: u8, kind: u8, offset: u16, len: u16, data: Vec<u8> },
    FlashSha256 { status: u8, sha256: [u8; 32] },
    FlashChunk { ok: bool, offset: u32, len: u16, crc32: u32, data: Vec<u8> },
    /// Answer to [`TonexMidi::request_flash_prepare`] (`0x2E`, FW v1.3.70+, #31): the read mode
    /// the pedal settled on and its check pass. status 0 ok, 1 flash not ready, 2 no backup
    /// buffers, 4 check pass failed.
    FlashPrepared { status: u8, mode: u8, tried: u8, probe_fail: u8, probe_diag: Option<FlashProbeDiag> },
    /// One part of the check pass's CRC-32 per 4 KB sector ([`TonexMidi::request_flash_check_crcs`]).
    FlashCheckCrcs { part: u8, parts: u8, crcs: Vec<u32> },
    /// One verified chunk of the Step 2 backup ([`TonexMidi::request_flash_verified`]).
    FlashVChunk(FlashVChunk),
    FlashFcbPart { part: u8, data: Vec<u8> },
    FlashWriteBeginAck { ok: bool },
    FlashSectorAck { status: u8 },
    FlashWriteEndAck { ok: bool, sha256: [u8; 32] },
    /// Answer to [`TonexMidi::request_installed_match`] (Firmware v1.2.14+).
    InstalledFirmware(InstalledFirmware),
    /// Answer to [`TonexMidi::request_sdram_status`] (Firmware v1.3.19+).
    SdramStatus { ok: bool, free_bytes: u32, march_errs: u32 },
    /// The pedal's USB audio setting and link ([`USB_AUDIO_FW`]).
    UsbAudio(UsbAudioReport),
    /// The read-only hardware report (fw hw_report.h), answer to [`TonexMidi::request_hw_report`].
    HwReport(Vec<u32>),
    /// Each LED's colour order (BASS, MID, TREBLE, ALT; 0 = as wired on most units, 1 = green and
    /// blue swapped, up to 5), answer to [`TonexMidi::set_led_order`] / [`TonexMidi::request_led_order`].
    /// `saved`: 0 saved to flash, 1 unchanged, 2 not here (RAM boot / nothing saved yet), 3 failed,
    /// `None` = not asked to save.
    LedOrder { orders: [u8; 4], saved: Option<u8> },
    /// Firmware v1.6 (`0x53 0x01`): preset v2 behavior flags.
    V16PresetFlags { target: Option<u8>, flags: u16 },
    /// Firmware v1.6 (`0x53 0x02`): per-block output level trim (`#93`).
    V16FxOutVol { target: Option<u8>, fx_out_vol: [u8; FX_NUM_BLOCKS] },
    /// Firmware v1.6 (`0x53 0x03`): per-block extended params (`#64`, `#77`).
    V16FxExtP { target: Option<u8>, blk: u8, params: [u8; 4] },
    /// Firmware v1.6 (`0x53 0x04`): per-preset looper position (`0` = post, `1` = pre).
    V16LooperPos { target: Option<u8>, pos: u8 },
    /// Firmware v1.6 (`0x53 0x05`): global footswitch mode rotation config.
    V16FsModeCfg(TonexFsModeCfg),
    /// Firmware v1.6 (`0x53 0x06`): global footswitch hold action config.
    V16FsHoldCfg(TonexFsHoldCfg),
    /// Firmware v1.6 (`0x53 0x07`): bulk preset extras.
    V16BulkExtras { target: Option<u8>, extras: TonexV16PresetExtras },
    /// Firmware v1.4.4+ (`0x53 0x08`): per-preset Envelope / Level Trigger config.
    V16EnvTrig { target: Option<u8>, cfg: TonexEnvTrigCfg },
    /// Global footswitch ergonomics options (`0x53 0x09`).
    V16FsOptsCfg(TonexFsOptsCfg),
    /// Global runtime DSP audio mode (`0x53 0x0A`).
    V16AudioMode(DspAudioModeReport),
    /// Per-preset EXT CONTROL expression pedal target (`0x53 0x0B`, #183).
    V16ExtCtrl { target: Option<u8>, ext_ctrl: Option<TonexKnobTarget> },
    /// Per-preset TONEX Pedal Stomp Mode FS A/B/C assignments (`0x53 0x0D`, FW v1.4.39+).
    V16PedalFs { target: Option<u8>, cfg: TonexPedalFsCfg },
    /// Per-preset Scenes metadata (`0x53 0x0E 0x00`, FW v1.4.40+).
    V16ScenesMeta {
        target: Option<u8>,
        count: u8,
        active: u8,
        names: [String; crate::tonex_scenes::SCENE_MAX_COUNT],
    },
    /// Active scene changed on the pedal (`0x53 0x0E 0x01`, FW v1.4.40+).
    V16SceneSelected { active: u8, count: u8 },
    /// One 136-byte half of a scene snapshot (`0x53 0x0E 0x05`, FW v1.4.40+).
    V16ScenePart {
        target: Option<u8>,
        scene: u8,
        part: u8,
        count: u8,
        active: u8,
        data: [u8; crate::tonex_scenes::SCENE_PART_RAW],
    },
    /// Ack for writing one 136-byte scene half (`0x53 0x0E 0x06`, FW v1.4.40+).
    V16SceneSetAck { target: Option<u8>, scene: u8, part: u8, ok: bool },
    /// Info for one 200 ms Acoustic IR slot (`0x53 0x0C 0x00`).
    V16Ac200Slot { ac_slot: u8, present: bool, name: String },
    /// Ack for 200 ms Acoustic IR begin/commit/clear (`0x53 0x0C 0x01/0x03/0x04`).
    V16Ac200Ack { op: u8, ac_slot: u8, ok: bool, saved: Option<bool> },
    /// Ack for assigning a 200 ms Acoustic IR slot to a preset (`0x53 0x0C 0x05`).
    V16Ac200AssignAck { slot: u8, ac_slot: Option<u8>, ok: bool },
    /// One live spectrum frame of `block`'s input and output ([`SPECTRUM_FW`]), about 25 a second
    /// while [`TonexMidi::request_spectrum`] keeps it going. Bytes: [`spectrum_byte_to_db`].
    Spectrum { block: u8, input: [u8; SPECTRUM_BANDS], output: [u8; SPECTRUM_BANDS] },
    /// Answer to [`TonexMidi::set_block_type`] ([`TYPE_FW`]): `model` is what the block plays now.
    /// A switch is followed by the preset's state (0x73) and the live type memory.
    TypeSwitched { block: u8, model: u8, status: TypeSwitchStatus },
    /// One part of a preset's type memory ([`TYPE_FW`]): `slot` `None` is the live preset. Part 0
    /// starts it; `more` says another part follows.
    TypeMem { slot: Option<u8>, part: u8, more: bool, records: Vec<TypeMemRecord> },
    /// Answer to one [`TonexMidi::put_type_mem`] part: `ok` false if a record was refused.
    TypeMemAck { slot: Option<u8>, part: u8, ok: bool },
    /// Answer to [`TonexMidi::request_cold_ping`] (Firmware v1.3.19+).
    ColdPing { result: u8, token: u32 },
    /// Three-loop SDRAM looper state (Firmware v1.3.20+).
    /// `state`: 0 empty, 1 recording, 2 playing, 3 muted.
    /// Each loop is `(state, output level, input level, length in 0.1 s)`; `tone` is each loop's
    /// Bass / Mid / Treble 0..127, 64 = flat (all 64 before firmware v1.3.41).
    LooperState {
        selected: u8,
        mem_pct: u8,
        restart: bool,
        loops: [(u8, u8, u8, u16); 3],
        tone: [[u8; 3]; 3],
        /// Each loop's [`LOOP_MODE_REVERSE`] / [`LOOP_MODE_HALF`] bits; `None` before v1.3.46.
        modes: Option<[u8; 3]>,
    },
    /// Answer to [`TonexMidi::save_midi_map`] (Firmware v1.2.15+).
    MidiMapSaved(MidiMapSave),
    /// Answer to [`TonexMidi::request_midi_map_entry`] (Firmware v1.3.0+ legacy `0x76 5`, or
    /// v1.4.44+ scoped 256-entry `0x53 0x0F 4`): the pedal's table has `count` mappings; `entry`
    /// is `None` when `index` is past the end.
    MidiMapEntry { index: u16, count: u16, entry: Option<PedalMapEntry> },
    /// The pedal's auto-save setting (Firmware v1.3.6+): answer to [`TonexMidi::request_autosave_state`],
    /// [`TonexMidi::set_autosave`] and [`TonexMidi::autosave_taken`], and sent when it is switched on
    /// the pedal (5 taps on ALT) or a write changed the auto-saved list.
    AutosaveState(AutosaveState),
    /// A preset as stored on the pedal (answer to [`TonexMidi::request_slot_state`]); `None` when
    /// the slot holds no preset.
    SlotState { slot: u8, state: Option<Box<StoredPreset>> },
    /// HELLO_REPLY (Firmware v1.3.46+): the role granted, the firmware and its features.
    HelloReply(HelloReply),
    /// PRESETS (Firmware v1.3.46+): legacy slots 0..15's state and stored name, answer to
    /// [`TonexMidi::request_presets`] and sent after a preset is renamed, filled or cleared.
    Presets { active_slot: u8, slots: Vec<PresetEntry> },
    /// PRESETS_PAGE (Firmware v1.4.0+): one page (up to 16 entries) of preset names and state,
    /// answer to [`TonexMidi::request_presets_page`].
    PresetsPage { active_slot: u8, total_slots: u8, start_slot: u8, slots: Vec<PresetEntry> },
    /// Answer to [`TonexMidi::set_preset_name`] (Firmware v1.3.46+).
    PresetNameAck { slot: u8, status: PresetNameStatus },
    /// The pedal refused command `cmd` (Firmware v1.3.46+; older firmware sends no errors).
    PedalError { cmd: u8, code: PedalErrorCode },
    /// BLOCKS / BLOCK / PARAMS: the public controller view of the preset (Firmware v1.3.46+).
    /// An editor has the richer private dumps; decoded for completeness.
    Blocks { active_slot: u8, blocks: Vec<BlockRecord> },
    Block(BlockRecord),
    Params { first: u8, values: Vec<u8>, ab_hi_bits: u8 },
}

/// The pedal's auto-save setting (Firmware v1.3.6+).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AutosaveState {
    pub enabled: bool,
    /// Presets the pedal saved on its own (auto-save, or a controller's Save button) since OpenRig
    /// last took them in (bit n = slot n).
    pub saved_mask: u16,
    /// The firmware runs from flash (installed), so auto-save can write; a RAM test never does.
    pub writable: bool,
    /// Slot page (`0..=9`, 16 slots per page) for firmware v1.4.0+; `0` on legacy firmware.
    pub page: u8,
}

/// A preset as stored on the pedal: its state dump plus the scalar settings (Firmware v1.3.6+).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoredPreset {
    pub gain: u8,
    pub bass: u8,
    pub mid: u8,
    pub treble: u8,
    pub volume: u8,
    pub color_idx: u8,
    pub route_mode: u8,
    pub fx: TonexFxState,
}

/// One mapping of the pedal's own table, as the pedal reports it (Firmware v1.3.0+; `scope`
/// populated on v1.4.44+ via `0x53 0x0F 4`, `None` = Global).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PedalMapEntry {
    /// 1 note, 2 CC, 3 program change, 4 MMC command ([`MMC_MAP_FW`])
    pub msg_type: u8,
    /// 0..15, or 127 = any channel
    pub channel: u8,
    pub number: u8,
    pub action: u8,
    pub arg0: u8,
    pub arg1: u8,
    /// `None` = Global mapping; `Some(slot)` = per-preset override for 0-based `slot` (0..149).
    pub scope: Option<u8>,
    /// bit 0: sends its light value to the controller; bit 1: made on the pedal (ALT + button)
    pub flags: u8,
    pub on: u8,
    pub off: u8,
}

impl PedalMapEntry {
    /// Made on the pedal (ALT + controller button) since OpenRig last synced the table.
    pub fn learned_on_pedal(&self) -> bool {
        self.flags & 2 != 0
    }
}

/// Outcome of saving the pedal's MIDI mapping table to flash.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MidiMapSave {
    Saved,
    /// Flash already held this table.
    Unchanged,
    /// Not possible: firmware loaded into RAM, or no presets saved on the pedal yet.
    NotHere,
    Failed,
}

/// How the OpenRig firmware installed in flash compares with the running one.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InstalledFirmware {
    /// Byte-identical to the running firmware.
    Same,
    /// Another (usually older) OpenRig firmware.
    Different,
    /// No OpenRig installed (stock firmware).
    NotInstalled,
    /// The pedal couldn't read its flash.
    Unknown,
}

struct TxMsg {
    bytes: Vec<u8>,
    pace_us: u32,
    /// A flow-control barrier: after sending, the TX thread waits for the pedal to echo this token.
    barrier: Option<u8>,
    /// Included in `AsyncMidiOut::queued` (false for input-side `Redeclare` messages).
    counted: bool,
}

/// What a message sets, when a later message setting the same thing makes it pointless: a CC
/// (older firmware) or a SysEx SET_PARAM (v1.3.46+), keyed by its number.
fn coalesce_key(bytes: &[u8]) -> Option<(u8, u8)> {
    match bytes {
        [s, cc, _] if s & 0xF0 == 0xB0 => Some((0xB0, *cc)),
        [0xF0, 0x7D, 0x4E, 0x32, SYSEX_SET_PARAM, id, _, 0xF7] => Some((SYSEX_SET_PARAM, *id)),
        _ => None,
    }
}

/// Returns the final index to send when coalescing consecutive unpaced parameter updates for the
/// same parameter starting at `start` (slider drags). Paced messages (`pace_us > 0`, e.g.
/// `TonexMidi::pulse_param` for Audio Freeze Latch `0 -> 127 -> 0`) are never coalesced so every
/// edge reaches the pedal in order.
fn coalesce_cc_end(pending: &[TxMsg], start: usize) -> usize {
    let Some(key) = (pending[start].pace_us == 0).then(|| coalesce_key(&pending[start].bytes)).flatten() else {
        return start;
    };
    let mut last = start;
    while last + 1 < pending.len()
        && pending[last + 1].pace_us == 0
        && coalesce_key(&pending[last + 1].bytes) == Some(key)
    {
        last += 1;
    }
    last
}

/// Barrier tokens are MIDI-map read requests (0x36 sub 5) for entries 100..=127. The pedal's map
/// holds 64, so it answers each with a short `0x76 5 <token> <count>` that nothing else asks for.
const BARRIER_TOKEN_FIRST: u8 = 100;
/// Longest wait for a barrier echo; a capture commit with a full prewarm takes well under this.
const BARRIER_TIMEOUT: Duration = Duration::from_millis(1500);
/// Until the pedal has answered one barrier it may be firmware older than v1.3.0, which never
/// does: wait only this long, and stop sending barriers after a few unanswered ones.
const BARRIER_FIRST_TIMEOUT: Duration = Duration::from_millis(200);
/// Big uploads send a barrier after this many chunks: 8 x 201 B stays well inside the 4 KB
/// Linux ALSA sequencer buffer, which drops whole messages ("MIDI output buffer overrun") when
/// the pedal is too busy to take them, instead of waiting like WinMM / CoreMIDI do.
const CHUNKS_PER_BARRIER: usize = 8;

/// The barrier token in a pedal reply, if it is one (see [`BARRIER_TOKEN_FIRST`]).
fn barrier_echo(bytes: &[u8]) -> Option<u8> {
    (bytes.len() >= 8 && bytes[..6] == [0xF0, 0x7D, 0x4E, 0x32, 0x76, 5] && bytes[6] >= BARRIER_TOKEN_FIRST).then(|| bytes[6])
}

/// Where the TX thread writes: the pedal's MIDI output, or a recorder in tests.
trait MidiSink: Send + 'static {
    /// `false` when the port is gone.
    fn send_bytes(&mut self, bytes: &[u8]) -> bool;
}

#[cfg(not(target_os = "android"))]
impl MidiSink for MidiOutputConnection {
    fn send_bytes(&mut self, bytes: &[u8]) -> bool {
        self.send(bytes).is_ok()
    }
}

/// An output port of any `openrig_midi` port layer (Android's MIDI API; see [`TonexMidi::connect_via`]).
impl MidiSink for Box<dyn openrig_midi::OutputPort> {
    fn send_bytes(&mut self, bytes: &[u8]) -> bool {
        self.send(bytes)
    }
}

/// Room for a full 16-slot restore (two captures and two IRs each) with barriers.
fn tx_channel() -> (SyncSender<TxMsg>, Receiver<TxMsg>) {
    sync_channel::<TxMsg>(8192)
}

/// A second way into the TX queue, for the input side. Emptied when the connection is dropped, so
/// it never keeps the TX thread (and with it the output port) alive.
type SharedTx = Arc<Mutex<Option<SyncSender<TxMsg>>>>;

/// Shortest gap between two re-declarations of the editor session.
const REDECLARE_GAP_MS: u64 = 500;

/// Declares the session an editor again when the pedal refuses a private command (`ERROR` code
/// 2). That happens when the USB session was reset under a connection the OS kept open (CoreMIDI
/// and ALSA can keep a port across a replug), so the new session never got its declaration.
struct Redeclare {
    tx: SharedTx,
    opening: [Vec<u8>; 2],
    epoch: Instant,
    /// When it last went out, in ms since `epoch` plus one (0: never).
    last_ms: AtomicU64,
}

impl Redeclare {
    fn new(tx: SharedTx, opening: [Vec<u8>; 2]) -> Self {
        Redeclare { tx, opening, epoch: Instant::now(), last_ms: AtomicU64::new(0) }
    }

    /// Queues HELLO + PING unless they went out less than [`REDECLARE_GAP_MS`] ago. Returns
    /// whether they were queued.
    fn on_refused(&self) -> bool {
        let now = self.epoch.elapsed().as_millis() as u64 + 1;
        let last = self.last_ms.load(Ordering::Relaxed);
        if last != 0 && now.saturating_sub(last) < REDECLARE_GAP_MS {
            return false;
        }
        let Ok(guard) = self.tx.lock() else { return false };
        let Some(tx) = guard.as_ref() else { return false };
        self.last_ms.store(now, Ordering::Relaxed);
        for m in &self.opening {
            let _ = tx.try_send(TxMsg { bytes: m.clone(), pace_us: 0, barrier: None, counted: false });
        }
        true
    }
}

/// Condvar-backed barrier handoff between MIDI input callback and `AsyncMidiOut` TX worker
/// (eliminates 15.6 ms Windows timer-tick stalls from `thread::sleep(200 us)` polling).
struct BarrierSignal {
    state: Mutex<(u8, bool)>,
    cv: std::sync::Condvar,
}

impl BarrierSignal {
    fn new() -> Self {
        Self { state: Mutex::new((0, false)), cv: std::sync::Condvar::new() }
    }
    fn notify_echo(&self, token: u8) {
        if let Ok(mut g) = self.state.lock() {
            g.0 = token;
            self.cv.notify_all();
        }
    }
    fn close(&self) {
        if let Ok(mut g) = self.state.lock() {
            g.1 = true;
            self.cv.notify_all();
        }
    }
    fn take_token(&self) -> u8 {
        self.state.lock().map(|mut g| std::mem::replace(&mut g.0, 0)).unwrap_or(0)
    }
    fn wait_token(&self, token: u8, timeout: Duration) -> bool {
        let Ok(mut g) = self.state.lock() else { return false };
        let deadline = Instant::now() + timeout;
        while g.0 != token && !g.1 {
            let Some(rem) = deadline.checked_duration_since(Instant::now()) else { break };
            if rem.is_zero() {
                break;
            }
            let Ok((next, _)) = self.cv.wait_timeout(g, rem) else { return false };
            g = next;
        }
        g.0 == token
    }
}

/// What the MIDI input callback does with each message from the pedal.
struct InputSide {
    /// The last barrier token the pedal answered, for the TX thread.
    echo: Arc<BarrierSignal>,
    events: Sender<TonexEvent>,
    redeclare: Redeclare,
    waker: Waker,
}

impl TonexEvent {
    fn is_bulk_transfer(&self) -> bool {
        matches!(
            self,
            Self::FlashChunk { .. }
                | Self::FlashVChunk(..)
                | Self::FlashCheckCrcs { .. }
                | Self::FlashFcbPart { .. }
                | Self::FlashSectorAck { .. }
                | Self::SlotAssetChunk { .. }
        )
    }
}

impl InputSide {
    fn handle(&self, bytes: &[u8]) {
        // Upload flow-control echoes are for the TX thread only, never the app.
        if let Some(token) = barrier_echo(bytes) {
            self.echo.notify_echo(token);
            return;
        }
        let Some(ev) = parse_incoming(bytes) else { return };
        if matches!(ev, TonexEvent::PedalError { code: PedalErrorCode::NotAllowed, .. }) {
            self.redeclare.on_refused();
        }
        let wake = !ev.is_bulk_transfer();
        if self.events.send(ev).is_ok() && wake {
            (self.waker)();
        }
    }
}

struct AsyncMidiOut {
    tx: SyncSender<TxMsg>,
    dead: Arc<AtomicBool>,
    in_flight_ms: Arc<AtomicU64>,
    /// Messages queued and not yet sent (a capture upload is a few hundred): the app shows a
    /// spinner while it's above zero.
    queued: Arc<std::sync::atomic::AtomicUsize>,
    epoch: Instant,
    next_token: u8,
    /// Signalled when the connection is dropped, so a barrier wait never holds the port open.
    echo: Arc<BarrierSignal>,
    /// Set when `AsyncMidiOut` is dropped so buffered paced SysEx frames abort immediately.
    closed: Arc<AtomicBool>,
}

impl Drop for AsyncMidiOut {
    fn drop(&mut self) {
        self.closed.store(true, Ordering::Relaxed);
        self.echo.close();
    }
}

impl AsyncMidiOut {
    /// `echo` holds the last barrier token the pedal answered (set by the MIDI input callback);
    /// `(tx, rx)` is the queue from [`tx_channel`]; `sysex_pacing`, when set (BLE-MIDI), enforces
    /// a minimum delay after SysEx frames `>= 32` bytes so wireless write-without-response queues
    /// do not drop bulk packets.
    fn new(
        mut output: Box<dyn MidiSink>,
        echo: Arc<BarrierSignal>,
        (tx, rx): (SyncSender<TxMsg>, Receiver<TxMsg>),
        sysex_pacing: Option<Duration>,
    ) -> Self {
        let dead = Arc::new(AtomicBool::new(false));
        let closed = Arc::new(AtomicBool::new(false));
        let closed_bg = Arc::clone(&closed);
        let echo_bg = Arc::clone(&echo);
        let in_flight_ms = Arc::new(AtomicU64::new(0));
        let epoch = Instant::now();

        let dead_bg = Arc::clone(&dead);
        let flight_bg = Arc::clone(&in_flight_ms);
        let queued = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let queued_bg = Arc::clone(&queued);
        std::thread::spawn(move || {
            let mut pending: Vec<TxMsg> = Vec::new();
            // Firmware older than v1.3.0 doesn't answer barriers: until one is answered, a few
            // short misses switch them off. Once one is, they stay on for this connection.
            let mut barriers_answered = false;
            let mut missed_barriers = 0u32;
            while let Ok(first) = rx.recv() {
                pending.clear();
                pending.push(first);
                while let Ok(more) = rx.try_recv() {
                    pending.push(more);
                }
                // Coalesce consecutive unpaced CC updates for the same CC number (e.g. rapid
                // slider drags) while NEVER coalescing paced edge pulses (e.g. Audio Freeze Latch).
                let mut i = 0;
                while i < pending.len() {
                    if sysex_pacing.is_some() && closed_bg.load(Ordering::Relaxed) {
                        return;
                    }
                    i = coalesce_cc_end(&pending, i);
                    if pending[i].barrier.is_some() {
                        // Tokens repeat every 28 barriers, so an old echo must not release this one; and an
                        // echo that came after its wait timed out still shows the firmware answers.
                        if echo_bg.take_token() >= BARRIER_TOKEN_FIRST {
                            barriers_answered = true;
                        }
                    }
                    let ms = epoch.elapsed().as_millis().max(1) as u64;
                    flight_bg.store(ms, Ordering::Relaxed);
                    let sent = output.send_bytes(&pending[i].bytes);
                    flight_bg.store(0, Ordering::Relaxed);
                    if !sent {
                        dead_bg.store(true, Ordering::Relaxed);
                        return;
                    }
                    if let Some(ble_delay) = sysex_pacing.filter(|_| {
                        let b = &pending[i].bytes;
                        b.len() >= 32 && b.first() == Some(&0xF0)
                    }) {
                        let min_delay = ble_delay.max(Duration::from_micros(pending[i].pace_us as u64));
                        std::thread::sleep(min_delay);
                    } else if pending[i].pace_us > 0 {
                        pace_us(pending[i].pace_us as u64);
                    }
                    if let Some(token) = pending[i].barrier.filter(|_| barriers_answered || missed_barriers < 3) {
                        let wait = if barriers_answered { BARRIER_TIMEOUT } else { BARRIER_FIRST_TIMEOUT };
                        if echo_bg.wait_token(token, wait) {
                            barriers_answered = true;
                        } else {
                            missed_barriers += 1;
                        }
                    }
                    i += 1;
                }
                // The whole batch is out (coalesced ones included); skip uncounted Redeclare frames.
                let counted = pending.iter().filter(|m| m.counted).count();
                if counted > 0 {
                    queued_bg.fetch_sub(counted, Ordering::Relaxed);
                }
            }
        });

        Self { tx, dead, in_flight_ms, queued, epoch, next_token: BARRIER_TOKEN_FIRST, echo, closed }
    }

    fn is_stalled(&self) -> bool {
        if self.dead.load(Ordering::Relaxed) {
            return true;
        }
        let started = self.in_flight_ms.load(Ordering::Relaxed);
        if started != 0 {
            let now = self.epoch.elapsed().as_millis() as u64;
            // Align above RawMidi BLE write_paced() (3000 ms per chunk in windows.rs) so slow
            // low-MTU BLE transfers do not false-trip stall disconnects at 1500 ms.
            if now.saturating_sub(started) > 3500 {
                self.dead.store(true, Ordering::Relaxed);
                return true;
            }
        }
        false
    }

    /// Non-blocking enqueue onto the dedicated WinMM TX thread — NEVER freezes the UI thread!
    fn send(&mut self, bytes: &[u8]) -> Result<()> {
        self.send_paced(bytes, 0)
    }

    /// Enqueues a MIDI/SysEx message with mandatory post-send pacing executed ON the TX worker
    /// thread so multi-chunk SysEx uploads (NAM, IR, QSPI flash sectors) never overrun USB-MIDI RX.
    fn send_paced(&mut self, bytes: &[u8], pace_us: u32) -> Result<()> {
        self.enqueue(TxMsg { bytes: bytes.to_vec(), pace_us, barrier: None, counted: true })
    }

    /// Holds everything queued after it until the pedal has handled everything queued before it,
    /// so a busy pedal (dual NAM, a capture commit) can never lose chunks of an upload.
    fn barrier(&mut self) -> Result<()> {
        let token = self.next_token;
        self.enqueue(TxMsg { bytes: vec![0xF0, 0x7D, 0x4E, 0x32, 0x36, 5, token, 0xF7], pace_us: 0, barrier: Some(token), counted: true })?;
        self.next_token = if token == 127 { BARRIER_TOKEN_FIRST } else { token + 1 };
        Ok(())
    }

    /// Whether messages are still waiting to go to the pedal (an upload under way).
    fn sending(&self) -> bool {
        self.queued.load(Ordering::Relaxed) > 0 && !self.dead.load(Ordering::Relaxed)
    }

    fn enqueue(&mut self, item: TxMsg) -> Result<()> {
        if self.is_stalled() {
            bail!("ToneX One USB MIDI output stalled/disconnected");
        }
        self.queued.fetch_add(1, Ordering::Relaxed);
        let r = self.enqueue_counted(item);
        if r.is_err() {
            self.queued.fetch_sub(1, Ordering::Relaxed);
        }
        r
    }

    fn enqueue_counted(&mut self, item: TxMsg) -> Result<()> {
        match self.tx.try_send(item) {
            Ok(()) => Ok(()),
            Err(TrySendError::Full(mut payload)) => {
                // If queue is saturated (e.g. huge upload), wait before failing: long enough for the
                // TX thread to come back from a barrier wait.
                let deadline = Instant::now() + BARRIER_TIMEOUT + Duration::from_millis(250);
                loop {
                    if self.is_stalled() {
                        bail!("ToneX One USB MIDI output stalled");
                    }
                    match self.tx.try_send(payload) {
                        Ok(()) => return Ok(()),
                        Err(TrySendError::Full(p)) => {
                            if Instant::now() >= deadline {
                                bail!("ToneX One USB MIDI TX queue full");
                            }
                            payload = p;
                            std::thread::sleep(Duration::from_millis(2));
                        }
                        Err(TrySendError::Disconnected(_)) => {
                            self.dead.store(true, Ordering::Relaxed);
                            bail!("ToneX One USB MIDI disconnected");
                        }
                    }
                }
            }
            Err(TrySendError::Disconnected(_)) => {
                self.dead.store(true, Ordering::Relaxed);
                bail!("ToneX One USB MIDI disconnected");
            }
        }
    }
}

pub struct TonexMidi {
    port_name: String,
    /// The open input port (midir, or any port layer's connection); dropping it closes the port.
    input: Option<Box<dyn Send>>,
    output: AsyncMidiOut,
    events: Receiver<TonexEvent>,
    /// The pedal's firmware: before `SYSEX_PARAMS_FW` parameters and presets go as CC and Program
    /// Change. Unknown until the first ping reply says (`set_firmware`).
    fw: PedalFw,
    /// The input side's way into the TX queue (see [`Redeclare`]); emptied on drop.
    redeclare_tx: SharedTx,
    /// True when talking to the pedal over a Bluetooth LE MIDI transport (beta).
    is_ble: bool,
}

impl Drop for TonexMidi {
    fn drop(&mut self) {
        // Let the TX thread end with this connection: the input side mustn't keep its queue open.
        if let Ok(mut tx) = self.redeclare_tx.lock() {
            tx.take();
        }
        // Close WinMM MIDI IN off the UI thread! If ToneX One's USB-MIDI driver is wedged in a
        // kernel IRP on the TX side, `midiInStop`/`midiInReset`/`midiInClose` blocks until USB
        // unplug — detaching the close guarantees the UI window never freezes.
        if let Some(input) = self.input.take() {
            detach_input_drop(input);
        }
    }
}

/// High-precision sub-millisecond pacer avoiding Windows' 15.6 ms `thread::sleep(1ms)` tick stall!
/// Cuts full NAM A2-Lite uploads from ~700 ms down to ~18 ms while keeping USB MIDI Bulk 100% lossless.
fn pace_us(us: u64) {
    let start = std::time::Instant::now();
    let target = Duration::from_micros(us);
    while start.elapsed() < target {
        std::hint::spin_loop();
    }
}

impl TonexMidi {
    /// Finds and opens one pedal's USB MIDI IN + OUT ports (both of the same pedal: [`pedal_of_port`]) and opens the editor
    /// session: the first things the pedal hears are HELLO (role editor, named `editor_name`, e.g.
    /// "OpenRig 1.4.66") and PING (see [`proto::editor_opening`]). Opening the ports blocks on a
    /// wedged driver: call this off the UI thread.
    ///
    /// Android: through Android's MIDI API ([`Self::connect_via`] with `openrig_midi::OsBackend`).
    #[cfg(target_os = "android")]
    pub fn connect(waker: Waker, editor_name: &str) -> Result<Self> {
        Self::connect_via(&mut openrig_midi::OsBackend::new(MIDI_IN_CLIENT), waker, editor_name)
    }

    /// Finds and opens one pedal's USB MIDI IN + OUT ports (both of the same pedal: [`pedal_of_port`]) and opens the editor
    /// session: the first things the pedal hears are HELLO (role editor, named `editor_name`, e.g.
    /// "OpenRig 1.4.66") and PING (see [`proto::editor_opening`]). Opening the ports blocks on a
    /// wedged driver: call this off the UI thread.
    #[cfg(not(target_os = "android"))]
    pub fn connect(waker: Waker, editor_name: &str) -> Result<Self> {
        Self::connect_nth(waker, editor_name, 0)
    }

    /// [`Self::connect`] to the `nth` pedal's port pair ([`pedal_port_pairs`]). Fails with
    /// [`NO_SUCH_PEDAL`] past the last one.
    #[cfg(not(target_os = "android"))]
    pub fn connect_nth(waker: Waker, editor_name: &str, nth: usize) -> Result<Self> {
        Ok(Self::ports_nth(waker, editor_name, nth)?.open())
    }

    /// Opens the `nth` pedal's port pair ([`pedal_port_pairs`]) without a session yet: the caller
    /// asks [`PedalPorts::identify`] which pedal it is and opens the session only on its own
    /// ([`PedalPorts::open`]), so a pedal another window is editing never hears this one's HELLO.
    /// Fails with [`NO_SUCH_PEDAL`] past the last one. Blocks while the ports open: off the UI thread.
    #[cfg(not(target_os = "android"))]
    pub fn ports_nth(waker: Waker, editor_name: &str, nth: usize) -> Result<PedalPorts> {
        let midi_in = MidiInput::new(MIDI_IN_CLIENT)?;
        let midi_out = MidiOutput::new(MIDI_OUT_CLIENT)?;
        let in_ports = midi_in.ports();
        let out_ports = midi_out.ports();
        let in_names: Vec<String> = in_ports.iter().map(|p| midi_in.port_name(p).unwrap_or_default()).collect();
        let out_names: Vec<String> = out_ports.iter().map(|p| midi_out.port_name(p).unwrap_or_default()).collect();
        let (i, o, _) = *pedal_port_pairs(&in_names, &out_names).get(nth).ok_or_else(|| anyhow!(NO_SUCH_PEDAL))?;
        let (in_port, out_port, port_name) = (in_ports[i].clone(), out_ports[o].clone(), in_names[i].clone());

        let opening = proto::editor_opening(editor_name);
        let (ev_tx, ev_rx) = channel();
        let echo = Arc::new(BarrierSignal::new());
        let queue = tx_channel();
        let redeclare_tx: SharedTx = Arc::new(Mutex::new(Some(queue.0.clone())));
        let side = InputSide {
            echo: Arc::clone(&echo),
            events: ev_tx,
            redeclare: Redeclare::new(Arc::clone(&redeclare_tx), opening.clone()),
            waker,
        };
        // Audited off-UI-thread USB-MIDI worker entry point (AGENTS.md Rule 5).
        #[allow(clippy::disallowed_methods)]
        let input = midi_in
            .connect(&in_port, "tonex-a2-in", move |_, bytes, _| side.handle(bytes), ())
            .map_err(|e| anyhow!("opening ToneX MIDI input: {e}"))?;

        // Audited off-UI-thread USB-MIDI worker entry point (AGENTS.md Rule 5).
        #[allow(clippy::disallowed_methods)]
        let output = midi_out
            .connect(&out_port, "tonex-a2-out")
            .map_err(|e| anyhow!("opening ToneX MIDI output: {e}"))?;
        let output = AsyncMidiOut::new(Box::new(output), echo, queue, None);
        Ok(PedalPorts {
            port_name,
            output,
            events: ev_rx,
            opening,
            guard: Some(PortGuard::new(Some(Box::new(input)), redeclare_tx)),
            is_ble: false,
        })
    }

    /// [`Self::connect`] through any `openrig_midi` port layer: the first pedal input port
    /// ([`pedal_of_port`]) and that same pedal's output. The layer must hand over whole messages, one per call
    /// (every `openrig_midi` backend does). Blocks while the ports open: off the UI thread.
    pub fn connect_via<B: openrig_midi::Backend>(backend: &mut B, waker: Waker, editor_name: &str) -> Result<Self> {
        Self::connect_via_nth(backend, waker, editor_name, 0)
    }

    /// [`Self::connect_via`] to the `nth` pedal's port pair ([`pedal_port_pairs`]).
    pub fn connect_via_nth<B: openrig_midi::Backend>(
        backend: &mut B,
        waker: Waker,
        editor_name: &str,
        nth: usize,
    ) -> Result<Self> {
        Ok(Self::ports_via_nth(backend, waker, editor_name, nth)?.open())
    }

    /// [`Self::ports_nth`] through any `openrig_midi` port layer.
    pub fn ports_via_nth<B: openrig_midi::Backend>(
        backend: &mut B,
        waker: Waker,
        editor_name: &str,
        nth: usize,
    ) -> Result<PedalPorts> {
        let ins = backend.inputs();
        let outs = backend.outputs();
        let in_names: Vec<String> = ins.iter().map(|(_, n)| n.clone()).collect();
        let out_names: Vec<String> = outs.iter().map(|(_, n)| n.clone()).collect();
        let (i, o, _) = *pedal_port_pairs(&in_names, &out_names).get(nth).ok_or_else(|| anyhow!(NO_SUCH_PEDAL))?;
        let (in_key, port_name) = ins[i].clone();
        let out_key = outs[o].0.clone();
        Self::ports_via_key(backend, &in_key, &out_key, port_name, waker, editor_name, false)
    }

    /// Opens a specific input/output port pair by `openrig_midi::Backend` key (for example a
    /// BLE-MIDI bridge port `ble:<id>`). When `is_ble` is `true`, SysEx frames of 32 bytes or
    /// longer are paced by 12 ms on the TX thread so wireless GATT queues do not drop bulk packets.
    /// Blocks while the ports open: call off the UI thread.
    pub fn ports_via_key<B: openrig_midi::Backend>(
        backend: &mut B,
        in_key: &str,
        out_key: &str,
        port_name: String,
        waker: Waker,
        editor_name: &str,
        is_ble: bool,
    ) -> Result<PedalPorts> {
        backend.receive_sysex(true);
        let opening = proto::editor_opening(editor_name);
        let (ev_tx, ev_rx) = channel();
        let echo = Arc::new(BarrierSignal::new());
        let queue = tx_channel();
        let redeclare_tx: SharedTx = Arc::new(Mutex::new(Some(queue.0.clone())));
        let side = InputSide {
            echo: Arc::clone(&echo),
            events: ev_tx,
            redeclare: Redeclare::new(Arc::clone(&redeclare_tx), opening.clone()),
            waker,
        };
        let input = backend
            .open_input(in_key, Box::new(move |bytes: &[u8]| side.handle(bytes)))
            .map_err(|e| anyhow!("opening ToneX MIDI input: {e}"))?;
        let output = backend.open_output(out_key).map_err(|e| anyhow!("opening ToneX MIDI output: {e}"))?;
        let sysex_pacing = is_ble.then_some(Duration::from_millis(12));
        let output = AsyncMidiOut::new(Box::new(output), echo, queue, sysex_pacing);
        Ok(PedalPorts {
            port_name,
            output,
            events: ev_rx,
            opening,
            guard: Some(PortGuard::new(Some(input), redeclare_tx)),
            is_ble,
        })
    }

    /// Builds the connection and opens the session on it. Every [`TonexMidi`] is made here, so
    /// none can send a private command before the editor declaration: a new USB session (replug,
    /// RAM test boot, firmware install reboot, back to the installed firmware) always means a new
    /// connection, and the declaration is the first thing queued on it.
    fn open_session(
        port_name: String,
        input: Option<Box<dyn Send>>,
        output: AsyncMidiOut,
        events: Receiver<TonexEvent>,
        redeclare_tx: SharedTx,
        opening: [Vec<u8>; 2],
        is_ble: bool,
    ) -> Self {
        let mut dev = TonexMidi { port_name, input, output, events, fw: PedalFw::CURRENT, redeclare_tx, is_ble };
        for m in &opening {
            let _ = dev.output.send(m);
        }
        let _ = dev.request_fx_state();
        // While the pedal is idle: tells the TX thread at once whether this firmware answers barriers.
        let _ = dev.output.barrier();
        dev
    }

    pub fn is_stalled(&self) -> bool {
        self.output.is_stalled()
    }

    /// Whether messages are still on their way to the pedal (a capture or IR upload under way).
    pub fn is_sending(&self) -> bool {
        self.output.sending()
    }

    pub fn port_name(&self) -> &str {
        &self.port_name
    }

    /// True when this session runs over a Bluetooth LE MIDI transport (beta).
    pub fn is_ble_transport(&self) -> bool {
        self.is_ble
    }

    pub fn poll(&self) -> Option<TonexEvent> {
        self.events.try_recv().ok()
    }

    pub fn poll_timeout(&self, timeout: Duration) -> Option<TonexEvent> {
        self.events.recv_timeout(timeout).ok()
    }

    /// Holds back everything sent after this until the pedal has handled everything sent before
    /// it (see the upload barriers): for bulk writes such as a setlist push.
    pub fn flow_barrier(&mut self) -> Result<()> {
        self.output.barrier().map_err(|e| anyhow!("{e}"))
    }

    /// The legacy PING: asks for telemetry, and keeps the session an editor on every firmware.
    pub fn ping(&mut self) -> Result<()> {
        self.output.send(&proto::ping_msg()).map_err(|e| anyhow!("{e}"))
    }

    /// Asks for the pedal's parameters (answered by [`TonexEvent::Params`]).
    pub fn request_params(&mut self) -> Result<()> {
        // PARAMS_GET (0x2D) -> PARAMS (0x77): v1.3.51+ carries the output modes (ids 37..41).
        self.output.send(&[0xF0, 0x7D, 0x4E, 0x32, 0x2D, 0xF7]).map_err(|e| anyhow!("{e}"))
    }

    /// Asks for legacy slots 0..15's stored name and state (Firmware v1.3.46+; answered by
    /// [`TonexEvent::Presets`]).
    pub fn request_presets(&mut self) -> Result<()> {
        self.output.send(&proto::presets_get_msg()).map_err(|e| anyhow!("{e}"))
    }

    /// Asks for a page of up to 16 preset names starting at `start` (Firmware v1.4.0+; answered
    /// by [`TonexEvent::PresetsPage`]).
    pub fn request_presets_page(&mut self, start: usize, count: usize) -> Result<()> {
        self.output.send(&proto::presets_page_get_msg(start, count)).map_err(|e| anyhow!("{e}"))
    }

    /// Stores `name` as preset `slot`'s display name on the pedal, the name controllers show
    /// (Firmware v1.3.46+; answered by [`TonexEvent::PresetNameAck`]). Made pedal-safe and cut to
    /// 19 characters ([`proto::pedal_name`]).
    pub fn set_preset_name(&mut self, slot: u8, name: &str) -> Result<()> {
        self.output.send(&proto::preset_set_name_msg(slot, name)).map_err(|e| anyhow!("{e}"))
    }

    /// Tells the connection which firmware answered the ping, so parameters and presets go the way
    /// it understands (SysEx from `SYSEX_PARAMS_FW`, CC / Program Change before).
    pub fn set_firmware(&mut self, ver: Option<(u8, u8, u8)>) {
        self.fw = PedalFw(ver);
    }

    pub fn select_slot(&mut self, slot: u8) -> Result<()> {
        self.output.send(&select_slot_msg(self.fw.legacy_cc(), slot)).map_err(|e| anyhow!("{e}"))
    }

    /// Sets pedal parameter `id` (`CC_*`).
    pub fn set_param(&mut self, id: u8, value: u8) -> Result<()> {
        self.output.send(&set_param_msg(self.fw.legacy_cc(), id, value)).map_err(|e| anyhow!("{e}"))
    }

    /// Sends a non-coalesced `0 -> 127 -> 0` pulse on parameter `id` (2 ms between edges) for
    /// edge-triggered latches like Audio Freeze, bypassing `AsyncMidiOut`'s slider-drag coalescer.
    pub fn pulse_param(&mut self, id: u8) -> Result<()> {
        for v in [0, 127, 0] {
            self.output.send_paced(&set_param_msg(self.fw.legacy_cc(), id, v), 2000)?;
        }
        Ok(())
    }

    pub fn save_slot_params(&mut self, slot: u8) -> Result<()> {
        self.output.send(&slot_cmd_msg(slot, 0x20, &[])).map_err(|e| anyhow!("{e}"))
    }

    /// Empties `slot` on the pedal (Firmware v1.3.49+; slot 0 is refused, the active slot is
    /// switched away from first). Answer: [`TonexEvent::ClearAck`].
    pub fn clear_slot(&mut self, slot: u8) -> Result<()> {
        self.output.send(&slot_cmd_msg(slot, 0x4D, &[])).map_err(|e| anyhow!("{e}"))
    }

    pub fn clone_slot(&mut self, src_slot: u8, dst_slot: u8) -> Result<()> {
        self.output
            .send(&clone_slot_msg(src_slot, dst_slot))
            .map_err(|e| anyhow!("{e}"))
    }

    /// Encodes `EXT_STOMP_CFG` (`0x34`). When any target slot is `>= 128`, appends 3 trailing 7-bit
    /// bytes packing the 16 high bits (`bit i = (slots[i] >> 7) & 1`).
    pub fn ext_stomp_cfg_msg(
        count: u8,
        led_mode: u8,
        bank_colors: &[u8; 4],
        slots: &[u8; NUM_SLOTS],
    ) -> Vec<u8> {
        let has_hi = slots.iter().any(|&s| s >= 128);
        let mut msg = Vec::with_capacity(6 + 2 + 4 + NUM_SLOTS + if has_hi { 3 } else { 0 });
        msg.extend_from_slice(&[
            0xF0,
            0x7D,
            0x4E,
            0x32,
            0x34,
            count.clamp(2, NUM_SLOTS as u8),
            led_mode.min(EXT_LED_MODE_MAX),
        ]);
        for i in 0..4 {
            msg.push(bank_colors[i] & 7);
        }
        for i in 0..NUM_SLOTS {
            msg.push(slots[i] & 0x7F);
        }
        if has_hi {
            let mut bits: u16 = 0;
            for (i, &s) in slots.iter().enumerate() {
                if s >= 128 {
                    bits |= 1u16 << i;
                }
            }
            msg.push((bits & 0x7F) as u8);
            msg.push(((bits >> 7) & 0x7F) as u8);
            msg.push(((bits >> 14) & 0x03) as u8);
        }
        msg.push(0xF7);
        msg
    }

    pub fn set_ext_stomp_cfg(
        &mut self,
        count: u8,
        led_mode: u8,
        bank_colors: &[u8; 4],
        slots: &[u8; NUM_SLOTS],
    ) -> Result<()> {
        let msg = Self::ext_stomp_cfg_msg(count, led_mode, bank_colors, slots);
        self.output.send(&msg).map_err(|e| anyhow!("{e}"))
    }

    /// Silently writes a slot's full FX chain, chain order, lanes, split cfg, knobs, color, and route mode
    /// directly into ToneX One RAM without switching away from the currently playing preset!
    #[allow(clippy::too_many_arguments)]
    pub fn write_slot_state(
        &mut self,
        slot: u8,
        gain: u8,
        bass: u8,
        mid: u8,
        treble: u8,
        volume: u8,
        color_idx: u8,
        route_mode: u8,
        order: &[u8; FX_NUM_BLOCKS],
        blocks: &[TonexFxBlock; FX_NUM_BLOCKS],
        lanes: &[u8; FX_NUM_BLOCKS],
        split: &TonexSplitCfg,
        cab_mics: &[TonexCabMicCfg; 2],
    ) -> Result<()> {
        let mut msg = Vec::with_capacity(6 + 8 + FX_NUM_BLOCKS + FX_NUM_BLOCKS * 6 + FX_NUM_BLOCKS + 9 + 24);
        msg.extend_from_slice(&[
            0xF0,
            0x7D,
            0x4E,
            0x32,
            0x35,
            slot & 0x7F,
            gain & 0x7F,
            bass & 0x7F,
            mid & 0x7F,
            treble & 0x7F,
            volume & 0x7F,
            color_idx & 7,
            route_mode & 0x7F, // tonex_out::slot_wire: v1.3.51 output byte, or 0 / 1 for older firmware
        ]);
        for &b in order {
            msg.push(b & 0x0F);
        }
        for fb in blocks {
            msg.push(if fb.enabled { 1 } else { 0 });
            msg.push(fb.model & 0x7F);
            for &pv in &fb.p {
                msg.push(pv & 0x7F);
            }
        }
        for &ln in lanes {
            msg.push(ln & 3);
        }
        msg.extend_from_slice(&[
            if split.enabled { 1 } else { 0 },
            split.split_type & 1,
            split.xover_cc & 0x7F,
            split.level_a & 0x7F,
            split.level_b & 0x7F,
            split.pan_a & 0x7F,
            split.pan_b & 0x7F,
            split.flags & 0x7F,
            split.blend_cc & 0x7F,
        ]);
        for m in cab_mics {
            msg.extend_from_slice(&[
                m.mic1_type & 7,
                m.mic1_pos & 0x7F,
                m.mic1_angle.min(2),
                m.mic1_dist & 0x7F,
                m.mic2_type.min(8),
                m.mic2_pos & 0x7F,
                m.mic2_angle.min(2),
                m.mic2_dist & 0x7F,
                m.mic_blend & 0x7F,
                m.mic2_phase & 1,
                m.room_mix & 0x7F,
                m.flags & 0x7F,
            ]);
        }
        msg.push(0xF7);
        let msg = if slot >= 128 {
            proto::wrap_slot_ext(slot as usize, 0x35, &msg[5..msg.len() - 1])
        } else {
            msg
        };
        self.output.send(&msg).map_err(|e| anyhow!("{e}"))
    }

    pub fn set_cab_mic(&mut self, unit: u8, m: &TonexCabMicCfg) -> Result<()> {
        let msg = [
            0xF0,
            0x7D,
            0x4E,
            0x32,
            0x39,
            unit & 1,
            m.mic1_type & 7,
            m.mic1_pos & 0x7F,
            m.mic1_angle.min(2),
            m.mic1_dist & 0x7F,
            m.mic2_type.min(8),
            m.mic2_pos & 0x7F,
            m.mic2_angle.min(2),
            m.mic2_dist & 0x7F,
            m.mic_blend & 0x7F,
            m.mic2_phase & 1,
            m.room_mix & 0x7F,
            m.flags & 0x7F,
            0xF7,
        ];
        self.output.send(&msg).map_err(|e| anyhow!("{e}"))
    }

    /// Builds a message for commands taking `<slot_or_live> <rest...>`:
    /// - `None` (live) sends `0x7F` directly (NEVER wrapped in `0x6A`).
    /// - `Some(slot)` with `slot < 127` sends `slot` directly (`0x00..0x7E`).
    /// - `Some(slot)` with `slot >= 127` (`127..=149`) ALWAYS wraps in `0x6A <lo7> <hi7> <cmd> ...`.
    pub fn slot_or_live_opt_msg(slot: Option<u8>, inner_cmd: u8, rest: &[u8]) -> Vec<u8> {
        if let Some(s) = slot.filter(|&s| s >= 127) {
            let (lo, _hi) = proto::encode_slot_u14(s as usize);
            let mut p = Vec::with_capacity(1 + rest.len());
            p.push(lo);
            p.extend_from_slice(rest);
            proto::wrap_slot_ext(s as usize, inner_cmd, &p)
        } else {
            let wire = slot.map_or(0x7F, |s| s & 0x7F);
            let mut msg = Vec::with_capacity(7 + rest.len());
            msg.extend_from_slice(&[0xF0, 0x7D, 0x4E, 0x32, inner_cmd, wire]);
            msg.extend_from_slice(rest);
            msg.push(0xF7);
            msg
        }
    }

    /// Builds a message for commands taking `<slot_or_live> <rest...>` where `0x7F` means live preset.
    /// Any concrete slot `>= 128` (`128..=149`) is wrapped in `0x6A`; use [`Self::slot_or_live_opt_msg`]
    /// when targeting slot `127` explicitly so it is never confused with live (`0x7F`).
    pub fn slot_or_live_msg(slot_or_live: u8, inner_cmd: u8, rest: &[u8]) -> Vec<u8> {
        Self::slot_or_live_opt_msg((slot_or_live != 0x7F).then_some(slot_or_live), inner_cmd, rest)
    }

    /// Helper for commands taking `<slot_or_live> <rest...>` where `None` means live preset (`0x7F`)
    /// and `Some(s)` (`0..=149`) always addresses stored slot `s` (`>= 127` wrapped in `0x6A`).
    fn send_slot_or_live_opt(&mut self, slot: Option<u8>, inner_cmd: u8, rest: &[u8]) -> Result<()> {
        let msg = Self::slot_or_live_opt_msg(slot, inner_cmd, rest);
        self.output.send(&msg).map_err(|e| anyhow!("{e}"))
    }

    // ── Firmware v1.6 (`0x6B` host -> pedal) message builders & senders ─────

    pub fn v16_slot_msg(slot: Option<u8>, sub: u8, op: Option<u8>, rest: &[u8]) -> Vec<u8> {
        let slot_lo = slot.map_or(0x7F, |s| s & 0x7F);
        let mut payload = Vec::with_capacity(3 + rest.len());
        payload.push(sub & 0x7F);
        if let Some(o) = op {
            payload.push(o & 0x7F);
        }
        payload.push(slot_lo);
        payload.extend_from_slice(rest);
        if let Some(s) = slot.filter(|&s| s >= 127) {
            proto::wrap_slot_ext(s as usize, SYSEX_V16_CMD, &payload)
        } else {
            let mut msg = Vec::with_capacity(6 + payload.len());
            msg.extend_from_slice(&[0xF0, 0x7D, 0x4E, 0x32, SYSEX_V16_CMD]);
            msg.extend_from_slice(&payload);
            msg.push(0xF7);
            msg
        }
    }

    pub fn v16_get_preset_flags_msg(slot: Option<u8>) -> Vec<u8> {
        Self::v16_slot_msg(slot, V16_SUB_PRESET_FLAGS, Some(0), &[])
    }
    pub fn v16_set_preset_flags_msg(slot: Option<u8>, flags: u16) -> Vec<u8> {
        Self::v16_slot_msg(
            slot,
            V16_SUB_PRESET_FLAGS,
            Some(1),
            &[(flags & 0x7F) as u8, ((flags >> 7) & 0x7F) as u8],
        )
    }
    pub fn v16_get_fx_out_vol_msg(slot: Option<u8>) -> Vec<u8> {
        Self::v16_slot_msg(slot, V16_SUB_FX_OUT_VOL, Some(0), &[0x7F])
    }
    pub fn v16_set_fx_out_vol_msg(slot: Option<u8>, blk: u8, vol: u8) -> Vec<u8> {
        Self::v16_slot_msg(slot, V16_SUB_FX_OUT_VOL, Some(1), &[blk & 0x7F, vol & 0x7F])
    }
    pub fn v16_get_fx_ext_p_msg(slot: Option<u8>, blk: u8) -> Vec<u8> {
        Self::v16_slot_msg(slot, V16_SUB_FX_EXT_P, Some(0), &[blk & 0x7F])
    }
    pub fn v16_set_fx_ext_p_msg(slot: Option<u8>, blk: u8, params: [u8; 4]) -> Vec<u8> {
        Self::v16_slot_msg(
            slot,
            V16_SUB_FX_EXT_P,
            Some(1),
            &[blk & 0x7F, params[0] & 0x7F, params[1] & 0x7F, params[2] & 0x7F, params[3] & 0x7F],
        )
    }
    pub fn v16_get_looper_pos_msg(slot: Option<u8>) -> Vec<u8> {
        Self::v16_slot_msg(slot, V16_SUB_LOOPER_POS, Some(0), &[])
    }
    pub fn v16_set_looper_pos_msg(slot: Option<u8>, pos: u8) -> Vec<u8> {
        Self::v16_slot_msg(slot, V16_SUB_LOOPER_POS, Some(1), &[pos & 0x01])
    }
    pub fn v16_get_fs_mode_cfg_msg() -> Vec<u8> {
        vec![0xF0, 0x7D, 0x4E, 0x32, SYSEX_V16_CMD, V16_SUB_FS_MODE_CFG, 0, 0xF7]
    }
    pub fn v16_set_fs_mode_cfg_msg(cfg: &TonexFsModeCfg) -> Vec<u8> {
        vec![
            0xF0, 0x7D, 0x4E, 0x32, SYSEX_V16_CMD, V16_SUB_FS_MODE_CFG, 1,
            (cfg.mask & 0x1F).max(1),
            cfg.order[0] & 0x7F,
            cfg.order[1] & 0x7F,
            cfg.order[2] & 0x7F,
            cfg.order[3] & 0x7F,
            cfg.order[4] & 0x7F,
            0xF7,
        ]
    }
    pub fn v16_get_fs_hold_cfg_msg() -> Vec<u8> {
        vec![0xF0, 0x7D, 0x4E, 0x32, SYSEX_V16_CMD, V16_SUB_FS_HOLD_CFG, 0, 0xF7]
    }
    pub fn v16_set_fs_hold_cfg_msg(cfg: &TonexFsHoldCfg) -> Vec<u8> {
        vec![
            0xF0, 0x7D, 0x4E, 0x32, SYSEX_V16_CMD, V16_SUB_FS_HOLD_CFG, 1,
            cfg.action.min(7),
            cfg.arg0 & 0x7F,
            0xF7,
        ]
    }
    pub fn v16_get_fs_opts_cfg_msg() -> Vec<u8> {
        vec![0xF0, 0x7D, 0x4E, 0x32, SYSEX_V16_CMD, V16_SUB_FS_OPTS, 0, 0xF7]
    }
    pub fn v16_set_fs_opts_cfg_msg(cfg: &TonexFsOptsCfg) -> Vec<u8> {
        let clean = cfg.sanitized();
        vec![
            0xF0, 0x7D, 0x4E, 0x32, SYSEX_V16_CMD, V16_SUB_FS_OPTS, 1,
            clean.trigger_mode,
            clean.active_action,
            clean.ext_cycle_bank,
            clean.ext_ctrl_mode,
            0xF7,
        ]
    }
    pub fn v16_get_audio_mode_msg() -> Vec<u8> {
        vec![0xF0, 0x7D, 0x4E, 0x32, SYSEX_V16_CMD, V16_SUB_AUDIO_MODE, 0, 0xF7]
    }
    pub fn v16_set_audio_mode_msg(mode: DspAudioMode, save: bool) -> Vec<u8> {
        vec![
            0xF0, 0x7D, 0x4E, 0x32, SYSEX_V16_CMD, V16_SUB_AUDIO_MODE, 1,
            mode.wire(),
            u8::from(save),
            0xF7,
        ]
    }
    pub fn v16_get_bulk_extras_msg(slot: Option<u8>) -> Vec<u8> {
        Self::v16_slot_msg(slot, V16_SUB_BULK_EXTRAS, None, &[])
    }
    pub fn v16_get_env_trig_msg(slot: Option<u8>) -> Vec<u8> {
        Self::v16_slot_msg(slot, V16_SUB_ENV_TRIG, None, &[])
    }
    pub fn v16_set_env_trig_msg(slot: Option<u8>, cfg: &TonexEnvTrigCfg) -> Vec<u8> {
        Self::v16_slot_msg(slot, V16_SUB_ENV_TRIG, Some(1), &cfg.to_wire())
    }
    pub fn v16_get_ext_ctrl_msg(slot: Option<u8>) -> Vec<u8> {
        Self::v16_slot_msg(slot, V16_SUB_EXT_CTRL, Some(0), &[])
    }
    pub fn v16_set_ext_ctrl_msg(slot: Option<u8>, ext_ctrl: Option<TonexKnobTarget>) -> Vec<u8> {
        let payload = match ext_ctrl {
            Some(t) if knob_target_valid(t.block, t.pidx) => [t.block & 0x7F, t.pidx & 0x7F],
            _ => [TonexKnobMap::BUILTIN, 0],
        };
        Self::v16_slot_msg(slot, V16_SUB_EXT_CTRL, Some(1), &payload)
    }
    pub fn v16_get_pedal_fs_msg(slot: Option<u8>) -> Vec<u8> {
        Self::v16_slot_msg(slot, V16_SUB_PEDAL_FS, Some(0), &[])
    }
    pub fn v16_set_pedal_fs_msg(slot: Option<u8>, cfg: &TonexPedalFsCfg) -> Vec<u8> {
        Self::v16_slot_msg(slot, V16_SUB_PEDAL_FS, Some(1), &cfg.to_wire_v2())
    }

    pub fn get_v16_preset_flags(&mut self, slot: Option<u8>) -> Result<()> {
        self.output.send(&Self::v16_get_preset_flags_msg(slot)).map_err(|e| anyhow!("{e}"))
    }
    pub fn set_v16_preset_flags(&mut self, slot: Option<u8>, flags: u16) -> Result<()> {
        self.output.send(&Self::v16_set_preset_flags_msg(slot, flags)).map_err(|e| anyhow!("{e}"))
    }
    pub fn get_v16_fx_out_vol(&mut self, slot: Option<u8>) -> Result<()> {
        self.output.send(&Self::v16_get_fx_out_vol_msg(slot)).map_err(|e| anyhow!("{e}"))
    }
    pub fn set_v16_fx_out_vol(&mut self, slot: Option<u8>, blk: u8, vol: u8) -> Result<()> {
        self.output.send(&Self::v16_set_fx_out_vol_msg(slot, blk, vol)).map_err(|e| anyhow!("{e}"))
    }
    pub fn get_v16_fx_ext_p(&mut self, slot: Option<u8>, blk: u8) -> Result<()> {
        self.output.send(&Self::v16_get_fx_ext_p_msg(slot, blk)).map_err(|e| anyhow!("{e}"))
    }
    pub fn set_v16_fx_ext_p(&mut self, slot: Option<u8>, blk: u8, params: [u8; 4]) -> Result<()> {
        self.output.send(&Self::v16_set_fx_ext_p_msg(slot, blk, params)).map_err(|e| anyhow!("{e}"))
    }
    pub fn get_v16_looper_pos(&mut self, slot: Option<u8>) -> Result<()> {
        self.output.send(&Self::v16_get_looper_pos_msg(slot)).map_err(|e| anyhow!("{e}"))
    }
    pub fn set_v16_looper_pos(&mut self, slot: Option<u8>, pos: u8) -> Result<()> {
        self.output.send(&Self::v16_set_looper_pos_msg(slot, pos)).map_err(|e| anyhow!("{e}"))
    }
    pub fn get_v16_fs_mode_cfg(&mut self) -> Result<()> {
        self.output.send(&Self::v16_get_fs_mode_cfg_msg()).map_err(|e| anyhow!("{e}"))
    }
    pub fn set_v16_fs_mode_cfg(&mut self, cfg: &TonexFsModeCfg) -> Result<()> {
        self.output.send(&Self::v16_set_fs_mode_cfg_msg(cfg)).map_err(|e| anyhow!("{e}"))
    }
    pub fn get_v16_fs_hold_cfg(&mut self) -> Result<()> {
        self.output.send(&Self::v16_get_fs_hold_cfg_msg()).map_err(|e| anyhow!("{e}"))
    }
    pub fn set_v16_fs_hold_cfg(&mut self, cfg: &TonexFsHoldCfg) -> Result<()> {
        self.output.send(&Self::v16_set_fs_hold_cfg_msg(cfg)).map_err(|e| anyhow!("{e}"))
    }
    pub fn get_v16_fs_opts_cfg(&mut self) -> Result<()> {
        self.output.send(&Self::v16_get_fs_opts_cfg_msg()).map_err(|e| anyhow!("{e}"))
    }
    pub fn set_v16_fs_opts_cfg(&mut self, cfg: &TonexFsOptsCfg) -> Result<()> {
        self.output.send(&Self::v16_set_fs_opts_cfg_msg(cfg)).map_err(|e| anyhow!("{e}"))
    }
    pub fn get_v16_audio_mode(&mut self) -> Result<()> {
        self.output.send(&Self::v16_get_audio_mode_msg()).map_err(|e| anyhow!("{e}"))
    }
    pub fn set_v16_audio_mode(&mut self, mode: DspAudioMode, save: bool) -> Result<()> {
        self.output.send(&Self::v16_set_audio_mode_msg(mode, save)).map_err(|e| anyhow!("{e}"))
    }
    pub fn get_v16_bulk_extras(&mut self, slot: Option<u8>) -> Result<()> {
        self.output.send(&Self::v16_get_bulk_extras_msg(slot)).map_err(|e| anyhow!("{e}"))
    }
    pub fn get_v16_env_trig(&mut self, slot: Option<u8>) -> Result<()> {
        self.output.send(&Self::v16_get_env_trig_msg(slot)).map_err(|e| anyhow!("{e}"))
    }
    pub fn set_v16_env_trig(&mut self, slot: Option<u8>, cfg: &TonexEnvTrigCfg) -> Result<()> {
        self.output.send(&Self::v16_set_env_trig_msg(slot, cfg)).map_err(|e| anyhow!("{e}"))
    }
    pub fn get_ext_ctrl(&mut self, slot: Option<u8>) -> Result<()> {
        self.output.send(&Self::v16_get_ext_ctrl_msg(slot)).map_err(|e| anyhow!("{e}"))
    }
    pub fn set_ext_ctrl(&mut self, slot: Option<u8>, ext_ctrl: Option<TonexKnobTarget>) -> Result<()> {
        self.output.send(&Self::v16_set_ext_ctrl_msg(slot, ext_ctrl)).map_err(|e| anyhow!("{e}"))
    }
    pub fn get_pedal_fs(&mut self, slot: Option<u8>) -> Result<()> {
        self.output.send(&Self::v16_get_pedal_fs_msg(slot)).map_err(|e| anyhow!("{e}"))
    }
    pub fn set_pedal_fs(&mut self, slot: Option<u8>, cfg: &TonexPedalFsCfg) -> Result<()> {
        self.output.send(&Self::v16_set_pedal_fs_msg(slot, cfg)).map_err(|e| anyhow!("{e}"))
    }
    pub fn set_all_ext_fs(&mut self, ext_switches: &[(u8, u8); 2]) -> Result<()> {
        self.output.send(&set_all_ext_fs_msg(ext_switches)).map_err(|e| anyhow!("{e}"))
    }
    pub fn get_scenes_meta(&mut self, slot: Option<u8>) -> Result<()> {
        self.output.send(&crate::tonex_scenes::v16_scenes_meta_get_msg(slot)).map_err(|e| anyhow!("{e}"))
    }
    pub fn select_scene(&mut self, scene_idx: u8) -> Result<()> {
        self.output.send(&crate::tonex_scenes::v16_scene_select_msg(scene_idx)).map_err(|e| anyhow!("{e}"))
    }
    pub fn select_slot_scene(&mut self, slot: u8, scene_idx: u8) -> Result<()> {
        self.output
            .send(&crate::tonex_scenes::v16_scene_select_slot_msg(slot, scene_idx))
            .map_err(|e| anyhow!("{e}"))
    }
    pub fn set_startup_scene(&mut self, slot: u8, scene_idx: u8) -> Result<()> {
        self.output
            .send(&crate::tonex_scenes::v16_scene_set_startup_msg(slot, scene_idx))
            .map_err(|e| anyhow!("{e}"))
    }
    pub fn add_scene(&mut self, src_idx: u8) -> Result<()> {
        self.output.send(&crate::tonex_scenes::v16_scene_add_msg(src_idx)).map_err(|e| anyhow!("{e}"))
    }
    pub fn delete_scene(&mut self, scene_idx: u8) -> Result<()> {
        self.output.send(&crate::tonex_scenes::v16_scene_delete_msg(scene_idx)).map_err(|e| anyhow!("{e}"))
    }
    pub fn rename_scene(&mut self, slot: Option<u8>, scene_idx: u8, name: &str) -> Result<()> {
        self.output.send(&crate::tonex_scenes::v16_scene_rename_msg(slot, scene_idx, name)).map_err(|e| anyhow!("{e}"))
    }
    pub fn get_scene_part(&mut self, slot: Option<u8>, scene_idx: u8, part: u8) -> Result<()> {
        self.output.send(&crate::tonex_scenes::v16_scene_part_get_msg(slot, scene_idx, part)).map_err(|e| anyhow!("{e}"))
    }
    pub fn set_scene_part(
        &mut self,
        slot: Option<u8>,
        scene_idx: u8,
        part: u8,
        count: u8,
        active: u8,
        raw_half: &[u8; crate::tonex_scenes::SCENE_PART_RAW],
    ) -> Result<()> {
        self.output
            .send(&crate::tonex_scenes::v16_scene_part_set_msg(slot, scene_idx, part, count, active, raw_half))
            .map_err(|e| anyhow!("{e}"))
    }

    /// Sets per-slot (`Some(0..=149)`) or live (`None`) Delay/Reverb Low & High Cut, Kill Dry, Gate Sidechain,
    /// Delay Ducking, Audio Freeze Motion and the reverb extras (`0x3F`).
    pub fn set_fx_tone_opt(&mut self, slot: Option<u8>, t: &TonexFxToneCfg) -> Result<()> {
        let rest = [
            t.dly_lo_cc & 0x7F,
            t.dly_hi_cc & 0x7F,
            t.rev_lo_cc & 0x7F,
            t.rev_hi_cc & 0x7F,
            t.flags & 0x7F,
            t.dly_duck_cc & 0x7F,
            t.frz_motion_cc & 0x7F,
            t.rev_ext & 0x0F,
        ];
        self.send_slot_or_live_opt(slot, 0x3F, &rest)
    }

    /// Sets per-slot (`0..=149`) or live (`0x7F`) Delay/Reverb Low & High Cut, Kill Dry, Gate Sidechain, Delay Ducking,
    /// Audio Freeze Motion and the reverb extras (`0x3F`; firmware before v1.3.71 ignores the last byte).
    pub fn set_fx_tone(&mut self, slot_or_live: u8, t: &TonexFxToneCfg) -> Result<()> {
        self.set_fx_tone_opt((slot_or_live != 0x7F).then_some(slot_or_live), t)
    }

    /// Sets one 4-Tap unit (`0..=1`) of `Some(slot)` (`0..=149`) or live (`None`) (`0x4B`).
    pub fn set_mtap_unit_opt(&mut self, slot: Option<u8>, unit: u8, u: &TonexMtapUnit) -> Result<()> {
        let mut rest = Vec::with_capacity(1 + 16);
        rest.push(unit & 1);
        rest.extend_from_slice(&u.to_wire());
        self.send_slot_or_live_opt(slot, 0x4B, &rest)
    }

    /// Sets one 4-Tap unit (`0..=1`) of a slot (`0..=149`) or the live preset (`0x7F`) (`0x4B`,
    /// Firmware v1.3.46+; the pedal answers `0x64`). A unit whose block is `MTAP_BLOCK_NONE` frees it.
    pub fn set_mtap_unit(&mut self, slot_or_live: u8, unit: u8, u: &TonexMtapUnit) -> Result<()> {
        self.set_mtap_unit_opt((slot_or_live != 0x7F).then_some(slot_or_live), unit, u)
    }

    /// Sends both 4-Tap units of `Some(slot)` (`0..=149`) or live (`None`).
    pub fn set_mtap_opt(&mut self, slot: Option<u8>, c: &TonexMtapCfg) -> Result<()> {
        for (i, u) in c.units.iter().enumerate() {
            self.set_mtap_unit_opt(slot, i as u8, u)?;
        }
        Ok(())
    }

    /// Sends both 4-Tap units of a preset.
    pub fn set_mtap(&mut self, slot_or_live: u8, c: &TonexMtapCfg) -> Result<()> {
        self.set_mtap_opt((slot_or_live != 0x7F).then_some(slot_or_live), c)
    }

    /// Sets the Dynamic EQ 4-band config of `Some(slot)` (`0..=149`) or live (`None`) (`0x57`).
    pub fn set_dyneq_opt(&mut self, slot: Option<u8>, c: &TonexDynEqCfg) -> Result<()> {
        self.send_slot_or_live_opt(slot, 0x57, &c.to_wire())
    }

    /// Sets the Dynamic EQ 4-band config of a slot (`0..=149`) or the live preset (`0x7F`) (`0x57`,
    /// Firmware v1.3.61+, #33; the pedal answers `0x4C`).
    pub fn set_dyneq(&mut self, slot_or_live: u8, c: &TonexDynEqCfg) -> Result<()> {
        self.set_dyneq_opt((slot_or_live != 0x7F).then_some(slot_or_live), c)
    }

    /// Sets the Dynamic EQ settings of block `block` (`FX_*`) alone, in `Some(slot)` or live (`None`).
    pub fn set_dyneq_block_opt(&mut self, slot: Option<u8>, block: u8, c: &TonexDynEqCfg) -> Result<()> {
        let mut rest = Vec::with_capacity(DYNEQ_WIRE_LEN + 1);
        rest.extend_from_slice(&c.to_wire());
        rest.push(block & 0x7F);
        self.send_slot_or_live_opt(slot, 0x57, &rest)
    }

    /// Sets the Dynamic EQ settings of block `block` (`FX_*`) alone, in a slot (`0..=149`) or the live
    /// preset (`0x7F`) (`0x57` with a block, firmware v1.3.73+, #79; answered by `0x4C`).
    pub fn set_dyneq_block(&mut self, slot_or_live: u8, block: u8, c: &TonexDynEqCfg) -> Result<()> {
        self.set_dyneq_block_opt((slot_or_live != 0x7F).then_some(slot_or_live), block, c)
    }

    /// Sends a preset's Dynamic EQ settings for `Some(slot)` (`0..=149`) or live (`None`).
    pub fn set_dyneq_set_opt(
        &mut self,
        slot: Option<u8>,
        set: &TonexDynEqSet,
        per_block: bool,
        order: &[u8; FX_NUM_BLOCKS],
        fx: &[TonexFxBlock; FX_NUM_BLOCKS],
    ) -> Result<()> {
        if !per_block {
            return self.set_dyneq_opt(slot, &set.shared(order, fx));
        }
        self.set_dyneq_opt(slot, &set.preset)?;
        for (b, cfg) in set.blocks.iter().enumerate() {
            if let Some(cfg) = cfg {
                self.set_dyneq_block_opt(slot, b as u8, cfg)?;
            }
        }
        Ok(())
    }

    /// Sends a preset's Dynamic EQ settings: the preset's, then each block's own (`per_block`,
    /// firmware v1.3.73+). Without `per_block` the firmware plays one setting on every block: the one
    /// of the first Dynamic EQ block in chain order.
    pub fn set_dyneq_set(
        &mut self,
        slot_or_live: u8,
        set: &TonexDynEqSet,
        per_block: bool,
        order: &[u8; FX_NUM_BLOCKS],
        fx: &[TonexFxBlock; FX_NUM_BLOCKS],
    ) -> Result<()> {
        self.set_dyneq_set_opt((slot_or_live != 0x7F).then_some(slot_or_live), set, per_block, order, fx)
    }

    /// Queries the Dynamic EQ 4-band config of `Some(slot)` (`0..=149`) or live (`None`) (`0x58`).
    pub fn request_dyneq_opt(&mut self, slot: Option<u8>) -> Result<()> {
        self.send_slot_or_live_opt(slot, 0x58, &[])
    }

    /// Queries the Dynamic EQ 4-band config of a slot (`0..=149`) or the live preset (`0x7F`) (`0x58`,
    /// Firmware v1.3.61+, #33; answered by `0x4C`).
    pub fn request_dyneq(&mut self, slot_or_live: u8) -> Result<()> {
        self.request_dyneq_opt((slot_or_live != 0x7F).then_some(slot_or_live))
    }

    /// Sets per-block NAM metadata calibration for `Some(slot)` (`0..=149`) or live (`None`) (`0x59`).
    pub fn set_nam_cal_opt(&mut self, slot: Option<u8>, c: &TonexNamCalCfg) -> Result<()> {
        self.send_slot_or_live_opt(slot, 0x59, &c.to_wire())
    }

    /// Sets per-block NAM metadata calibration for a slot (`0..=149`) or live (`0x7F`) (`0x59`,
    /// Firmware v1.3.62+; answered by `0x4D`).
    pub fn set_nam_cal(&mut self, slot_or_live: u8, c: &TonexNamCalCfg) -> Result<()> {
        self.set_nam_cal_opt((slot_or_live != 0x7F).then_some(slot_or_live), c)
    }

    /// Queries per-block NAM metadata calibration for `Some(slot)` or live (`None`) (`0x5A`).
    pub fn request_nam_cal_opt(&mut self, slot: Option<u8>) -> Result<()> {
        self.send_slot_or_live_opt(slot, 0x5A, &[])
    }

    /// Queries per-block NAM metadata calibration (`0x5A`, Firmware v1.3.62+; answered by `0x4D`).
    pub fn request_nam_cal(&mut self, slot_or_live: u8) -> Result<()> {
        self.request_nam_cal_opt((slot_or_live != 0x7F).then_some(slot_or_live))
    }

    /// Sets independent HP/LP cuts + slopes for one EQ block (`blk`) in `Some(slot)` or live (`None`) (`0x5B`).
    pub fn set_eq_block_cut_opt(
        &mut self,
        slot: Option<u8>,
        blk: u8,
        lo_cc: u8,
        hi_cc: u8,
        lo_slope: u8,
        hi_slope: u8,
    ) -> Result<()> {
        let slopes = (lo_slope & 3) | ((hi_slope & 3) << 2);
        self.send_slot_or_live_opt(
            slot,
            0x5B,
            &[blk & 0x0F, lo_cc & 0x7F, hi_cc & 0x7F, slopes & 0x0F],
        )
    }

    /// Sets independent HP/LP cuts + slopes for one EQ block (`blk`) in a slot or live (`0x5B`,
    /// Firmware v1.3.62+; answered by `0x4E`).
    pub fn set_eq_block_cut(
        &mut self,
        slot_or_live: u8,
        blk: u8,
        lo_cc: u8,
        hi_cc: u8,
        lo_slope: u8,
        hi_slope: u8,
    ) -> Result<()> {
        self.set_eq_block_cut_opt((slot_or_live != 0x7F).then_some(slot_or_live), blk, lo_cc, hi_cc, lo_slope, hi_slope)
    }

    /// Queries extra per-EQ-slot HP/LP cuts for `Some(slot)` or live (`None`) (`0x5C`).
    pub fn request_eq_block_cuts_opt(&mut self, slot: Option<u8>) -> Result<()> {
        self.send_slot_or_live_opt(slot, 0x5C, &[])
    }

    /// Queries extra per-EQ-slot HP/LP cuts (`0x5C`, Firmware v1.3.62+; answered by `0x4E`).
    pub fn request_eq_block_cuts(&mut self, slot_or_live: u8) -> Result<()> {
        self.request_eq_block_cuts_opt((slot_or_live != 0x7F).then_some(slot_or_live))
    }

    /// Every block's beat division of `Some(slot)` (`0..=149`) or live (`None`) (`0x4F` 03).
    pub fn set_tempo_sync_opt(&mut self, slot: Option<u8>, c: &crate::tonex_tempo::TonexTempoCfg) -> Result<()> {
        self.output.send(&crate::tonex_tempo::msg_set_all_opt(slot, c)).map_err(|e| anyhow!("{e}"))
    }

    /// Every block's beat division of a slot (`0..=149`) or the live preset (`0x7F`) (`0x4F` 03,
    /// Firmware v1.3.52+; the pedal answers with the `0x73` dump).
    pub fn set_tempo_sync(&mut self, slot_or_live: u8, c: &crate::tonex_tempo::TonexTempoCfg) -> Result<()> {
        self.set_tempo_sync_opt((slot_or_live != 0x7F).then_some(slot_or_live), c)
    }

    /// The pedal's BPM (`0x4F` 00, Firmware v1.3.52+).
    pub fn set_bpm(&mut self, bpm: f32) -> Result<()> {
        self.output.send(&crate::tonex_tempo::msg_set_bpm(bpm)).map_err(|e| anyhow!("{e}"))
    }

    /// One tap: the pedal counts it (`0x4F` 01, Firmware v1.3.52+).
    pub fn tap_tempo(&mut self) -> Result<()> {
        self.output.send(&crate::tonex_tempo::msg_tap()).map_err(|e| anyhow!("{e}"))
    }

    /// Exact SysEx message for Beat One downbeat reset (`0x4F 04`, Firmware v1.4.7+).
    pub fn beat_one_msg() -> [u8; 8] {
        [0xF0, 0x7D, 0x4E, 0x32, 0x4F, 0x04, 0x01, 0xF7]
    }

    /// Resets the pedal's beat clock to Beat 1 (`0x4F` 04 01, Firmware v1.4.7+).
    pub fn beat_one(&mut self) -> Result<()> {
        self.output.send(&Self::beat_one_msg()).map_err(|e| anyhow!("{e}"))
    }

    /// Builds the `0x3B` Multi-Band EQ SysEx message for `Some(slot)` (`0..=149`) or `None` (live).
    /// `Some(127)` wraps in `0x6A` so it never collides with live (`0x7F`).
    pub fn set_eq_ext_opt_msg(
        slot: Option<u8>,
        block: Option<usize>,
        eq_bytes: &[u8; 32],
        cuts: [u8; 2],
        per_block: bool,
    ) -> Vec<u8> {
        let mut rest = Vec::with_capacity(35);
        for &b in eq_bytes {
            rest.push(b & 0x7F);
        }
        rest.push(cuts[0] & 0x7F);
        rest.push(cuts[1] & 0x7F);
        if let Some(b) = block.filter(|&b| per_block && b < FX_NUM_BLOCKS) {
            rest.push((b as u8) & 0x7F);
        }
        Self::slot_or_live_opt_msg(slot, 0x3B, &rest)
    }

    /// Builds the `0x3B` Multi-Band EQ SysEx message. When `block` is `Some(b)` and `per_block` is
    /// true (firmware v1.3.77+, #92), appends the trailing block byte (36-byte payload).
    pub fn set_eq_ext_msg(
        slot_or_live: u8,
        block: Option<usize>,
        eq_bytes: &[u8; 32],
        cuts: [u8; 2],
        per_block: bool,
    ) -> Vec<u8> {
        Self::set_eq_ext_opt_msg((slot_or_live != 0x7F).then_some(slot_or_live), block, eq_bytes, cuts, per_block)
    }

    /// Sends the 32-byte 7-bit clean 10-band Graphic / 3- & 10-band Parametric EQ config (`0x3B`).
    /// `slot_or_live`: `0..=15` for per-slot write, or `0x7F` for live active slot update.
    /// Sets a slot's (0..15) or the live preset's (0x7F) multi-band EQ block plus its
    /// Low Cut / High Cut (`cuts`: 0 / 127 = off; Firmware v1.2.11+, ignored by older firmware).
    pub fn set_eq_ext(&mut self, slot_or_live: u8, eq_bytes: &[u8; 32], cuts: [u8; 2]) -> Result<()> {
        self.set_eq_ext_block(slot_or_live, None, eq_bytes, cuts)
    }

    /// Sets the Multi-Band EQ config for `block` in `Some(slot)` (`0..=149`) or live (`None`).
    pub fn set_eq_ext_block_opt(
        &mut self,
        slot: Option<u8>,
        block: Option<usize>,
        eq_bytes: &[u8; 32],
        cuts: [u8; 2],
    ) -> Result<()> {
        let msg = Self::set_eq_ext_opt_msg(slot, block, eq_bytes, cuts, self.fw.eq_per_block());
        self.output.send(&msg).map_err(|e| anyhow!("{e}"))
    }

    /// Sets the Multi-Band EQ config for `block` (or the preset default when `block` is `None`),
    /// appending the trailing block byte when `block` is `Some` and firmware supports it (`v1.3.77+`).
    pub fn set_eq_ext_block(
        &mut self,
        slot_or_live: u8,
        block: Option<usize>,
        eq_bytes: &[u8; 32],
        cuts: [u8; 2],
    ) -> Result<()> {
        self.set_eq_ext_block_opt((slot_or_live != 0x7F).then_some(slot_or_live), block, eq_bytes, cuts)
    }

    /// Asks whether the firmware installed in flash is the one running (Firmware v1.2.14+; the
    /// pedal compares in slices so audio keeps running) -> [`TonexEvent::InstalledFirmware`].
    /// The firmware's codec diagnostic (`0x02`); from v1.3.74 its reply ends with the board check
    /// ([`TonexEvent::BoardCheck`]).
    pub fn request_board_check(&mut self) -> Result<()> {
        self.output.send(&[0xF0, 0x7D, 0x4E, 0x32, 0x02, 0xF7]).map_err(|e| anyhow!("{e}"))
    }

    pub fn request_installed_match(&mut self) -> Result<()> {
        self.output.send(&[0xF0, 0x7D, 0x4E, 0x32, 0x4A, 0xF7]).map_err(|e| anyhow!("{e}"))
    }

    /// SDRAM status & march check (Firmware v1.3.19+).
    pub fn request_sdram_status(&mut self) -> Result<()> {
        self.output.send(&[0xF0, 0x7D, 0x4E, 0x32, 0x09, 0xF7]).map_err(|e| anyhow!("{e}"))
    }

    /// Asks for the USB audio setting and link ([`USB_AUDIO_FW`]). Answer: [`TonexEvent::UsbAudio`].
    pub fn request_usb_audio(&mut self) -> Result<()> {
        self.output.send(&usb_audio_msg(None)).map_err(|e| anyhow!("{e}"))
    }

    /// Saves the USB audio setting on the pedal ([`USB_AUDIO_FW`]). When it changes, the pedal
    /// answers ([`TonexEvent::UsbAudio`]), then leaves the USB bus for about half a second and
    /// comes back as the other device: this MIDI connection ends and a new one starts.
    pub fn set_usb_audio_mode(&mut self, mode: UsbAudioMode) -> Result<()> {
        self.output.send(&usb_audio_msg(Some(mode as u8))).map_err(|e| anyhow!("{e}"))
    }

    /// Asks for the read-only hardware report (`PedalFw::hw_check`). Answer: [`TonexEvent::HwReport`].
    pub fn request_hw_report(&mut self) -> Result<()> {
        self.output.send(&hw_msg(&[0])).map_err(|e| anyhow!("{e}"))
    }

    /// Sets each LED's colour order (BASS, MID, TREBLE, ALT), and saves it on the pedal with `save`
    /// when OpenRig is installed (`PedalFw::hw_check`). Answer: [`TonexEvent::LedOrder`].
    pub fn set_led_order(&mut self, orders: [u8; 4], save: bool) -> Result<()> {
        let o = orders.map(|v| v.min(5));
        self.output.send(&hw_msg(&[1, o[0], o[1], o[2], o[3], save as u8])).map_err(|e| anyhow!("{e}"))
    }

    /// Asks for each LED's colour order. Answer: [`TonexEvent::LedOrder`] with `saved: None`.
    pub fn request_led_order(&mut self) -> Result<()> {
        self.output.send(&hw_msg(&[2])).map_err(|e| anyhow!("{e}"))
    }

    /// Lights all four LEDs in palette colour `color` (0 green, 1 blue, 2 red, 3 yellow, 4 cyan,
    /// 5 magenta, 6 white) for `ticks` x 10 ms (0 = until released), or gives them back to the
    /// pedal with `None` (LED_SET 0x06).
    pub fn set_led_override(&mut self, color: Option<u8>, ticks: u16) -> Result<()> {
        let m = match color {
            Some(c) => vec![0xF0, 0x7D, 0x4E, 0x32, 0x06, c & 7, ((ticks >> 7) & 0x7F) as u8, (ticks & 0x7F) as u8, 0xF7],
            None => vec![0xF0, 0x7D, 0x4E, 0x32, 0x06, 7, 0xF7],
        };
        self.output.send(&m).map_err(|e| anyhow!("{e}"))
    }

    /// Starts, or keeps going for 3 s, the live spectrum of `block`'s input and output; `None`
    /// stops it ([`SPECTRUM_FW`], answers [`TonexEvent::Spectrum`]).
    pub fn request_spectrum(&mut self, block: Option<u8>) -> Result<()> {
        self.output.send(&spectrum_msg(block)).map_err(|e| anyhow!("{e}"))
    }

    /// Sets the live SysEx stream subscription bitmask (`tonex_proto::CMD_SUBSCRIBE`, `0x29`).
    pub fn subscribe(&mut self, streams: u8) -> Result<()> {
        self.output
            .send(&crate::tonex_proto::subscribe_msg(streams))
            .map_err(|e| anyhow!("{e}"))
    }

    /// Switches `block` to `model` with the pedal's rules and per-type memory ([`TYPE_FW`]);
    /// `by_category` brings back the type of that category the block played last in the preset.
    /// Answers [`TonexEvent::TypeSwitched`].
    pub fn set_block_type(&mut self, block: u8, model: u8, by_category: bool) -> Result<()> {
        self.output.send(&set_block_type_msg(block, model, by_category)).map_err(|e| anyhow!("{e}"))
    }

    /// Asks for the type memory of `slot`, or of the live preset ([`TonexEvent::TypeMem`]).
    pub fn request_type_mem(&mut self, slot: Option<u8>) -> Result<()> {
        self.output.send(&type_mem_get_msg(slot)).map_err(|e| anyhow!("{e}"))
    }

    /// Replaces the type memory of `slot`, or of the live preset, with `records` ([`TYPE_FW`]).
    pub fn put_type_mem(&mut self, slot: Option<u8>, records: &[TypeMemRecord]) -> Result<()> {
        for m in type_mem_put_msgs(slot, records) {
            self.output.send(&m).map_err(|e| anyhow!("{e}"))?;
        }
        Ok(())
    }

    /// Call SDRAM cold-code ping stub (Firmware v1.3.19+).
    pub fn request_cold_ping(&mut self) -> Result<()> {
        self.output.send(&[0xF0, 0x7D, 0x4E, 0x32, 0x0A, 0xF7]).map_err(|e| anyhow!("{e}"))
    }

    /// On-pedal SDRAM 3-loop looper control (Firmware v1.3.20+): `op` is one of the `LOOPER_*`
    /// constants, `a` a loop 0..2 (3 = the selected one), `b` a level 0..127.
    pub fn looper_cmd(&mut self, op: u8, a: u8, b: u8) -> Result<()> {
        self.output
            .send(&[0xF0, 0x7D, 0x4E, 0x32, 0x0B, op & 0x7F, a & 0x7F, b & 0x7F, 0xF7])
            .map_err(|e| anyhow!("{e}"))
    }

    /// Marks `slot` as holding unsaved edits in the pedal's RAM (`true`) or saved (`false`): a
    /// flash save then keeps the slot's saved copy (Firmware v1.2.12+; ignored by older firmware).
    pub fn set_slot_draft(&mut self, slot: u8, draft: bool) -> Result<()> {
        self.output.send(&slot_cmd_msg(slot, 0x3E, &[draft as u8])).map_err(|e| anyhow!("{e}"))
    }

    /// Sets the persistent Stomp Lock bitmask (bit `blk` = preserve that block's ON/OFF state across
    /// preset switches; persisted on pedal, Firmware v1.3.27+).
    pub fn set_stomp_lock_mask(&mut self, mask: u16) -> Result<()> {
        self.output
            .send(&[
                0xF0,
                0x7D,
                0x4E,
                0x32,
                0x3D,
                (mask & 0x7F) as u8,
                ((mask >> 7) & 0x7F) as u8,
                0xF7,
            ])
            .map_err(|e| anyhow!("{e}"))
    }

    /// Sets `Some(slot)` (`0..=149`) or live (`None`) knob assignments (`0x3C`).
    pub fn set_knob_map_opt(&mut self, slot: Option<u8>, wire: &[u8; 16]) -> Result<()> {
        let mut clean = [0u8; 16];
        for i in 0..16 {
            clean[i] = wire[i] & 0x7F;
        }
        self.send_slot_or_live_opt(slot, 0x3C, &clean)
    }

    /// Sets a slot's (0..149) or the live preset's (0x7F) knob assignments (Firmware v1.2.10+;
    /// trailing 4 bytes carry Main / ALT Main on v1.3.10+ and are ignored by older firmware).
    pub fn set_knob_map(&mut self, slot_or_live: u8, wire: &[u8; 16]) -> Result<()> {
        self.set_knob_map_opt((slot_or_live != 0x7F).then_some(slot_or_live), wire)
    }

    pub fn set_split_cfg(&mut self, split: &TonexSplitCfg, lanes: &[u8; FX_NUM_BLOCKS]) -> Result<()> {
        let mut msg = Vec::with_capacity(6 + 9 + FX_NUM_BLOCKS);
        msg.extend_from_slice(&[
            0xF0,
            0x7D,
            0x4E,
            0x32,
            0x38,
            if split.enabled { 1 } else { 0 },
            split.split_type & 1,
            split.xover_cc & 0x7F,
            split.level_a & 0x7F,
            split.level_b & 0x7F,
            split.pan_a & 0x7F,
            split.pan_b & 0x7F,
            split.flags & 0x7F,
            split.blend_cc & 0x7F,
        ]);
        for &ln in lanes {
            msg.push(ln & 3);
        }
        msg.push(0xF7);
        self.output.send(&msg).map_err(|e| anyhow!("{e}"))
    }

    pub fn request_fx_state(&mut self) -> Result<()> {
        self.output.send(&[0xF0, 0x7D, 0x4E, 0x32, 0x33, 0xF7]).map_err(|e| anyhow!("{e}"))
    }

    pub fn set_fx_param(&mut self, block: u8, pidx: u8, val: u8) -> Result<()> {
        self.output
            .send(&[0xF0, 0x7D, 0x4E, 0x32, 0x30, block & 0x0F, pidx & 0x03, val & 0x7F, 0xF7])
            .map_err(|e| anyhow!("{e}"))
    }

    pub fn set_fx_enable(&mut self, block: u8, enabled: bool) -> Result<()> {
        self.output
            .send(&[0xF0, 0x7D, 0x4E, 0x32, 0x31, block & 0x0F, if enabled { 1 } else { 0 }, 0xF7])
            .map_err(|e| anyhow!("{e}"))
    }

    pub fn set_fx_model(&mut self, block: u8, model: u8) -> Result<()> {
        self.output
            .send(&[0xF0, 0x7D, 0x4E, 0x32, 0x37, block & 0x0F, model & 0x7F, 0xF7])
            .map_err(|e| anyhow!("{e}"))
    }

    /// Uploads all ToneX One MIDI mappings into the ToneX One's onboard 64-entry standalone table
    /// (`cmd 0x36`) so a plugged-in USB-MIDI controller controls the pedal without a PC!
    /// Replaces the pedal's MIDI mapping table with the mappings of `map` it can run itself
    /// ([`pedal_map_entry`]), up to [`pedal_midi_map_cap`] (256 scoped on v1.4.44+, 64 Global on
    /// older firmware). Returns how many were sent.
    ///
    /// `lights` (Firmware v1.3.0+): also send each mapping's light values, so a controller plugged
    /// into the pedal lights its pads like it does on the computer; `lit` = the value for mappings
    /// without their own (the controller's usual "lit" value).
    pub fn sync_midi_map(&mut self, map: &crate::map::MidiMap, lights: bool, lit: u8) -> Result<usize> {
        if self.fw.midi_map_v2() {
            self.output
                .send(&[0xF0, 0x7D, 0x4E, 0x32, SYSEX_V16_CMD, V16_SUB_MIDI_MAP, 0x00, 0xF7])
                .map_err(|e| anyhow!("{e}"))?;
            let mut count = 0usize;
            for (m, stored) in map.mappings.iter().zip(pedal_stored(map, self.fw)) {
                let Some((action, arg0, arg1)) = stored.then(|| pedal_map_entry(&m.target)).flatten() else { continue };
                let arg1 = pedal_map_arg1(m, arg1);
                let (msg_type, ch, num) = pedal_control(m.control);
                let (slo, shi) = encode_midi_scope(m.preset_slot);
                let (fb_flags, fb_on, fb_off) = if lights && target_has_state(&m.target) {
                    let l = map.light_for(m, lit);
                    (1u8, l.on & 0x7F, l.off & 0x7F)
                } else {
                    (0u8, 0u8, 0u8)
                };
                let pkt = [
                    0xF0, 0x7D, 0x4E, 0x32, SYSEX_V16_CMD, V16_SUB_MIDI_MAP, 0x01,
                    msg_type, ch, num, action, arg0, arg1, slo, shi, fb_flags, fb_on, fb_off, 0xF7,
                ];
                self.output.send(&pkt).map_err(|e| anyhow!("{e}"))?;
                count += 1;
                if count % 32 == 0 {
                    self.output.barrier().map_err(|e| anyhow!("{e}"))?;
                }
            }
            return Ok(count);
        }
        self.output
            .send(&[0xF0, 0x7D, 0x4E, 0x32, 0x36, 0x00, 0xF7])
            .map_err(|e| anyhow!("{e}"))?;
        let mut count = 0usize;
        for (m, stored) in map.mappings.iter().zip(pedal_stored(map, self.fw)) {
            let Some((action, arg0, arg1)) = stored.then(|| pedal_map_entry(&m.target)).flatten() else { continue };
            let arg1 = pedal_map_arg1(m, arg1);
            let (msg_type, ch, num) = pedal_control(m.control);
            let pkt = [0xF0, 0x7D, 0x4E, 0x32, 0x36, 0x01, msg_type, ch, num, action, arg0, arg1, 0xF7];
            self.output.send(&pkt).map_err(|e| anyhow!("{e}"))?;
            if lights && target_has_state(&m.target) {
                let l = map.light_for(m, lit);
                let pkt = [0xF0, 0x7D, 0x4E, 0x32, 0x36, 0x04, msg_type, ch, num, 1, l.on & 0x7F, l.off & 0x7F, 0xF7];
                self.output.send(&pkt).map_err(|e| anyhow!("{e}"))?;
            }
            count += 1;
        }
        Ok(count)
    }

    /// Asks for entry `index` of the pedal's MIDI mapping table (Firmware v1.3.0+ legacy `0x36 5`,
    /// or v1.4.44+ scoped `0x6B 0x0F 4`; answered by [`TonexEvent::MidiMapEntry`]).
    pub fn request_midi_map_entry(&mut self, index: u16) -> Result<()> {
        if self.fw.midi_map_v2() {
            let lo = (index & 0x7F) as u8;
            let hi = ((index >> 7) & 0x7F) as u8;
            self.output
                .send(&[0xF0, 0x7D, 0x4E, 0x32, SYSEX_V16_CMD, V16_SUB_MIDI_MAP, 0x04, lo, hi, 0xF7])
                .map_err(|e| anyhow!("{e}"))
        } else {
            self.output
                .send(&[0xF0, 0x7D, 0x4E, 0x32, 0x36, 0x05, (index & 0x7F) as u8, 0xF7])
                .map_err(|e| anyhow!("{e}"))
        }
    }

    /// Saves the pedal's MIDI mapping table to flash, presets untouched (Firmware v1.2.15+ legacy
    /// `0x36 3`, or v1.4.44+ `0x6B 0x0F 3`; answered by [`TonexEvent::MidiMapSaved`]). The pedal
    /// only does it when it was started from flash, and only writes when the table changed.
    pub fn save_midi_map(&mut self) -> Result<()> {
        if self.fw.midi_map_v2() {
            self.output
                .send(&[0xF0, 0x7D, 0x4E, 0x32, SYSEX_V16_CMD, V16_SUB_MIDI_MAP, 0x03, 0xF7])
                .map_err(|e| anyhow!("{e}"))
        } else {
            self.output
                .send(&[0xF0, 0x7D, 0x4E, 0x32, 0x36, 0x03, 0xF7])
                .map_err(|e| anyhow!("{e}"))
        }
    }

    /// Asks for the auto-save setting (Firmware v1.3.6+; answered by [`TonexEvent::AutosaveState`],
    /// older firmware doesn't answer).
    pub fn request_autosave_state(&mut self) -> Result<()> {
        self.output.send(&[0xF0, 0x7D, 0x4E, 0x32, 0x22, 0xF7]).map_err(|e| anyhow!("{e}"))
    }

    /// Asks for the auto-save setting for slot page `page` (`0..=9`, 16 slots/page; FW v1.4.0+).
    pub fn request_autosave_state_page(&mut self, page: u8) -> Result<()> {
        if page == 0 {
            self.request_autosave_state()
        } else {
            self.output.send(&[0xF0, 0x7D, 0x4E, 0x32, 0x22, page & 0x7F, 0xF7]).map_err(|e| anyhow!("{e}"))
        }
    }

    /// Turns auto-save of edits made on the pedal on or off; kept in the pedal's flash.
    pub fn set_autosave(&mut self, enabled: bool) -> Result<()> {
        self.output.send(&[0xF0, 0x7D, 0x4E, 0x32, 0x23, enabled as u8, 0xF7]).map_err(|e| anyhow!("{e}"))
    }

    /// Tells the pedal OpenRig took in the presets of `mask` it saved on its own.
    pub fn autosave_taken(&mut self, mask: u16) -> Result<()> {
        let m = [(mask & 0x7F) as u8, ((mask >> 7) & 0x7F) as u8, ((mask >> 14) & 0x03) as u8];
        self.output.send(&[0xF0, 0x7D, 0x4E, 0x32, 0x24, m[0], m[1], m[2], 0xF7]).map_err(|e| anyhow!("{e}"))
    }

    /// Tells the pedal OpenRig took in the presets of `mask` on slot page `page` (`0..=9`; FW v1.4.0+).
    pub fn autosave_taken_page(&mut self, mask: u16, page: u8) -> Result<()> {
        if page == 0 {
            self.autosave_taken(mask)
        } else {
            let m = [(mask & 0x7F) as u8, ((mask >> 7) & 0x7F) as u8, ((mask >> 14) & 0x03) as u8];
            self.output
                .send(&[0xF0, 0x7D, 0x4E, 0x32, 0x24, m[0], m[1], m[2], page & 0x7F, 0xF7])
                .map_err(|e| anyhow!("{e}"))
        }
    }

    /// Asks for slot `slot`'s preset as stored on the pedal (answered by [`TonexEvent::SlotState`]).
    pub fn request_slot_state(&mut self, slot: u8) -> Result<()> {
        self.output.send(&slot_cmd_msg(slot, 0x25, &[])).map_err(|e| anyhow!("{e}"))
    }

    /// Flushes the pedal's entire RAM preset bank to QSPI flash once (`0x54`, FW v1.3.60+).
    /// Answered by [`TonexEvent::FlushPersistAck`]. Safe in RAM-only mode (returns status 1).
    pub fn flush_persist(&mut self) -> Result<()> {
        self.output.send(&[0xF0, 0x7D, 0x4E, 0x32, 0x54, 0xF7]).map_err(|e| anyhow!("{e}"))
    }

    /// Queries the stored capture & IR metadata (names, lengths, scales) of `slot` (`0x55`, FW v1.3.60+).
    /// Answered by [`TonexEvent::SlotAssetInfo`].
    pub fn request_slot_asset_info(&mut self, slot: u8) -> Result<()> {
        self.output.send(&slot_cmd_msg(slot, 0x55, &[])).map_err(|e| anyhow!("{e}"))
    }

    /// Reads a chunk (up to 256 raw bytes) of a slot's stored capture/IR (`0x56`, FW v1.3.60+).
    /// `kind`: `0 = NAM1`, `1 = NAM2`, `2 = CAB1 IR`, `3 = CAB2 IR`. Answered by [`TonexEvent::SlotAssetChunk`].
    pub fn request_slot_asset_chunk(&mut self, slot: u8, kind: u8, offset: u16, len: u16) -> Result<()> {
        let off = offset & 0x3FFF;
        let len = len.min(256) & 0x3FFF;
        let rest = [
            kind & 0x03,
            ((off >> 7) & 0x7F) as u8,
            (off & 0x7F) as u8,
            ((len >> 7) & 0x7F) as u8,
            (len & 0x7F) as u8,
        ];
        self.output.send(&slot_cmd_msg(slot, 0x56, &rest)).map_err(|e| anyhow!("{e}"))
    }

    pub fn set_fx_order(&mut self, order: &[u8; FX_NUM_BLOCKS]) -> Result<()> {
        let mut msg = [0u8; 6 + FX_NUM_BLOCKS];
        msg[0] = 0xF0;
        msg[1] = 0x7D;
        msg[2] = 0x4E;
        msg[3] = 0x32;
        msg[4] = 0x32;
        for (i, &b) in order.iter().enumerate() {
            msg[5 + i] = b & 0x0F;
        }
        msg[5 + FX_NUM_BLOCKS] = 0xF7;
        self.output.send(&msg).map_err(|e| anyhow!("{e}"))
    }

    pub fn clear_nam2(&mut self, slot: u8) -> Result<()> {
        self.output.send(&slot_cmd_msg(slot, 0x14, &[])).map_err(|e| anyhow!("{e}"))
    }

    pub fn clear_ir_unit(&mut self, slot: u8, cab_unit: u8) -> Result<()> {
        self.output
            .send(&slot_cmd_msg(slot, 0x17, &[cab_unit & 1]))
            .map_err(|e| anyhow!("{e}"))
    }

    /// Streams a 1024-sample int16 + float32-scale Cabinet IR to `slot` (`cab_unit`: 0=CAB1, 1=CAB2).
    pub fn upload_ir_unit(
        &mut self,
        slot: u8,
        cab_unit: u8,
        name: &str,
        pcm: &[i16; CAB_IR_SAMPLES],
        scale: f32,
        silent: bool,
    ) -> Result<()> {
        self.upload_ir_raw(slot, cab_unit & 1, name, pcm, scale, silent)
    }

    /// Streams a 2048-sample long IR to `slot`'s CAB 1 (Firmware v1.2.11+); its second half takes
    /// the slot's CAB 2 IR, and CAB 2 is switched off unless `silent`.
    pub fn upload_ir_long(&mut self, slot: u8, name: &str, pcm: &[i16], scale: f32, silent: bool) -> Result<()> {
        if pcm.len() != CAB_IR_LONG_SAMPLES {
            bail!("expected {CAB_IR_LONG_SAMPLES} samples, got {}", pcm.len());
        }
        self.upload_ir_raw(slot, 0x02, name, pcm, scale, silent)
    }

    /// `unit` byte: 0 / 1 = CAB 1 / CAB 2, 0x02 = long IR (CAB 1).
    fn upload_ir_raw(&mut self, slot: u8, unit: u8, name: &str, pcm: &[i16], scale: f32, silent: bool) -> Result<()> {
        let slot_idx = slot;
        let (slot_lo, _slot_hi) = proto::encode_slot_u14(slot_idx as usize);
        let commit_slot = (slot_lo & 0x3F) | if silent { 0x40 } else { 0 };
        let mut raw = Vec::with_capacity(4 + pcm.len() * 2);
        raw.extend_from_slice(&scale.to_le_bytes());
        for &s in pcm {
            raw.extend_from_slice(&s.to_le_bytes());
        }

        // 1. UPLOAD_BEGIN_IR (0x15 <slot> <cab_unit> [name...])
        let mut begin_payload = vec![slot_lo, unit];
        begin_payload.extend_from_slice(proto::pedal_name(name, PRESET_NAME_MAX).as_bytes());
        let begin = if slot_idx >= 128 {
            proto::wrap_slot_ext(slot_idx as usize, 0x15, &begin_payload)
        } else {
            let mut m = Vec::with_capacity(6 + begin_payload.len());
            m.extend_from_slice(&[0xF0, 0x7D, 0x4E, 0x32, 0x15]);
            m.extend_from_slice(&begin_payload);
            m.push(0xF7);
            m
        };
        self.output.send_paced(&begin, 600).map_err(|e| anyhow!("{e}"))?;

        // 2. UPLOAD_CHUNK (reuses 0x11)
        const CHUNK_RAW: usize = 168;
        let mut payload = Vec::with_capacity(204);
        for (idx, chunk) in raw.chunks(CHUNK_RAW).enumerate() {
            let off = idx * CHUNK_RAW;
            payload.clear();
            payload.extend_from_slice(&[
                slot_lo,
                ((off >> 7) & 0x7F) as u8,
                (off & 0x7F) as u8,
            ]);
            pack_7bit_into(chunk, &mut payload);
            let msg = if slot_idx >= 128 {
                proto::wrap_slot_ext(slot_idx as usize, 0x11, &payload)
            } else {
                let mut m = Vec::with_capacity(6 + payload.len());
                m.extend_from_slice(&[0xF0, 0x7D, 0x4E, 0x32, 0x11]);
                m.extend_from_slice(&payload);
                m.push(0xF7);
                m
            };
            self.output.send_paced(&msg, 350).map_err(|e| anyhow!("{e}"))?;
            if idx % CHUNKS_PER_BARRIER == CHUNKS_PER_BARRIER - 1 {
                self.output.barrier().map_err(|e| anyhow!("{e}"))?;
            }
        }

        // 3. UPLOAD_COMMIT_IR (0x16 <slot | (silent?0x40:0)> <cab_unit>; wrapped in 0x6A when slot >= 64)
        let commit = if slot_idx >= 64 {
            proto::wrap_slot_ext(slot_idx as usize, 0x16, &[commit_slot, unit])
        } else {
            vec![0xF0, 0x7D, 0x4E, 0x32, 0x16, commit_slot, unit, 0xF7]
        };
        self.output.send(&commit).map_err(|e| anyhow!("{e}"))?;
        // Nothing else goes out until the pedal has taken the IR in.
        self.output.barrier().map_err(|e| anyhow!("{e}"))?;
        Ok(())
    }

    /// Queries metadata (present + name) of one 200 ms Acoustic IR slot (`0..6`, FW v1.4.37+).
    pub fn get_ac200_slot(&mut self, ac_slot: u8) -> Result<()> {
        let msg = [0xF0, 0x7D, 0x4E, 0x32, SYSEX_V16_CMD, V16_SUB_AC200_IR, 0x00, ac_slot.min(5), 0xF7];
        self.output.send(&msg).map_err(|e| anyhow!("{e}"))
    }

    /// Streams a 200 ms (9,600-sample) int16 + float32-scale Acoustic IR into hardware slot `0..6`.
    pub fn upload_ac200_slot(&mut self, ac_slot: u8, name: &str, pcm: &[i16], scale: f32) -> Result<()> {
        if ac_slot as usize >= CAB_AC200_SLOTS {
            bail!("acoustic IR slot {ac_slot} out of range (0..{CAB_AC200_SLOTS})");
        }
        if pcm.len() != CAB_IR_AC200_SAMPLES {
            bail!("expected {CAB_IR_AC200_SAMPLES} samples, got {}", pcm.len());
        }
        let mut raw = Vec::with_capacity(4 + pcm.len() * 2);
        raw.extend_from_slice(&scale.to_le_bytes());
        for &s in pcm {
            raw.extend_from_slice(&s.to_le_bytes());
        }

        // 1. BEGIN: F0 7D 4E 32 6B 0C 01 <ac_slot> [name...] F7
        let mut begin = vec![0xF0, 0x7D, 0x4E, 0x32, SYSEX_V16_CMD, V16_SUB_AC200_IR, 0x01, ac_slot];
        begin.extend_from_slice(proto::pedal_name(name, PRESET_NAME_MAX).as_bytes());
        begin.push(0xF7);
        self.output.send_paced(&begin, 600).map_err(|e| anyhow!("{e}"))?;

        // 2. CHUNK: F0 7D 4E 32 6B 0C 02 <ac_slot> <off_hi7> <off_mid7> <off_lo7> <7-bit...> F7
        const CHUNK_RAW: usize = 168;
        let mut msg = Vec::with_capacity(216);
        for (idx, chunk) in raw.chunks(CHUNK_RAW).enumerate() {
            let off = idx * CHUNK_RAW;
            msg.clear();
            msg.extend_from_slice(&[
                0xF0,
                0x7D,
                0x4E,
                0x32,
                SYSEX_V16_CMD,
                V16_SUB_AC200_IR,
                0x02,
                ac_slot,
                ((off >> 14) & 0x7F) as u8,
                ((off >> 7) & 0x7F) as u8,
                (off & 0x7F) as u8,
            ]);
            pack_7bit_into(chunk, &mut msg);
            msg.push(0xF7);
            self.output.send_paced(&msg, 350).map_err(|e| anyhow!("{e}"))?;
            if idx % CHUNKS_PER_BARRIER == CHUNKS_PER_BARRIER - 1 {
                self.output.barrier().map_err(|e| anyhow!("{e}"))?;
            }
        }

        // 3. COMMIT: F0 7D 4E 32 6B 0C 03 <ac_slot> F7
        let commit = [0xF0, 0x7D, 0x4E, 0x32, SYSEX_V16_CMD, V16_SUB_AC200_IR, 0x03, ac_slot, 0xF7];
        self.output.send(&commit).map_err(|e| anyhow!("{e}"))?;
        self.output.barrier().map_err(|e| anyhow!("{e}"))?;
        Ok(())
    }

    /// Clears one 200 ms Acoustic IR hardware slot (`0..6`).
    pub fn clear_ac200_slot(&mut self, ac_slot: u8) -> Result<()> {
        let msg = [0xF0, 0x7D, 0x4E, 0x32, SYSEX_V16_CMD, V16_SUB_AC200_IR, 0x04, ac_slot.min(5), 0xF7];
        self.output.send(&msg).map_err(|e| anyhow!("{e}"))?;
        self.output.barrier().map_err(|e| anyhow!("{e}"))?;
        Ok(())
    }

    /// Assigns (or unassigns with `None`) a 200 ms Acoustic IR slot (`0..6`) to preset `slot`'s Cab 1.
    pub fn assign_ac200_to_slot(&mut self, slot: u8, ac_slot: Option<u8>, silent: bool) -> Result<()> {
        let (slot_lo, _) = proto::encode_slot_u14(slot as usize);
        let ac_byte = ac_slot.map_or(0x7F, |s| s.min(5));
        let payload = [V16_SUB_AC200_IR, 0x05, slot_lo, ac_byte, u8::from(silent)];
        let msg = if slot >= 128 {
            proto::wrap_slot_ext(slot as usize, SYSEX_V16_CMD, &payload)
        } else {
            let mut m = Vec::with_capacity(6 + payload.len());
            m.extend_from_slice(&[0xF0, 0x7D, 0x4E, 0x32, SYSEX_V16_CMD]);
            m.extend_from_slice(&payload);
            m.push(0xF7);
            m
        };
        self.output.send(&msg).map_err(|e| anyhow!("{e}"))?;
        self.output.barrier().map_err(|e| anyhow!("{e}"))?;
        Ok(())
    }

    pub fn reboot_to_sdp(&mut self) -> Result<()> {
        self.output.send(&[0xF0, 0x7D, 0x4E, 0x32, 0x7F, 0x53, 0x44, 0x50, 0xF7]).map_err(|e| anyhow!("{e}"))
    }

    /// Leaves firmware running from RAM for the firmware installed on the pedal, OpenRig or stock,
    /// as a replug would (Firmware v1.3.41+). The pedal drops off USB and comes back.
    pub fn reboot_to_installed(&mut self) -> Result<()> {
        self.output.send(&[0xF0, 0x7D, 0x4E, 0x32, 0x7F, 0x52, 0x55, 0x4E, 0xF7]).map_err(|e| anyhow!("{e}"))
    }

    /// Sends `REBOOT_TO_SDP` and closes MIDI IN/OUT in WinMM-safe order off the UI thread.
    pub fn reboot_to_sdp_and_close(self) {
        self.send_and_close(vec![0xF0, 0x7D, 0x4E, 0x32, 0x7F, 0x53, 0x44, 0x50, 0xF7]);
    }

    /// Sends `RUN_INSTALLED` and closes MIDI IN/OUT in WinMM-safe order off the UI thread.
    pub fn reboot_to_installed_and_close(self) {
        self.send_and_close(vec![0xF0, 0x7D, 0x4E, 0x32, 0x7F, 0x52, 0x55, 0x4E, 0xF7]);
    }

    /// Saves `mode` (`0x51`, FW v1.3.53+) and closes MIDI IN/OUT in WinMM-safe order off the UI
    /// thread before the pedal drops off USB (1.5 s later) to re-enumerate as UAC1/UAC2.
    pub fn set_usb_audio_mode_and_close(self, mode: UsbAudioMode) {
        self.send_and_close(usb_audio_msg(Some(mode as u8)));
    }

    /// Closes MIDI IN first while the pedal is still online, then transmits `cmd` on MIDI OUT and
    /// closes MIDI OUT immediately afterward (well inside FW v1.3.64+'s detach grace window, and
    /// never racing `midiInClose` against a disappearing USB port on Windows WinMM).
    /// Runs off the calling thread so the UI never blocks.
    fn send_and_close(mut self, cmd: Vec<u8>) {
        if let Ok(mut tx) = self.redeclare_tx.lock() {
            tx.take();
        }
        let input = self.input.take();
        let _ = std::thread::Builder::new()
            .name("tonex-reboot-close".into())
            .spawn(move || {
                drop(input);
                let _ = self.output.send(&cmd);
                #[cfg(target_os = "android")]
                std::thread::sleep(Duration::from_millis(500));
                drop(self);
            });
    }

    /// Streams 1,871 float32 NAM A2-Lite weights into `slot` (unit 0 = NAM 1 Amp, unit 1 = NAM 2 Pedal/2nd Amp).
    /// When `silent` is true, loads weights into RAM in the background without switching the active audio slot!
    /// `level`: the NAM block's Level to store with the capture (see `upload_commit_msg`); `None`
    /// sends the commit without it, as before.
    #[allow(clippy::too_many_arguments)]
    pub fn upload_capture_unit_ex(
        &mut self,
        slot: u8,
        nam_unit: u8,
        name: &str,
        weights: &[f32],
        gain: u8,
        bass: u8,
        mid: u8,
        treble: u8,
        volume: u8,
        color: u8,
        level: Option<u8>,
        silent: bool,
    ) -> Result<()> {
        if weights.len() != A2LITE_WEIGHT_COUNT {
            bail!("expected {A2LITE_WEIGHT_COUNT} A2-Lite weights, got {}", weights.len());
        }
        let slot_idx = slot;
        let (slot_lo, _slot_hi) = proto::encode_slot_u14(slot_idx as usize);
        let commit_slot = (slot_lo & 0x3F) | if silent { 0x40 } else { 0 };
        let unit = nam_unit & 1;
        let mut raw = Vec::with_capacity(A2LITE_WEIGHT_COUNT * 4);
        for &w in weights {
            let safe = if w.is_finite() { w } else { 0.0 };
            raw.extend_from_slice(&safe.to_le_bytes());
        }

        // 1. UPLOAD_BEGIN (0x10 for NAM1, 0x13 <slot> <unit> for NAM1/NAM2)
        let (begin_cmd, mut begin_payload) = if unit == 0 {
            (0x10, vec![slot_lo])
        } else {
            (0x13, vec![slot_lo, unit])
        };
        // The pedal keeps the capture's name as the preset's name until one is set (0x2B).
        begin_payload.extend_from_slice(proto::pedal_name(name, PRESET_NAME_MAX).as_bytes());
        let begin = if slot_idx >= 128 {
            proto::wrap_slot_ext(slot_idx as usize, begin_cmd, &begin_payload)
        } else {
            let mut m = Vec::with_capacity(6 + begin_payload.len());
            m.extend_from_slice(&[0xF0, 0x7D, 0x4E, 0x32, begin_cmd]);
            m.extend_from_slice(&begin_payload);
            m.push(0xF7);
            m
        };
        self.output.send_paced(&begin, 600).map_err(|e| anyhow!("{e}"))?;

        // 2. UPLOAD_CHUNK (168 raw bytes = 24 groups of 7 -> 192 packed 7-bit bytes per SysEx)
        const CHUNK_RAW: usize = 168;
        let mut payload = Vec::with_capacity(204);
        for (idx, chunk) in raw.chunks(CHUNK_RAW).enumerate() {
            let off = idx * CHUNK_RAW;
            payload.clear();
            payload.extend_from_slice(&[slot_lo, ((off >> 7) & 0x7F) as u8, (off & 0x7F) as u8]);
            pack_7bit_into(chunk, &mut payload);
            let msg = if slot_idx >= 128 {
                proto::wrap_slot_ext(slot_idx as usize, 0x11, &payload)
            } else {
                let mut m = Vec::with_capacity(6 + payload.len());
                m.extend_from_slice(&[0xF0, 0x7D, 0x4E, 0x32, 0x11]);
                m.extend_from_slice(&payload);
                m.push(0xF7);
                m
            };
            self.output.send_paced(&msg, 450).map_err(|e| anyhow!("{e}"))?;
            if idx % CHUNKS_PER_BARRIER == CHUNKS_PER_BARRIER - 1 {
                self.output.barrier().map_err(|e| anyhow!("{e}"))?;
            }
        }

        // 3. UPLOAD_COMMIT (bit 0x40 on slot = silent background commit; wrap in 0x6A when slot >= 64)
        let commit_raw = upload_commit_msg(unit, commit_slot, [gain, bass, mid, treble, volume, color], level);
        let commit = if slot_idx >= 64 {
            proto::wrap_slot_ext(slot_idx as usize, 0x12, &commit_raw[5..commit_raw.len() - 1])
        } else {
            commit_raw
        };
        self.output.send(&commit).map_err(|e| anyhow!("{e}"))?;
        // Nothing else goes out (e.g. the next capture of a Push) until the pedal has loaded this one.
        self.output.barrier().map_err(|e| anyhow!("{e}"))?;
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    pub fn upload_capture_unit(
        &mut self,
        slot: u8,
        nam_unit: u8,
        name: &str,
        weights: &[f32],
        gain: u8,
        bass: u8,
        mid: u8,
        treble: u8,
        volume: u8,
        color: u8,
    ) -> Result<()> {
        self.upload_capture_unit_ex(slot, nam_unit, name, weights, gain, bass, mid, treble, volume, color, None, false)
    }

    /// Streams 1,871 float32 NAM A2-Lite weights into `slot` NAM 1.
    #[allow(clippy::too_many_arguments)]
    pub fn upload_capture(
        &mut self,
        slot: u8,
        name: &str,
        weights: &[f32],
        gain: u8,
        bass: u8,
        mid: u8,
        treble: u8,
        volume: u8,
        color: u8,
    ) -> Result<()> {
        self.upload_capture_unit(slot, 0, name, weights, gain, bass, mid, treble, volume, color)
    }

    /// 100% Read-Only QSPI Flash Backup commands (fw v2.3+)
    pub fn request_flash_info(&mut self) -> Result<()> {
        self.output.send(&[0xF0, 0x7D, 0x4E, 0x32, 0x40, 0xF7]).map_err(|e| anyhow!("{e}"))
    }

    pub fn request_flash_sha256(&mut self) -> Result<()> {
        self.output.send(&[0xF0, 0x7D, 0x4E, 0x32, 0x41, 0xF7]).map_err(|e| anyhow!("{e}"))
    }

    pub fn request_flash_chunk(&mut self, offset: u32, len: u16) -> Result<()> {
        let o = pack_u32_5(offset);
        let len = len.clamp(1, 1024);
        let msg = [
            0xF0,
            0x7D,
            0x4E,
            0x32,
            0x42,
            o[0],
            o[1],
            o[2],
            o[3],
            o[4],
            ((len >> 7) & 0x7F) as u8,
            (len & 0x7F) as u8,
            0xF7,
        ];
        self.output.send(&msg).map_err(|e| anyhow!("{e}"))
    }

    pub fn request_flash_burst(&mut self, offset: u32, count: u8) -> Result<()> {
        let o = pack_u32_5(offset);
        let msg = [
            0xF0,
            0x7D,
            0x4E,
            0x32,
            0x43,
            o[0],
            o[1],
            o[2],
            o[3],
            o[4],
            count.clamp(1, 32),
            0xF7,
        ];
        self.output.send(&msg).map_err(|e| anyhow!("{e}"))
    }

    /// Step 2 (FW v1.3.70+, #31): the pedal settles on a read mode and reads the whole chip once,
    /// keeping a CRC-32 per sector; answered by [`TonexEvent::FlashPrepared`] after
    /// [`TonexEvent::FlashVerifyProgress`] ticks (pass 3).
    pub fn request_flash_prepare(&mut self) -> Result<()> {
        self.output.send(&[0xF0, 0x7D, 0x4E, 0x32, 0x2E, 0xF7]).map_err(|e| anyhow!("{e}"))
    }

    /// The check pass's CRC-32 per sector, in [`TonexEvent::FlashCheckCrcs`] parts.
    /// Parts `first..first + count` of the check pass's CRC table, one
    /// [`TonexEvent::FlashCheckCrcs`] each (asked a few at a time: the MIDI input has 16 buffers).
    pub fn request_flash_check_crcs(&mut self, first: u8, count: u8) -> Result<()> {
        self.output.send(&[0xF0, 0x7D, 0x4E, 0x32, 0x2E, 0x01, first & 0x7F, count & 0x7F, 0xF7]).map_err(|e| anyhow!("{e}"))
    }

    /// `count` (1..=16) verified 512-byte chunks from `offset`, one [`TonexEvent::FlashVChunk`] each.
    pub fn request_flash_verified(&mut self, offset: u32, count: u8) -> Result<()> {
        let o = pack_u32_5(offset);
        let msg = [0xF0, 0x7D, 0x4E, 0x32, 0x2F, o[0], o[1], o[2], o[3], o[4], count.clamp(1, 16), 0xF7];
        self.output.send(&msg).map_err(|e| anyhow!("{e}"))
    }

    /// Triggers Victory Rainbow Celebration LEDs (`ok = true`) or restores normal LEDs (`ok = false`).
    pub fn send_flash_backup_done(&mut self, ok: bool) -> Result<()> {
        self.output
            .send(&[0xF0, 0x7D, 0x4E, 0x32, 0x44, if ok { 0 } else { 1 }, 0xF7])
            .map_err(|e| anyhow!("{e}"))
    }

    /// Verified QSPI Flash Writer commands (fw v2.4+)
    pub fn request_flash_fcb(&mut self) -> Result<()> {
        self.output
            .send(&[0xF0, 0x7D, 0x4E, 0x32, 0x49, 0xF7])
            .map_err(|e| anyhow!("{e}"))
    }

    pub fn flash_write_begin(&mut self, start: u32, total: u32) -> Result<()> {
        let s = pack_u32_5(start);
        let t = pack_u32_5(total);
        let msg = [
            0xF0, 0x7D, 0x4E, 0x32, 0x45,
            0x4F, 0x52, 0x46, 0x57, // "ORFW"
            s[0], s[1], s[2], s[3], s[4],
            t[0], t[1], t[2], t[3], t[4],
            0xF7,
        ];
        self.output.send(&msg).map_err(|e| anyhow!("{e}"))
    }

    /// Streams raw bytes into the MCU's 4 KB sector staging buffer (`cmd 0x46`, no reply).
    /// Splits into `<= 224` raw bytes (`<= 264` B SysEx <= MCU's 320 B `g_sysex_buf`) paced by `350 us`.
    pub fn flash_write_chunk(&mut self, sec_off: u16, raw_slice: &[u8]) -> Result<()> {
        const MAX_RAW: usize = 224;
        let mut msg = Vec::with_capacity(8 + 256);
        for (idx, chunk) in raw_slice.chunks(MAX_RAW).enumerate() {
            let off = (sec_off as usize) + idx * MAX_RAW;
            msg.clear();
            msg.extend_from_slice(&[
                0xF0,
                0x7D,
                0x4E,
                0x32,
                0x46,
                ((off >> 7) & 0x7F) as u8,
                (off & 0x7F) as u8,
            ]);
            pack_7bit_into(chunk, &mut msg);
            msg.push(0xF7);
            self.output.send_paced(&msg, 450).map_err(|e| anyhow!("{e}"))?;
        }
        Ok(())
    }

    pub fn flash_write_commit_sector(&mut self, flash_off: u32, len: u16, crc32: u32) -> Result<()> {
        let o = pack_u32_5(flash_off);
        let c = pack_u32_5(crc32);
        let msg = [
            0xF0,
            0x7D,
            0x4E,
            0x32,
            0x47,
            o[0],
            o[1],
            o[2],
            o[3],
            o[4],
            ((len >> 7) & 0x7F) as u8,
            (len & 0x7F) as u8,
            c[0],
            c[1],
            c[2],
            c[3],
            c[4],
            0xF7,
        ];
        self.output.send(&msg).map_err(|e| anyhow!("{e}"))
    }

    /// Ends the flash write session:
    /// - `1`: verify written range SHA-256 + persist all 16 RAM slots/settings to QSPI + 250ms rainbow + cold reboot
    /// - `2`: verify full-chip SHA-256 + 250ms rainbow + cold reboot to stock IK firmware
    /// - `3`: abort cleanly (locks writer, restores LEDs)
    pub fn flash_write_end(&mut self, action: u8) -> Result<()> {
        self.output
            .send(&[0xF0, 0x7D, 0x4E, 0x32, 0x48, action & 0x7F, 0xF7])
            .map_err(|e| anyhow!("{e}"))
    }
}

pub fn pack_u32_5(v: u32) -> [u8; 5] {
    [
        (v & 0x7F) as u8,
        ((v >> 7) & 0x7F) as u8,
        ((v >> 14) & 0x7F) as u8,
        ((v >> 21) & 0x7F) as u8,
        ((v >> 28) & 0x0F) as u8,
    ]
}

pub fn unpack_7bit(src: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity((src.len() * 7) / 8 + 1);
    let mut i = 0;
    while i < src.len() {
        let msbs = src[i];
        i += 1;
        for k in 0..7 {
            if i >= src.len() {
                break;
            }
            let b = (src[i] & 0x7F) | (((msbs >> k) & 1) << 7);
            out.push(b);
            i += 1;
        }
    }
    out
}

pub fn crc32_ieee(data: &[u8]) -> u32 {
    let mut crc = 0xFFFF_FFFFu32;
    for &byte in data {
        crc ^= byte as u32;
        for _ in 0..8 {
            let mask = (crc & 1).wrapping_neg();
            crc = (crc >> 1) ^ (0xEDB8_8320u32 & mask);
        }
    }
    !crc
}

pub fn sha256_bytes(data: &[u8]) -> [u8; 32] {
    const K: [u32; 64] = [
        0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4, 0xab1c5ed5,
        0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe, 0x9bdc06a7, 0xc19bf174,
        0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f, 0x4a7484aa, 0x5cb0a9dc, 0x76f988da,
        0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7, 0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967,
        0x27b70a85, 0x2e1b2138, 0x4d2c6dfc, 0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85,
        0xa2bfe8a1, 0xa81a664b, 0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070,
        0x19a4c116, 0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
        0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7, 0xc67178f2,
    ];
    let mut h: [u32; 8] = [
        0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a,
        0x510e527f, 0x9b05688c, 0x1f83d9ab, 0x5be0cd19,
    ];
    let bit_len = (data.len() as u64) * 8;
    let compress = |h: &mut [u32; 8], blk: &[u8]| {
        let mut w = [0u32; 64];
        for i in 0..16 {
            w[i] = u32::from_be_bytes([blk[i * 4], blk[i * 4 + 1], blk[i * 4 + 2], blk[i * 4 + 3]]);
        }
        for i in 16..64 {
            let s0 = w[i - 15].rotate_right(7) ^ w[i - 15].rotate_right(18) ^ (w[i - 15] >> 3);
            let s1 = w[i - 2].rotate_right(17) ^ w[i - 2].rotate_right(19) ^ (w[i - 2] >> 10);
            w[i] = w[i - 16].wrapping_add(s0).wrapping_add(w[i - 7]).wrapping_add(s1);
        }
        let [mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut hh] = *h;
        for i in 0..64 {
            let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
            let ch = (e & f) ^ ((!e) & g);
            let t1 = hh.wrapping_add(s1).wrapping_add(ch).wrapping_add(K[i]).wrapping_add(w[i]);
            let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
            let maj = (a & b) ^ (a & c) ^ (b & c);
            let t2 = s0.wrapping_add(maj);
            hh = g; g = f; f = e; e = d.wrapping_add(t1);
            d = c; c = b; b = a; a = t1.wrapping_add(t2);
        }
        h[0] = h[0].wrapping_add(a); h[1] = h[1].wrapping_add(b);
        h[2] = h[2].wrapping_add(c); h[3] = h[3].wrapping_add(d);
        h[4] = h[4].wrapping_add(e); h[5] = h[5].wrapping_add(f);
        h[6] = h[6].wrapping_add(g); h[7] = h[7].wrapping_add(hh);
    };
    let mut chunks = data.chunks_exact(64);
    for blk in &mut chunks {
        compress(&mut h, blk);
    }
    let rem = chunks.remainder();
    let mut tail = [0u8; 128];
    tail[..rem.len()].copy_from_slice(rem);
    tail[rem.len()] = 0x80;
    let total_tail = if rem.len() + 1 <= 56 { 64 } else { 128 };
    tail[total_tail - 8..total_tail].copy_from_slice(&bit_len.to_be_bytes());
    compress(&mut h, &tail[..64]);
    if total_tail == 128 {
        compress(&mut h, &tail[64..128]);
    }
    let mut out = [0u8; 32];
    for i in 0..8 {
        out[i * 4..i * 4 + 4].copy_from_slice(&h[i].to_be_bytes());
    }
    out
}

pub fn sha256_hex(d: &[u8; 32]) -> String {
    let mut s = String::with_capacity(64);
    for b in d {
        use std::fmt::Write;
        let _ = write!(&mut s, "{b:02x}");
    }
    s
}

/// UPLOAD_COMMIT (`0x12`). NAM 1 carries the slot's Gain / Bass / Mid / Treble / Volume / colour;
/// `level` is the NAM block's Level, stored with the capture so a reload of the slot keeps it
/// (format agreed in issue #14 for the next firmware: NAM 1 after the colour byte, NAM 2 right
/// after the slot; older firmware ignores it).
fn upload_commit_msg(unit: u8, commit_slot: u8, scalars: [u8; 6], level: Option<u8>) -> Vec<u8> {
    let mut msg = vec![0xF0, 0x7D, 0x4E, 0x32, 0x12, commit_slot];
    if unit == 0 {
        let [gain, bass, mid, treble, volume, color] = scalars;
        msg.extend_from_slice(&[gain & 0x7F, bass & 0x7F, mid & 0x7F, treble & 0x7F, volume & 0x7F, color & 0x07]);
    }
    if let Some(lvl) = level {
        msg.push(lvl & 0x7F);
    }
    msg.push(0xF7);
    msg
}

pub fn pack_7bit_into(raw: &[u8], out: &mut Vec<u8>) {
    for grp in raw.chunks(7) {
        let mut msbs = 0u8;
        for (k, &b) in grp.iter().enumerate() {
            if b & 0x80 != 0 {
                msbs |= 1u8 << k;
            }
        }
        out.push(msbs);
        for &b in grp {
            out.push(b & 0x7F);
        }
    }
}

/// Encodes the `<slot | silent>` byte for `0x12` (`UPLOAD_COMMIT`) and `0x16` (`UPLOAD_COMMIT_IR`).
/// Masks `slot & 0x3F` BEFORE setting bit 6 (`0x40`) so slots 64..127 are never forced silent.
#[inline]
pub const fn upload_commit_slot_byte(slot: u8, silent: bool) -> u8 {
    (slot & 0x3F) | if silent { 0x40 } else { 0 }
}

/// Parses a `MTAP_STATE` (`0x64`) reply. Supports 1-unit (22 B unit + flags) and 2-unit
/// (2 x 22 B units + flags) payloads, with optional trailing `<slot_hi7>` byte before `F7`.
pub fn parse_mtap_state(bytes: &[u8]) -> Option<(Option<u8>, TonexMtapCfg)> {
    if bytes.len() < 7 || bytes[..5] != [0xF0, 0x7D, 0x4E, 0x32, 0x64] {
        return None;
    }
    let end = bytes.len() - usize::from(bytes.last() == Some(&0xF7));
    let body = &bytes[6..end];
    let (cfg, opt_hi) = match body.len() {
        // 2-unit: <present:1> <unit0:22> <unit1:22> [= 45 B] or + <slot_hi7> [= 46 B]
        45 => (TonexMtapCfg::from_dump(body)?, None),
        46 => (TonexMtapCfg::from_dump(&body[..45])?, Some(body[45])),
        // 1-unit: <present:1> <unit0:22> [= 23 B] or + <slot_hi7> [= 24 B]
        23 => {
            let u0 = TonexMtapUnit::from_wire(&body[1..23])?;
            (TonexMtapCfg { units: [u0, TonexMtapUnit::default()] }, None)
        }
        24 => {
            let u0 = TonexMtapUnit::from_wire(&body[1..23])?;
            (TonexMtapCfg { units: [u0, TonexMtapUnit::default()] }, Some(body[23]))
        }
        _ => return None,
    };
    let slot = if let Some(hi) = opt_hi.filter(|&b| b != 0xF7) {
        Some(slot_with_opt_hi(bytes[5], Some(hi)))
    } else if bytes[5] == 0x7F {
        None
    } else {
        Some(bytes[5] & 0x7F)
    };
    Some((slot, cfg))
}

/// The state dump of a preset (0x73: the live one; 0x63: a stored one, Firmware v1.3.6+, with 7
/// scalar bytes after it). Same layout for both, from the slot byte on.
/// When `slot >= 128`, firmware v1.4.0+ appends a single trailing `slot_hi7` byte right before `F7`
/// (with no `0x7D` magic prefix).
fn parse_fx_state_inner(bytes: &[u8], has_scalars: bool) -> Option<(TonexFxState, Option<[u8; 7]>)> {
    if !(bytes.len() >= 9 + FX_NUM_BLOCKS + FX_NUM_BLOCKS * 6 + 1 && bytes[8] as usize == FX_NUM_BLOCKS) {
        return None;
    }
    let mut order = DEFAULT_CHAIN_ORDER;
    for i in 0..FX_NUM_BLOCKS {
        order[i] = bytes[9 + i].min((FX_NUM_BLOCKS - 1) as u8);
    }
    let mut blocks = default_fx_blocks();
    let base = 9 + FX_NUM_BLOCKS;
    for i in 0..FX_NUM_BLOCKS {
        let o = base + i * 6;
        blocks[i] = TonexFxBlock {
            enabled: bytes[o] != 0,
            model: bytes[o + 1] & 0x7F,
            p: [bytes[o + 2] & 0x7F, bytes[o + 3] & 0x7F, bytes[o + 4] & 0x7F, bytes[o + 5] & 0x7F],
        };
    }
    let mut lanes = default_block_lanes();
    let mut split = TonexSplitCfg::default();
    let mut cab_mics = default_cab_mics();
    let mut cab1_ir_ready = false;
    let mut cab2_ir_ready = false;
    let ext_off = base + FX_NUM_BLOCKS * 6;
    if bytes.len() >= ext_off + FX_NUM_BLOCKS + 9 + 2 + 1 {
        for i in 0..FX_NUM_BLOCKS {
            lanes[i] = bytes[ext_off + i] & 3;
        }
        let so = ext_off + FX_NUM_BLOCKS;
        split = TonexSplitCfg {
            enabled: bytes[so] != 0,
            split_type: bytes[so + 1] & 1,
            xover_cc: bytes[so + 2] & 0x7F,
            level_a: bytes[so + 3] & 0x7F,
            level_b: bytes[so + 4] & 0x7F,
            pan_a: bytes[so + 5] & 0x7F,
            pan_b: bytes[so + 6] & 0x7F,
            flags: bytes[so + 7] & 0x7F,
            blend_cc: bytes[so + 8] & 0x7F,
        };
        cab1_ir_ready = bytes[so + 9] != 0;
        cab2_ir_ready = bytes[so + 10] != 0;
        let mo = so + 11;
        let mut eq_ext_parsed = None;
        let mut eq_ext_blocks_parsed = [None; FX_NUM_BLOCKS];
        let mut knobs_parsed = None;
        let mut cuts_parsed = None;
        let mut fx_tone_parsed = None;
        let mut mtap_parsed = None;
        let mut tempo_parsed = None;
        let mut dyneq_parsed = None;
        let mut nam_cal_parsed = None;
        let mut eq_cut_ext_parsed = None;
        if bytes.len() >= mo + 24 + 1 {
            for u in 0..2 {
                let b = mo + u * 12;
                cab_mics[u] = TonexCabMicCfg {
                    mic1_type: bytes[b] & 7,
                    mic1_pos: bytes[b + 1] & 0x7F,
                    mic1_angle: (bytes[b + 2] & 3).min(2),
                    mic1_dist: bytes[b + 3] & 0x7F,
                    mic2_type: (bytes[b + 4] & 0x0F).min(8),
                    mic2_pos: bytes[b + 5] & 0x7F,
                    mic2_angle: (bytes[b + 6] & 3).min(2),
                    mic2_dist: bytes[b + 7] & 0x7F,
                    mic_blend: bytes[b + 8] & 0x7F,
                    mic2_phase: bytes[b + 9] & 1,
                    room_mix: bytes[b + 10] & 0x7F,
                    flags: bytes[b + 11] & 0x7F,
                };
            }
            let eo = mo + 24;
            if bytes.len() >= eo + 32 + 1 {
                let mut raw = [0u8; 32];
                raw.copy_from_slice(&bytes[eo..eo + 32]);
                eq_ext_parsed = Some(raw);
                let ko = eo + 32;
                if bytes.len() >= ko + 12 + 1 {
                    let mut k = [0x7F, 0, 0x7F, 0, 0x7F, 0, 0x7F, 0, 0x7F, 0, 0x7F, 0, 0x7F, 0, 0x7F, 0];
                    k[..12].copy_from_slice(&bytes[ko..ko + 12]);
                    if bytes.len() >= ko + 12 + 2 + 1 {
                        cuts_parsed = Some([bytes[ko + 12] & 0x7F, bytes[ko + 13] & 0x7F]);
                    }
                    let cab1_ir_mode = if bytes.len() >= ko + 15 + 1 {
                        bytes[ko + 14] & 0x0F
                    } else {
                        0
                    };
                    // Firmware v1.3.10+: 4 bytes for Main / ALT Main right after cab1_ir_long (ko + 14).
                    if bytes.len() >= ko + 15 + 4 + 1 {
                        k[12..16].copy_from_slice(&bytes[ko + 15..ko + 19]);
                    }
                    // Firmware v1.3.28+: 5 bytes for Delay/Reverb cuts + Kill Dry + Gate SC (ko + 19..24).
                    if bytes.len() >= ko + 19 + 5 + 1 {
                        fx_tone_parsed = Some(TonexFxToneCfg {
                            dly_lo_cc: bytes[ko + 19] & 0x7F,
                            dly_hi_cc: bytes[ko + 20] & 0x7F,
                            rev_lo_cc: bytes[ko + 21] & 0x7F,
                            rev_hi_cc: bytes[ko + 22] & 0x7F,
                            flags: bytes[ko + 23] & 0x7F,
                            dly_duck_cc: 0,
                            frz_motion_cc: 0,
                            rev_ext: 0,
                        });
                    }
                    // Firmware v1.3.46+: 45 bytes of 4-Tap per-tap settings (ko + 24..69).
                    if bytes.len() >= ko + 24 + 45 + 1 {
                        mtap_parsed = TonexMtapCfg::from_dump(&bytes[ko + 24..ko + 69]);
                    }
                    // Firmware v1.3.52+: tempo sync per block, then the pedal's BPM (ko + 69..85).
                    let tl = crate::tonex_tempo::TEMPO_DUMP_LEN;
                    if bytes.len() >= ko + 69 + tl + 1 {
                        tempo_parsed = crate::tonex_tempo::TonexTempoState::from_dump(&bytes[ko + 69..ko + 69 + tl]);
                    }
                    // Firmware v1.3.61+ (#33): 32 bytes of Dynamic EQ bands (ko + 69 + tl .. +32).
                    let dq_off = ko + 69 + tl;
                    if bytes.len() >= dq_off + DYNEQ_WIRE_LEN + 1 {
                        dyneq_parsed = TonexDynEqCfg::from_wire(&bytes[dq_off..dq_off + DYNEQ_WIRE_LEN]).map(TonexDynEqSet::from);
                    }
                    // Firmware v1.3.62+: 9 bytes NAM calibration + 12 bytes extra EQ HP/LP cuts.
                    let nc_off = dq_off + DYNEQ_WIRE_LEN;
                    if bytes.len() >= nc_off + NAM_CAL_WIRE_LEN + 1 {
                        nam_cal_parsed = TonexNamCalCfg::from_wire(&bytes[nc_off..nc_off + NAM_CAL_WIRE_LEN]);
                    }
                    let ec_off = nc_off + NAM_CAL_WIRE_LEN;
                    if bytes.len() >= ec_off + EQ_CUT_EXT_WIRE_LEN + 1 {
                        eq_cut_ext_parsed = Some(TonexEqCutExt::from_wire(&bytes[ec_off..ec_off + EQ_CUT_EXT_WIRE_LEN]));
                    }
                    // Firmware v1.3.67+ (#61): 1 byte Delay wet ducking (0..127) appended after eq_cut_ext.
                    let dk_off = ec_off + EQ_CUT_EXT_WIRE_LEN;
                    if bytes.len() >= dk_off + 1 + 1 {
                        if let Some(ft) = fx_tone_parsed.as_mut() {
                            ft.dly_duck_cc = bytes[dk_off] & 0x7F;
                        }
                    }
                    // Firmware v1.3.68+: 1 byte Audio Freeze Motion right after it.
                    if bytes.len() >= dk_off + 2 + 1 {
                        if let Some(ft) = fx_tone_parsed.as_mut() {
                            ft.frz_motion_cc = bytes[dk_off + 1] & 0x7F;
                        }
                    }
                    // Firmware v1.3.71+: 1 byte reverb extras (the Shimmer Plate's interval) after it.
                    if bytes.len() >= dk_off + 3 + 1 {
                        if let Some(ft) = fx_tone_parsed.as_mut() {
                            ft.rev_ext = bytes[dk_off + 2] & 0x0F;
                        }
                    }
                    // Firmware v1.3.73+ (#79): each Dynamic EQ block's own settings,
                    // <n_dyneq> n_dyneq x (<block> <32 B>), followed by v1.3.77+ (#92)
                    // <n_eq> n_eq x (<block> <32 B>), optional 7 scalar bytes (0x63),
                    // and an optional single trailing slot_hi7 byte ONLY at exact cursor `pos`.
                    let end = bytes.len().saturating_sub(usize::from(bytes.last() == Some(&0xF7)));
                    let mut pos = dk_off + 3;
                    if end >= pos + 1 {
                        let n_dyneq = (bytes[pos] & 0x7F) as usize;
                        pos += 1;
                        let mut dyneq_complete = true;
                        for _ in 0..n_dyneq {
                            if end < pos + 1 + DYNEQ_WIRE_LEN {
                                dyneq_complete = false;
                                break;
                            }
                            let b = (bytes[pos] & 0x7F) as usize;
                            if let (true, Some(cfg)) = (b < FX_NUM_BLOCKS, TonexDynEqCfg::from_wire(&bytes[pos + 1..pos + 1 + DYNEQ_WIRE_LEN])) {
                                if let Some(set) = dyneq_parsed.as_mut() {
                                    set.set_block(b, cfg);
                                }
                            }
                            pos += 1 + DYNEQ_WIRE_LEN;
                        }
                        if dyneq_complete && end >= pos + 1 {
                            let n_eq = (bytes[pos] & 0x7F) as usize;
                            pos += 1;
                            let mut eq_complete = true;
                            for _ in 0..n_eq {
                                if end < pos + 33 {
                                    eq_complete = false;
                                    break;
                                }
                                let b = (bytes[pos] & 0x7F) as usize;
                                if b < FX_NUM_BLOCKS {
                                    let mut raw = [0u8; 32];
                                    for (j, dst) in raw.iter_mut().enumerate() {
                                        *dst = bytes[pos + 1 + j] & 0x7F;
                                    }
                                    eq_ext_blocks_parsed[b] = Some(raw);
                                }
                                pos += 33;
                            }
                            if !eq_complete {
                                return None;
                            }
                        } else if !dyneq_complete {
                            return None;
                        }
                    }
                    let scalars = if has_scalars {
                        if end < pos + 7 {
                            return None;
                        }
                        let mut s = [0u8; 7];
                        s.copy_from_slice(&bytes[pos..pos + 7]);
                        pos += 7;
                        Some(s)
                    } else {
                        None
                    };
                    if has_scalars && pos != end && pos + 1 != end {
                        return None;
                    }
                    let slot_hi_tag = (pos + 1 == end).then(|| bytes[pos] & 0x7F);
                    knobs_parsed = Some(k);
                    let slot = slot_with_opt_hi(bytes[5], slot_hi_tag);
                    return Some((TonexFxState {
                        slot,
                        nam1_ready: bytes[6] != 0,
                        nam2_ready: bytes[7] != 0,
                        cab1_ir_ready,
                        cab2_ir_ready,
                        cab1_ir_mode,
                        order,
                        lanes,
                        split,
                        cab_mics,
                        eq_ext: eq_ext_parsed,
                        eq_ext_blocks: eq_ext_blocks_parsed,
                        knobs: knobs_parsed,
                        eq_cuts: cuts_parsed,
                        fx_tone: fx_tone_parsed,
                        mtap: mtap_parsed,
                        tempo: tempo_parsed,
                        dyneq: dyneq_parsed,
                        nam_cal: nam_cal_parsed,
                        eq_cut_ext: eq_cut_ext_parsed,
                        blocks,
                    }, scalars));
                }
            }
        }
        if has_scalars {
            return None;
        }
        return Some((TonexFxState {
            slot: bytes[5] & 0x7F,
            nam1_ready: bytes[6] != 0,
            nam2_ready: bytes[7] != 0,
            cab1_ir_ready,
            cab2_ir_ready,
            cab1_ir_mode: 0,
            order,
            lanes,
            split,
            cab_mics,
            eq_ext: eq_ext_parsed,
            eq_ext_blocks: eq_ext_blocks_parsed,
            knobs: knobs_parsed,
            eq_cuts: cuts_parsed,
            fx_tone: fx_tone_parsed,
            mtap: mtap_parsed,
            tempo: tempo_parsed,
            dyneq: dyneq_parsed,
            nam_cal: nam_cal_parsed,
            eq_cut_ext: eq_cut_ext_parsed,
            blocks,
        }, None));
    }
    if has_scalars {
        return None;
    }
    return Some((TonexFxState {
        slot: bytes[5] & 0x7F,
        nam1_ready: bytes[6] != 0,
        nam2_ready: bytes[7] != 0,
        cab1_ir_ready,
        cab2_ir_ready,
        cab1_ir_mode: 0,
        order,
        lanes,
        split,
        cab_mics,
        eq_ext: None,
        eq_ext_blocks: [None; FX_NUM_BLOCKS],
        knobs: None,
        eq_cuts: None,
        fx_tone: None,
        mtap: None,
        tempo: None,
        dyneq: None,
        nam_cal: None,
        eq_cut_ext: None,
        blocks,
    }, None));
}

fn parse_fx_state(bytes: &[u8]) -> Option<TonexFxState> {
    parse_fx_state_inner(bytes, false).map(|(st, _)| st)
}

/// USB_AUDIO (0x51): no payload asks; 0 / 1 saves UAC2 / UAC1; 2 clears the stream counters.
fn spectrum_msg(block: Option<u8>) -> Vec<u8> {
    vec![0xF0, 0x7D, 0x4E, 0x32, 0x53, block.map_or(0x7F, |b| b & 0x0F), 0xF7]
}

/// HW (0x0E): `<0>` report, `<1> <o0..o3> <save>` LED colour order, `<2>` get it.
fn hw_msg(args: &[u8]) -> Vec<u8> {
    let mut m = vec![0xF0, 0x7D, 0x4E, 0x32, 0x0E];
    m.extend(args.iter().map(|a| a & 0x7F));
    m.push(0xF7);
    m
}

/// 0x0E 0 <count> <count x 8 nibbles, MSB first> F7, or 0x0E 1 <o0..o3> <saved | 0x7F> F7.
fn parse_hw(bytes: &[u8]) -> Option<TonexEvent> {
    match bytes.get(5)? {
        0 => {
            let n = *bytes.get(6)? as usize;
            let words = bytes.get(7..7 + n * 8)?;
            Some(TonexEvent::HwReport(
                words.chunks_exact(8).map(|c| c.iter().fold(0u32, |w, &d| (w << 4) | u32::from(d & 0x0F))).collect(),
            ))
        }
        1 => {
            let b = bytes.get(6..11)?;
            Some(TonexEvent::LedOrder {
                orders: [b[0], b[1], b[2], b[3]],
                saved: (b[4] != 0x7F).then_some(b[4]),
            })
        }
        _ => None,
    }
}

fn usb_audio_msg(arg: Option<u8>) -> Vec<u8> {
    let mut m = vec![0xF0, 0x7D, 0x4E, 0x32, 0x51];
    m.extend(arg.map(|a| a & 0x7F));
    m.push(0xF7);
    m
}

/// 0x58 <mode> <link> <uac2 possible> [<14 x u32, 5 x 7 bits LE>] F7 (fw main.c send_usb_audio_report).
fn parse_usb_audio(bytes: &[u8]) -> Option<UsbAudioReport> {
    let mode = if bytes[5] & 0x7F == 1 { UsbAudioMode::Uac1 } else { UsbAudioMode::Uac2 };
    let link = match bytes[6] & 0x7F {
        1 => UsbLink::Uac1,
        2 => UsbLink::Uac2,
        _ => UsbLink::None,
    };
    let word = |i: usize| bytes.get(8 + i * 5..8 + i * 5 + 5).map(unpack_u32_7).unwrap_or(0);
    let stats = UsbAudioStats {
        sofs: word(0),
        in_pkts: word(1),
        in_short: word(2),
        in_trims: word(3),
        out_pkts: word(4),
        errs: word(5),
        feedback_q16: word(6),
        in_target: word(7),
        sof_missed: word(12),
        in_q_empty: word(13),
    };
    Some(UsbAudioReport { mode, link, uac2_possible: bytes[7] & 1 == 1, stats })
}

fn unpack_u32_7(bytes: &[u8]) -> u32 {
    bytes.iter().take(5).enumerate().fold(0u32, |v, (i, b)| v | ((*b as u32) & 0x7F) << (7 * i))
}

/// PING bytes 26..41 (one hex digit each, most significant first) as the chip ID, when the
/// firmware sends them.
fn chip_uid(bytes: &[u8]) -> Option<u64> {
    let digits = bytes.get(26..42)?;
    if bytes.len() < 43 || bytes[21..26].contains(&0xF7) || digits.iter().any(|&d| d > 15) {
        return None;
    }
    Some(digits.iter().fold(0u64, |acc, &d| (acc << 4) | u64::from(d)))
}

pub fn parse_incoming(bytes: &[u8]) -> Option<TonexEvent> {
    // Firmware before v1.3.46 reports its changes as CC on channel 1 and Program Change.
    if bytes.len() >= 3 && (bytes[0] & 0xF0) == 0xB0 {
        return Some(TonexEvent::Param { id: bytes[1] & 0x7F, value: bytes[2] & 0x7F });
    }
    if bytes.len() >= 2 && (bytes[0] & 0xF0) == 0xC0 {
        return Some(TonexEvent::SlotSelected(bytes[1] & 0x7F));
    }
    // The public protocol's replies (Firmware v1.3.46+).
    if let Some(ev) = proto::parse_reply(bytes) {
        return Some(ev);
    }
    if bytes.len() >= 7 && bytes[0] == 0xF0 && bytes[1] == 0x7D && bytes[2] == 0x4E && bytes[3] == 0x32 {
        let cmd = bytes[4];
        match cmd {
            SYSEX_REPORT_PARAM if bytes.len() >= 8 => {
                return Some(TonexEvent::Param { id: bytes[5] & 0x7F, value: bytes[6] & 0x7F });
            }
            SYSEX_REPORT_SLOT => {
                let slot = if bytes.len() >= 8 && bytes[6] != 0xF7 {
                    proto::decode_slot_u14(bytes[5], bytes[6])
                } else {
                    (bytes[5] & 0x7F) as usize
                };
                return Some(TonexEvent::SlotSelected(slot.min(u8::MAX as usize) as u8));
            }
            0x41 if bytes.len() >= 22 => {
                let valid_mask = (bytes[10] as u16) | ((bytes[11] as u16) << 7) | (((bytes[12] & 0x03) as u16) << 14);
                let fw_patch = if bytes.len() >= 23 && bytes[21] != 0xF7 {
                    bytes[21] & 0x7F
                } else {
                    0
                };
                let active_hi = if bytes.len() >= 45 && bytes[21..44].iter().all(|&b| b != 0xF7) {
                    bytes[43] & 0x7F
                } else {
                    0
                };
                let active_slot = (((active_hi as u16) << 7) | ((bytes[8] & 0x7F) as u16)).min(u8::MAX as u16) as u8;
                return Some(TonexEvent::Telemetry(TonexTelemetry {
                    fw_major: bytes[5],
                    fw_minor: bytes[6],
                    fw_patch,
                    num_slots: bytes[7],
                    active_slot,
                    cpu_pct: bytes[9],
                    valid_mask,
                    gain: bytes[13],
                    bass: bytes[14],
                    mid: bytes[15],
                    treble: bytes[16],
                    volume: bytes[17],
                    bypass: bytes[18] != 0,
                    route_mode: bytes[19],
                    color_idx: bytes[20],
                    booted_from_flash: (bytes.len() >= 24 && bytes[21] != 0xF7 && bytes[22] != 0xF7).then(|| bytes[22] & 1 == 1),
                    board: Board::from_id(
                        (bytes.len() >= 26 && bytes[21..24].iter().all(|&b| b != 0xF7)).then(|| bytes[23] & 0x7F),
                    ),
                    board_build: if bytes.len() >= 26 && bytes[21..25].iter().all(|&b| b != 0xF7) { bytes[24] & 0x7F } else { 0 },
                    board_variant: if bytes.len() >= 27 && bytes[21..26].iter().all(|&b| b != 0xF7) { bytes[25] & 0x7F } else { 0 },
                    chip_uid: chip_uid(bytes),
                    temp_c: (bytes.len() >= 44 && bytes[21..43].iter().all(|&b| b != 0xF7))
                        .then(|| bytes[42] & 0x7F)
                        .filter(|&t| t < 127),
                }));
            }
            // CODEC_DIAG: tx_buf, 11 nibble-coded words, 21 nibble-coded registers, then (v1.3.74+)
            // the board check at byte 136: 138 bytes in all. Older firmware ends at 137.
            0x43 if bytes.len() >= BOARD_CHECK_REPLY_LEN && bytes[136] != 0xF7 => {
                return Some(TonexEvent::BoardCheck { confirmed: bytes[136] == 1 });
            }
            0x6F if bytes.len() >= 7 => {
                return Some(TonexEvent::InstalledFirmware(match bytes[5] {
                    0 => InstalledFirmware::Same,
                    1 => InstalledFirmware::Different,
                    2 => InstalledFirmware::NotInstalled,
                    _ => InstalledFirmware::Unknown,
                }));
            }
            0x76 if bytes.len() >= 9 && bytes[5] == 5 => {
                let entry = (bytes.len() >= 18).then(|| PedalMapEntry {
                    msg_type: bytes[8],
                    channel: bytes[9],
                    number: bytes[10],
                    action: bytes[11],
                    arg0: bytes[12],
                    arg1: bytes[13],
                    scope: None,
                    flags: bytes[14],
                    on: bytes[15],
                    off: bytes[16],
                });
                return Some(TonexEvent::MidiMapEntry {
                    index: bytes[6] as u16,
                    count: bytes[7] as u16,
                    entry,
                });
            }
            0x76 if bytes.len() >= 9 && bytes[5] == 3 => {
                return Some(TonexEvent::MidiMapSaved(match bytes[7] {
                    0 => MidiMapSave::Saved,
                    1 => MidiMapSave::Unchanged,
                    2 => MidiMapSave::NotHere,
                    _ => MidiMapSave::Failed,
                }));
            }
            0x42 if bytes.len() >= 8 => {
                let mut comp = [[64u8, 0, 0]; 10];
                if bytes.len() >= 38 {
                    for (i, m) in comp.iter_mut().enumerate() {
                        *m = [bytes[7 + i] & 0x7F, bytes[17 + i] & 0x7F, bytes[27 + i] & 0x7F];
                    }
                }
                let looper = if bytes.len() >= 41 {
                    [bytes[37] & 0x7F, bytes[38] & 0x7F, bytes[39] & 0x7F]
                } else {
                    [0u8; 3]
                };
                let block_peaks = if bytes.len() >= 40 + FX_NUM_BLOCKS + 1 {
                    let mut bp = [0u8; FX_NUM_BLOCKS];
                    for (i, dst) in bp.iter_mut().enumerate() {
                        *dst = bytes[40 + i] & 0x7F;
                    }
                    Some(bp)
                } else {
                    None
                };
                let out_lim_gr_half_db = if bytes.len() >= 40 + FX_NUM_BLOCKS + 2 {
                    bytes[40 + FX_NUM_BLOCKS] & 0x7F
                } else {
                    0
                };
                let dq_base = 40 + FX_NUM_BLOCKS + 1;
                let dyneq_gain_half_db = if bytes.len() >= dq_base + DYNEQ_BANDS + 1 {
                    let mut dq = [64u8; DYNEQ_BANDS];
                    for (i, dst) in dq.iter_mut().enumerate() {
                        *dst = bytes[dq_base + i] & 0x7F;
                    }
                    Some(dq)
                } else {
                    None
                };
                let dqb_base = dq_base + DYNEQ_BANDS;
                let dyneq_block_half_db = (bytes.len() >= dqb_base + 10 * DYNEQ_BANDS + 1).then(|| {
                    let mut per = [[64u8; DYNEQ_BANDS]; FX_NUM_BLOCKS];
                    for (b, dst) in per.iter_mut().enumerate() {
                        if let Some(si) = fx_slot_index(b) {
                            for (k, v) in dst.iter_mut().enumerate() {
                                *v = bytes[dqb_base + si * DYNEQ_BANDS + k] & 0x7F;
                            }
                        }
                    }
                    per
                });
                let cw_base = dqb_base + 10 * DYNEQ_BANDS;
                let comp_wide = (bytes.len() >= cw_base + 20 + 2 && bytes.last() == Some(&0xF7)).then(|| {
                    let mut cw = [[0u8; 2]; 10];
                    for (i, dst) in cw.iter_mut().enumerate() {
                        *dst = [bytes[cw_base + i] & 0x7F, bytes[cw_base + 10 + i] & 0x7F];
                    }
                    cw
                });
                let env_trig_cc = if bytes.len() >= 101 && bytes.last() == Some(&0xF7) {
                    bytes[bytes.len() - 2] & 0x7F
                } else {
                    0
                };
                return Some(TonexEvent::Meters {
                    in_db7: bytes[5] & 0x7F,
                    out_db7: bytes[6] & 0x7F,
                    comp,
                    looper,
                    block_peaks,
                    out_lim_gr_half_db,
                    dyneq_gain_half_db,
                    dyneq_block_half_db,
                    env_trig_cc,
                    comp_wide,
                });
            }
            0x1C if bytes.len() >= 9 => {
                return Some(TonexEvent::TypeSwitched {
                    block: bytes[5] & 0x0F,
                    model: bytes[6] & 0x7F,
                    status: TypeSwitchStatus::from_byte(bytes[7]),
                });
            }
            0x1B if bytes.len() >= 9 => {
                let end = bytes.len() - usize::from(bytes.last() == Some(&0xF7));
                let has_hi = (bytes[7] & 0x02) != 0;
                let (body_end, opt_hi) = if has_hi && end > 8 {
                    (end - 1, Some(bytes[end - 1]))
                } else {
                    (end, None)
                };
                let slot = if has_hi {
                    Some(slot_with_opt_hi(bytes[5], opt_hi))
                } else {
                    (bytes[5] != TYPE_MEM_LIVE).then_some(bytes[5] & 0x7F)
                };
                let body = &bytes[8..body_end];
                return Some(TonexEvent::TypeMem {
                    slot,
                    part: bytes[6] & 0x7F,
                    more: (bytes[7] & 0x01) != 0,
                    records: parse_type_records(body)?,
                });
            }
            0x1D if bytes.len() >= 9 => {
                let has_hi = bytes.len() >= 10 && bytes[8] != 0xF7;
                let slot = if has_hi {
                    Some(slot_with_opt_hi(bytes[5], Some(bytes[8])))
                } else if bytes[5] == TYPE_MEM_LIVE {
                    None
                } else {
                    Some(bytes[5] & 0x7F)
                };
                return Some(TonexEvent::TypeMemAck {
                    slot,
                    part: bytes[6] & 0x7F,
                    ok: bytes[7] == 0,
                });
            }
            0x7A if bytes.len() >= 6 + 2 * SPECTRUM_BANDS + 1 => {
                let mut input = [0u8; SPECTRUM_BANDS];
                let mut output = [0u8; SPECTRUM_BANDS];
                for k in 0..SPECTRUM_BANDS {
                    input[k] = bytes[6 + k] & 0x7F;
                    output[k] = bytes[6 + SPECTRUM_BANDS + k] & 0x7F;
                }
                return Some(TonexEvent::Spectrum { block: bytes[5] & 0x7F, input, output });
            }
            0x49 if bytes.len() >= 10 => {
                let cents = ((bytes[7] & 0x7F) as i16 - 64).clamp(-50, 50) as i8;
                return Some(TonexEvent::Tuner {
                    active: bytes[5] != 0,
                    note: bytes[6] & 0x7F,
                    cents,
                    locked: bytes[8] != 0,
                });
            }
            0x50 if bytes.len() >= 8 => {
                // Firmware sets byte 6 to nam_unit (0 = NAM1, 1 = NAM2), NOT an error status.
                let opt_hi = (bytes.len() >= 9 && bytes[7] != 0xF7).then(|| bytes[7]);
                return Some(TonexEvent::UploadBeginAck {
                    slot: slot_with_opt_hi(bytes[5], opt_hi),
                    nam_unit: bytes[6] & 1,
                    ok: true,
                });
            }
            0x52 if bytes.len() >= 8 => {
                return Some(TonexEvent::UploadCommitAck {
                    slot: slot_with_opt_hi(bytes[5], bytes.get(7).copied()),
                    ok: bytes[6] == 0,
                });
            }
            0x56 if bytes.len() >= 9 => {
                return Some(TonexEvent::IrCommitAck {
                    slot: slot_with_opt_hi(bytes[5], bytes.get(8).copied()),
                    unit: bytes[6] & 1,
                    ok: bytes[7] == 0,
                });
            }
            0x60 if bytes.len() >= 8 => {
                return Some(TonexEvent::SaveAck {
                    slot: slot_with_opt_hi(bytes[5], bytes.get(7).copied()),
                    ok: bytes[6] == 0,
                });
            }
            0x61 if bytes.len() >= 8 => {
                return Some(TonexEvent::CloneAck {
                    slot: slot_with_opt_hi(bytes[5], bytes.get(7).copied()),
                    ok: bytes[6] == 0,
                });
            }
            0x5B if bytes.len() >= 8 => {
                return Some(TonexEvent::ClearAck {
                    slot: slot_with_opt_hi(bytes[5], bytes.get(7).copied()),
                    status: bytes[6],
                });
            }
            0x4A if bytes.len() >= 9 => {
                return Some(TonexEvent::FlashVerifyProgress {
                    pass: bytes[5] & 0x7F,
                    mode: bytes[6] & 0x7F,
                    pct: (bytes[7] & 0x7F).min(100),
                });
            }
            0x4B if bytes.len() >= 7 => {
                return Some(TonexEvent::FlushPersistAck { status: bytes[5] & 0x7F });
            }
            0x4C if bytes.len() >= 7 + DYNEQ_WIRE_LEN => {
                if let Some(cfg) = TonexDynEqCfg::from_wire(&bytes[6..6 + DYNEQ_WIRE_LEN]) {
                    // len == 39: legacy blockless; len == 40: legacy with block; len == 41: extended with block + slot_hi7
                    let block = (bytes.len() >= 8 + DYNEQ_WIRE_LEN)
                        .then_some(bytes[6 + DYNEQ_WIRE_LEN] & 0x7F)
                        .filter(|&b| (b as usize) < FX_NUM_BLOCKS);
                    let opt_hi = (bytes.len() >= 9 + DYNEQ_WIRE_LEN)
                        .then(|| bytes[7 + DYNEQ_WIRE_LEN])
                        .filter(|&b| b != 0xF7);
                    let target = if let Some(hi) = opt_hi {
                        Some(slot_with_opt_hi(bytes[5], Some(hi)))
                    } else if bytes[5] == 0x7F {
                        None
                    } else {
                        Some(bytes[5] & 0x7F)
                    };
                    return Some(TonexEvent::DynEqState { target, block, cfg });
                }
            }
            0x4D if bytes.len() >= 7 + NAM_CAL_WIRE_LEN => {
                if let Some(cfg) = TonexNamCalCfg::from_wire(&bytes[6..6 + NAM_CAL_WIRE_LEN]) {
                    let opt_hi = bytes.get(6 + NAM_CAL_WIRE_LEN).copied().filter(|&b| b != 0xF7);
                    let target = if let Some(hi) = opt_hi {
                        Some(slot_with_opt_hi(bytes[5], Some(hi)))
                    } else if bytes[5] == 0x7F {
                        None
                    } else {
                        Some(bytes[5] & 0x7F)
                    };
                    return Some(TonexEvent::NamCalState { target, cfg });
                }
            }
            0x4E if bytes.len() >= 7 + EQ_CUT_EXT_WIRE_LEN => {
                let ext = TonexEqCutExt::from_wire(&bytes[6..6 + EQ_CUT_EXT_WIRE_LEN]);
                let opt_hi = bytes.get(6 + EQ_CUT_EXT_WIRE_LEN).copied().filter(|&b| b != 0xF7);
                let target = if let Some(hi) = opt_hi {
                    Some(slot_with_opt_hi(bytes[5], Some(hi)))
                } else if bytes[5] == 0x7F {
                    None
                } else {
                    Some(bytes[5] & 0x7F)
                };
                return Some(TonexEvent::EqCutBlkState { target, ext });
            }
            0x1E if bytes.len() >= 7 => {
                let end = bytes.len() - usize::from(*bytes.last().unwrap_or(&0) == 0xF7);
                let slot_lo = bytes[5] & 0x7F;
                let mut pos = 6usize;
                let mut assets: [SlotAssetMeta; 4] = Default::default();
                for dst in &mut assets {
                    if pos + 9 > end {
                        return None;
                    }
                    let flags = bytes[pos] & 0x7F;
                    let len = (((bytes[pos + 1] & 0x7F) as u16) << 7) | ((bytes[pos + 2] & 0x7F) as u16);
                    let scale_raw = unpack_7bit(&bytes[pos + 3..pos + 8]);
                    let scale = if scale_raw.len() >= 4 {
                        f32::from_le_bytes([scale_raw[0], scale_raw[1], scale_raw[2], scale_raw[3]])
                    } else {
                        0.0
                    };
                    let nlen = (bytes[pos + 8] & 0x7F) as usize;
                    pos += 9;
                    if pos + nlen > end {
                        return None;
                    }
                    let name = String::from_utf8_lossy(&bytes[pos..pos + nlen]).trim().to_string();
                    pos += nlen;
                    *dst = SlotAssetMeta {
                        present: (flags & 0x01) != 0,
                        long_ir: (flags & 0x02) != 0,
                        ac200_slot: ((flags & 0x04) != 0)
                            .then(|| (flags >> 3) & 0x07)
                            .filter(|&s| (s as usize) < CAB_AC200_SLOTS),
                        len,
                        scale: if scale.is_finite() { scale } else { 0.0 },
                        name,
                    };
                }
                let slot = slot_with_opt_hi(slot_lo, (pos < end).then(|| bytes[pos]));
                return Some(TonexEvent::SlotAssetInfo { slot, assets });
            }
            0x1F if bytes.len() >= 13 => {
                let end = bytes.len() - usize::from(*bytes.last().unwrap_or(&0) == 0xF7);
                let raw_status = bytes[5] & 0x7F;
                let has_hi = (raw_status & 0x40) != 0;
                let ok_flag = (raw_status & 0x3F) == 0;
                let slot_lo = bytes[6] & 0x7F;
                let kind = bytes[7] & 0x03;
                let offset = (((bytes[8] & 0x7F) as u16) << 7) | ((bytes[9] & 0x7F) as u16);
                let len = (((bytes[10] & 0x7F) as u16) << 7) | ((bytes[11] & 0x7F) as u16);
                let (data_end, opt_hi) = if has_hi && end > 12 {
                    (end - 1, Some(bytes[end - 1]))
                } else {
                    (end, None)
                };
                let slot = slot_with_opt_hi(slot_lo, opt_hi);
                if !ok_flag {
                    return Some(TonexEvent::SlotAssetChunk { ok: false, slot, kind, offset, len, data: Vec::new() });
                }
                let raw = unpack_7bit(&bytes[12..data_end]);
                let want = len as usize;
                if raw.len() < want + 4 {
                    return Some(TonexEvent::SlotAssetChunk { ok: false, slot, kind, offset, len, data: Vec::new() });
                }
                let data = raw[..want].to_vec();
                let wire_crc = u32::from_le_bytes([raw[want], raw[want + 1], raw[want + 2], raw[want + 3]]);
                let ok = crc32_ieee(&data) == wire_crc;
                return Some(TonexEvent::SlotAssetChunk { ok, slot, kind, offset, len, data });
            }
            0x68 if bytes.len() >= 24 => {
                let end = bytes.len() - usize::from(*bytes.last().unwrap_or(&0) == 0xF7);
                let raw = unpack_7bit(&bytes[5..end]);
                if raw.len() >= 14 {
                    return Some(TonexEvent::FlashInfo(TonexFlashInfo {
                        ok: raw[0] == 0,
                        jedec_mfg: raw[1],
                        jedec_type: raw[2],
                        jedec_cap: raw[3],
                        rom_version: u32::from_le_bytes([raw[4], raw[5], raw[6], raw[7]]),
                        flash_size: u32::from_le_bytes([raw[8], raw[9], raw[10], raw[11]]),
                        page_size: u16::from_le_bytes([raw[12], raw[13]]),
                        openrig_installed: raw.get(14).copied().unwrap_or(0) != 0,
                    }));
                }
            }
            0x69 if bytes.len() >= 43 => {
                let end = bytes.len() - usize::from(*bytes.last().unwrap_or(&0) == 0xF7);
                let status = bytes[5];
                let raw = unpack_7bit(&bytes[6..end]);
                if raw.len() >= 32 {
                    let mut sha256 = [0u8; 32];
                    sha256.copy_from_slice(&raw[..32]);
                    return Some(TonexEvent::FlashSha256 { status, sha256 });
                }
            }
            0x2E if bytes.len() >= 9 && bytes[5] == 0x10 => {
                if bytes.last() != Some(&0xF7) {
                    return None;
                }
                let end = bytes.len() - 1;
                if (end - 8) % 8 == 1 {
                    return None;
                }
                let raw = unpack_7bit(&bytes[8..end]);
                if raw.len() % 4 != 0 {
                    return None;
                }
                let crcs = raw.chunks_exact(4).map(|c| u32::from_le_bytes([c[0], c[1], c[2], c[3]])).collect();
                return Some(TonexEvent::FlashCheckCrcs { part: bytes[6], parts: bytes[7], crcs });
            }
            0x2E if bytes.len() >= 10 => {
                let end = bytes.len() - usize::from(*bytes.last().unwrap_or(&0) == 0xF7);
                let probe_diag = if end >= 27 {
                    let raw = unpack_7bit(&bytes[9..end]);
                    (raw.len() >= 15).then(|| FlashProbeDiag {
                        sr: [raw[0], raw[1], raw[2]],
                        diff_off: u32::from_le_bytes(raw[3..7].try_into().unwrap()),
                        w1: u32::from_le_bytes(raw[7..11].try_into().unwrap()),
                        w2: u32::from_le_bytes(raw[11..15].try_into().unwrap()),
                    })
                } else {
                    None
                };
                return Some(TonexEvent::FlashPrepared {
                    status: bytes[5],
                    mode: bytes[6],
                    tried: bytes[7],
                    probe_fail: bytes[8],
                    probe_diag,
                });
            }
            0x2F if bytes.len() >= 8 => {
                let end = bytes.len() - usize::from(*bytes.last().unwrap_or(&0) == 0xF7);
                if let Some(c) = FlashVChunk::parse(bytes[5], &unpack_7bit(&bytes[6..end])) {
                    return Some(TonexEvent::FlashVChunk(c));
                }
            }
            SYSEX_V16_REP if bytes.len() >= 7 => {
                let end = bytes.len() - usize::from(*bytes.last().unwrap_or(&0) == 0xF7);
                let p = &bytes[5..end];
                let decode_target = |slot_lo: u8, opt_hi: Option<u8>| -> Option<u8> {
                    if let Some(hi) = opt_hi {
                        Some(slot_with_opt_hi(slot_lo, Some(hi)))
                    } else if slot_lo == 0x7F {
                        None
                    } else {
                        Some(slot_lo & 0x7F)
                    }
                };
                match p[0] {
                    V16_SUB_PRESET_FLAGS if p.len() >= 4 => {
                        let target = decode_target(p[1], p.get(4).copied());
                        let flags = (p[2] as u16 & 0x7F) | ((p[3] as u16 & 0x7F) << 7);
                        return Some(TonexEvent::V16PresetFlags { target, flags });
                    }
                    V16_SUB_FX_OUT_VOL if p.len() >= 2 + FX_NUM_BLOCKS => {
                        let target = decode_target(p[1], p.get(2 + FX_NUM_BLOCKS).copied());
                        let mut fx_out_vol = [FX_OUT_VOL_UNITY; FX_NUM_BLOCKS];
                        for (i, dst) in fx_out_vol.iter_mut().enumerate() {
                            *dst = p[2 + i] & 0x7F;
                        }
                        return Some(TonexEvent::V16FxOutVol { target, fx_out_vol });
                    }
                    V16_SUB_FX_EXT_P if p.len() >= 7 => {
                        let target = decode_target(p[1], p.get(7).copied());
                        let blk = p[2] & 0x7F;
                        let params = [p[3] & 0x7F, p[4] & 0x7F, p[5] & 0x7F, p[6] & 0x7F];
                        return Some(TonexEvent::V16FxExtP { target, blk, params });
                    }
                    V16_SUB_LOOPER_POS if p.len() >= 3 => {
                        let target = decode_target(p[1], p.get(3).copied());
                        let pos = p[2] & 0x01;
                        return Some(TonexEvent::V16LooperPos { target, pos });
                    }
                    V16_SUB_FS_MODE_CFG if p.len() >= 7 => {
                        let mask = (p[1] & 0x1F).max(1);
                        let order = [p[2] & 0x7F, p[3] & 0x7F, p[4] & 0x7F, p[5] & 0x7F, p[6] & 0x7F];
                        return Some(TonexEvent::V16FsModeCfg(TonexFsModeCfg { mask, order }));
                    }
                    V16_SUB_FS_HOLD_CFG if p.len() >= 3 => {
                        return Some(TonexEvent::V16FsHoldCfg(TonexFsHoldCfg {
                            action: p[1].min(8),
                            arg0: p[2] & 0x7F,
                        }));
                    }
                    V16_SUB_FS_OPTS if p.len() >= 4 => {
                        return Some(TonexEvent::V16FsOptsCfg(
                            TonexFsOptsCfg {
                                trigger_mode: p[1] & 0x7F,
                                active_action: p[2] & 0x7F,
                                ext_cycle_bank: p[3] & 0x7F,
                                ext_ctrl_mode: p.get(4).copied().unwrap_or(0) & 0x7F,
                            }
                            .sanitized(),
                        ));
                    }
                    V16_SUB_EXT_CTRL if p.len() >= 4 => {
                        let target = decode_target(p[1], p.get(4).copied());
                        let (block, pidx) = (p[2] & 0x7F, p[3] & 0x7F);
                        let ext_ctrl = knob_target_valid(block, pidx).then_some(TonexKnobTarget { block, pidx });
                        return Some(TonexEvent::V16ExtCtrl { target, ext_ctrl });
                    }
                    V16_SUB_PEDAL_FS if p.len() == 2 + EXT_FS_WIRE_LEN && p[1] == 0x02 => {
                        // Ack for atomic SET_ALL_EXT_FS (0x6B 0x0D 0x02): absorb cleanly.
                        return None;
                    }
                    V16_SUB_PEDAL_FS if p.len() >= 2 + PEDAL_FS_WIRE_LEN => {
                        let has_ext = p.len() >= 2 + PEDAL_FS_WIRE_V2;
                        let wire_end = 2 + if has_ext { PEDAL_FS_WIRE_V2 } else { PEDAL_FS_WIRE_LEN };
                        let target = decode_target(p[1], p.get(wire_end).copied());
                        let cfg = TonexPedalFsCfg::from_wire(&p[2..wire_end]);
                        return Some(TonexEvent::V16PedalFs { target, cfg });
                    }
                    crate::tonex_scenes::V16_SUB_SCENES => {
                        return crate::tonex_scenes::parse_v16_scenes_reply(p);
                    }
                    V16_SUB_MIDI_MAP if p.len() >= 2 => {
                        let op = p[1] & 0x7F;
                        match op {
                            3 if p.len() >= 5 => {
                                return Some(TonexEvent::MidiMapSaved(match p[4] {
                                    0 => MidiMapSave::Saved,
                                    1 => MidiMapSave::Unchanged,
                                    2 => MidiMapSave::NotHere,
                                    _ => MidiMapSave::Failed,
                                }));
                            }
                            4 if p.len() >= 6 => {
                                let index = ((p[2] & 0x7F) as u16) | (((p[3] & 0x7F) as u16) << 7);
                                let count = ((p[4] & 0x7F) as u16) | (((p[5] & 0x7F) as u16) << 7);
                                let entry = (p.len() >= 17).then(|| PedalMapEntry {
                                    msg_type: p[6] & 0x07,
                                    channel: p[7] & 0x7F,
                                    number: p[8] & 0x7F,
                                    action: p[9] & 0x7F,
                                    arg0: p[10] & 0x7F,
                                    arg1: p[11] & 0x7F,
                                    scope: decode_midi_scope(p[12], p[13]),
                                    flags: p[14] & 0x7F,
                                    on: p[15] & 0x7F,
                                    off: p[16] & 0x7F,
                                });
                                return Some(TonexEvent::MidiMapEntry { index, count, entry });
                            }
                            _ => return None,
                        }
                    }
                    V16_SUB_AC200_IR if p.len() >= 4 => {
                        let op = p[1] & 0x7F;
                        match op {
                            0x00 => {
                                let ac_slot = p[2] & 0x7F;
                                let present = p[3] != 0;
                                let name = if present && p.len() > 4 {
                                    String::from_utf8_lossy(&p[4..]).trim_end_matches('\0').to_string()
                                } else {
                                    String::new()
                                };
                                return Some(TonexEvent::V16Ac200Slot { ac_slot, present, name });
                            }
                            0x01 | 0x03 | 0x04 => {
                                let ac_slot = p[2] & 0x7F;
                                let ok = p[3] == 0;
                                let saved = p.get(4).map(|&b| b != 0);
                                return Some(TonexEvent::V16Ac200Ack { op, ac_slot, ok, saved });
                            }
                            0x05 if p.len() >= 5 => {
                                let slot = slot_with_opt_hi(p[2], p.get(5).copied());
                                let ac_slot = if (p[3] & 0x7F) < CAB_AC200_SLOTS as u8 {
                                    Some(p[3] & 0x7F)
                                } else {
                                    None
                                };
                                let ok = p[4] == 0;
                                return Some(TonexEvent::V16Ac200AssignAck { slot, ac_slot, ok });
                            }
                            _ => return None,
                        }
                    }
                    V16_SUB_AUDIO_MODE if p.len() >= 8 => {
                        let mode = DspAudioMode::from_wire(p[1])?;
                        let block_size = p[2] & 0x7F;
                        let codec_osr = p[3] & 0x7F;
                        if block_size == 0 || codec_osr == 0 {
                            return None;
                        }
                        let tx_target_frames = ((p[4] & 0x7F) as u16) | (((p[5] & 0x7F) as u16) << 7);
                        let supported_mask = p[6] & 0x7F;
                        let saved_raw = p[7] & 0x7F;
                        return Some(TonexEvent::V16AudioMode(DspAudioModeReport {
                            mode,
                            block_size,
                            codec_osr,
                            tx_target_frames,
                            supported_mask,
                            saved: (saved_raw != 0x7F).then_some(saved_raw),
                        }));
                    }
                    V16_SUB_BULK_EXTRAS if p.len() >= 5 + FX_NUM_BLOCKS + FX_NUM_BLOCKS * 4 => {
                        let ext_len = 5 + FX_NUM_BLOCKS + FX_NUM_BLOCKS * 4;
                        let (env_trig, slot_hi_idx) = if p.len() >= ext_len + ENV_TRIG_WIRE_LEN {
                            let et = TonexEnvTrigCfg::from_wire(
                                &p[ext_len..ext_len + ENV_TRIG_WIRE_LEN],
                            )
                            .unwrap_or_default();
                            (et, ext_len + ENV_TRIG_WIRE_LEN)
                        } else {
                            (TonexEnvTrigCfg::default(), ext_len)
                        };
                        let target = decode_target(p[1], p.get(slot_hi_idx).copied());
                        let flags = (p[2] as u16 & 0x7F) | ((p[3] as u16 & 0x7F) << 7);
                        let looper_pos = p[4] & 0x01;
                        let mut fx_out_vol = [FX_OUT_VOL_UNITY; FX_NUM_BLOCKS];
                        for (i, dst) in fx_out_vol.iter_mut().enumerate() {
                            *dst = p[5 + i] & 0x7F;
                        }
                        let base = 5 + FX_NUM_BLOCKS;
                        let mut fx_ext_p = [[0u8; 4]; FX_NUM_BLOCKS];
                        for b in 0..FX_NUM_BLOCKS {
                            for j in 0..4 {
                                fx_ext_p[b][j] = p[base + b * 4 + j] & 0x7F;
                            }
                        }
                        return Some(TonexEvent::V16BulkExtras {
                            target,
                            extras: TonexV16PresetExtras {
                                flags,
                                looper_pos,
                                fx_out_vol,
                                fx_ext_p,
                                env_trig,
                                pedal_fs: TonexPedalFsCfg::default(),
                            },
                        });
                    }
                    V16_SUB_ENV_TRIG if p.len() >= 2 + ENV_TRIG_WIRE_LEN => {
                        let target = decode_target(p[1], p.get(2 + ENV_TRIG_WIRE_LEN).copied());
                        if let Some(cfg) =
                            TonexEnvTrigCfg::from_wire(&p[2..2 + ENV_TRIG_WIRE_LEN])
                        {
                            return Some(TonexEvent::V16EnvTrig { target, cfg });
                        }
                    }
                    _ => {}
                }
            }
            0x6A if bytes.len() >= 18 => {
                let end = bytes.len() - usize::from(*bytes.last().unwrap_or(&0) == 0xF7);
                let ok = bytes[5] == 0;
                let raw = unpack_7bit(&bytes[6..end]);
                if raw.len() >= 10 {
                    let offset = u32::from_le_bytes([raw[0], raw[1], raw[2], raw[3]]);
                    let len = u16::from_le_bytes([raw[4], raw[5]]);
                    let crc32 = u32::from_le_bytes([raw[6], raw[7], raw[8], raw[9]]);
                    let data = if ok && raw.len() >= 10 + len as usize {
                        raw[10..10 + len as usize].to_vec()
                    } else {
                        Vec::new()
                    };
                    return Some(TonexEvent::FlashChunk { ok, offset, len, crc32, data });
                }
            }
            0x6B if bytes.len() >= 7 => {
                return Some(TonexEvent::FlashWriteBeginAck { ok: bytes[5] == 0 });
            }
            0x6C if bytes.len() >= 7 => {
                return Some(TonexEvent::FlashSectorAck { status: bytes[5] });
            }
            0x6D if bytes.len() >= 43 => {
                let end = bytes.len() - usize::from(*bytes.last().unwrap_or(&0) == 0xF7);
                let ok = bytes[5] == 0;
                let raw = unpack_7bit(&bytes[6..end]);
                if raw.len() >= 32 {
                    let mut sha256 = [0u8; 32];
                    sha256.copy_from_slice(&raw[..32]);
                    return Some(TonexEvent::FlashWriteEndAck { ok, sha256 });
                }
            }
            0x6E if bytes.len() >= 7 => {
                let end = bytes.len() - usize::from(*bytes.last().unwrap_or(&0) == 0xF7);
                let part = bytes[5];
                let data = if end > 6 { unpack_7bit(&bytes[6..end]) } else { Vec::new() };
                return Some(TonexEvent::FlashFcbPart { part, data });
            }
            0x74 if bytes.len() >= 7 => return Some(TonexEvent::ExtStompAck),
            0x73 => {
                if let Some(st) = parse_fx_state(bytes) {
                    return Some(TonexEvent::FxState(st));
                }
            }
            0x59 if bytes.len() >= 17 => {
                return Some(TonexEvent::SdramStatus {
                    ok: bytes[5] & 1 == 1,
                    free_bytes: unpack_u32_7(&bytes[6..11]),
                    march_errs: unpack_u32_7(&bytes[11..16]),
                });
            }
            0x58 if bytes.len() >= 9 => return parse_usb_audio(bytes).map(TonexEvent::UsbAudio),
            0x0E => return parse_hw(bytes),
            0x5A if bytes.len() >= 12 => {
                return Some(TonexEvent::ColdPing {
                    result: bytes[5] & 0x7F,
                    token: unpack_u32_7(&bytes[6..11]),
                });
            }
            0x5C if bytes.len() >= 21 => {
                let mut loops = [(0u8, 0u8, 127u8, 0u16); 3];
                for i in 0..3 {
                    let o = 8 + i * 4;
                    let tenths = (bytes[o + 2] as u16) | ((bytes[o + 3] as u16) << 7);
                    let inn = if bytes.len() >= 24 { bytes[20 + i] & 0x7F } else { 127 };
                    loops[i] = (bytes[o] & 7, bytes[o + 1] & 0x7F, inn, tenths);
                }
                let mut tone = [[LOOP_TONE_FLAT; 3]; 3];
                if bytes.len() >= 33 {
                    for (i, t) in tone.iter_mut().enumerate() {
                        for (b, v) in t.iter_mut().enumerate() {
                            *v = bytes[23 + i * 3 + b] & 0x7F;
                        }
                    }
                }
                let modes = (bytes.len() >= 36).then(|| [bytes[32] & 3, bytes[33] & 3, bytes[34] & 3]);
                return Some(TonexEvent::LooperState {
                    selected: bytes[5] & 3,
                    mem_pct: bytes[6] & 0x7F,
                    restart: bytes[7] & 1 == 1,
                    loops,
                    tone,
                    modes,
                });
            }
            0x62 if bytes.len() >= 10 => {
                return Some(TonexEvent::AutosaveState(AutosaveState {
                    enabled: bytes[5] & 1 == 1,
                    saved_mask: (bytes[6] as u16 & 0x7F) | ((bytes[7] as u16 & 0x7F) << 7) | ((bytes[8] as u16 & 0x03) << 14),
                    writable: bytes.len() >= 11 && bytes[9] != 0xF7 && bytes[9] != 0,
                    page: if bytes.len() >= 12 && bytes[10] != 0xF7 { bytes[10] & 0x7F } else { 0 },
                }));
            }
            0x64 => {
                if let Some((slot, cfg)) = parse_mtap_state(bytes) {
                    return Some(TonexEvent::MtapState { slot, cfg });
                }
            }
            0x63 if bytes.len() == 7 => return Some(TonexEvent::SlotState { slot: bytes[5] & 0x7F, state: None }),
            0x63 if bytes.len() == 8 => {
                return Some(TonexEvent::SlotState {
                    slot: slot_with_opt_hi(bytes[5], Some(bytes[6])),
                    state: None,
                });
            }
            0x63 => {
                // First try deterministic v1.3.77+/v1.4.0+ parse: dump -> n_dyneq -> n_eq -> 7 scalars -> optional slot_hi7.
                if let Some((fx, Some(v))) = parse_fx_state_inner(bytes, true) {
                    return Some(TonexEvent::SlotState {
                        slot: fx.slot,
                        state: Some(Box::new(StoredPreset {
                            gain: v[0] & 0x7F,
                            bass: v[1] & 0x7F,
                            mid: v[2] & 0x7F,
                            treble: v[3] & 0x7F,
                            volume: v[4] & 0x7F,
                            color_idx: v[5] & 7,
                            route_mode: crate::tonex_out::norm(v[6] & 0x7F),
                            fx,
                        })),
                    });
                }
                // Fallback for pre-v1.3.77 stored dumps that end right before the 7 scalar bytes (no slot_hi7).
                let n = bytes.len();
                if n >= 8 + 8 && bytes[n - 1] == 0xF7 {
                    let mut truncated = bytes[..n - 8].to_vec();
                    truncated.push(0xF7);
                    if let Some(fx) = parse_fx_state(&truncated) {
                        let v = &bytes[n - 8..n - 1];
                        return Some(TonexEvent::SlotState {
                            slot: fx.slot,
                            state: Some(Box::new(StoredPreset {
                                gain: v[0] & 0x7F,
                                bass: v[1] & 0x7F,
                                mid: v[2] & 0x7F,
                                treble: v[3] & 0x7F,
                                volume: v[4] & 0x7F,
                                color_idx: v[5] & 7,
                                route_mode: crate::tonex_out::norm(v[6] & 0x7F),
                                fx,
                            })),
                        });
                    }
                }
            }
            _ => {}
        }
    }
    None
}

#[derive(Debug, Clone)]
pub struct ExtractedNam {
    pub name: String,
    pub weights: Vec<f32>,
    pub loudness_db: Option<f32>,
    pub input_level_dbu: Option<f32>,
    pub output_level_dbu: Option<f32>,
    /// The rate the capture was trained at, when the file says. The pedal runs NAM at 48 kHz.
    pub sample_rate: Option<f32>,
}

/// Extracts the 1,871 float32 NAM A2-Lite weights + optional loudness/calibration metadata
/// from either a `.namb` binary file or a `.nam` JSON file.
pub fn extract_a2lite_with_meta(path: &Path) -> Result<ExtractedNam> {
    let fallback_name = path.file_stem().and_then(|s| s.to_str()).unwrap_or("A2-Lite").to_string();
    let bytes = std::fs::read(path).with_context(|| format!("reading {}", path.display()))?;

    // Binary .namb format: u32 LE magic 0x4E414D42 ("BMAN" in bytes)
    if bytes.len() >= 32 && u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]) == 0x4E41_4D42 {
        return parse_namb(&bytes, fallback_name);
    }

    // JSON .nam format
    let root: Value = serde_json::from_slice(&bytes).with_context(|| format!("parsing {} as .nam JSON", path.display()))?;
    let meta = root.get("metadata");
    let meta_name = meta
        .and_then(|m| m.get("name"))
        .and_then(|n| n.as_str())
        .filter(|s| !s.trim().is_empty())
        .map(|s| s.to_string())
        .unwrap_or(fallback_name);
    let loudness_db = meta.and_then(|m| m.get("loudness")).and_then(|v| v.as_f64()).map(|v| v as f32);
    let input_level_dbu = meta.and_then(|m| m.get("input_level_dbu")).and_then(|v| v.as_f64()).map(|v| v as f32);
    let output_level_dbu = meta.and_then(|m| m.get("output_level_dbu")).and_then(|v| v.as_f64()).map(|v| v as f32);

    let found = find_a2lite_in_json(&root, None).map_err(|why| anyhow!("{} can't be loaded: {why}", path.display()))?;
    if let Some((weights, sample_rate)) = found {
        return Ok(ExtractedNam {
            name: meta_name,
            weights,
            loudness_db,
            input_level_dbu,
            output_level_dbu,
            sample_rate,
        });
    }
    bail!(
        "{} does not contain a NAM A2-Lite (3-channel, 1,871-weight) model. Pick a NAM A2 capture (\"A2 only\" in TONE3000).",
        path.display()
    )
}

/// Backwards-compatible wrapper returning `(name, weights)`.
pub fn extract_a2lite_weights(path: &Path) -> Result<(String, Vec<f32>)> {
    let e = extract_a2lite_with_meta(path)?;
    Ok((e.name, e.weights))
}

/// Looper commands ([`TonexMidi::looper_cmd`], firmware `looper.h`). Firmware v1.3.20+ unless noted.
pub const LOOPER_SELECT: u8 = 1;
/// The stomp press, on the selected loop.
pub const LOOPER_PRESS: u8 = 2;
pub const LOOPER_CLEAR_SELECTED: u8 = 3;
pub const LOOPER_STOP_ALL: u8 = 4;
pub const LOOPER_LEVEL: u8 = 5;
pub const LOOPER_STATE: u8 = 6;
pub const LOOPER_STOP_ONE: u8 = 7;
pub const LOOPER_IN_LEVEL: u8 = 8;
/// Select loop `a` and tap the stomp on it (Firmware v1.3.40+).
pub const LOOPER_TAP: u8 = 9;
/// Clear loop `a` (Firmware v1.3.40+).
pub const LOOPER_CLEAR_LOOP: u8 = 10;
/// Loop number meaning every loop at once (Firmware v1.3.40+; also ALT's fourth stop).
pub const ALL_LOOPS: u8 = 3;
/// Loop `a`'s Bass; Mid and Treble are the next two ops, `b` = 0..127, 64 = flat, -12..+12 dB
/// (Firmware v1.3.41+).
pub const LOOPER_TONE_BASS: u8 = 11;
/// Loop `a` plays backwards / at half speed: `b` = 0 off, 1 on, 2 flip (all loops: on for every
/// loop holding audio unless all of them have it). Firmware v1.3.46+.
pub const LOOPER_REVERSE: u8 = 14;
pub const LOOPER_HALF: u8 = 15;
/// First firmware with looper reverse / half speed.
pub const LOOP_MODES_FW: (u8, u8, u8) = (1, 3, 46);
/// Bits of a loop's mode byte in the looper state (Firmware v1.3.46+).
pub const LOOP_MODE_REVERSE: u8 = 1;
pub const LOOP_MODE_HALF: u8 = 2;
/// A loop tone band's value that leaves it flat.
pub const LOOP_TONE_FLAT: u8 = 64;
/// The loop tone bands, in op / band order.
pub const LOOP_TONE_BANDS: [&str; 3] = ["Bass", "Mid", "Treble"];

/// A loop tone value (0..127) in dB, as the firmware hears it (`loop_eq.h`).
pub fn loop_tone_db(v: u8) -> f32 {
    let d = (v & 0x7F) as f32 - 64.0;
    if d <= 0.0 { d * 12.0 / 64.0 } else { d * 12.0 / 63.0 }
}

/// `arg1` flag of an on/off entry in the pedal's table: follow the value (Firmware v1.3.46+).
pub const PEDAL_MAP_BY_VALUE: u8 = 0x01;
/// `arg1` bits 1..2 of a button entry: when it runs, 0 press / 1 tap / 2 hold (Firmware v1.3.46+,
/// `fw/midi_map.h` MM_ARG1_PRESS_*). Knob entries use arg1 for a parameter index instead.
pub const PEDAL_MAP_PRESS_SHIFT: u8 = 1;
pub const PEDAL_MAP_PRESS_MASK: u8 = 0x06;
/// Set Block Type (fw midi_map.h MM_ACT_SET_BLOCK_TYPE, [`TYPE_FW`]): `arg0` the model byte,
/// `arg1` the block in bits 3..6 above the press bits.
pub const PEDAL_ACT_SET_BLOCK_TYPE: u8 = 25;
/// The pedal's table actions that step to the next / previous valid preset slot standalone
/// (fw `MM_ACT_NEXT_SLOT = 9`, `MM_ACT_PREV_SLOT = 10`).
pub const PEDAL_ACT_NEXT_SLOT: u8 = 9;
pub const PEDAL_ACT_PREV_SLOT: u8 = 10;
/// The pedal's table action that flips the knob lock (Firmware v1.3.74, `MM_ACT_TOGGLE_KNOB_LOCK`).
pub const PEDAL_ACT_KNOB_LOCK: u8 = 26;
/// Follow a value on a setting besides the four knobs (fw `MM_ACT_SET_FX_EXTRA`, [`FX_EXTRA_MAP_FW`]):
/// `arg0` the block, `arg1` the setting ([`crate::tonex_extras`]).
pub const PEDAL_ACT_SET_FX_EXTRA: u8 = 28;
/// Flip OUTPUT block 180 deg phase invert on/off (Firmware v1.4.37+, `MM_ACT_TOGGLE_OUT_PHASE`).
pub const PEDAL_ACT_OUT_PHASE: u8 = 29;
/// Select per-preset Scene 0..3 (`arg0 = scene_idx`, Firmware v1.4.40+, `MM_ACT_SELECT_SCENE`).
pub const PEDAL_ACT_SELECT_SCENE: u8 = 30;
/// Cycle to next per-preset Scene (Firmware v1.4.40+, `MM_ACT_NEXT_SCENE`).
pub const PEDAL_ACT_NEXT_SCENE: u8 = 31;
/// Cycle to previous per-preset Scene (Firmware v1.4.40+, `MM_ACT_PREV_SCENE`).
pub const PEDAL_ACT_PREV_SCENE: u8 = 32;
/// Jump directly to preset `slot` on `scene` (Firmware v1.4.41+, `MM_ACT_SELECT_SLOT_SCENE`).
/// `arg0 = slot lo7`, `arg1 bit 0 = slot hi1`, `arg1 bits 3..4 = scene 0..3`.
pub const PEDAL_ACT_SELECT_SLOT_SCENE: u8 = 33;
/// Step forward / backward across 15-slot preset banks standalone (Firmware v1.4.44+, `MM_ACT_NEXT_BANK` / `PREV_BANK`).
pub const PEDAL_ACT_NEXT_BANK: u8 = 34;
pub const PEDAL_ACT_PREV_BANK: u8 = 35;
/// Jump directly to 0-based 15-slot preset bank `arg0` (`0..9`, Firmware v1.4.44+, `MM_ACT_SELECT_BANK`).
pub const PEDAL_ACT_SELECT_BANK: u8 = 36;
pub const PEDAL_MAP_BLOCK_SHIFT: u8 = 3;
pub const PEDAL_MAP_SCENE_SHIFT: u8 = 3;

/// Encodes a mapping's optional preset scope (`None` = Global, `Some(0..149)` = per-preset) as two
/// 7-bit MIDI bytes `(lo7, hi7)` matching `fw/midi_map.h` `midi_map_scope_encode`.
pub const fn encode_midi_scope(scope: Option<u8>) -> (u8, u8) {
    match scope {
        Some(slot) if slot < 150 => (slot & 0x7F, (slot >> 7) & 0x01),
        _ => (0x7F, 0x7F),
    }
}

/// Decodes a 14-bit scope pair `(lo7, hi7)` from `0x53 0x0F 4` matching `fw/midi_map.h`
/// `midi_map_scope_decode` (`(0x7F, 0x7F)` or `>= 150` -> `None` = Global).
pub const fn decode_midi_scope(lo7: u8, hi7: u8) -> Option<u8> {
    let lo = lo7 & 0x7F;
    let hi = hi7 & 0x7F;
    if lo == 0x7F && hi == 0x7F {
        return None;
    }
    let slot = ((hi as u16) << 7) | (lo as u16);
    if slot < 150 { Some(slot as u8) } else { None }
}

/// The arg1 the pedal stores for `m`: its entry's own arg1 plus "by value" and tap / hold.
pub fn pedal_map_arg1(m: &crate::map::Mapping, base: u8) -> u8 {
    use crate::map::Press;
    let mut arg1 = base;
    if m.by_value && m.target.is_switch() {
        arg1 |= PEDAL_MAP_BY_VALUE; // Firmware v1.3.46+; older firmware flips on every press
    }
    if m.target.takes_press() {
        let p = match m.press {
            Press::Any => 0,
            Press::Tap => 1,
            Press::Hold => 2,
        };
        arg1 = (arg1 & !PEDAL_MAP_PRESS_MASK) | (p << PEDAL_MAP_PRESS_SHIFT);
    }
    arg1
}

/// Legacy (pre-v1.4.44) onboard MIDI mapping table capacity (Global only).
pub const PEDAL_MIDI_MAP_MAX: usize = 64;
/// Scoped (Global + Per-Preset) onboard MIDI mapping table capacity (Firmware v1.4.44+, `MIDI_MAP_V2_MAX`).
pub const PEDAL_MIDI_MAP_V2_MAX: usize = 256;

/// Onboard MIDI mapping capacity for firmware `fw`: `256` on v1.4.44+, `64` on older firmware.
pub fn pedal_midi_map_cap(fw: PedalFw) -> usize {
    if fw.midi_map_v2() { PEDAL_MIDI_MAP_V2_MAX } else { PEDAL_MIDI_MAP_MAX }
}

/// The pedal's table entry (action, arg0, arg1) for a mapping to `target`, or `None` when only the
/// app can do it.
pub fn pedal_map_entry(target: &crate::map::Target) -> Option<(u8, u8, u8)> {
    use crate::map::Target;
    match target {
        Target::TonexPreset { slot } => Some((1, slot & 0x7F, (slot >> 7) & 0x01)),
        Target::TonexBypass => Some((2, 0, 0)),
        Target::TonexTuner => Some((3, 0, 0)),
        Target::TonexTrails => Some((4, 0, 0)),
        Target::TonexToggleBlock { block } => Some((5, (*block as u8) & 0x0F, 0)),
        Target::TonexFxParam { block, pidx } => Some((6, (*block as u8) & 0x0F, (*pidx as u8) & 3)),
        Target::TonexFxExtra { block, idx } => Some((PEDAL_ACT_SET_FX_EXTRA, (*block as u8) & 0x0F, idx & 0x7F)),
        Target::TonexParam { cc } => Some((7, cc & 0x7F, 0)),
        Target::TonexStompMode { mode } => Some((8, (*mode).min(4), 0)),
        Target::TonexNextPreset => Some((PEDAL_ACT_NEXT_SLOT, 0, 0)),
        Target::TonexPreviousPreset => Some((PEDAL_ACT_PREV_SLOT, 0, 0)),
        Target::TonexNextBank => Some((PEDAL_ACT_NEXT_BANK, 0, 0)),
        Target::TonexPreviousBank => Some((PEDAL_ACT_PREV_BANK, 0, 0)),
        Target::TonexBank { bank } if *bank < 10 => Some((PEDAL_ACT_SELECT_BANK, *bank, 0)),
        Target::TonexSave => Some((11, 0, 0)),
        Target::TonexSplitBlend => Some((12, 0, 0)),
        Target::TonexSplitToggle => Some((13, 0, 0)),
        Target::TonexFreezeTrigger => Some((14, 0, 0)),
        Target::TonexDelayKillDry => Some((15, 0, 0)),
        Target::TonexLoopTap { index } => Some((16, (*index).min(ALL_LOOPS), 0)),
        Target::TonexLoopStop { index } => Some((17, (*index).min(ALL_LOOPS), 0)),
        Target::TonexLoopClear { index } => Some((18, (*index).min(ALL_LOOPS), 0)),
        Target::TonexLoopLevel { index } => Some((19, (*index).min(ALL_LOOPS), 0)),
        Target::TonexAutosave => Some((20, 0, 0)),
        Target::TonexKnobLock => Some((PEDAL_ACT_KNOB_LOCK, 0, 0)),
        Target::TonexOutPhase => Some((PEDAL_ACT_OUT_PHASE, 0, 0)),
        Target::TonexScene { scene } => Some((PEDAL_ACT_SELECT_SCENE, (*scene).min(3), 0)),
        Target::TonexSlotScene { slot, scene } => Some((
            PEDAL_ACT_SELECT_SLOT_SCENE,
            slot & 0x7F,
            ((slot >> 7) & 0x01) | ((*scene).min(3) << PEDAL_MAP_SCENE_SHIFT),
        )),
        Target::TonexNextScene => Some((PEDAL_ACT_NEXT_SCENE, 0, 0)),
        Target::TonexPrevScene => Some((PEDAL_ACT_PREV_SCENE, 0, 0)),
        Target::TonexLoopTone { index, band } => Some((21, (*index).min(ALL_LOOPS), (*band).min(2))),
        Target::TonexLoopReverse { index } => Some((22, (*index).min(ALL_LOOPS), 0)),
        Target::TonexLoopHalf { index } => Some((23, (*index).min(ALL_LOOPS), 0)),
        Target::TonexTapTempo => Some((crate::tonex_tempo::PEDAL_ACT_TAP_TEMPO, 0, 0)),
        Target::TonexBeatOne => Some((crate::tonex_tempo::PEDAL_ACT_BEAT_ONE, 0, 0)),
        Target::TonexSetBlockType { block, model } if *block < FX_NUM_BLOCKS => {
            Some((PEDAL_ACT_SET_BLOCK_TYPE, model & 0x7F, ((*block as u8) & 0x0F) << PEDAL_MAP_BLOCK_SHIFT))
        }
        _ => None,
    }
}

/// For each mapping of `map`, in order: is it in the pedal's table? The first
/// How the pedal's table names `control`: message type (1 note, 2 CC, 3 program change, 4 MMC
/// command from [`MMC_MAP_FW`]), channel (127 = any channel; always for MMC) and number (the MMC
/// command).
pub fn pedal_control(control: crate::map::Control) -> (u8, u8, u8) {
    use crate::map::{Control, ANY_CHANNEL};
    let ch = |c: u8| if c == ANY_CHANNEL { 127 } else { c & 0x0F };
    match control {
        Control::Note { channel, note } => (1, ch(channel), note & 0x7F),
        Control::Cc { channel, cc } => (2, ch(channel), cc & 0x7F),
        Control::Pc { channel, program } => (3, ch(channel), program & 0x7F),
        Control::Mmc { cmd } => (4, 127, cmd & 0x7F),
    }
}

/// The app mapping for an entry of the pedal's table (inverse of [`pedal_map_entry`]), or `None`
/// for what the app can't express (unknown actions).
pub fn pedal_entry_mapping(e: &PedalMapEntry) -> Option<crate::map::Mapping> {
    use crate::map::{Control, Light, Mapping, Target, ANY_CHANNEL};
    let channel = if e.channel == 127 { ANY_CHANNEL } else { e.channel & 0x0F };
    let control = match e.msg_type {
        1 => Control::Note { channel, note: e.number & 0x7F },
        2 => Control::Cc { channel, cc: e.number & 0x7F },
        3 => Control::Pc { channel, program: e.number & 0x7F },
        4 => Control::Mmc { cmd: e.number & 0x7F },
        _ => return None,
    };
    let target = match e.action {
        1 => Target::TonexPreset { slot: (e.arg0 & 0x7F) | ((e.arg1 & 0x01) << 7) },
        2 => Target::TonexBypass,
        3 => Target::TonexTuner,
        4 => Target::TonexTrails,
        5 => Target::TonexToggleBlock { block: (e.arg0 & 0x0F) as usize },
        6 => Target::TonexFxParam { block: (e.arg0 & 0x0F) as usize, pidx: (e.arg1 & 3) as usize },
        PEDAL_ACT_SET_FX_EXTRA if (e.arg0 as usize) < FX_NUM_BLOCKS => Target::TonexFxExtra { block: e.arg0 as usize, idx: e.arg1 },
        7 => Target::TonexParam { cc: e.arg0 & 0x7F },
        8 => Target::TonexStompMode { mode: e.arg0.min(4) },
        PEDAL_ACT_NEXT_SLOT => Target::TonexNextPreset,
        PEDAL_ACT_PREV_SLOT => Target::TonexPreviousPreset,
        PEDAL_ACT_NEXT_BANK => Target::TonexNextBank,
        PEDAL_ACT_PREV_BANK => Target::TonexPreviousBank,
        PEDAL_ACT_SELECT_BANK if e.arg0 < 10 => Target::TonexBank { bank: e.arg0 },
        11 => Target::TonexSave,
        12 => Target::TonexSplitBlend,
        13 => Target::TonexSplitToggle,
        14 => Target::TonexFreezeTrigger,
        15 => Target::TonexDelayKillDry,
        16 => Target::TonexLoopTap { index: e.arg0.min(ALL_LOOPS) },
        17 => Target::TonexLoopStop { index: e.arg0.min(ALL_LOOPS) },
        18 => Target::TonexLoopClear { index: e.arg0.min(ALL_LOOPS) },
        19 => Target::TonexLoopLevel { index: e.arg0.min(ALL_LOOPS) },
        20 => Target::TonexAutosave,
        PEDAL_ACT_KNOB_LOCK => Target::TonexKnobLock,
        PEDAL_ACT_OUT_PHASE => Target::TonexOutPhase,
        PEDAL_ACT_SELECT_SCENE => Target::TonexScene { scene: e.arg0.min(3) },
        PEDAL_ACT_SELECT_SLOT_SCENE => Target::TonexSlotScene {
            slot: (e.arg0 & 0x7F) | ((e.arg1 & 0x01) << 7),
            scene: ((e.arg1 >> PEDAL_MAP_SCENE_SHIFT) & 0x03).min(3),
        },
        PEDAL_ACT_NEXT_SCENE => Target::TonexNextScene,
        PEDAL_ACT_PREV_SCENE => Target::TonexPrevScene,
        21 => Target::TonexLoopTone { index: e.arg0.min(ALL_LOOPS), band: e.arg1.min(2) },
        22 => Target::TonexLoopReverse { index: e.arg0.min(ALL_LOOPS) },
        23 => Target::TonexLoopHalf { index: e.arg0.min(ALL_LOOPS) },
        crate::tonex_tempo::PEDAL_ACT_TAP_TEMPO => Target::TonexTapTempo,
        crate::tonex_tempo::PEDAL_ACT_BEAT_ONE => Target::TonexBeatOne,
        PEDAL_ACT_SET_BLOCK_TYPE if ((e.arg1 >> PEDAL_MAP_BLOCK_SHIFT) as usize) < FX_NUM_BLOCKS => {
            Target::TonexSetBlockType { block: (e.arg1 >> PEDAL_MAP_BLOCK_SHIFT) as usize, model: e.arg0 & 0x7F }
        }
        _ => return None,
    };
    let light = (e.flags & 1 != 0).then_some(Light { on: e.on & 0x7F, off: e.off & 0x7F });
    let by_value = target.is_switch() && e.arg1 & PEDAL_MAP_BY_VALUE != 0;
    let press = match (target.takes_press(), (e.arg1 & PEDAL_MAP_PRESS_MASK) >> PEDAL_MAP_PRESS_SHIFT) {
        (true, 1) => crate::map::Press::Tap,
        (true, 2) => crate::map::Press::Hold,
        _ => crate::map::Press::Any,
    };
    let press = crate::map::press_for(control, &target, by_value, press);
    let preset_slot = e.scope.filter(|&s| s < 150);
    Some(Mapping { control, target, light, by_value, press, preset_slot })
}

/// What a controller's light shows for a mapped function.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct TonexLedState {
    pub active_slot: u8,
    pub bypass: bool,
    pub tuner: bool,
    pub trails: bool,
    pub fx_enabled: [bool; FX_NUM_BLOCKS],
    pub stomp_mode: u8,
    pub split: bool,
    pub freeze: bool,
    pub delay_kill_dry: bool,
    /// Per looper loop: recording or playing.
    pub loops_on: [bool; 3],
    /// Per looper loop: holds audio (anything but empty).
    pub loops_audio: [bool; 3],
    /// Per looper loop: its mode byte ([`LOOP_MODE_REVERSE`] | [`LOOP_MODE_HALF`]).
    pub loop_modes: [u8; 3],
    pub autosave: bool,
    /// The knob lock ([`CC_PEDAL_LOCK`]).
    pub knob_lock: bool,
    /// OUTPUT block 180 deg phase invert (`PRESET_V2_FLAG_PHASE_INV`).
    pub out_phase_inv: bool,
    /// Active per-preset scene 0..3 (`SCENE_MAX_COUNT`).
    pub active_scene: u8,
    /// Each block's model byte: a Set Block Type light is lit while its block plays that type.
    pub fx_models: [u8; FX_NUM_BLOCKS],
}

/// What a type is called in the pedal's per-type memory (fw ptype.c `pt_key`): category and
/// sub-model in an effect slot (the Feedbacker's Hold is a mode, not a type), the model for amps
/// and cabs.
pub fn type_key(block: usize, model: u8) -> u8 {
    if !fx_is_assignable(block) {
        return model & 0x7F;
    }
    let eff = fx_effective_block(block, model);
    let cat = fx_block_to_cat(eff).unwrap_or(0);
    let mut sub = fx_sub_model(block, model);
    if cat == FXCAT_FEEDBACK {
        sub &= 3;
    }
    fx_type_byte(cat, sub)
}

/// Is the function of `target` on? `None` when it has no on/off state (continuous values,
/// momentary actions). Bypass is "on" while the pedal plays (lit like a stompbox LED). The pedal's
/// firmware (v1.3.0, `mapping_state`) answers the same for a controller plugged into it.
pub fn target_is_on(target: &crate::map::Target, s: &TonexLedState) -> Option<bool> {
    use crate::map::Target;
    Some(match target {
        Target::TonexPreset { slot } => *slot == s.active_slot,
        Target::TonexBypass => !s.bypass,
        Target::TonexTuner => s.tuner,
        Target::TonexTrails => s.trails,
        Target::TonexToggleBlock { block } => *s.fx_enabled.get(*block)?,
        Target::TonexStompMode { mode } => *mode == s.stomp_mode,
        Target::TonexSplitToggle => s.split,
        Target::TonexFreezeTrigger => s.freeze,
        Target::TonexDelayKillDry => s.delay_kill_dry,
        Target::TonexLoopTap { index } if *index == ALL_LOOPS => s.loops_on.iter().any(|&on| on),
        Target::TonexLoopTap { index } => *s.loops_on.get(*index as usize)?,
        Target::TonexLoopReverse { index } => loop_mode_on(s, *index, LOOP_MODE_REVERSE)?,
        Target::TonexLoopHalf { index } => loop_mode_on(s, *index, LOOP_MODE_HALF)?,
        Target::TonexAutosave => s.autosave,
        Target::TonexKnobLock => s.knob_lock,
        Target::TonexOutPhase => s.out_phase_inv,
        Target::TonexScene { scene } => *scene == s.active_scene,
        Target::TonexSlotScene { slot, scene } => *slot == s.active_slot && *scene == s.active_scene,
        Target::TonexBank { bank } => (s.active_slot / 15) == *bank,
        Target::TonexSetBlockType { block, model } => type_key(*block, *s.fx_models.get(*block)?) == type_key(*block, *model),
        _ => return None,
    })
}

/// Loop `index` has mode `bit`; all loops ([`ALL_LOOPS`]): every loop holding audio has it (and one
/// does), as the firmware's `looper_mode_on` lights it.
pub fn loop_mode_on(s: &TonexLedState, index: u8, bit: u8) -> Option<bool> {
    if index == ALL_LOOPS {
        let with_audio: Vec<u8> = (0..3).filter(|&i| s.loops_audio[i]).map(|i| s.loop_modes[i]).collect();
        return Some(!with_audio.is_empty() && with_audio.iter().all(|m| m & bit != 0));
    }
    Some(s.loop_modes.get(index as usize)? & bit != 0)
}

/// Does `target` have an on/off state a controller light can show?
pub fn target_has_state(target: &crate::map::Target) -> bool {
    target_is_on(target, &TonexLedState::default()).is_some()
}

/// Firmware before `SYSEX_PARAMS_FW` (`legacy_cc`) only: the messages OpenRig itself sends that
/// pedal (channel 1: program changes 0..15 pick a preset, CC 14..36 set its controls). A mapping on
/// one of them, on channel 1 or any channel, is never stored on such a pedal: it would run it on
/// OpenRig's own messages too. From v1.3.46 OpenRig talks to the pedal in SysEx only, so nothing is
/// reserved.
pub fn pedal_reserved(control: crate::map::Control, fw: PedalFw) -> bool {
    use crate::map::{Control, ANY_CHANNEL};
    let ch = control.channel();
    fw.legacy_cc()
        && (ch == 0 || ch == ANY_CHANNEL)
        && match control {
            Control::Cc { cc, .. } => (14..=36).contains(&cc),
            Control::Pc { program, .. } => program < 16,
            Control::Note { .. } | Control::Mmc { .. } => false,
        }
}

/// Can the pedal run `m` by itself (memory aside)? See [`pedal_reserved`]. A tap or hold mapping
/// needs firmware v1.3.46 (older firmware would run it on every press), the same firmware that
/// dropped `legacy_cc`; an MMC command needs [`MMC_MAP_FW`]; Tap Tempo needs
/// [`crate::tonex_tempo::TEMPO_FW`] and a block's Output Level or other extra setting
/// [`FX_EXTRA_MAP_FW`] (older firmware stores them and does nothing).
pub fn pedal_can_store(m: &crate::map::Mapping, fw: PedalFw) -> bool {
    (m.preset_slot.is_none() || fw.midi_map_v2())
        && pedal_map_entry(&m.target).is_some()
        && (fw.midi_map_v2()
            || !matches!(
                m.target,
                crate::map::Target::TonexNextBank
                    | crate::map::Target::TonexPreviousBank
                    | crate::map::Target::TonexBank { .. }
            ))
        && (fw.tempo() || m.target != crate::map::Target::TonexTapTempo)
        && (fw.beat_clock() || m.target != crate::map::Target::TonexBeatOne)
        && (fw.type_switch() || !matches!(m.target, crate::map::Target::TonexSetBlockType { .. }))
        && (fw.knob_lock() || m.target != crate::map::Target::TonexKnobLock)
        && (fw.out_phase() || m.target != crate::map::Target::TonexOutPhase)
        && (fw.scenes()
            || !matches!(
                m.target,
                crate::map::Target::TonexScene { .. }
                    | crate::map::Target::TonexNextScene
                    | crate::map::Target::TonexPrevScene
            ))
        && (fw.scenes_slot_jump() || !matches!(m.target, crate::map::Target::TonexSlotScene { .. }))
        && (fw.fx_extra_map() || !matches!(m.target, crate::map::Target::TonexFxExtra { .. }))
        && !pedal_reserved(m.control, fw)
        && !(fw.legacy_cc() && !m.press.is_any())
        && (fw.runs_mmc() || !matches!(m.control, crate::map::Control::Mmc { .. }))
}

/// Up to [`pedal_midi_map_cap`] mappings the pedal can run are stored onboard; the rest work only
/// while the app runs.
pub fn pedal_stored(map: &crate::map::MidiMap, fw: PedalFw) -> Vec<bool> {
    let cap = pedal_midi_map_cap(fw);
    let mut n = 0usize;
    map.mappings
        .iter()
        .map(|m| {
            let fits = pedal_can_store(m, fw) && n < cap;
            n += fits as usize;
            fits
        })
        .collect()
}

/// Would learning a mapping for `(target, scope)` find the pedal's table full? (Re-learning a
/// target that already has a mapping in `scope` replaces it, so that never counts; targets that
/// `fw` cannot store onboard never report memory full.)
pub fn pedal_map_full_for_in(
    map: &crate::map::MidiMap,
    target: &crate::map::Target,
    scope: Option<u8>,
    fw: PedalFw,
) -> bool {
    let probe = crate::map::Mapping {
        control: crate::map::Control::Note { channel: 0, note: 0 },
        target: target.clone(),
        light: None,
        by_value: false,
        press: crate::map::Press::Any,
        preset_slot: scope,
    };
    if !pedal_can_store(&probe, fw) {
        return false;
    }
    let cap = pedal_midi_map_cap(fw);
    map.mappings
        .iter()
        .filter(|m| (&m.target != target || m.preset_slot != scope) && pedal_can_store(m, fw))
        .count()
        >= cap
}

/// Would learning a Global mapping for `target` find the pedal's table full?
pub fn pedal_map_full_for(map: &crate::map::MidiMap, target: &crate::map::Target, fw: PedalFw) -> bool {
    pedal_map_full_for_in(map, target, None, fw)
}

/// Long cab IR length (Firmware v1.2.11+: CAB 1 only, using CAB 2's memory).
pub const CAB_IR_LONG_SAMPLES: usize = 2048;
/// An IR counts as long when cutting it at 1024 samples would drop more than this much of its energy.
const LONG_IR_TAIL_DB: f32 = -35.0;

/// A cab IR read from a `.wav`, ready for the pedal: always a 1024-sample version, plus a
/// 2048-sample version when the IR rings on past 1024 samples (see [`LONG_IR_TAIL_DB`]), and a
/// 9600-sample (200 ms) acoustic version when it rings past 2048 samples.
pub struct WavIr {
    pub name: String,
    pub short: [i16; CAB_IR_SAMPLES],
    pub short_scale: f32,
    pub long: Option<(Vec<i16>, f32)>,
    pub ac200: Option<(Vec<i16>, f32)>,
}

/// Cuts `src` to `n` samples with a gentle fade-out, RMS-normalizes it to 0.85 (custom IRs
/// then match the built-in cabs) and packs it as int16 + peak scale.
fn shape_ir(src: &[f32], n: usize) -> (Vec<i16>, f32) {
    let mut ir: Vec<f32> = (0..n).map(|i| src.get(i).copied().unwrap_or(0.0)).collect();
    let fade = if n >= CAB_IR_AC200_SAMPLES { 64 } else { 32 };
    for i in (n - fade)..n {
        ir[i] *= (n - 1 - i) as f32 / (fade - 1) as f32;
    }
    let energy: f32 = ir.iter().map(|&x| x * x).sum();
    if energy > 1e-12 {
        let norm = 0.85 / energy.sqrt();
        for x in &mut ir {
            *x *= norm;
        }
    }
    let peak = ir.iter().fold(0.0f32, |m, &x| m.max(x.abs())).max(1e-6);
    let inv_scale = 32767.0 / peak;
    let pcm = ir.iter().map(|&x| (x * inv_scale).round().clamp(-32767.0, 32767.0) as i16).collect();
    (pcm, peak / 32767.0)
}

/// Loads any `.wav` IR and shapes it directly to a full 200 ms (9,600-sample @ 48 kHz) Acoustic IR.
pub fn extract_wav_ir_200ms(path: &Path) -> Result<(String, Vec<i16>, f32)> {
    let (name, resampled) = decode_wav_ir_48k(path)?;
    let (pcm, scale) = shape_ir(&resampled, CAB_IR_AC200_SAMPLES);
    Ok((name, pcm, scale))
}

/// The 1024-sample version only: `(name, pcm, scale)`.
pub fn extract_wav_ir(path: &Path) -> Result<(String, [i16; CAB_IR_SAMPLES], f32)> {
    let ir = extract_wav_ir_full(path)?;
    Ok((ir.name, ir.short, ir.short_scale))
}

/// Loads any standard RIFF `.wav` Cabinet Impulse Response (16/24/32-bit PCM or 32-bit IEEE float,
/// mono or stereo, any sample rate), resamples it band-limited to 48 kHz, trims leading silence,
/// and shapes it for the pedal ([`WavIr`]).
pub fn extract_wav_ir_full(path: &Path) -> Result<WavIr> {
    let (name, resampled) = decode_wav_ir_48k(path)?;
    let src = &resampled;

    let (short_vec, short_scale) = shape_ir(src, CAB_IR_SAMPLES);
    let mut short = [0i16; CAB_IR_SAMPLES];
    short.copy_from_slice(&short_vec);

    let head: f32 = src.iter().take(CAB_IR_SAMPLES).map(|&x| x * x).sum();
    let tail: f32 = src.iter().skip(CAB_IR_SAMPLES).take(CAB_IR_LONG_SAMPLES - CAB_IR_SAMPLES).map(|&x| x * x).sum();
    let tail200: f32 = src.iter().skip(CAB_IR_LONG_SAMPLES).take(CAB_IR_AC200_SAMPLES - CAB_IR_LONG_SAMPLES).map(|&x| x * x).sum();
    let thresh_ratio = 10f32.powf(LONG_IR_TAIL_DB / 10.0);
    let is_long = (tail + tail200) > (head + tail + tail200) * thresh_ratio;
    let long = is_long.then(|| shape_ir(src, CAB_IR_LONG_SAMPLES));
    let is_ac200 = tail200 > (head + tail + tail200) * thresh_ratio;
    let ac200 = is_ac200.then(|| shape_ir(src, CAB_IR_AC200_SAMPLES));

    Ok(WavIr { name, short, short_scale, long, ac200 })
}

fn decode_wav_ir_48k(path: &Path) -> Result<(String, Vec<f32>)> {
    let name = path.file_stem().and_then(|s| s.to_str()).unwrap_or("Custom IR").to_string();
    let bytes = std::fs::read(path).with_context(|| format!("reading {}", path.display()))?;
    if bytes.len() < 44 || &bytes[0..4] != b"RIFF" || &bytes[8..12] != b"WAVE" {
        bail!("{} is not a valid RIFF/WAVE (.wav) file", path.display());
    }

    let mut audio_fmt = 0u16;
    let mut channels = 0u16;
    let mut sample_rate = 0u32;
    let mut bits_per_sample = 0u16;
    let mut data_slice: Option<&[u8]> = None;

    let mut pos = 12usize;
    while pos + 8 <= bytes.len() {
        let id = &bytes[pos..pos + 4];
        let sz = u32::from_le_bytes([bytes[pos + 4], bytes[pos + 5], bytes[pos + 6], bytes[pos + 7]]) as usize;
        pos += 8;
        let end = pos.saturating_add(sz).min(bytes.len());
        if id == b"fmt " && end - pos >= 16 {
            audio_fmt = u16::from_le_bytes([bytes[pos], bytes[pos + 1]]);
            channels = u16::from_le_bytes([bytes[pos + 2], bytes[pos + 3]]);
            sample_rate = u32::from_le_bytes([bytes[pos + 4], bytes[pos + 5], bytes[pos + 6], bytes[pos + 7]]);
            bits_per_sample = u16::from_le_bytes([bytes[pos + 14], bytes[pos + 15]]);
            // WAVE_FORMAT_EXTENSIBLE (0xFFFE): real subformat is at offset 24
            if audio_fmt == 0xFFFE && end - pos >= 26 {
                audio_fmt = u16::from_le_bytes([bytes[pos + 24], bytes[pos + 25]]);
            }
        } else if id == b"data" {
            data_slice = Some(&bytes[pos..end]);
        }
        pos = end + (sz & 1);
    }

    let data = data_slice.ok_or_else(|| anyhow!("WAV file missing 'data' chunk"))?;
    if channels == 0 || sample_rate == 0 {
        bail!("WAV file missing valid 'fmt ' header");
    }
    let ch = channels as usize;
    let bps = (bits_per_sample / 8) as usize;
    if bps == 0 || !matches!((audio_fmt, bits_per_sample), (1, 16) | (1, 24) | (1, 32) | (3, 32)) {
        bail!("Unsupported WAV format (fmt={audio_fmt}, {bits_per_sample}-bit). Use 16/24/32-bit PCM or 32-bit float WAV.");
    }

    let frame_bytes = ch * bps;
    let num_frames = (data.len() / frame_bytes).min(48_000); // cap at 1s for IRs
    if num_frames == 0 {
        bail!("WAV file has no audio samples");
    }

    let mut mono = Vec::with_capacity(num_frames);
    for f in 0..num_frames {
        let base = f * frame_bytes;
        // Take Left channel (or mono) — preserves exact phase of stereo-exported mono IRs
        let s = match (audio_fmt, bits_per_sample) {
            (1, 16) => i16::from_le_bytes([data[base], data[base + 1]]) as f32 / 32768.0,
            (1, 24) => {
                let mut v = (data[base] as i32) | ((data[base + 1] as i32) << 8) | ((data[base + 2] as i32) << 16);
                if (v & 0x80_0000) != 0 {
                    v |= !0xFF_FFFF;
                }
                v as f32 / 8_388_608.0
            }
            (1, 32) => i32::from_le_bytes([data[base], data[base + 1], data[base + 2], data[base + 3]]) as f32 / 2_147_483_648.0,
            (3, 32) => f32::from_le_bytes([data[base], data[base + 1], data[base + 2], data[base + 3]]),
            _ => 0.0,
        };
        mono.push(if s.is_finite() { s } else { 0.0 });
    }

    // Trim excessive leading digital silence (> 8 samples below -80 dB of peak) BEFORE resampling
    // so acoustic IRs with 5-50 ms of leading silence keep their full 200 ms tail after resampling!
    let raw_peak = mono.iter().fold(0.0f32, |m, &x| m.max(x.abs()));
    if raw_peak < 1e-7 {
        bail!("WAV IR file is silent");
    }
    let thresh = raw_peak * 1e-4;
    let first_nz_raw = mono.iter().position(|&x| x.abs() >= thresh).unwrap_or(0);
    // Keep a generous pre-margin for the Kaiser-sinc kernel before trimming precisely at 48 kHz.
    let ratio_ceil = ((sample_rate as usize) + 47_999) / 48_000;
    let pre_margin = 64 * ratio_ceil.max(1);
    let raw_start = first_nz_raw.saturating_sub(pre_margin);

    // Band-limited resample to 48 kHz (anti-aliased when downsampling); keep up to 200 ms + trim margin.
    let resampled = crate::resample::resample(&mono[raw_start..], sample_rate, 48_000, CAB_IR_AC200_SAMPLES + 256);

    // Trim leading silence precisely at 48 kHz to keep zero latency.
    let res_peak = resampled.iter().fold(0.0f32, |m, &x| m.max(x.abs()));
    if res_peak < 1e-7 {
        bail!("WAV IR file is silent");
    }
    let res_thresh = res_peak * 1e-4;
    let first_nz = resampled.iter().position(|&x| x.abs() >= res_thresh).unwrap_or(0);
    let start = if first_nz > 8 { first_nz - 4 } else { 0 };
    Ok((name, resampled[start.min(resampled.len())..].to_vec()))
}

/// The layer layout the pedal's A2-Lite engine is generated for (nam_a2lite.c). Any other
/// layout with the same weight count would load but play wrong, so it is refused.
const A2LITE_DILATIONS: [i64; 23] = [1, 3, 7, 17, 41, 101, 239, 1, 3, 7, 17, 41, 101, 239, 1, 13, 1, 3, 7, 17, 41, 101, 239];
const A2LITE_KERNEL_SIZES: [i64; 23] = [6, 6, 6, 6, 6, 6, 6, 6, 6, 6, 6, 6, 6, 6, 15, 15, 6, 6, 6, 6, 6, 6, 6];
const A2LITE_CHANNELS: i64 = 3;
const A2LITE_HEAD_KERNEL: i64 = 16;

/// A sample rate as files store it: nam2namb writes -1 when the .nam has none.
fn known_sample_rate(sr: Option<f64>) -> Option<f32> {
    sr.filter(|sr| sr.is_finite() && *sr > 0.0).map(|sr| sr as f32)
}

/// A LeakyReLU with NAM's default slope, the only activation the engine runs. NAM writes an
/// activation as a name ("LeakyReLU") or an object ({"type": "LeakyReLU", "negative_slope": 0.01}).
fn is_a2lite_activation(a: &Value) -> bool {
    match a {
        Value::String(t) => t == "LeakyReLU",
        Value::Object(o) => {
            o.get("type").and_then(Value::as_str) == Some("LeakyReLU")
                && o.get("negative_slope").and_then(Value::as_f64).is_none_or(|s| (s - 0.01).abs() < 1e-6)
        }
        _ => false,
    }
}

/// Checks a .nam WaveNet's config against the engine's fixed layout, as namb_check_a2lite does
/// for .namb. The layer array, its channels and dilations must be there; the other keys,
/// which older exports may lack, are checked when present.
fn check_a2lite_config(model: &Value) -> std::result::Result<(), String> {
    let wrong = |what: &str| Err(format!("it doesn't match the NAM A2-Lite layout the pedal runs ({what})"));
    let Some(layers) = model.get("config").and_then(|c| c.get("layers")).and_then(Value::as_array) else {
        return wrong("layer config");
    };
    let [layer] = layers.as_slice() else {
        return wrong("number of layer arrays");
    };
    let int = |key: &str| layer.get(key).and_then(Value::as_i64);
    let ints = |key: &str| layer.get(key).and_then(Value::as_array).map(|a| a.iter().map(Value::as_i64).collect::<Vec<_>>());
    if int("input_size").is_some_and(|n| n != 1) {
        return wrong("input size");
    }
    if int("channels") != Some(A2LITE_CHANNELS) || int("bottleneck").is_some_and(|n| n != A2LITE_CHANNELS) {
        return wrong("channel count");
    }
    if ints("dilations") != Some(A2LITE_DILATIONS.iter().map(|&d| Some(d)).collect()) {
        return wrong("dilations");
    }
    if ints("kernel_sizes").is_some_and(|k| k != A2LITE_KERNEL_SIZES.iter().map(|&d| Some(d)).collect::<Vec<_>>()) {
        return wrong("kernel sizes");
    }
    let head_kernel = layer.get("head").and_then(|h| h.get("kernel_size")).and_then(Value::as_i64);
    if head_kernel.is_some_and(|k| k != A2LITE_HEAD_KERNEL) {
        return wrong("head");
    }
    if layer.get("head1x1").and_then(|h| h.get("active")).and_then(Value::as_bool) == Some(true) {
        return wrong("head 1x1");
    }
    if layer.get("layer1x1").and_then(|h| h.get("active")).and_then(Value::as_bool) == Some(false) {
        return wrong("layer 1x1");
    }
    let activation_ok = match layer.get("activation") {
        None => true,
        Some(Value::Array(acts)) => acts.iter().all(is_a2lite_activation),
        Some(one) => is_a2lite_activation(one),
    };
    if !activation_ok {
        return wrong("activation");
    }
    let gating_ok = match layer.get("gating_mode") {
        None => true,
        Some(Value::Array(modes)) => modes.iter().all(|g| g.as_str() == Some("none")),
        Some(one) => one.as_str() == Some("none"),
    };
    if !gating_ok || layer.get("gated").and_then(Value::as_bool) == Some(true) {
        return wrong("gating");
    }
    Ok(())
}

/// The A2-Lite weights and the sample rate a .nam gives for them.
type FoundA2lite = (Vec<f32>, Option<f32>);

/// Finds the A2-Lite WaveNet in a .nam, directly or inside a SlimmableContainer / Sequential,
/// with its sample rate. `Ok(None)`: no 1,871-weight WaveNet. `Err`: one that the pedal's
/// engine can't run as it is.
fn find_a2lite_in_json(v: &Value, outer_sample_rate: Option<f64>) -> std::result::Result<Option<FoundA2lite>, String> {
    let sample_rate = v.get("sample_rate").and_then(Value::as_f64).or(outer_sample_rate);
    let Some(arch) = v.get("architecture").and_then(|a| a.as_str()) else {
        return Ok(None);
    };
    if arch == "WaveNet" {
        let Some(arr) = v.get("weights").and_then(|w| w.as_array()).filter(|a| a.len() == A2LITE_WEIGHT_COUNT) else {
            return Ok(None);
        };
        check_a2lite_config(v)?;
        let mut out = Vec::with_capacity(A2LITE_WEIGHT_COUNT);
        for x in arr {
            let Some(f) = x.as_f64() else { return Ok(None) };
            let f32_w = f as f32;
            if !f32_w.is_finite() {
                return Err("capture contains non-finite weights".into());
            }
            out.push(f32_w);
        }
        return Ok(Some((out, known_sample_rate(sample_rate))));
    }
    // Walk SlimmableContainer / Sequential nested models
    let mut first_err = None;
    if let Some(cfg) = v.get("config") {
        for key in ["submodels", "models"] {
            if let Some(list) = cfg.get(key).and_then(|m| m.as_array()) {
                for item in list {
                    let candidate = item.get("model").unwrap_or(item);
                    match find_a2lite_in_json(candidate, sample_rate) {
                        Ok(Some(w)) => return Ok(Some(w)),
                        Ok(None) => {}
                        Err(e) => {
                            first_err.get_or_insert(e);
                        }
                    }
                }
            }
        }
    }
    first_err.map_or(Ok(None), Err)
}

/// Encodes raw 1,871 float32 NAM A2-Lite weights (as read off ToneX One flash/RAM) into a
/// valid format-v1 `.namb` binary file (with IEEE CRC32) accepted by `parse_namb` and ToneX One.
pub fn encode_a2lite_namb(weights: &[f32], sample_rate: f64, loudness_db: Option<f64>) -> Result<Vec<u8>> {
    if weights.len() != A2LITE_WEIGHT_COUNT {
        bail!("expected {} A2-Lite weights, got {}", A2LITE_WEIGHT_COUNT, weights.len());
    }
    const LEAKY_RELU: u8 = 4;
    let mut model = vec![3u8, 0, 0, 0, 1, 0, 1, 0]; // WaveNet; in 1, no head, 1 array, no condition DSP
    let mut la = vec![0u8; 60];
    la[0..2].copy_from_slice(&1u16.to_le_bytes());
    la[6..8].copy_from_slice(&3u16.to_le_bytes());
    la[8..10].copy_from_slice(&3u16.to_le_bytes());
    la[10..12].copy_from_slice(&16u16.to_le_bytes());
    la[13] = 23;
    la[18] = 1; // layer1x1 active
    la.extend(A2LITE_DILATIONS.iter().flat_map(|&d| (d as i32).to_le_bytes()));
    la.extend(A2LITE_KERNEL_SIZES.iter().flat_map(|&k| (k as u16).to_le_bytes()));
    for _ in 0..23 {
        la.extend([LEAKY_RELU, 1]);
        la.extend(0.01f32.to_le_bytes());
    }
    la.extend([0u8; 23]); // gating: none
    model.extend(la);

    let weights_off = (80 + model.len()).next_multiple_of(4);
    let total = weights_off + A2LITE_WEIGHT_COUNT * 4;
    let mut b = vec![0u8; 80];
    b[0..4].copy_from_slice(&0x4E41_4D42u32.to_le_bytes());
    b[4..6].copy_from_slice(&1u16.to_le_bytes());
    b[8..12].copy_from_slice(&(total as u32).to_le_bytes());
    b[12..16].copy_from_slice(&(weights_off as u32).to_le_bytes());
    b[16..20].copy_from_slice(&(A2LITE_WEIGHT_COUNT as u32).to_le_bytes());
    b[35] = u8::from(loudness_db.is_some());
    b[36..44].copy_from_slice(&sample_rate.to_le_bytes());
    b[44..52].copy_from_slice(&loudness_db.unwrap_or(0.0).to_le_bytes());
    b.extend(model);
    b.resize(weights_off, 0);
    for &w in weights {
        let v = if w.is_finite() { w } else { 0.0 };
        b.extend_from_slice(&v.to_le_bytes());
    }
    let crc = crc32_ieee(&[&b[..24], &b[28..]].concat());
    b[24..28].copy_from_slice(&crc.to_le_bytes());
    Ok(b)
}

/// Encodes a ToneX One hardware IR (`int16` PCM + float `scale`) into a standard 48 kHz mono
/// 32-bit IEEE float RIFF/WAVE `.wav` file that round-trips cleanly through `extract_wav_ir_full`.
pub fn encode_ir_wav_f32(pcm: &[i16], scale: f32) -> Vec<u8> {
    let sc = if scale.is_finite() { scale } else { 1.0 / 32768.0 };
    let data_len = (pcm.len() * 4) as u32;
    let riff_len = 36u32.saturating_add(data_len);
    let mut wav = Vec::with_capacity(44 + data_len as usize);
    wav.extend_from_slice(b"RIFF");
    wav.extend_from_slice(&riff_len.to_le_bytes());
    wav.extend_from_slice(b"WAVEfmt ");
    wav.extend_from_slice(&16u32.to_le_bytes()); // fmt chunk size
    wav.extend_from_slice(&3u16.to_le_bytes());  // IEEE float
    wav.extend_from_slice(&1u16.to_le_bytes());  // mono
    wav.extend_from_slice(&48_000u32.to_le_bytes());
    wav.extend_from_slice(&(48_000u32 * 4).to_le_bytes()); // byte rate
    wav.extend_from_slice(&4u16.to_le_bytes());  // block align
    wav.extend_from_slice(&32u16.to_le_bytes()); // bits per sample
    wav.extend_from_slice(b"data");
    wav.extend_from_slice(&data_len.to_le_bytes());
    for &s in pcm {
        let f = (s as f32) * sc;
        wav.extend_from_slice(&f.to_le_bytes());
    }
    wav
}

/// Reads a .namb (format v1, https://github.com/tone-3000/nam-binary-loader) with the checks
/// the firmware's namb_reader makes (CRC, WaveNet, A2-Lite shape) plus the layer layout,
/// activations and gating, and keeps its sample rate and loudness / level metadata.
pub fn parse_namb(bytes: &[u8], name: String) -> Result<ExtractedNam> {
    const MODEL_BLOCK: usize = 80;
    const META_HAS_LOUDNESS: u8 = 0x01;
    const META_HAS_INPUT_LEVEL: u8 = 0x02;
    const META_HAS_OUTPUT_LEVEL: u8 = 0x04;
    let u16_at = |o: usize| bytes.get(o..o + 2).map(|b| u16::from_le_bytes([b[0], b[1]]));
    let u32_at = |o: usize| bytes.get(o..o + 4).map(|b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]));
    let f64_at = |o: usize| bytes.get(o..o + 8).map(|b| f64::from_le_bytes(b.try_into().expect("8 bytes")));
    let truncated = || anyhow!(".namb file is truncated or damaged");

    if u16_at(4) != Some(1) {
        bail!(".namb format version {} isn't supported (expected 1)", u16_at(4).unwrap_or(0));
    }
    let total = u32_at(8).ok_or_else(truncated)? as usize;
    if total < MODEL_BLOCK || total > bytes.len() {
        return Err(truncated());
    }
    let crc_bytes: Vec<u8> = bytes[..24].iter().chain(&bytes[28..total]).copied().collect();
    if u32_at(24) != Some(crc32_ieee(&crc_bytes)) {
        bail!(".namb file failed its checksum (damaged download or copy)");
    }

    let shape_err = |what: &str| anyhow!(".namb file doesn't match the NAM A2-Lite layout the pedal runs ({what})");
    let weights_off = u32_at(12).ok_or_else(truncated)? as usize;
    let weight_count = u32_at(16).ok_or_else(truncated)? as usize;
    if weight_count != A2LITE_WEIGHT_COUNT {
        bail!(".namb file has {weight_count} weights (expected {A2LITE_WEIGHT_COUNT} for NAM A2-Lite)");
    }
    if bytes.get(MODEL_BLOCK) != Some(&3) {
        return Err(shape_err("architecture (not WaveNet)"));
    }
    let wn = MODEL_BLOCK + 4;
    let la = wn + 4;
    let wn_head = bytes.get(wn..la).ok_or_else(truncated)?;
    if wn_head[0] != 1 || wn_head[2] != 1 || wn_head[3] != 0 {
        return Err(shape_err("input / layer-array / condition config"));
    }
    if u16_at(la) != Some(1) {
        return Err(shape_err("input size"));
    }
    if u16_at(la + 6) != Some(A2LITE_CHANNELS as u16) || u16_at(la + 8) != Some(A2LITE_CHANNELS as u16) {
        return Err(shape_err("channel count"));
    }
    if u16_at(la + 10) != Some(A2LITE_HEAD_KERNEL as u16) {
        return Err(shape_err("head"));
    }
    let n = *bytes.get(la + 13).ok_or_else(truncated)? as usize;
    // After num_dilations: groups (2 x u16), layer1x1 (4 B), head1x1 (6 B), 8 FiLM params (4 B each).
    if bytes.get(la + 18) != Some(&1) {
        return Err(shape_err("layer 1x1"));
    }
    if bytes.get(la + 22) != Some(&0) {
        return Err(shape_err("head 1x1"));
    }
    let dil_off = la + 60;
    let dilations: Option<Vec<i64>> =
        (0..n).map(|i| bytes.get(dil_off + i * 4..dil_off + i * 4 + 4).map(|b| i32::from_le_bytes(b.try_into().unwrap()) as i64)).collect();
    if dilations.as_deref() != Some(&A2LITE_DILATIONS[..]) {
        return Err(shape_err("dilations"));
    }
    let ks_off = dil_off + n * 4;
    let kernel_sizes: Option<Vec<i64>> = (0..n).map(|i| u16_at(ks_off + i * 2).map(i64::from)).collect();
    if kernel_sizes.as_deref() != Some(&A2LITE_KERNEL_SIZES[..]) {
        return Err(shape_err("kernel sizes"));
    }
    // One activation per layer: type (4 = LeakyReLU), parameter count, f32 parameters.
    let mut off = ks_off + n * 2;
    for _ in 0..n {
        let (kind, count) = (*bytes.get(off).ok_or_else(truncated)?, *bytes.get(off + 1).ok_or_else(truncated)? as usize);
        let slope = if count == 0 { Some(0.01) } else { bytes.get(off + 2..off + 6).map(|b| f32::from_le_bytes(b.try_into().unwrap())) };
        if kind != 4 || count > 1 || slope.is_none_or(|s| (s - 0.01).abs() > 1e-6) {
            return Err(shape_err("activation"));
        }
        off += 2 + count * 4;
    }
    // Then one gating mode per layer: 0 = none.
    if bytes.get(off..off + n).is_none_or(|modes| modes.iter().any(|&m| m != 0)) {
        return Err(shape_err("gating"));
    }

    let end = weights_off.checked_add(weight_count * 4).filter(|&e| e <= total).ok_or_else(truncated)?;
    let mut weights = Vec::with_capacity(weight_count);
    for c in bytes[weights_off..end].chunks_exact(4) {
        let w = f32::from_le_bytes([c[0], c[1], c[2], c[3]]);
        if !w.is_finite() {
            return Err(anyhow!("NAM binary contains non-finite weight"));
        }
        weights.push(w);
    }
    let flags = bytes[35];
    let meta = |flag: u8, off: usize| (flags & flag != 0).then(|| f64_at(off)).flatten().map(|v| v as f32);
    Ok(ExtractedNam {
        name,
        weights,
        loudness_db: meta(META_HAS_LOUDNESS, 44),
        input_level_dbu: meta(META_HAS_INPUT_LEVEL, 52),
        output_level_dbu: meta(META_HAS_OUTPUT_LEVEL, 60),
        sample_rate: known_sample_rate(f64_at(36)),
    })
}

/// The NAM block Level (p[1]) for a gain in dB, and the gain it really gives. 64 is 0 dB (the
/// default Level; the firmware plays `cc * 2 / 127`), so 127 is the most: +5.9 dB.
/// The Master Volume (CC 18) gain in dB, as the firmware plays it (`dsp.c` master_vol_curve on
/// CC / 127): noon is unity, full is +6 dB, below noon a cubic taper; `None` at the bottom (off).
pub fn master_volume_db(cc: u8) -> Option<f32> {
    let v = f32::from(cc.min(127)) / 127.0;
    let g = if v <= 0.002 {
        0.0
    } else if v <= 0.5 {
        let t = v * 2.0;
        t * t * (0.4 + 0.6 * t)
    } else {
        1.0 + (v - 0.5) * 2.0
    };
    (g > 0.0).then(|| 20.0 * g.log10())
}

/// [`master_volume_db`] for a label: "+0.1 dB", "-15.2 dB", "Off".
pub fn master_volume_label(cc: u8) -> String {
    match master_volume_db(cc) {
        Some(db) if db.abs() < 0.1 => "0.0 dB".into(),
        Some(db) => format!("{db:+.1} dB"),
        None => "Off".into(),
    }
}

pub fn nam_level_cc_for_db(db: f32) -> (u8, f32) {
    if db.is_nan() {
        return (64, 0.0);
    }
    let cc = (64.0 * 10.0_f32.powf(db / 20.0)).round().clamp(12.0, 127.0) as u8;
    (cc, 20.0 * (cc as f32 / 64.0).log10())
}

#[cfg(test)]
mod tests {
    #[test]
    fn usb_audio_setting_messages_and_report() {
        use super::*;
        assert_eq!(usb_audio_msg(None), [0xF0, 0x7D, 0x4E, 0x32, 0x51, 0xF7]);
        assert_eq!(usb_audio_msg(Some(UsbAudioMode::Uac1 as u8)), [0xF0, 0x7D, 0x4E, 0x32, 0x51, 0x01, 0xF7]);
        // UAC2 saved, UAC1 running (a Full-Speed port), counters: in_short = 3, feedback 6.0.
        let mut m = vec![0xF0, 0x7D, 0x4E, 0x32, 0x58, 0x00, 0x01, 0x01];
        for i in 0..14u32 {
            let v: u32 = match i { 2 => 3, 6 => 6 << 16, 13 => 9, _ => 0 };
            m.extend((0..5).map(|n| ((v >> (7 * n)) & 0x7F) as u8));
        }
        m.push(0xF7);
        let Some(TonexEvent::UsbAudio(r)) = parse_incoming(&m) else { panic!("not a USB audio report") };
        assert_eq!((r.mode, r.link, r.uac2_possible), (UsbAudioMode::Uac2, UsbLink::Uac1, true));
        assert_eq!((r.stats.in_short, r.stats.feedback_q16, r.stats.in_q_empty), (3, 6 << 16, 9));
        // Short form (no counters) still reads.
        let Some(TonexEvent::UsbAudio(r)) = parse_incoming(&[0xF0, 0x7D, 0x4E, 0x32, 0x58, 0x01, 0x02, 0x00, 0xF7]) else {
            panic!("short report")
        };
        assert_eq!((r.mode, r.link, r.uac2_possible), (UsbAudioMode::Uac1, UsbLink::Uac2, false));
        assert!(PedalFw(Some((1, 3, 53))).usb_audio_modes());
        assert!(!PedalFw(Some((1, 3, 52))).usb_audio_modes(), "v1.3.52 has UAC1 only");
    }

    #[test]
    fn a_clear_slot_answer_reads_slot_and_status_and_old_firmware_cant_clear() {
        let ev = parse_incoming(&[0xF0, 0x7D, 0x4E, 0x32, 0x5B, 0x05, 0x02, 0xF7]);
        assert!(matches!(ev, Some(TonexEvent::ClearAck { slot: 5, status: 2 })), "{ev:?}");
        assert!(PedalFw(Some((1, 3, 49))).clears_slots());
        assert!(!PedalFw(Some((1, 3, 47))).clears_slots(), "v1.3.47 ignores CLEAR_SLOT");
        assert!(PedalFw::CURRENT.clears_slots(), "unknown = the bundled firmware");
    }

    #[test]
    fn mmc_buttons_travel_to_the_pedal_from_v1_3_47_and_stay_app_only_before() {
        use super::*;
        use crate::map::{Control, Mapping, MidiMap, Target};
        // The FBV MkII's B button (MMC Play) selecting slot 3.
        let play = Control::Mmc { cmd: 0x02 };
        assert_eq!(pedal_control(play), (4, 127, 0x02), "type 4, any channel, the command");
        let m = Mapping::new(play, Target::TonexPreset { slot: 2 });
        let (action, arg0, arg1) = pedal_map_entry(&m.target).unwrap();
        let e = PedalMapEntry { msg_type: 4, channel: 127, number: 0x02, action, arg0, arg1, scope: None, flags: 0, on: 0, off: 0 };
        assert_eq!(pedal_entry_mapping(&e), Some(m.clone()), "a mapping made on the pedal reads back the same");

        let mut map = MidiMap::default();
        map.assign(play, Target::TonexPreset { slot: 2 });
        map.assign(Control::Cc { channel: 0, cc: 64 }, Target::TonexBypass);
        assert_eq!(pedal_stored(&map, PedalFw::CURRENT), vec![true, true]);
        assert_eq!(pedal_stored(&map, PedalFw(Some(MMC_MAP_FW))), vec![true, true]);
        assert_eq!(pedal_stored(&map, PedalFw(Some((1, 3, 46)))), vec![false, true], "v1.3.46 can't run MMC: app only");
        assert!(!pedal_reserved(play, PedalFw(Some((1, 3, 40)))), "never one of OpenRig's own messages");
        assert!(PedalFw::CURRENT.runs_mmc() && !PedalFw::CURRENT.legacy_cc());
        assert!(PedalFw(Some((1, 3, 45))).legacy_cc() && !PedalFw(Some((1, 3, 45))).runs_mmc());
    }

    #[test]
    fn looper_reverse_and_half_speed_map_light_and_travel_to_the_pedal() {
        use super::*;
        use crate::map::Target;
        for (t, action) in [(Target::TonexLoopReverse { index: 1 }, 22u8), (Target::TonexLoopHalf { index: ALL_LOOPS }, 23)] {
            let (a, arg0, arg1) = pedal_map_entry(&t).unwrap();
            assert_eq!(a, action);
            let e = PedalMapEntry { msg_type: 2, channel: 0, number: 70, action: a, arg0, arg1: arg1 | PEDAL_MAP_BY_VALUE, scope: None, flags: 0, on: 0, off: 0 };
            let m = pedal_entry_mapping(&e).unwrap();
            assert_eq!(m.target, t);
            assert!(m.by_value, "latching switches work on them too");
        }
        let mut s = TonexLedState { loops_audio: [true, true, false], loop_modes: [LOOP_MODE_REVERSE, 0, LOOP_MODE_HALF], ..Default::default() };
        assert_eq!(target_is_on(&Target::TonexLoopReverse { index: 0 }, &s), Some(true));
        assert_eq!(target_is_on(&Target::TonexLoopHalf { index: 2 }, &s), Some(true));
        assert_eq!(target_is_on(&Target::TonexLoopReverse { index: ALL_LOOPS }, &s), Some(false), "loop 2 isn't reversed");
        s.loop_modes[1] = LOOP_MODE_REVERSE;
        assert_eq!(target_is_on(&Target::TonexLoopReverse { index: ALL_LOOPS }, &s), Some(true), "every loop with audio");
        assert_eq!(target_is_on(&Target::TonexLoopHalf { index: ALL_LOOPS }, &s), Some(false), "empty loop 3 doesn't count");
    }

    #[test]
    fn boost_fuzz_is_category_13_in_any_assignable_slot() {
        use super::*;
        for slot in [FX_DRIVE, FX_GATE, FX_MOD2] {
            let m = fx_encode_model(slot, FX_DRIVE2, 2);
            assert_eq!(m, (13 << 3) | 2, "slot {slot}");
            assert_eq!(fx_effective_block(slot, m), FX_DRIVE2);
            assert_eq!(fx_sub_model(slot, m), 2);
        }
        assert_eq!(fx_block_to_cat(FX_DRIVE2), Some(FXCAT_DRIVE2));
        assert_eq!(fx_cat_to_block(FXCAT_DRIVE2), Some(FX_DRIVE2));
        assert_eq!(default_fx_params_for_category(FX_DRIVE2), (0, [40, 64, 64, 64]));
        assert_eq!(drive2_circuit_defaults(1), drive2_circuit_defaults(2), "Ge and Si share their knobs");
    }

    #[test]
    fn feedbacker_is_category_14_with_harmonic_and_hold_bits() {
        use super::*;
        for slot in [FX_DRIVE, FX_GATE, FX_MOD2] {
            let m = fx_encode_model(slot, FX_FEEDBACK, FEEDBACK_HOLD | 3);
            assert_eq!(m, (14 << 3) | 7, "slot {slot}");
            assert_eq!(fx_effective_block(slot, m), FX_FEEDBACK);
            assert_eq!(fx_sub_model(slot, m), FEEDBACK_HOLD | 3);
        }
        assert_eq!(fx_block_to_cat(FX_FEEDBACK), Some(FXCAT_FEEDBACK));
        assert_eq!(fx_cat_to_block(FXCAT_FEEDBACK), Some(FX_FEEDBACK));
    }

    use super::*;

    /// User request 2026-12-07: Factory ALT Mid is the compressor, as printed on the pedal (firmware
    /// v1.3.43); the label follows the pedal's firmware.
    #[test]
    fn ext_mode_4_keeps_the_preset_colour_on_alt() {
        // The same map as fw/tests/test_ext_cycle_leds.c: A Bass, B Mid, C Treble, D all three, in
        // the bank colour; ALT always lit, in the preset's colour.
        const LIT: [u8; 4] = [1, 2, 4, 7];
        for step in 0..NUM_SLOTS {
            let l = ext_step_lights(step, 4);
            assert_eq!(l, ExtLights { mask: LIT[step % 4] | 8, bank: step / 4, alt_preset: true }, "step {step}");
        }
        // The other modes are unchanged.
        assert_eq!(ext_step_lights(3, 1), ExtLights { mask: 8, bank: 0, alt_preset: false });
        assert_eq!(ext_step_lights(9, 2), ExtLights { mask: 0x0F, bank: 1, alt_preset: false });
        assert_eq!(ext_step_lights(15, 3), ExtLights { mask: 0x0F, bank: 1, alt_preset: false });
        assert_eq!(ext_step_lights(4, 0).mask, 0);
    }

    #[test]
    fn pb_position_leds_match_the_firmware() {
        // The same table as fw/tests/test_pedalboard_leds.c (WANT_LIT / WANT_COL): keep them equal.
        const LIT: [u8; 14] = [1, 2, 4, 7, 1, 2, 4, 7, 1, 2, 4, 7, 1, 2];
        const COL: [u8; 14] = [0, 0, 0, 0, 3, 3, 3, 3, 5, 5, 5, 5, 1, 1];
        assert_eq!(FX_NUM_BLOCKS, 14);
        for pos in 0..FX_NUM_BLOCKS {
            assert_eq!(pb_position_leds(pos), (LIT[pos], COL[pos]), "position {}", pos + 1);
        }
    }

    #[test]
    fn alt_mid_built_in_job_follows_the_firmware() {
        assert_eq!(knob_builtin_job(1, 1, Some((1, 3, 43))), "Compressor");
        assert_eq!(knob_builtin_job(1, 1, None), "Compressor");
        assert_eq!(knob_builtin_job(1, 1, Some((1, 3, 42))), "Delay mix");
        assert_eq!(knob_builtin_job(1, 0, Some((1, 3, 42))), "Gate threshold");
        assert_eq!(knob_builtin_job(0, 1, Some((1, 3, 42))), "Mid");
    }

    /// A state dump laid out the way the firmware's send_fx_state builds it.
    fn state_dump(opcode: u8, slot: u8, scalars: Option<[u8; 7]>) -> Vec<u8> {
        let mut v = vec![0xF0, 0x7D, 0x4E, 0x32, opcode, slot, 1, 0, FX_NUM_BLOCKS as u8];
        v.extend((0..FX_NUM_BLOCKS as u8).collect::<Vec<_>>());
        for i in 0..FX_NUM_BLOCKS as u8 {
            v.extend([i % 2, 0, i, 10 + i, 20 + i, 30 + i]);
        }
        v.extend([0u8; FX_NUM_BLOCKS]); // lanes
        v.extend([1, 0, 64, 100, 100, 0, 127, 0, 77]); // split, blend 77
        v.extend([0, 0]); // cab IR ready
        v.extend([0u8; 24]); // mics
        v.extend([0u8; 32]); // EQ
        v.extend([0u8; 12]); // knob map (Bass/Mid/Treble x 2)
        v.extend([0, 127, 0]); // cuts, long IR
        v.extend([FX_DRIVE as u8, 0, FX_DRIVE as u8, 1]); // Main / ALT Main knob map (v1.3.10+)
        if let Some(sc) = scalars {
            v.extend(sc);
        }
        v.push(0xF7);
        v
    }

    #[test]
    fn freeze_motion_percent_round_trips_and_defaults_to_25() {
        let mut t = TonexFxToneCfg::default();
        assert_eq!(t.frz_motion_pct(), FRZ_MOTION_DEFAULT_PCT);
        for pct in 0..=100u8 {
            t.set_frz_motion_pct(pct);
            assert!((1..=127).contains(&t.frz_motion_cc));
            assert_eq!(t.frz_motion_pct(), pct);
        }
        t.set_frz_motion_pct(0);
        assert_eq!(t.frz_motion_cc, 1);
        t.set_frz_motion_pct(100);
        assert_eq!(t.frz_motion_cc, 127);
    }

    #[test]
    fn stored_preset_reply_parses_dump_and_scalars() {
        let msg = state_dump(0x63, 5, Some([11, 22, 33, 44, 55, 3, 1]));
        let Some(TonexEvent::SlotState { slot, state: Some(sp) }) = parse_incoming(&msg) else {
            panic!("not a stored preset: {:?}", parse_incoming(&msg));
        };
        assert_eq!(slot, 5);
        assert_eq!((sp.gain, sp.bass, sp.mid, sp.treble, sp.volume, sp.color_idx, sp.route_mode), (11, 22, 33, 44, 55, 3, crate::tonex_out::norm(1))); // old L wet / R dry: both outputs Per preset, L wet · R dry
        assert_eq!(sp.fx.blocks[3].p, [3, 13, 23, 33]);
        assert!(sp.fx.blocks[3].enabled && !sp.fx.blocks[2].enabled);
        assert!(sp.fx.split.enabled);
        assert_eq!(sp.fx.split.blend_cc, 77);
        let km = TonexKnobMap::from_wire(&sp.fx.knobs.expect("knob map parsed"));
        assert_eq!(km.layers[0][3], Some(TonexKnobTarget { block: FX_DRIVE as u8, pidx: 0 }));
        assert_eq!(km.layers[1][3], Some(TonexKnobTarget { block: FX_DRIVE as u8, pidx: 1 }));
        // The live dump (0x73) of the same layout still parses as before.
        let live = state_dump(0x73, 5, None);
        assert!(matches!(parse_incoming(&live), Some(TonexEvent::FxState(st)) if st.slot == 5 && st.split.blend_cc == 77));
    }

    #[test]
    fn upload_commit_carries_the_block_level() {
        let sc = [10, 20, 30, 40, 50, 3];
        // NAM 1: slot, the six scalars, then Level.
        assert_eq!(upload_commit_msg(0, 0x45, sc, Some(37)), [0xF0, 0x7D, 0x4E, 0x32, 0x12, 0x45, 10, 20, 30, 40, 50, 3, 37, 0xF7]);
        // NAM 2: Level right after the slot.
        assert_eq!(upload_commit_msg(1, 5, sc, Some(127)), [0xF0, 0x7D, 0x4E, 0x32, 0x12, 5, 127, 0xF7]);
        // Without a Level the messages stay as before.
        assert_eq!(upload_commit_msg(0, 5, sc, None), [0xF0, 0x7D, 0x4E, 0x32, 0x12, 5, 10, 20, 30, 40, 50, 3, 0xF7]);
        assert_eq!(upload_commit_msg(1, 5, sc, None), [0xF0, 0x7D, 0x4E, 0x32, 0x12, 5, 0xF7]);
    }

    #[test]
    fn dump_carries_the_4tap_settings_before_the_scalars() {
        let mut taps = TonexMtapCfg::default();
        let mut u = TonexMtapUnit::original(FX_DELAY as u8);
        u.taps[2] = TonexMtapTap { time: 12345, fb: 30, pan: 0, lvl: 99 };
        u.flags = MTAP_FLAG_FREE;
        taps.set_for_block(FX_DELAY as u8, Some(u));
        let with = |scalars: Option<[u8; 7]>, opcode: u8, mt: Option<&TonexMtapCfg>| {
            let mut v = state_dump(opcode, 4, None);
            v.pop();
            v.extend([0, 127, 0, 127, 0]); // fx_tone (v1.3.28+)
            if let Some(mt) = mt {
                v.push(1);
                for u in &mt.units {
                    v.extend(u.to_wire());
                }
            }
            if let Some(sc) = scalars {
                v.extend(sc);
            }
            v.push(0xF7);
            v
        };
        let live = with(None, 0x73, Some(&taps));
        let Some(TonexEvent::FxState(st)) = parse_incoming(&live) else { panic!("live dump") };
        assert_eq!(st.mtap, Some(taps));
        assert!(st.fx_tone.is_some());
        let stored = with(Some([1, 2, 3, 4, 5, 6, 0]), 0x63, Some(&taps));
        let Some(TonexEvent::SlotState { state: Some(sp), .. }) = parse_incoming(&stored) else { panic!("stored dump") };
        assert_eq!(sp.fx.mtap, Some(taps));
        assert_eq!((sp.gain, sp.volume), (1, 5));
        // Older firmware: no taps in the dump.
        let old = with(Some([1, 2, 3, 4, 5, 6, 0]), 0x63, None);
        let Some(TonexEvent::SlotState { state: Some(sp), .. }) = parse_incoming(&old) else { panic!("old dump") };
        assert_eq!(sp.fx.mtap, None);
        assert!(sp.fx.fx_tone.is_some());
    }

    #[test]
    fn dump_carries_the_shimmer_interval_after_freeze_motion_and_older_dumps_default_it() {
        // The dump's whole tail as fw v1.3.71 sends it: fx_tone, 4-Tap, tempo, Dynamic EQ, NAM
        // calibration, EQ cuts, Ducking, Motion, then the reverb extras; a stored preset's scalars
        // follow, and must not be taken for it.
        let with = |tail: &[u8], scalars: Option<[u8; 7]>| {
            let mut v = state_dump(if scalars.is_some() { 0x63 } else { 0x73 }, 4, None);
            v.pop();
            v.extend([0, 127, 0, 127, 0]);
            v.push(1);
            for u in &TonexMtapCfg::default().units {
                v.extend(u.to_wire());
            }
            v.extend(vec![0u8; crate::tonex_tempo::TEMPO_DUMP_LEN + DYNEQ_WIRE_LEN + NAM_CAL_WIRE_LEN + EQ_CUT_EXT_WIRE_LEN]);
            v.extend(tail);
            if let Some(sc) = scalars {
                v.extend(sc);
            }
            v.push(0xF7);
            v
        };
        let tone = |msg: &[u8]| match parse_incoming(msg) {
            Some(TonexEvent::FxState(st)) => st.fx_tone.unwrap(),
            Some(TonexEvent::SlotState { state: Some(sp), .. }) => sp.fx.fx_tone.unwrap(),
            e => panic!("{e:?}"),
        };
        let t = tone(&with(&[30, 40, 3], None));
        assert_eq!((t.dly_duck_cc, t.frz_motion_cc, t.shimmer_interval()), (30, 40, 3));
        let t = tone(&with(&[30, 40, 2], Some([1, 2, 3, 4, 5, 6, 0])));
        assert_eq!((t.frz_motion_cc, t.shimmer_interval()), (40, 2));
        // v1.3.70: no reverb extras; the scalars after Motion stay scalars.
        let t = tone(&with(&[30, 40], Some([1, 2, 3, 4, 5, 6, 0])));
        assert_eq!((t.frz_motion_cc, t.rev_ext), (40, 0));
        let t = tone(&with(&[30, 40], None));
        assert_eq!(t.rev_ext, 0);
    }

    #[test]
    fn dump_carries_each_dynamic_eq_blocks_own_settings() {
        // fw v1.3.73 (#79): after the reverb extras, <n> n x (<block> <32 B>); the preset's setting
        // (the 32 bytes after tempo) plays on the blocks without their own.
        let mut preset = TonexDynEqCfg::default();
        preset.bands[0].freq_cc = 40;
        let mut own = TonexDynEqCfg::default();
        own.bands[0].freq_cc = 90;
        let with = |per_block: &[(u8, TonexDynEqCfg)], scalars: Option<[u8; 7]>| {
            let mut v = state_dump(if scalars.is_some() { 0x63 } else { 0x73 }, 4, None);
            v.pop();
            v.extend([0, 127, 0, 127, 0]);
            v.push(1);
            for u in &TonexMtapCfg::default().units {
                v.extend(u.to_wire());
            }
            v.extend(vec![0u8; crate::tonex_tempo::TEMPO_DUMP_LEN]);
            v.extend(preset.to_wire());
            v.extend(vec![0u8; NAM_CAL_WIRE_LEN + EQ_CUT_EXT_WIRE_LEN]);
            v.extend([30, 40, 2]);
            v.push(per_block.len() as u8);
            for (b, c) in per_block {
                v.push(*b);
                v.extend(c.to_wire());
            }
            if let Some(sc) = scalars {
                v.extend(sc);
            }
            v.push(0xF7);
            v
        };
        let set = |msg: &[u8]| match parse_incoming(msg) {
            Some(TonexEvent::FxState(st)) => st.dyneq.unwrap(),
            Some(TonexEvent::SlotState { state: Some(sp), .. }) => sp.fx.dyneq.unwrap(),
            e => panic!("{e:?}"),
        };
        let d = set(&with(&[(FX_DELAY as u8, own)], None));
        assert_eq!((d.preset, d.for_block(FX_DELAY), d.for_block(FX_EQ)), (preset, own, preset));
        let d = set(&with(&[(FX_EQ as u8, own), (FX_MOD2 as u8, preset)], Some([1, 2, 3, 4, 5, 6, 0])));
        assert_eq!((d.for_block(FX_EQ), d.blocks[FX_MOD2], d.blocks[FX_DELAY]), (own, Some(preset), None));
        // No Dynamic EQ block: nothing of their own.
        assert!(set(&with(&[], None)).blocks.iter().all(Option::is_none));
    }

    #[test]
    fn dump_carries_each_multiband_eq_blocks_own_settings_without_eating_scalars() {
        let mut dq_preset = TonexDynEqCfg::default();
        dq_preset.bands[0].freq_cc = 40;
        let mut dq_own = TonexDynEqCfg::default();
        dq_own.bands[0].freq_cc = 90;

        let mut eq1 = [0u8; 32];
        eq1[1] = 80;
        eq1[31] = 0x40;
        let mut eq2 = [0u8; 32];
        eq2[1] = 44;
        eq2[31] = 0x41;

        let build = |dyneq_blocks: &[(u8, TonexDynEqCfg)],
                     eq_blocks: Option<&[(u8, [u8; 32])]>,
                     scalars: Option<[u8; 7]>,
                     tone_flags: u8| {
            let mut v = state_dump(if scalars.is_some() { 0x63 } else { 0x73 }, 4, None);
            v.pop();
            v.extend([0, 127, 0, 127, tone_flags]); // fx_tone
            v.push(1);
            for u in &TonexMtapCfg::default().units {
                v.extend(u.to_wire());
            }
            v.extend(vec![0u8; crate::tonex_tempo::TEMPO_DUMP_LEN]);
            v.extend(dq_preset.to_wire());
            v.extend(vec![0u8; NAM_CAL_WIRE_LEN + EQ_CUT_EXT_WIRE_LEN]);
            v.extend([30, 40, 2]);
            v.push(dyneq_blocks.len() as u8);
            for (b, c) in dyneq_blocks {
                v.push(*b);
                v.extend(c.to_wire());
            }
            if let Some(eqs) = eq_blocks {
                v.push(eqs.len() as u8);
                for (b, raw) in eqs {
                    v.push(*b);
                    v.extend(raw);
                }
            }
            if let Some(sc) = scalars {
                v.extend(sc);
            }
            v.push(0xF7);
            v
        };

        let scalars = [11, 22, 33, 44, 55, 3, 0];

        // Older firmware (v1.3.73..v1.3.76): no n_eq byte; 0x63 scalars must NOT be read as n_eq!
        let old_live = build(&[(FX_DELAY as u8, dq_own)], None, None, 0);
        let Some(TonexEvent::FxState(st)) = parse_incoming(&old_live) else { panic!("old live") };
        assert!(st.eq_ext_blocks.iter().all(Option::is_none));
        let old_dump = build(&[(FX_DELAY as u8, dq_own)], None, Some(scalars), 0);
        let Some(TonexEvent::SlotState { state: Some(sp), .. }) = parse_incoming(&old_dump) else { panic!("old dump") };
        assert!(sp.fx.eq_ext_blocks.iter().all(Option::is_none));
        assert_eq!((sp.gain, sp.bass, sp.mid, sp.treble, sp.volume), (11, 22, 33, 44, 55));

        // v1.3.77+: 0, 1, 2 Multiband EQ blocks + Dynamic EQ blocks + scalars + bit 6 comp_no_hiss.
        for count in 0..=2usize {
            let eqs: Vec<(u8, [u8; 32])> = match count {
                0 => vec![],
                1 => vec![(FX_EQ as u8, eq1)],
                _ => vec![(FX_EQ as u8, eq1), (FX_MOD as u8, eq2)],
            };
            let live = build(&[(FX_DELAY as u8, dq_own)], Some(&eqs), None, FX_TONE_FLAG_COMP_NO_HISS);
            let Some(TonexEvent::FxState(st)) = parse_incoming(&live) else { panic!("v77 live") };
            assert!(!st.fx_tone.unwrap().comp_hiss_guard());
            assert_eq!(st.dyneq.unwrap().for_block(FX_DELAY), dq_own);
            assert_eq!(st.eq_ext_blocks[FX_EQ], if count >= 1 { Some(eq1) } else { None });
            assert_eq!(st.eq_ext_blocks[FX_MOD], if count >= 2 { Some(eq2) } else { None });

            let dump = build(&[(FX_DELAY as u8, dq_own)], Some(&eqs), Some(scalars), FX_TONE_FLAG_COMP_NO_HISS);
            let Some(TonexEvent::SlotState { state: Some(sp), .. }) = parse_incoming(&dump) else { panic!("v77 dump") };
            assert!(!sp.fx.fx_tone.unwrap().comp_hiss_guard());
            assert_eq!(sp.fx.dyneq.unwrap().for_block(FX_DELAY), dq_own);
            assert_eq!(sp.fx.eq_ext_blocks[FX_EQ], if count >= 1 { Some(eq1) } else { None });
            assert_eq!(sp.fx.eq_ext_blocks[FX_MOD], if count >= 2 { Some(eq2) } else { None });
            assert_eq!((sp.gain, sp.volume), (11, 55));
        }

        // SysEx 0x3B message length: 35-byte payload (41 bytes total) without block / older fw,
        // 36-byte payload (42 bytes total) with block on v1.3.77+.
        let m_no_blk = TonexMidi::set_eq_ext_msg(0x7F, None, &eq1, [10, 110], true);
        assert_eq!(m_no_blk.len(), 41);
        let m_old_fw = TonexMidi::set_eq_ext_msg(0x7F, Some(FX_MOD), &eq1, [10, 110], false);
        assert_eq!(m_old_fw.len(), 41);
        let m_v77 = TonexMidi::set_eq_ext_msg(0x7F, Some(FX_MOD), &eq1, [10, 110], true);
        assert_eq!(m_v77.len(), 42);
        assert_eq!(m_v77[40], FX_MOD as u8);
        assert_eq!(m_v77[41], 0xF7);
    }

    #[test]
    fn dyneq_reply_names_its_block_and_meters_cover_every_block() {
        let mut c = TonexDynEqCfg::default();
        c.bands[2].gain_cc = 70;
        let mut msg = vec![0xF0, 0x7D, 0x4E, 0x32, 0x4C, 0x7F];
        msg.extend(c.to_wire());
        msg.push(0xF7);
        assert!(matches!(parse_incoming(&msg), Some(TonexEvent::DynEqState { target: None, block: None, cfg }) if cfg == c));
        msg.insert(msg.len() - 1, FX_REVERB as u8);
        assert!(matches!(parse_incoming(&msg), Some(TonexEvent::DynEqState { block: Some(b), .. }) if b as usize == FX_REVERB));

        // Meters: ... <dyneq x 4> then v1.3.73 <dyneq x 4 x 10, fx_slot_index order>.
        let mut m = vec![0xF0, 0x7D, 0x4E, 0x32, 0x42, 100, 100];
        m.extend(vec![64u8; 30 + 3 + FX_NUM_BLOCKS + 1 + DYNEQ_BANDS]);
        let old_len = m.len();
        let mut per = vec![64u8; 10 * DYNEQ_BANDS];
        per[fx_slot_index(FX_DELAY).unwrap() * DYNEQ_BANDS + 1] = 50;
        m.extend(per);
        m.push(0xF7);
        let Some(TonexEvent::Meters { dyneq_block_half_db: Some(b), .. }) = parse_incoming(&m) else { panic!() };
        assert_eq!((b[FX_DELAY][1], b[FX_DELAY][0], b[FX_NAM1][1]), (50, 64, 64));
        let mut old = m[..old_len].to_vec();
        old.push(0xF7);
        assert!(matches!(parse_incoming(&old), Some(TonexEvent::Meters { dyneq_block_half_db: None, dyneq_gain_half_db: Some(_), .. })));
    }

    #[test]
    fn dyneq_set_reads_presets_saved_before_and_older_apps_read_the_preset_setting() {
        let mut preset = TonexDynEqCfg::default();
        preset.bands[1].thr_cc = 11;
        let old_json = serde_json::to_string(&preset).unwrap();
        let set: TonexDynEqSet = serde_json::from_str(&old_json).unwrap();
        assert_eq!(set, TonexDynEqSet::from(preset));
        let mut own = preset;
        own.bands[0].freq_cc = 99;
        let mut set = set;
        set.set_block(FX_DELAY, own);
        let new_json = serde_json::to_string(&set).unwrap();
        assert_eq!(serde_json::from_str::<TonexDynEqSet>(&new_json).unwrap(), set);
        assert_eq!(serde_json::from_str::<TonexDynEqCfg>(&new_json).unwrap(), preset); // an app before v1.5.15
        assert_eq!(serde_json::to_string(&TonexDynEqSet::from(preset)).unwrap(), old_json); // nothing new when unused
    }

    #[test]
    fn dyneq_set_shared_is_the_first_dynamic_eq_block_in_chain_order() {
        let mut fx = default_fx_blocks();
        let dq = fx_encode_model(FX_DELAY, FX_DYNEQ, 0);
        fx[FX_DELAY].model = dq;
        fx[FX_EQ].model = fx_encode_model(FX_EQ, FX_DYNEQ, 0);
        let (mut a, mut b) = (TonexDynEqCfg::default(), TonexDynEqCfg::default());
        a.bands[0].freq_cc = 10;
        b.bands[0].freq_cc = 20;
        let mut set = TonexDynEqSet::default();
        set.set_block(FX_DELAY, a);
        set.set_block(FX_EQ, b);
        let mut order = DEFAULT_CHAIN_ORDER;
        let pos = |o: &[u8; FX_NUM_BLOCKS], blk: usize| o.iter().position(|&x| x as usize == blk).unwrap();
        let first = if pos(&order, FX_DELAY) < pos(&order, FX_EQ) { a } else { b };
        assert_eq!(set.shared(&order, &fx), first);
        let (i, j) = (pos(&order, FX_DELAY), pos(&order, FX_EQ));
        order.swap(i, j);
        assert_ne!(set.shared(&order, &fx), first);
        // Only the Dynamic EQ blocks count for the sound.
        let mut other = set;
        other.set_block(FX_GATE, a);
        assert!(set.same_sound(&other, &fx, &fx));
        other.set_block(FX_EQ, a);
        assert!(!set.same_sound(&other, &fx, &fx));
    }

    #[test]
    fn shimmer_interval_keeps_the_reserved_bits() {
        let mut t = TonexFxToneCfg { rev_ext: 0b1100, ..Default::default() };
        t.set_shimmer_interval(3);
        assert_eq!((t.shimmer_interval(), t.rev_ext), (3, 0b1111));
        t.set_shimmer_interval(5);
        assert_eq!(t.shimmer_interval(), 1);
    }


    #[test]
    fn mtap_blocks_keep_their_unit() {
        let mut c = TonexMtapCfg::default();
        assert!(c.is_empty() && c.for_block(FX_DELAY as u8).is_none());
        c.set_for_block(FX_DELAY as u8, Some(TonexMtapUnit::original(0)));
        c.set_for_block(FX_MOD2 as u8, Some(TonexMtapUnit::original(0)));
        assert_eq!((c.units[0].block, c.units[1].block), (FX_DELAY as u8, FX_MOD2 as u8));
        let mut u = TonexMtapUnit::original(0);
        u.taps[0].lvl = 1;
        c.set_for_block(FX_DELAY as u8, Some(u));
        assert_eq!(c.units[0].taps[0].lvl, 1);
        assert_eq!(c.units[1].block, FX_MOD2 as u8);
        c.set_for_block(FX_DELAY as u8, None);
        assert_eq!(c.units[0].block, MTAP_BLOCK_NONE);
        assert!(c.for_block(FX_MOD2 as u8).is_some());
        c.set_for_block(FX_MOD2 as u8, None);
        assert!(c.is_empty());
    }

    #[test]
    fn stored_preset_reply_for_an_empty_slot() {
        assert_eq!(parse_incoming(&[0xF0, 0x7D, 0x4E, 0x32, 0x63, 9, 0xF7]), Some(TonexEvent::SlotState { slot: 9, state: None }));
    }

    #[test]
    fn autosave_state_parses() {
        // on, slots 0, 8 and 15 auto-saved (lo7 = 0x01, mid7 = 0x02, hi2 = 0x02), installed firmware
        let r = parse_incoming(&[0xF0, 0x7D, 0x4E, 0x32, 0x62, 1, 0x01, 0x02, 0x02, 1, 0xF7]);
        assert_eq!(r, Some(TonexEvent::AutosaveState(AutosaveState { enabled: true, saved_mask: 0x8101, writable: true, page: 0 })));
        let r_page = parse_incoming(&[0xF0, 0x7D, 0x4E, 0x32, 0x62, 1, 0x01, 0x00, 0x00, 1, 3, 0xF7]);
        assert_eq!(r_page, Some(TonexEvent::AutosaveState(AutosaveState { enabled: true, saved_mask: 0x0001, writable: true, page: 3 })));
    }

    /// Tracker y1: tap tempo runs on the pedal from firmware v1.3.52 (its own action, both ways);
    /// older firmware keeps it in the app, labelled "app only".
    #[test]
    fn the_eq_spectrum_is_asked_for_and_read_back_from_v1_3_54() {
        assert_eq!(spectrum_msg(Some(5)), vec![0xF0, 0x7D, 0x4E, 0x32, 0x53, 5, 0xF7], "fw main.c 0x53 <block>");
        assert_eq!(spectrum_msg(None), vec![0xF0, 0x7D, 0x4E, 0x32, 0x53, 0x7F, 0xF7], "0x7F stops it");
        let mut frame = vec![0xF0, 0x7D, 0x4E, 0x32, 0x7A, 5];
        frame.extend((0..SPECTRUM_BANDS as u8).map(|k| k * 2));
        frame.extend((0..SPECTRUM_BANDS as u8).map(|k| 127 - k));
        frame.push(0xF7);
        match parse_incoming(&frame) {
            Some(TonexEvent::Spectrum { block, input, output }) => {
                assert_eq!(block, 5);
                assert_eq!((input[0], input[63], output[0], output[63]), (0, 126, 127, 64));
            }
            other => panic!("not a spectrum frame: {other:?}"),
        }
        assert!(parse_incoming(&frame[..frame.len() - 10]).is_none_or(|e| !matches!(e, TonexEvent::Spectrum { .. })), "a short frame is not one");
        assert_eq!(spectrum_byte_to_db(127), 0.0);
        assert_eq!(spectrum_byte_to_db(0), -96.0);
        assert!(!PedalFw(Some((1, 3, 53))).spectrum() && PedalFw(Some((1, 3, 54))).spectrum() && !PedalFw(None).spectrum());
    }

    /// v1.4.87: the pedal owns the type switch and each preset's per-type memory (fw v1.3.55).
    #[test]
    fn the_type_switch_and_its_memory_go_over_sysex_from_v1_3_55() {
        assert_eq!(set_block_type_msg(8, 0x31, false), vec![0xF0, 0x7D, 0x4E, 0x32, 0x18, 8, 0x31, 0, 0xF7], "fw main.c 0x18");
        assert_eq!(set_block_type_msg(7, 0x40, true)[7], 1, "by category");
        assert_eq!(type_mem_get_msg(None), vec![0xF0, 0x7D, 0x4E, 0x32, 0x19, 0x7F, 0xF7]);
        assert_eq!(type_mem_get_msg(Some(3))[5], 3);
        assert!(!PedalFw(Some((1, 3, 54))).type_switch() && PedalFw(Some((1, 3, 55))).type_switch() && PedalFw(None).type_switch(), "unknown: as the bundled firmware");

        match parse_incoming(&[0xF0, 0x7D, 0x4E, 0x32, 0x1C, 8, 0x31, 2, 0xF7]) {
            Some(TonexEvent::TypeSwitched { block: 8, model: 0x31, status: TypeSwitchStatus::CategoryLimit }) => {}
            other => panic!("{other:?}"),
        }
        let rec = |block: u8, key: u8, n: usize| TypeMemRecord { block, key, payload: (0..n as u8).collect() };
        let recs = vec![rec(8, 9, 8), rec(3, 0x21, 6)];
        let mut frame = vec![0xF0, 0x7D, 0x4E, 0x32, 0x1B, 0x7F, 0, 1];
        for r in &recs {
            frame.extend([r.block, r.key, r.payload.len() as u8]);
            frame.extend(&r.payload);
        }
        frame.push(0xF7);
        match parse_incoming(&frame) {
            Some(TonexEvent::TypeMem { slot: None, part: 0, more: true, records }) => assert_eq!(records, recs),
            other => panic!("{other:?}"),
        }
        let mut cut = frame.clone();
        cut.remove(cut.len() - 2);
        assert!(parse_incoming(&cut).is_none(), "a record cut short is no memory");
        match parse_incoming(&[0xF0, 0x7D, 0x4E, 0x32, 0x1B, 5, 0, 0, 0xF7]) {
            Some(TonexEvent::TypeMem { slot: Some(5), records, more: false, .. }) => assert!(records.is_empty()),
            other => panic!("{other:?}"),
        }
        match parse_incoming(&[0xF0, 0x7D, 0x4E, 0x32, 0x1D, 0x7F, 2, 1, 0xF7]) {
            Some(TonexEvent::TypeMemAck { slot: None, part: 2, ok: false }) => {}
            other => panic!("{other:?}"),
        }

        let empty = type_mem_put_msgs(Some(4), &[]);
        assert_eq!(empty, vec![vec![0xF0, 0x7D, 0x4E, 0x32, 0x1A, 4, 0, 0, 0xF7]], "an empty memory clears the slot");
        let many: Vec<_> = (0..40).map(|i| rec((i % 14) as u8, i as u8, 20)).collect();
        let msgs = type_mem_put_msgs(None, &many);
        assert!(msgs.len() > 1 && msgs.iter().all(|m| m.len() <= 9 + TYPE_MEM_PART_MAX), "parts fit the pedal's buffer");
        let mut back = Vec::new();
        for (k, m) in msgs.iter().enumerate() {
            assert_eq!((m[5], m[6] as usize, m[7] == 1), (0x7F, k, k + 1 < msgs.len()));
            back.extend(parse_type_records(&m[8..m.len() - 1]).unwrap());
        }
        assert_eq!(back, many, "the parts put every record back as it was");
    }

    #[test]
    fn tap_tempo_is_stored_on_the_pedal_from_v1_3_52() {
        use crate::map::{Control, Mapping, MidiMap, Target};
        let mut map = MidiMap::default();
        map.assign(Control::Cc { channel: 0, cc: 64 }, Target::TonexTapTempo);
        assert_eq!(pedal_stored(&map, PedalFw::CURRENT), vec![true]);
        assert_eq!(pedal_stored(&map, PedalFw(Some((1, 3, 52)))), vec![true]);
        assert_eq!(pedal_stored(&map, PedalFw(Some((1, 3, 51)))), vec![false], "older firmware would store it and do nothing");
        let (action, arg0, arg1) = pedal_map_entry(&Target::TonexTapTempo).unwrap();
        assert_eq!((action, arg0, arg1), (24, 0, 0), "fw midi_map.h MM_ACT_TAP_TEMPO");
        let e = PedalMapEntry { msg_type: 2, channel: 0, number: 64, action, arg0, arg1, scope: None, flags: 0, on: 0, off: 0 };
        assert_eq!(pedal_entry_mapping(&e), Some(Mapping::new(Control::Cc { channel: 0, cc: 64 }, Target::TonexTapTempo)));
    }

    #[test]
    fn beat_one_is_stored_on_the_pedal_from_v1_4_7() {
        use crate::map::{Control, Mapping, MidiMap, Target};
        assert_eq!(TonexMidi::beat_one_msg(), [0xF0, 0x7D, 0x4E, 0x32, 0x4F, 0x04, 0x01, 0xF7]);
        assert!(!PedalFw(None).beat_clock());
        assert!(!PedalFw(Some((1, 4, 6))).beat_clock());
        assert!(PedalFw(Some((1, 4, 7))).beat_clock());

        let mut map = MidiMap::default();
        map.assign(Control::Cc { channel: 0, cc: 65 }, Target::TonexBeatOne);
        assert_eq!(pedal_stored(&map, PedalFw(None)), vec![false]);
        assert_eq!(pedal_stored(&map, PedalFw(Some((1, 4, 6)))), vec![false]);
        assert_eq!(pedal_stored(&map, PedalFw(Some((1, 4, 7)))), vec![true]);

        let (action, arg0, arg1) = pedal_map_entry(&Target::TonexBeatOne).unwrap();
        assert_eq!((action, arg0, arg1), (crate::tonex_tempo::PEDAL_ACT_BEAT_ONE, 0, 0));
        let e = PedalMapEntry { msg_type: 2, channel: 0, number: 65, action, arg0, arg1, scope: None, flags: 0, on: 0, off: 0 };
        assert_eq!(pedal_entry_mapping(&e), Some(Mapping::new(Control::Cc { channel: 0, cc: 65 }, Target::TonexBeatOne)));
        assert_eq!(crate::router::press_action(&Target::TonexBeatOne), Some(crate::router::TonexAction::BeatOne));
    }

    /// v1.4.87: a button for a type is stored on the pedal as action 25 (fw v1.3.55).
    #[test]
    fn a_type_button_is_stored_on_the_pedal_from_v1_3_55() {
        use crate::map::{Control, Mapping, MidiMap, Press, Target};
        let plate = Target::TonexSetBlockType { block: FX_REVERB, model: 1 };
        let mut map = MidiMap::default();
        map.assign(Control::Cc { channel: 0, cc: 30 }, plate.clone());
        assert_eq!(pedal_stored(&map, PedalFw(Some((1, 3, 55)))), vec![true]);
        assert_eq!(pedal_stored(&map, PedalFw(Some((1, 3, 54)))), vec![false], "older firmware has no such action");
        assert_eq!(pedal_map_entry(&plate), Some((25, 1, (FX_REVERB as u8) << 3)), "fw midi_map.h MM_ACT_SET_BLOCK_TYPE");
        let mut e = PedalMapEntry { msg_type: 2, channel: 0, number: 30, action: 25, arg0: 1, arg1: (FX_REVERB as u8) << 3, scope: None, flags: 0, on: 0, off: 0 };
        assert_eq!(pedal_entry_mapping(&e), Some(Mapping::new(Control::Cc { channel: 0, cc: 30 }, plate.clone())));
        e.arg1 |= 2 << PEDAL_MAP_PRESS_SHIFT;
        assert_eq!(pedal_entry_mapping(&e).unwrap().press, Press::Hold, "the block sits above the tap/hold bits");
        assert!(plate.takes_press() && plate.is_key_mappable() && !plate.is_switch() && plate.is_tonex());
        assert_eq!(plate.label(), "ToneX Stereo Reverb slot → Reverb: Plate".replace("Plate", &crate::tonex_models::REVERB_MODELS[1]));

        let mut s = TonexLedState::default();
        s.fx_models[FX_REVERB] = 0;
        assert_eq!(target_is_on(&plate, &s), Some(false));
        s.fx_models[FX_REVERB] = 1;
        assert_eq!(target_is_on(&plate, &s), Some(true), "lit while the reverb plays Plate");
        let fb = Target::TonexSetBlockType { block: FX_MOD2, model: (FXCAT_FEEDBACK << 3) | 1 };
        s.fx_models[FX_MOD2] = (FXCAT_FEEDBACK << 3) | 1 | FEEDBACK_HOLD;
        assert_eq!(target_is_on(&fb, &s), Some(true), "the Feedbacker's Hold is a mode of the same type");
        assert_eq!(type_key(FX_DELAY, 3), (FXCAT_DELAY << 3) | 3, "a category-0 byte is its block's own category");
        assert_eq!(type_key(FX_CAB1, 5), 5);
    }

    #[test]
    fn rejects_malformed_flash_check_crc_replies() {
        let mut pkt = vec![0xF0, 0x7D, 0x4E, 0x32, 0x2E, 0x10, 0, 1];
        pack_7bit_into(&[1, 2, 3, 4], &mut pkt);
        // Valid with trailing F7.
        let mut ok = pkt.clone();
        ok.push(0xF7);
        assert_eq!(
            parse_incoming(&ok),
            Some(TonexEvent::FlashCheckCrcs { part: 0, parts: 1, crcs: vec![0x04030201] })
        );
        // Missing closing F7 must be rejected (#172).
        assert_eq!(parse_incoming(&pkt), None);
        // Stray 1-byte trailing 7-bit MSB group must be rejected.
        let mut stray = pkt.clone();
        stray.push(0);
        stray.push(0xF7);
        assert_eq!(parse_incoming(&stray), None);
        // Partial CRC (< 4 raw bytes / not divisible by 4) must be rejected.
        let mut partial = vec![0xF0, 0x7D, 0x4E, 0x32, 0x2E, 0x10, 0, 1];
        pack_7bit_into(&[1, 2, 3], &mut partial);
        partial.push(0xF7);
        assert_eq!(parse_incoming(&partial), None);
    }

    #[test]
    fn pedal_midi_map_holds_the_first_64_on_legacy_and_256_on_v1_4_44() {
        use crate::map::{Control, MidiMap, Target};
        let legacy = PedalFw(Some((1, 4, 43)));
        let mut map = MidiMap::default();
        map.assign(Control::Cc { channel: 0, cc: 1 }, Target::TonexAbCompare); // app only
        for i in 0..70u8 {
            map.assign(Control::Cc { channel: 1, cc: i }, Target::TonexParam { cc: i });
        }
        let stored = pedal_stored(&map, legacy);
        assert!(!stored[0], "A/B compare is not something the pedal does");
        assert_eq!(stored.iter().filter(|&&b| b).count(), PEDAL_MIDI_MAP_MAX);
        assert!(stored[1..65].iter().all(|&b| b) && stored[65..].iter().all(|&b| !b));
        assert!(pedal_map_full_for(&map, &Target::TonexBypass, legacy));
        assert!(!pedal_map_full_for(&map, &Target::TonexAbCompare, legacy), "app-only targets never fill it");
        assert!(pedal_map_full_for(&map, &Target::TonexParam { cc: 69 }, legacy), "#70 was already past the limit");
        // Re-learning a stored target replaces it.
        let mut small = MidiMap::default();
        for i in 0..64u8 {
            small.assign(Control::Cc { channel: 1, cc: i }, Target::TonexParam { cc: i });
        }
        assert!(!pedal_map_full_for(&small, &Target::TonexParam { cc: 5 }, legacy));
        assert!(pedal_map_full_for(&small, &Target::TonexBypass, legacy));
        assert!(!pedal_map_full_for(&small, &Target::TonexNextBank, legacy), "app-only bank target on legacy FW never triggers memory-full");
        // v1.4.44+ holds 256 scoped (Global + Per-Preset) mappings standalone.
        assert!(!pedal_map_full_for(&map, &Target::TonexBypass, PedalFw::CURRENT));
        let mut big = MidiMap::default();
        for slot in 0..260u16 {
            let s = (slot / 2) as u8;
            let cc = (slot % 120) as u8;
            big.assign_with_scope(
                Control::Cc { channel: 0, cc },
                Target::TonexParam { cc: (slot % 2) as u8 + 14 },
                false,
                crate::map::Press::Any,
                Some(s),
            );
        }
        let stored_v2 = pedal_stored(&big, PedalFw::CURRENT);
        assert_eq!(stored_v2.iter().filter(|&&b| b).count(), PEDAL_MIDI_MAP_V2_MAX);
        assert!(pedal_map_full_for_in(&big, &Target::TonexBypass, Some(149), PedalFw::CURRENT));
        assert!(!pedal_map_full_for_in(&big, &Target::TonexBypass, Some(149), legacy));
    }

    /// Firmware v1.3.41 appends each loop's Bass / Mid / Treble to the looper state; older
    /// firmware's shorter reply reads as flat.
    #[test]
    fn parses_looper_state_with_and_without_loop_tone() {
        let mut b = vec![0xF0, 0x7D, 0x4E, 0x32, 0x5C, 1, 20, 0];
        b.extend([2, 100, 10, 0, 1, 127, 5, 0, 0, 127, 0, 0]);
        b.extend([127, 90, 127]);
        let old = [b.clone(), vec![0xF7]].concat();
        b.extend([10, 64, 64, 64, 20, 64, 64, 64, 127]);
        b.push(0xF7);
        match parse_incoming(&b) {
            Some(TonexEvent::LooperState { selected, loops, tone, .. }) => {
                assert_eq!(selected, 1);
                assert_eq!(loops[1], (1, 127, 90, 5));
                assert_eq!(tone, [[10, 64, 64], [64, 20, 64], [64, 64, 127]]);
            }
            e => panic!("{e:?}"),
        }
        match parse_incoming(&old) {
            Some(TonexEvent::LooperState { tone, modes, .. }) => {
                assert_eq!(tone, [[LOOP_TONE_FLAT; 3]; 3]);
                assert_eq!(modes, None);
            }
            e => panic!("{e:?}"),
        }
        // v1.3.46: one mode byte per loop after the tone
        let mut new = b.clone();
        new.pop();
        new.extend([1, 2, 3, 0xF7]);
        match parse_incoming(&new) {
            Some(TonexEvent::LooperState { modes, .. }) => assert_eq!(modes, Some([1, 2, 3])),
            e => panic!("{e:?}"),
        }
        match parse_incoming(&b) {
            Some(TonexEvent::LooperState { modes, .. }) => assert_eq!(modes, None, "v1.3.41..45"),
            e => panic!("{e:?}"),
        }
        assert_eq!(loop_tone_db(64), 0.0);
        assert_eq!(loop_tone_db(127), 12.0);
        assert_eq!(loop_tone_db(0), -12.0);
    }

    #[test]
    fn parses_midi_map_save_reply() {
        let reply = |r: u8| parse_incoming(&[0xF0, 0x7D, 0x4E, 0x32, 0x76, 3, 12, r, 0xF7]);
        assert!(matches!(reply(0), Some(TonexEvent::MidiMapSaved(MidiMapSave::Saved))));
        assert!(matches!(reply(1), Some(TonexEvent::MidiMapSaved(MidiMapSave::Unchanged))));
        assert!(matches!(reply(2), Some(TonexEvent::MidiMapSaved(MidiMapSave::NotHere))));
        assert!(matches!(reply(3), Some(TonexEvent::MidiMapSaved(MidiMapSave::Failed))));
        assert!(parse_incoming(&[0xF0, 0x7D, 0x4E, 0x32, 0x76, 1, 12, 0xF7]).is_none(), "add/replace acks stay ignored");
    }

    #[test]
    fn knob_map_wire_round_trip_and_one_knob_per_setting() {
        let mut m = TonexKnobMap::default();
        assert_eq!(m.to_wire(), [0x7F, 0, 0x7F, 0, 0x7F, 0, 0x7F, 0, 0x7F, 0, 0x7F, 0, 0x7F, 0, 0x7F, 0]);
        let delay_mix = TonexKnobTarget { block: FX_DELAY as u8, pidx: 2 };
        let drive = TonexKnobTarget { block: FX_DRIVE as u8, pidx: 0 };
        let drive_tone = TonexKnobTarget { block: FX_DRIVE as u8, pidx: 1 };
        m.assign(1, 1, delay_mix);
        m.assign(0, 2, drive);
        m.assign(0, 3, drive_tone);
        m.assign(1, 3, TonexKnobTarget { block: FX_DRIVE as u8, pidx: 2 });
        assert_eq!(TonexKnobMap::from_wire(&m.to_wire()), m);
        m.assign(0, 0, delay_mix); // moves, not duplicates
        assert_eq!(m.knob_of(delay_mix), Some((0, 0)));
        assert_eq!(m.layers[1][1], None);
        assert_eq!(m.knob_of(drive_tone), Some((0, 3)));
        // Legacy 12-byte wire decodes with Main / ALT Main left on their built-in jobs.
        let legacy = TonexKnobMap::from_wire(&m.to_wire()[..12]);
        assert_eq!(legacy.layers[0][0], Some(delay_mix));
        assert_eq!(legacy.layers[0][3], None);
        assert_eq!(legacy.layers[1][3], None);
        // Legacy 3-element JSON preset arrays deserialize cleanly with index 3 = None.
        let old_json = r#"{"layers":[[null,{"block":6,"pidx":0},null],[null,null,null]]}"#;
        let parsed: TonexKnobMap = serde_json::from_str(old_json).expect("legacy 3-knob JSON");
        assert_eq!(parsed.layers[0][1], Some(TonexKnobTarget { block: 6, pidx: 0 }));
        assert_eq!(parsed.layers[0][3], None);
        assert_eq!(parsed.layers[1][3], None);
        // Out-of-range bytes from the wire fall back to the built-in job.
        let mut w = m.to_wire();
        w[4] = 40;
        w[12] = 40;
        assert_eq!(TonexKnobMap::from_wire(&w).layers[0][2], None);
        assert_eq!(TonexKnobMap::from_wire(&w).layers[0][3], None);
    }

    #[test]
    fn parses_legacy_flash_prepared() {
        let pkt = [0xF0, 0x7D, 0x4E, 0x32, 0x2E, 0, 2, 4, 0, 0xF7];
        assert_eq!(parse_incoming(&pkt), Some(TonexEvent::FlashPrepared {
            status: 0, mode: 2, tried: 4, probe_fail: 0, probe_diag: None,
        }));
    }

    #[test]
    fn parses_extended_flash_prepared() {
        let mut pkt = vec![0xF0, 0x7D, 0x4E, 0x32, 0x2E, 4, 2, 7, 3];
        pack_7bit_into(&[0x81, 2, 0xFF, 0xCD, 0xAB, 0, 0, 1, 2, 3, 0x80, 4, 5, 6, 0xFE], &mut pkt);
        pkt.push(0xF7);
        assert_eq!(pkt.len(), 28);
        let expected = Some(TonexEvent::FlashPrepared {
            status: 4, mode: 2, tried: 7, probe_fail: 3,
            probe_diag: Some(FlashProbeDiag {
                sr: [0x81, 2, 0xFF], diff_off: 0xABCD, w1: 0x80030201, w2: 0xFE060504,
            }),
        });
        assert_eq!(parse_incoming(&pkt), expected);
        assert_eq!(parse_incoming(&pkt[..27]), expected);
    }

    #[test]
    fn parses_ping_reply() {
        // Legacy 22-byte Ping reply (v2.4 -> patch defaults to 0)
        let pkt = [
            0xF0, 0x7D, 0x4E, 0x32, 0x41, 2, 4, 16, 2, 30, 0x0F, 0x00, 0x00, 64, 50, 60, 70, 80, 0, 1, 3, 0xF7,
        ];
        let Some(TonexEvent::Telemetry(t)) = parse_incoming(&pkt) else { panic!("expected telemetry") };
        assert_eq!((t.fw_major, t.fw_minor, t.fw_patch), (2, 4, 0));
        assert_eq!(t.active_slot, 2);
        assert_eq!(t.cpu_pct, 30);
        assert_eq!(t.valid_mask, 0x000F);
        assert_eq!(t.route_mode, 1);
        assert_eq!(t.color_idx, 3);

        // Unified 23-byte Ping reply (v1.2.3)
        let pkt2 = [
            0xF0, 0x7D, 0x4E, 0x32, 0x41, 1, 2, 16, 0, 42, 0x01, 0x00, 0x00, 64, 64, 64, 64, 64, 0, 0, 0, 3, 0xF7,
        ];
        let Some(TonexEvent::Telemetry(t2)) = parse_incoming(&pkt2) else { panic!("expected telemetry") };
        assert_eq!((t2.fw_major, t2.fw_minor, t2.fw_patch), (1, 2, 3));
        assert_eq!(t2.cpu_pct, 42);
        assert_eq!(t2.booted_from_flash, None);

        // 24-byte Ping reply (v1.2.13+): boot source after the patch byte
        for (flag, want) in [(1u8, true), (0u8, false)] {
            let pkt3 = [
                0xF0, 0x7D, 0x4E, 0x32, 0x41, 1, 2, 16, 0, 42, 0x01, 0x00, 0x00, 64, 64, 64, 64, 64, 0, 0, 0, 13, flag, 0xF7,
            ];
            let Some(TonexEvent::Telemetry(t3)) = parse_incoming(&pkt3) else { panic!("expected telemetry") };
            assert_eq!((t3.fw_patch, t3.booted_from_flash), (13, Some(want)));
        }
    }

    #[test]
    fn extracts_a2lite_from_slimmable_container() {
        let weights = vec![0.125f32; A2LITE_WEIGHT_COUNT];
        let doc = serde_json::json!({
            "version": "0.7.0",
            "architecture": "SlimmableContainer",
            "metadata": { "name": "Test Plexi A2" },
            "config": {
                "submodels": [
                    { "architecture": "WaveNet", "weights": [1.0, 2.0] },
                    { "architecture": "WaveNet", "config": { "layers": [a2lite_layer(&A2LITE_DILATIONS)] }, "weights": weights }
                ]
            },
            "weights": []
        });
        let (found, _) = find_a2lite_in_json(&doc, None).unwrap().expect("should find 1871-weight A2-Lite submodel");
        assert_eq!(found.len(), A2LITE_WEIGHT_COUNT);
        assert!((found[0] - 0.125).abs() < 1e-6);

        // Also test against the real A2.nam fixture in pod-nam
        let real_a2 = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../pod-nam/tests/data/A2.nam");
        if real_a2.exists() {
            let (name, w) = extract_a2lite_weights(&real_a2).expect("parse real A2.nam");
            assert!(!name.is_empty());
            assert_eq!(w.len(), A2LITE_WEIGHT_COUNT);
        }
    }

    #[test]
    #[ignore = "requires live ToneX One running firmware v1.3.46+ over USB (RAM only: slot 15's taps, cleared after)"]
    fn live_4tap_round_trip() {
        let mut dev = TonexMidi::connect(Arc::new(|| {}), "OpenRig test").expect("connect to live ToneX One");
        let mut u = TonexMtapUnit::original(FX_DELAY as u8);
        u.set_free(true, 300.0);
        u.taps[1] = TonexMtapTap { time: 9000, fb: 33, pan: 5, lvl: 77 };
        let mut cfg = TonexMtapCfg::default();
        cfg.set_for_block(FX_DELAY as u8, Some(u));
        let read = |dev: &mut TonexMidi| -> Option<TonexMtapCfg> {
            dev.request_slot_state(15).expect("ask slot 15");
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
            while std::time::Instant::now() < deadline {
                if let Some(TonexEvent::SlotState { slot: 15, state }) = dev.poll_timeout(std::time::Duration::from_millis(20)) {
                    return state.expect("slot 15 holds a preset (run fw/mtap_probe.py first)").fx.mtap;
                }
            }
            None
        };
        dev.set_mtap(15, &cfg).expect("send taps");
        std::thread::sleep(std::time::Duration::from_millis(100));
        assert_eq!(read(&mut dev), Some(cfg));
        dev.set_mtap(15, &TonexMtapCfg::default()).expect("clear taps");
        std::thread::sleep(std::time::Duration::from_millis(100));
        assert!(read(&mut dev).is_some_and(|c| c.is_empty()));
    }

    #[test]
    #[ignore = "requires live ToneX One running firmware v1.3.46+ over USB (RAM only: bypass, gain, preset put back)"]
    fn live_sysex_params_round_trip() {
        let mut dev = TonexMidi::connect(Arc::new(|| {}), "OpenRig test").expect("connect to live ToneX One");
        let telemetry = |dev: &mut TonexMidi| {
            while dev.poll().is_some() {}
            dev.ping().expect("ping");
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
            while std::time::Instant::now() < deadline {
                if let Some(TonexEvent::Telemetry(t)) = dev.poll() {
                    return t;
                }
                std::thread::sleep(std::time::Duration::from_millis(5));
            }
            panic!("no ping reply");
        };
        let start = telemetry(&mut dev);
        let ver = (start.fw_major, start.fw_minor, start.fw_patch);
        assert!(ver >= SYSEX_PARAMS_FW, "needs v1.3.46+, got {ver:?}");
        dev.set_firmware(Some(ver));
        assert!(!dev.fw.legacy_cc(), "SysEx for this firmware");
        let pause = || std::thread::sleep(std::time::Duration::from_millis(60));

        dev.set_param(CC_BYPASS, 127).unwrap();
        pause();
        assert!(telemetry(&mut dev).bypass, "SysEx SET_PARAM bypasses");
        let gain = (start.gain + 31) % 128;
        dev.set_param(CC_BYPASS, 0).unwrap();
        for g in [10, 50, gain] {
            dev.set_param(CC_GAIN, g).unwrap(); // a drag: only the last value need arrive
        }
        pause();
        let t = telemetry(&mut dev);
        assert!(!t.bypass && t.gain == gain, "gain {gain} after a drag, got {}", t.gain);
        let other = (0..16u8).find(|&s| s != start.active_slot && start.valid_mask >> s & 1 == 1).expect("another preset");
        dev.select_slot(other).unwrap();
        std::thread::sleep(std::time::Duration::from_millis(400));
        assert_eq!(telemetry(&mut dev).active_slot, other, "SysEx SELECT_SLOT");

        dev.set_param(CC_GAIN, start.gain).unwrap();
        dev.set_param(CC_BYPASS, if start.bypass { 127 } else { 0 }).unwrap();
        dev.select_slot(start.active_slot).unwrap();
        std::thread::sleep(std::time::Duration::from_millis(400));
        let back = telemetry(&mut dev);
        assert_eq!((back.active_slot, back.gain, back.bypass), (start.active_slot, start.gain, start.bypass), "put back");
    }

    #[test]
    #[ignore = "requires live ToneX One running NAM A2-Lite firmware over USB"]
    fn live_hardware_smoke_test() {
        let mut dev = TonexMidi::connect(Arc::new(|| {}), "OpenRig test").expect("connect to live ToneX One");
        println!("Connected to live MIDI port: {}", dev.port_name());
        dev.ping().expect("send ping");
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
        let mut telemetry = None;
        while std::time::Instant::now() < deadline {
            if let Some(TonexEvent::Telemetry(t)) = dev.poll() {
                telemetry = Some(t);
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        let t = telemetry.expect("expected PING telemetry reply from live ToneX One");
        println!("Live telemetry: {t:?}");
        assert_eq!(t.fw_major, 1);

        // tonex-one/nam-a2 sits next to the software workspace (same layout in the public mirror).
        let namb = std::env::var_os("OPENRIG_A2LITE_NAMB").map(std::path::PathBuf::from).unwrap_or_else(|| {
            std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("../../../nam-a2/deps/tone3000-embedded/weights/a2lite.namb")
        });
        let (name, weights) = extract_a2lite_weights(&namb).expect("parse a2lite.namb");
        assert_eq!(weights.len(), A2LITE_WEIGHT_COUNT);
        let t0 = std::time::Instant::now();
        dev.upload_capture(4, &name, &weights, 72, 64, 68, 70, 64, 4).expect("upload capture to slot 4");
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(3);
        let mut ack = None;
        while std::time::Instant::now() < deadline {
            if let Some(TonexEvent::UploadCommitAck { slot, ok }) = dev.poll() {
                ack = Some((slot, ok));
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        let elapsed = t0.elapsed();
        println!("Live Rust SysEx upload to slot 4: ack={ack:?} in {:.1} ms", elapsed.as_secs_f64() * 1000.0);
        assert_eq!(ack, Some((4, true)));

        // Also upload real TONE3000 A2.nam into slot 5!
        let real_a2 = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../pod-nam/tests/data/A2.nam");
        let (a2_name, a2_w) = extract_a2lite_weights(&real_a2).expect("parse real A2.nam");
        let t1 = std::time::Instant::now();
        dev.upload_capture(5, &a2_name, &a2_w, 64, 64, 64, 64, 64, 5).expect("upload A2.nam to slot 5");
        let deadline2 = std::time::Instant::now() + std::time::Duration::from_secs(3);
        let mut ack2 = None;
        while std::time::Instant::now() < deadline2 {
            if let Some(TonexEvent::UploadCommitAck { slot, ok }) = dev.poll() {
                ack2 = Some((slot, ok));
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        println!("Live Rust A2.nam upload (\"{a2_name}\") to slot 5: ack={ack2:?} in {:.1} ms", t1.elapsed().as_secs_f64() * 1000.0);
        assert_eq!(ack2, Some((5, true)));
        dev.select_slot(0).expect("restore slot 0");
    }

    /// A 96 kHz float WAV IR with a 30 kHz component: the import must drop it, not fold it to 18 kHz.
    #[test]
    fn wav_ir_96k_is_band_limited_on_import() {
        let rate = 96_000u32;
        let n = 4096usize;
        let mut samples = vec![0.0f32; n];
        for (i, s) in samples.iter_mut().enumerate() {
            let t = i as f64 / rate as f64;
            let decay = (-(i as f64) / 600.0).exp();
            *s = ((2.0 * std::f64::consts::PI * 1_000.0 * t).sin() * decay
                + (2.0 * std::f64::consts::PI * 30_000.0 * t).sin() * decay) as f32;
        }
        let mut wav = Vec::new();
        let data_len = (n * 4) as u32;
        wav.extend_from_slice(b"RIFF");
        wav.extend_from_slice(&(36 + data_len).to_le_bytes());
        wav.extend_from_slice(b"WAVEfmt ");
        wav.extend_from_slice(&16u32.to_le_bytes());
        wav.extend_from_slice(&3u16.to_le_bytes()); // IEEE float
        wav.extend_from_slice(&1u16.to_le_bytes());
        wav.extend_from_slice(&rate.to_le_bytes());
        wav.extend_from_slice(&(rate * 4).to_le_bytes());
        wav.extend_from_slice(&4u16.to_le_bytes());
        wav.extend_from_slice(&32u16.to_le_bytes());
        wav.extend_from_slice(b"data");
        wav.extend_from_slice(&data_len.to_le_bytes());
        for s in &samples {
            wav.extend_from_slice(&s.to_le_bytes());
        }
        let path = std::env::temp_dir().join(format!("openrig_ir96k_{}.wav", std::process::id()));
        std::fs::write(&path, &wav).unwrap();
        let (_, pcm, scale) = extract_wav_ir(&path).unwrap();
        let _ = std::fs::remove_file(&path);

        // Energy at 18 kHz (where 30 kHz would alias) vs 1 kHz, over the first 512 output samples.
        let amp = |f: f64| {
            let (mut re, mut im) = (0.0f64, 0.0f64);
            for (i, &v) in pcm[..512].iter().enumerate() {
                let ph = 2.0 * std::f64::consts::PI * f * i as f64 / 48_000.0;
                let x = v as f64 * scale as f64;
                re += x * ph.cos();
                im += x * ph.sin();
            }
            (re * re + im * im).sqrt()
        };
        let ratio_db = 20.0 * (amp(18_000.0) / amp(1_000.0)).log10();
        assert!(ratio_db < -50.0, "30 kHz aliased to 18 kHz at {ratio_db:.1} dB relative to 1 kHz");
    }

    fn write_float_wav(samples: &[f32], rate: u32, tag: &str) -> std::path::PathBuf {
        let mut wav = Vec::new();
        let data_len = (samples.len() * 4) as u32;
        wav.extend_from_slice(b"RIFF");
        wav.extend_from_slice(&(36 + data_len).to_le_bytes());
        wav.extend_from_slice(b"WAVEfmt ");
        wav.extend_from_slice(&16u32.to_le_bytes());
        wav.extend_from_slice(&3u16.to_le_bytes());
        wav.extend_from_slice(&1u16.to_le_bytes());
        wav.extend_from_slice(&rate.to_le_bytes());
        wav.extend_from_slice(&(rate * 4).to_le_bytes());
        wav.extend_from_slice(&4u16.to_le_bytes());
        wav.extend_from_slice(&32u16.to_le_bytes());
        wav.extend_from_slice(b"data");
        wav.extend_from_slice(&data_len.to_le_bytes());
        for s in samples {
            wav.extend_from_slice(&s.to_le_bytes());
        }
        let path = std::env::temp_dir().join(format!("openrig_ir_{tag}_{}.wav", std::process::id()));
        std::fs::write(&path, &wav).unwrap();
        path
    }

    /// Close-mic cab IRs (a few ms) stay 1024; roomy IRs that ring past 21 ms get a 2048 version.
    #[test]
    fn long_irs_are_detected_by_their_tail() {
        let ir = |tau_ms: f64| -> Vec<f32> {
            (0..4800).map(|i| ((i as f64 * 0.37).sin() * (-(i as f64) / (tau_ms * 48.0)).exp()) as f32).collect()
        };
        let short_path = write_float_wav(&ir(2.0), 48_000, "short");
        let long_path = write_float_wav(&ir(15.0), 48_000, "long");
        let short = extract_wav_ir_full(&short_path).unwrap();
        let long = extract_wav_ir_full(&long_path).unwrap();
        let _ = std::fs::remove_file(&short_path);
        let _ = std::fs::remove_file(&long_path);
        assert!(short.long.is_none(), "a 2 ms decay is a normal IR");
        let (pcm, scale) = long.long.expect("a 15 ms decay rings past 1024 samples");
        assert_eq!(pcm.len(), CAB_IR_LONG_SAMPLES);
        assert!(scale > 0.0);
        assert!(pcm[1500] != 0, "the second half carries the tail");
    }

    #[test]
    fn pedal_map_entry_reply_parses() {
        let r = parse_incoming(&[0xF0, 0x7D, 0x4E, 0x32, 0x76, 5, 3, 4, 1, 0, 62, 1, 2, 0, 3, 127, 0, 0xF7]);
        assert_eq!(
            r,
            Some(TonexEvent::MidiMapEntry {
                index: 3,
                count: 4,
                entry: Some(PedalMapEntry { msg_type: 1, channel: 0, number: 62, action: 1, arg0: 2, arg1: 0, scope: None, flags: 3, on: 127, off: 0 })
            })
        );
        assert!(matches!(&r, Some(TonexEvent::MidiMapEntry { entry: Some(e), .. }) if e.learned_on_pedal()));
        let past_end = parse_incoming(&[0xF0, 0x7D, 0x4E, 0x32, 0x76, 5, 9, 4, 0xF7]);
        assert_eq!(past_end, Some(TonexEvent::MidiMapEntry { index: 9, count: 4, entry: None }));
    }

    #[test]
    fn every_pedal_target_survives_the_pedal_table() {
        use crate::map::{Control, Light, Target};
        let targets = [
            Target::TonexPreset { slot: 7 },
            Target::TonexBypass,
            Target::TonexTuner,
            Target::TonexTrails,
            Target::TonexToggleBlock { block: FX_REVERB },
            Target::TonexFxParam { block: FX_DELAY, pidx: 2 },
            Target::TonexParam { cc: CC_GAIN },
            Target::TonexStompMode { mode: 2 },
            Target::TonexStompMode { mode: 4 },
            Target::TonexSave,
            Target::TonexSplitBlend,
            Target::TonexSplitToggle,
            Target::TonexFreezeTrigger,
            Target::TonexDelayKillDry,
            Target::TonexLoopTap { index: 2 },
            Target::TonexLoopStop { index: 1 },
            Target::TonexLoopClear { index: 0 },
            Target::TonexLoopLevel { index: 2 },
            Target::TonexAutosave,
            Target::TonexKnobLock,
            Target::TonexLoopTap { index: ALL_LOOPS },
            Target::TonexLoopClear { index: ALL_LOOPS },
            Target::TonexLoopTone { index: 1, band: 2 },
            Target::TonexLoopTone { index: ALL_LOOPS, band: 0 },
            Target::TonexFxExtra { block: FX_REVERB, idx: crate::tonex_extras::EXTRA_OUTPUT_LEVEL },
            Target::TonexFxExtra { block: 0, idx: 0 },
            Target::TonexFxExtra { block: FX_NUM_BLOCKS - 1, idx: crate::tonex_extras::EXTRA_INTERVAL },
        ];
        for (i, t) in targets.iter().enumerate() {
            let (action, arg0, arg1) = pedal_map_entry(t).expect("the pedal can store it");
            let e = PedalMapEntry { msg_type: 2, channel: 4, number: i as u8, action, arg0, arg1, scope: None, flags: 1, on: 5, off: 3 };
            let m = pedal_entry_mapping(&e).expect("back to an app mapping");
            assert_eq!(&m.target, t);
            assert_eq!(m.control, Control::Cc { channel: 4, cc: i as u8 });
            assert_eq!(m.light, Some(Light { on: 5, off: 3 }));
        }
        let pc = PedalMapEntry { msg_type: 3, channel: 127, number: 1, action: 1, arg0: 0, arg1: 0, scope: None, flags: 0, on: 0, off: 0 };
        let m = pedal_entry_mapping(&pc).expect("program changes come back too");
        assert_eq!(m.control, Control::Pc { channel: crate::map::ANY_CHANNEL, program: 1 }, "127 = any channel");
        assert_eq!(pedal_control(m.control), (3, 127, 1), "and go back to the pedal the same");
        assert_eq!(pedal_control(Control::Note { channel: 15, note: 60 }), (1, 15, 60));
        // Firmware before v1.3.46: OpenRig's own messages to the pedal (channel 1) are never stored there.
        assert!(pedal_reserved(Control::Pc { channel: 0, program: 0 }, PedalFw(Some((1, 3, 40)))));
        assert!(pedal_reserved(Control::Cc { channel: crate::map::ANY_CHANNEL, cc: 19 }, PedalFw(Some((1, 3, 40)))));
        assert!(!pedal_reserved(Control::Pc { channel: 1, program: 0 }, PedalFw(Some((1, 3, 40)))));
        assert!(!pedal_reserved(Control::Pc { channel: 0, program: 16 }, PedalFw(Some((1, 3, 40)))));
        assert!(!pedal_reserved(Control::Cc { channel: 0, cc: 80 }, PedalFw(Some((1, 3, 40)))));
        let mut map = crate::map::MidiMap::default();
        map.assign(Control::Pc { channel: 0, program: 2 }, Target::TonexTuner);
        map.assign(Control::Pc { channel: 1, program: 2 }, Target::TonexBypass);
        assert_eq!(pedal_stored(&map, PedalFw(Some((1, 3, 40)))), vec![false, true]);
        // From v1.3.46 OpenRig talks SysEx, so every message is the user's to map, on the pedal too.
        assert!(!pedal_reserved(Control::Pc { channel: 0, program: 0 }, PedalFw::CURRENT));
        assert!(!pedal_reserved(Control::Cc { channel: 0, cc: 19 }, PedalFw::CURRENT));
        assert_eq!(pedal_stored(&map, PedalFw::CURRENT), vec![true, true]);
        // Tap / hold travel in arg1 bits 1..2 of button entries (fw midi_map.h MM_ARG1_PRESS_*), both ways.
        {
            use crate::map::{Mapping, Press};
            let stomp = Control::Cc { channel: 0, cc: 80 };
            let mut tap = Mapping::new(stomp, Target::TonexTapTempo);
            tap.target = Target::TonexPreset { slot: 3 };
            tap.press = Press::Tap;
            let mut hold = Mapping::new(stomp, Target::TonexTuner);
            hold.press = Press::Hold;
            for m in [&tap, &hold] {
                let (action, arg0, arg1) = pedal_map_entry(&m.target).unwrap();
                let arg1 = pedal_map_arg1(m, arg1);
                assert_eq!(arg1, if m.press == Press::Tap { 0x02 } else { 0x04 });
                let e = PedalMapEntry { msg_type: 2, channel: 0, number: 80, action, arg0, arg1, scope: None, flags: 0, on: 0, off: 0 };
                assert_eq!(pedal_entry_mapping(&e).unwrap(), *m, "back the same");
            }
            let mut knob = Mapping::new(Control::Cc { channel: 0, cc: 7 }, Target::TonexFxParam { block: 2, pidx: 3 });
            knob.press = Press::Hold; // can't happen through the map, but the encoding must not touch a pidx
            assert_eq!(pedal_map_arg1(&knob, 3), 3, "a knob's arg1 is its parameter");
            assert!(pedal_can_store(&hold, PedalFw::CURRENT));
            assert!(!pedal_can_store(&hold, PedalFw(Some((1, 3, 40)))), "older firmware would run a hold on every press: app only");
        }
        // The knob-lock action (26) is new in v1.3.74: on older firmware it stays app-only.
        let lock = crate::map::Mapping::new(crate::map::Control::Cc { channel: 0, cc: 80 }, crate::map::Target::TonexKnobLock);
        assert!(pedal_can_store(&lock, PedalFw(Some(KNOB_LOCK_FW))));
        assert!(!pedal_can_store(&lock, PedalFw(Some((1, 3, 73)))));
        // A block's extra settings (28) are new in v1.4.15; arg1 is the setting, never a press or by-value flag.
        let mut level = crate::map::Mapping::new(
            crate::map::Control::Cc { channel: 0, cc: 11 },
            Target::TonexFxExtra { block: FX_REVERB, idx: crate::tonex_extras::EXTRA_HIGH_CUT },
        );
        assert!(pedal_can_store(&level, PedalFw(Some(FX_EXTRA_MAP_FW))));
        assert!(!pedal_can_store(&level, PedalFw(Some((1, 4, 14)))));
        level.press = crate::map::Press::Hold;
        assert_eq!(pedal_map_arg1(&level, crate::tonex_extras::EXTRA_HIGH_CUT), crate::tonex_extras::EXTRA_HIGH_CUT);
        for idx in 0..=crate::tonex_extras::EXTRA_INTERVAL {
            let e = PedalMapEntry { msg_type: 2, channel: 0, number: 11, action: PEDAL_ACT_SET_FX_EXTRA, arg0: 8, arg1: idx, scope: None, flags: 0, on: 0, off: 0 };
            let m = pedal_entry_mapping(&e).unwrap();
            assert_eq!((m.target, m.press, m.by_value), (Target::TonexFxExtra { block: 8, idx }, crate::map::Press::Any, false));
        }
        let e = PedalMapEntry { msg_type: 2, channel: 0, number: 11, action: PEDAL_ACT_SET_FX_EXTRA, arg0: 99, arg1: 4, scope: None, flags: 0, on: 0, off: 0 };
        assert_eq!(pedal_entry_mapping(&e), None, "no such block");
        // "On/Off by value" travels in arg1 for on/off targets only.
        let (action, arg0, arg1) = pedal_map_entry(&Target::TonexToggleBlock { block: FX_DELAY }).unwrap();
        let e = PedalMapEntry { msg_type: 2, channel: 0, number: 80, action, arg0, arg1: arg1 | PEDAL_MAP_BY_VALUE, scope: None, flags: 0, on: 0, off: 0 };
        assert!(pedal_entry_mapping(&e).unwrap().by_value);
        let fx = pedal_map_entry(&Target::TonexFxParam { block: FX_DELAY, pidx: 1 }).unwrap();
        let e = PedalMapEntry { msg_type: 2, channel: 0, number: 81, action: fx.0, arg0: fx.1, arg1: fx.2, scope: None, flags: 0, on: 0, off: 0 };
        assert!(!pedal_entry_mapping(&e).unwrap().by_value, "a setting's pidx is not the flag");
    }

    #[test]
    fn lights_follow_the_pedal_state_like_the_firmware() {
        use crate::map::Target;
        let mut s = TonexLedState { active_slot: 2, ..Default::default() };
        assert_eq!(target_is_on(&Target::TonexPreset { slot: 2 }, &s), Some(true));
        assert_eq!(target_is_on(&Target::TonexPreset { slot: 3 }, &s), Some(false));
        assert_eq!(target_is_on(&Target::TonexBypass, &s), Some(true), "lit while the pedal plays");
        s.bypass = true;
        assert_eq!(target_is_on(&Target::TonexBypass, &s), Some(false));
        s.fx_enabled[FX_DELAY] = true;
        assert_eq!(target_is_on(&Target::TonexToggleBlock { block: FX_DELAY }, &s), Some(true));
        assert_eq!(target_is_on(&Target::TonexDelayKillDry, &s), Some(false));
        s.delay_kill_dry = true;
        assert_eq!(target_is_on(&Target::TonexDelayKillDry, &s), Some(true));
        assert_eq!(target_is_on(&Target::TonexStompMode { mode: 0 }, &s), Some(true));
        assert_eq!(target_is_on(&Target::TonexParam { cc: CC_GAIN }, &s), None, "continuous: no light");
        assert!(!target_has_state(&Target::TonexSave));
        // Looper: a loop's tap button is lit while it records or plays (firmware v1.3.40 mapping_state).
        s.loops_on[1] = true;
        assert_eq!(target_is_on(&Target::TonexLoopTap { index: 1 }, &s), Some(true));
        assert_eq!(target_is_on(&Target::TonexLoopTap { index: 0 }, &s), Some(false));
        assert_eq!(target_is_on(&Target::TonexLoopTap { index: ALL_LOOPS }, &s), Some(true), "all: any loop on");
        assert_eq!(target_is_on(&Target::TonexLoopTap { index: 9 }, &s), None);
        assert!(!target_has_state(&Target::TonexLoopStop { index: 0 }));
        assert!(!target_has_state(&Target::TonexLoopLevel { index: 0 }));
        assert_eq!(target_is_on(&Target::TonexAutosave, &s), Some(false));
        s.autosave = true;
        assert_eq!(target_is_on(&Target::TonexAutosave, &s), Some(true));
    }

    #[test]
    fn mapping_files_without_lights_still_load() {
        use crate::map::{Light, MidiMap, Target};
        let old = r#"{"mappings":[{"control":{"Note":{"channel":0,"note":56}},"target":"TonexBypass"}]}"#;
        let mut map = MidiMap::from_json(old).expect("old file loads");
        assert_eq!(map.mappings[0].light, None);
        assert!(!map.to_json().contains("light"), "no light written when automatic");
        assert!(map.set_light(&Target::TonexBypass, Some(Light { on: 1, off: 3 })));
        let again = MidiMap::from_json(&map.to_json()).unwrap();
        assert_eq!(again.mappings[0].light, Some(Light { on: 1, off: 3 }));
    }

    #[test]
    fn default_light_applies_to_mappings_without_their_own() {
        use crate::map::{Control, Light, MidiMap, Target};
        let mut map = MidiMap::default();
        map.assign(Control::Note { channel: 0, note: 1 }, Target::TonexPreset { slot: 0 });
        map.assign(Control::Note { channel: 0, note: 2 }, Target::TonexBypass);
        assert_eq!(map.light_for(&map.mappings[0], 1), Light { on: 1, off: 0 }, "controller's lit value when nothing is set");
        map.default_light = Some(Light { on: 2, off: 3 });
        map.mappings[1].light = Some(Light { on: 5, off: 0 });
        assert_eq!(map.light_for(&map.mappings[0], 1), Light { on: 2, off: 3 });
        assert_eq!(map.light_for(&map.mappings[1], 1), Light { on: 5, off: 0 }, "its own values win");
        let again = MidiMap::from_json(&map.to_json()).unwrap();
        assert_eq!(again.default_light, Some(Light { on: 2, off: 3 }));
        assert!(MidiMap::from_json(r#"{"mappings":[]}"#).unwrap().default_light.is_none(), "old files load");
    }

    #[test]
    fn two_delays_share_the_delay_memory_like_the_firmware() {
        // 100 ms + 330 ms fit together; the Time knob of the first stops where the second leaves off
        let (n100, n330) = (delay_need_samples(0, 19), delay_need_samples(0, 93));
        assert!(n100 + n330 <= DELAY_LINE_SAMPLES);
        let max = delay_max_p0(0, DELAY_LINE_SAMPLES - n100).unwrap();
        assert!(delay_need_samples(0, max) + n100 <= DELAY_LINE_SAMPLES);
        assert!(max == 127 || delay_need_samples(0, max + 1) + n100 > DELAY_LINE_SAMPLES);
        assert!((delay_time_ms(0, max) - 332.0).abs() < 4.0);
        // both pushed to the max: the shorter keeps its time, the longer gets the rest
        let full = delay_need_samples(0, 127);
        assert_eq!(delay_split(n100, full), (n100, DELAY_LINE_SAMPLES - n100));
        assert_eq!(delay_split(full, full), (DELAY_LINE_SAMPLES / 2, DELAY_LINE_SAMPLES / 2));
        assert_eq!(delay_split(full, 0), (DELAY_LINE_SAMPLES, 0), "alone: all of it (clamped to the line)");
        assert!(delay_plays_ms(0, 127, DELAY_LINE_SAMPLES - n100) < 336.0);
    }

    /// The layer array of an A2-Lite WaveNet, as TONE3000 exports it.
    fn a2lite_layer(dilations: &[i64]) -> Value {
        serde_json::json!({
            "input_size": 1, "condition_size": 1, "channels": 3, "bottleneck": 3,
            "head": {"out_channels": 1, "kernel_size": 16, "bias": true},
            "dilations": dilations, "kernel_sizes": A2LITE_KERNEL_SIZES,
            "activation": vec![serde_json::json!({"type": "LeakyReLU", "negative_slope": 0.01}); 23],
            "gating_mode": vec!["none"; 23],
            "head1x1": {"active": false, "out_channels": 1, "groups": 1},
            "layer1x1": {"active": true, "groups": 1},
        })
    }

    /// An A2-Lite capture as TONE3000 exports it: a SlimmableContainer holding the 3-channel model.
    fn a2lite_json(sample_rate: f64, layer: Value) -> Value {
        let wavenet = serde_json::json!({
            "architecture": "WaveNet", "sample_rate": sample_rate,
            "config": {"layers": [layer], "head": null, "head_scale": 0.01},
            "weights": vec![0.5; A2LITE_WEIGHT_COUNT],
        });
        serde_json::json!({
            "architecture": "SlimmableContainer", "sample_rate": sample_rate,
            "config": {"submodels": [{"max_value": 0.5, "model": wavenet}]},
        })
    }

    #[test]
    fn a2lite_json_loads_and_wrong_layouts_are_refused() {
        let (w, sr) = find_a2lite_in_json(&a2lite_json(48_000.0, a2lite_layer(&A2LITE_DILATIONS)), None).unwrap().unwrap();
        assert_eq!((w.len(), sr), (A2LITE_WEIGHT_COUNT, Some(48_000.0)));

        // Another sample rate still loads; the app warns about it.
        let (_, sr) = find_a2lite_in_json(&a2lite_json(44_100.0, a2lite_layer(&A2LITE_DILATIONS)), None).unwrap().unwrap();
        assert_eq!(sr, Some(44_100.0));

        let refused = |layer: Value, why: &str| {
            let err = find_a2lite_in_json(&a2lite_json(48_000.0, layer), None).unwrap_err();
            assert!(err.contains(why), "{err}");
        };
        let mut dil = A2LITE_DILATIONS;
        dil[22] = 512;
        refused(a2lite_layer(&dil), "dilations");
        // One activation for all layers may be a name or an object, as NAM allows.
        for act in [
            serde_json::json!("Tanh"),
            serde_json::json!({"type": "Tanh"}),
            serde_json::json!([{"type": "LeakyReLU", "negative_slope": 0.2}]),
        ] {
            let mut layer = a2lite_layer(&A2LITE_DILATIONS);
            layer["activation"] = act;
            refused(layer, "activation");
        }
        let mut layer = a2lite_layer(&A2LITE_DILATIONS);
        layer["activation"] = serde_json::json!("LeakyReLU");
        assert!(find_a2lite_in_json(&a2lite_json(48_000.0, layer), None).unwrap().is_some());
        let mut layer = a2lite_layer(&A2LITE_DILATIONS);
        layer["gating_mode"] = serde_json::json!("gated");
        refused(layer, "gating");

        // A standard (non-A2) WaveNet isn't an A2-Lite at all: "not found", not "wrong layout".
        let standard = serde_json::json!({"architecture": "WaveNet", "config": {}, "weights": vec![0.0; 13802]});
        assert_eq!(find_a2lite_in_json(&standard, None), Ok(None));
    }

    /// A .namb (format v1) of the A2-Lite layout, laid out as nam2namb writes it.
    fn a2lite_namb(sample_rate: f64, loudness: Option<f64>, activation: u8) -> Vec<u8> {
        let mut model = vec![3u8, 0, 0, 0, 1, 0, 1, 0]; // WaveNet; in 1, no head, 1 array, no condition DSP
        let mut la = vec![0u8; 60];
        la[0..2].copy_from_slice(&1u16.to_le_bytes());
        la[6..8].copy_from_slice(&3u16.to_le_bytes());
        la[8..10].copy_from_slice(&3u16.to_le_bytes());
        la[10..12].copy_from_slice(&16u16.to_le_bytes());
        la[13] = 23;
        la[18] = 1; // layer1x1 active
        la.extend(A2LITE_DILATIONS.iter().flat_map(|&d| (d as i32).to_le_bytes()));
        la.extend(A2LITE_KERNEL_SIZES.iter().flat_map(|&k| (k as u16).to_le_bytes()));
        for _ in 0..23 {
            la.extend([activation, 1]);
            la.extend(0.01f32.to_le_bytes());
        }
        la.extend([0u8; 23]); // gating: none
        model.extend(la);
        let weights_off = (80 + model.len()).next_multiple_of(4);
        let total = weights_off + A2LITE_WEIGHT_COUNT * 4;
        let mut b = vec![0u8; 80];
        b[0..4].copy_from_slice(&0x4E41_4D42u32.to_le_bytes());
        b[4..6].copy_from_slice(&1u16.to_le_bytes());
        b[8..12].copy_from_slice(&(total as u32).to_le_bytes());
        b[12..16].copy_from_slice(&(weights_off as u32).to_le_bytes());
        b[16..20].copy_from_slice(&(A2LITE_WEIGHT_COUNT as u32).to_le_bytes());
        b[35] = u8::from(loudness.is_some());
        b[36..44].copy_from_slice(&sample_rate.to_le_bytes());
        b[44..52].copy_from_slice(&loudness.unwrap_or(0.0).to_le_bytes());
        b.extend(model);
        b.resize(weights_off, 0);
        b.extend((0..A2LITE_WEIGHT_COUNT).flat_map(|_| 0.25f32.to_le_bytes()));
        let crc = crc32_ieee(&[&b[..24], &b[28..]].concat());
        b[24..28].copy_from_slice(&crc.to_le_bytes());
        b
    }

    #[test]
    fn a2lite_namb_loads_with_metadata_and_is_checked() {
        const LEAKY_RELU: u8 = 4;
        let e = parse_namb(&a2lite_namb(48_000.0, Some(-16.5), LEAKY_RELU), "cap".into()).unwrap();
        assert_eq!(e.weights.len(), A2LITE_WEIGHT_COUNT);
        assert_eq!(e.weights[0], 0.25);
        assert_eq!((e.loudness_db, e.input_level_dbu, e.sample_rate), (Some(-16.5), None, Some(48_000.0)));

        // nam2namb writes -1 when the .nam has no sample rate: unknown, not a mismatch.
        assert_eq!(parse_namb(&a2lite_namb(-1.0, None, LEAKY_RELU), "cap".into()).unwrap().sample_rate, None);
        assert_eq!(parse_namb(&a2lite_namb(96_000.0, None, LEAKY_RELU), "cap".into()).unwrap().sample_rate, Some(96_000.0));

        let err = parse_namb(&a2lite_namb(48_000.0, None, 0), "cap".into()).unwrap_err().to_string();
        assert!(err.contains("activation"), "Tanh: {err}");

        let mut damaged = a2lite_namb(48_000.0, None, LEAKY_RELU);
        damaged[600] ^= 1;
        assert!(parse_namb(&damaged, "cap".into()).unwrap_err().to_string().contains("checksum"));

        assert!(parse_namb(&a2lite_namb(48_000.0, None, LEAKY_RELU)[..300], "cap".into()).is_err(), "truncated");
    }

    #[test]
    fn nam_level_tops_out_near_plus_6_db() {
        assert_eq!(nam_level_cc_for_db(0.0), (64, 0.0));
        let (cc, db) = nam_level_cc_for_db(9.0);
        assert_eq!(cc, 127);
        assert!((db - 5.95).abs() < 0.01, "{db}");
        let (cc, db) = nam_level_cc_for_db(-9.0);
        assert_eq!(cc, 23);
        assert!((db + 8.9).abs() < 0.05, "{db}");
    }

    #[test]
    fn the_knob_lock_reads_as_the_firmware_splits_it() {
        // fw param_pedal_lock_from_value (v1.3.74): < 43 off, else knobs locked; v1.3.70-73's
        // "everything" (86-127) reads as locked.
        for (v, want) in [(0, PedalLock::Off), (42, PedalLock::Off), (43, PedalLock::Knobs), (64, PedalLock::Knobs), (127, PedalLock::Knobs)] {
            assert_eq!(PedalLock::from_value(v), want, "value {v}");
        }
        for l in [PedalLock::Off, PedalLock::Knobs] {
            assert_eq!(PedalLock::from_value(l.value()), l, "what the app sends reads back the same");
            assert_eq!(l.flipped().flipped(), l);
        }
        // On is sent as 64: the knob level on v1.3.70-73 too, never their footswitch level.
        assert!(PedalLock::Knobs.value() < 86);
        assert_eq!(param_name(CC_PEDAL_LOCK).unwrap().0, "Knob lock");
        assert!(!PARAM_IDS.contains(&CC_PEDAL_LOCK), "not in the classic CC chart");
        assert!(PedalFw(Some(PEDAL_LOCK_FW)).pedal_lock() && !PedalFw(Some((1, 3, 69))).pedal_lock());
        assert!(PedalFw(Some(KNOB_LOCK_FW)).knob_lock() && !PedalFw(Some((1, 3, 73))).knob_lock());
    }

    #[test]
    fn v146_global_knob_pickup_and_input_pad_constants_and_gates() {
        assert_eq!(CC_KNOB_PICKUP, 45);
        assert_eq!(CC_INPUT_PAD, 46);
        assert_eq!(V146_FW, (1, 4, 6));
        assert_eq!(param_name(CC_KNOB_PICKUP).unwrap().0, "Knob pickup");
        assert_eq!(param_name(CC_INPUT_PAD).unwrap().0, "Input pad");
        assert!(!PARAM_IDS.contains(&CC_KNOB_PICKUP), "not in the classic CC chart");
        assert!(!PARAM_IDS.contains(&CC_INPUT_PAD), "not in the classic CC chart");
        assert!(!PedalFw(Some((1, 4, 5))).knob_pickup());
        assert!(!PedalFw(Some((1, 4, 5))).input_pad());
        assert!(PedalFw(Some((1, 4, 6))).knob_pickup());
        assert!(PedalFw(Some((1, 4, 6))).input_pad());
        assert!(!PedalFw(None).knob_pickup());
        assert!(!PedalFw(None).input_pad());
    }

    #[test]
    fn a_knob_lock_mapping_runs_on_the_pedal_and_shows_its_state() {
        use crate::map::Target;
        assert_eq!(pedal_map_entry(&Target::TonexKnobLock), Some((PEDAL_ACT_KNOB_LOCK, 0, 0)));
        assert_eq!(pedal_map_entry(&Target::TonexNextPreset), Some((PEDAL_ACT_NEXT_SLOT, 0, 0)));
        assert_eq!(pedal_map_entry(&Target::TonexPreviousPreset), Some((PEDAL_ACT_PREV_SLOT, 0, 0)));
        for (act, want) in [
            (PEDAL_ACT_NEXT_SLOT, Target::TonexNextPreset),
            (PEDAL_ACT_PREV_SLOT, Target::TonexPreviousPreset),
        ] {
            for (msg_type, number, press_bits, want_press) in [
                (2u8, 21u8, 0u8, crate::map::Press::Any),
                (2u8, 21u8, 1u8 << PEDAL_MAP_PRESS_SHIFT, crate::map::Press::Tap),
                (2u8, 21u8, 2u8 << PEDAL_MAP_PRESS_SHIFT, crate::map::Press::Hold),
                (3u8, 5u8, 0u8, crate::map::Press::Any),
                (4u8, 2u8, 0u8, crate::map::Press::Any),
            ] {
                let channel = if msg_type == 4 { 127 } else { 0 };
                let e = PedalMapEntry {
                    msg_type,
                    channel,
                    number,
                    action: act,
                    arg0: 0,
                    arg1: press_bits,
                    scope: None,
                    flags: 0,
                    on: 0,
                    off: 0,
                };
                let m = pedal_entry_mapping(&e).expect("round-trip preset step");
                assert_eq!(m.target, want);
                assert_eq!(m.press, want_press);
                assert!(pedal_can_store(&m, PedalFw::CURRENT));
                let packed = pedal_map_arg1(&m, 0);
                assert_eq!(packed, press_bits);
            }
        }
        let mut s = TonexLedState::default();
        assert_eq!(target_is_on(&Target::TonexKnobLock, &s), Some(false));
        s.knob_lock = true;
        assert_eq!(target_is_on(&Target::TonexKnobLock, &s), Some(true));
        assert!(Target::TonexKnobLock.is_switch() && Target::TonexKnobLock.is_key_mappable());
        assert_eq!(crate::router::press_action(&Target::TonexKnobLock), Some(crate::router::TonexAction::ToggleKnobLock));
    }

    #[test]
    fn barrier_echoes_are_told_apart_from_map_entries() {
        // The pedal's answer to a barrier: a past-the-end map read for a token index.
        assert_eq!(barrier_echo(&[0xF0, 0x7D, 0x4E, 0x32, 0x76, 5, 100, 4, 0xF7]), Some(100));
        assert_eq!(barrier_echo(&[0xF0, 0x7D, 0x4E, 0x32, 0x76, 5, 127, 0, 0xF7]), Some(127));
        // Real map reads (index < 64) and other 0x76 acks still reach the app.
        assert_eq!(barrier_echo(&[0xF0, 0x7D, 0x4E, 0x32, 0x76, 5, 9, 4, 0xF7]), None);
        assert_eq!(barrier_echo(&[0xF0, 0x7D, 0x4E, 0x32, 0x76, 3, 12, 1, 0xF7]), None);
        assert_eq!(barrier_echo(&[0xF0, 0x7D, 0x4E, 0x32, 0x76, 5]), None);
    }

    #[test]
    fn extended_knob_map_wire_round_trip() {
        let mut map = TonexKnobMap::default();
        let ext = |pidx| TonexKnobTarget { block: KNOB_BLK_EXT, pidx };
        map.assign(0, 0, ext(KNOB_EXT_SPLIT_BLEND));
        map.assign(0, 1, ext(KNOB_EXT_INPUT_TRIM));
        map.assign(0, 2, ext(KNOB_EXT_CAB1_MIC1_POS));
        map.assign(0, 3, ext(KNOB_EXT_VOLUME));
        map.assign(1, 0, ext(23)); // EQ Band 1 Gain
        map.assign(1, 2, ext(32)); // EQ Band 10 Gain
        map.assign(1, 3, ext(KNOB_EXT_HP_BOOST));

        let wire = map.to_wire();
        let decoded = TonexKnobMap::from_wire(&wire);
        assert_eq!(decoded, map);

        // Out-of-range extended pidx (>= KNOB_EXT_COUNT) is sanitized to built-in (None).
        let mut bad = wire;
        bad[0] = KNOB_BLK_EXT;
        bad[1] = KNOB_EXT_COUNT;
        let clean = TonexKnobMap::from_wire(&bad);
        assert_eq!(clean.layers[0][0], None);
        assert_eq!(clean.layers[1][3], Some(ext(KNOB_EXT_HP_BOOST)));
    }

    #[test]
    fn fx_tone_flags_and_slopes() {
        let mut tone = TonexFxToneCfg::default();
        assert!(!tone.dly_kill_dry() && !tone.gate_sidechain());
        assert_eq!(tone.eq_lo_slope(), 0);
        assert_eq!(tone.eq_hi_slope(), 0);
        tone.set_dly_kill_dry(true);
        tone.set_gate_sidechain(true);
        tone.set_eq_lo_slope(3); // 24 dB/oct
        tone.set_eq_hi_slope(1); // 6 dB/oct
        assert!(tone.dly_kill_dry() && tone.gate_sidechain());
        assert_eq!(tone.eq_lo_slope(), 3);
        assert_eq!(tone.eq_hi_slope(), 1);
        assert!(tone.comp_hiss_guard(), "hiss guard defaults to ON (bit 6 clear)");
        tone.set_comp_hiss_guard(false);
        assert!(!tone.comp_hiss_guard());
        assert_ne!(tone.flags & FX_TONE_FLAG_COMP_NO_HISS, 0);
        tone.set_comp_hiss_guard(true);
        assert!(tone.comp_hiss_guard());
        assert_eq!(tone.flags & 0x80, 0);
        assert!(!PedalFw(Some((1, 3, 76))).comp_hiss_guard());
        assert!(!PedalFw(Some((1, 3, 76))).eq_per_block());
        assert!(PedalFw(Some((1, 3, 77))).comp_hiss_guard());
        assert!(PedalFw(Some((1, 3, 77))).eq_per_block());
        assert!(PedalFw::CURRENT.comp_hiss_guard());
        assert!(PedalFw::CURRENT.eq_per_block());

        let mut mic = TonexCabMicCfg::default_for(0);
        assert_eq!(mic.lo_slope(), 0);
        assert_eq!(mic.hi_slope(), 0);
        assert!(!mic.dual_ir_mix());
        mic.set_lo_slope(2);
        mic.set_hi_slope(3);
        mic.set_dual_ir_mix(true);
        mic.flags |= CAB_FLAG_MIC1_MUTE;
        assert_eq!(mic.lo_slope(), 2);
        assert_eq!(mic.hi_slope(), 3);
        assert!(mic.dual_ir_mix());
        assert_ne!(mic.flags & CAB_FLAG_MIC1_MUTE, 0);
        assert_eq!(mic.flags & 0x80, 0);
    }

    #[test]
    fn midi_coalescer_merges_slider_drags_but_preserves_freeze_latch_pulses() {
        let send_seq = |batch: &[TxMsg]| -> Vec<Vec<u8>> {
            let mut out = Vec::new();
            let mut i = 0;
            while i < batch.len() {
                i = coalesce_cc_end(batch, i);
                out.push(batch[i].bytes.clone());
                i += 1;
            }
            out
        };

        // Rapid unpaced Volume slider drags coalesce to the final value.
        let drags = vec![
            TxMsg { bytes: vec![0xB0, CC_VOLUME, 10], pace_us: 0, barrier: None, counted: true },
            TxMsg { bytes: vec![0xB0, CC_VOLUME, 40], pace_us: 0, barrier: None, counted: true },
            TxMsg { bytes: vec![0xB0, CC_VOLUME, 95], pace_us: 0, barrier: None, counted: true },
        ];
        assert_eq!(send_seq(&drags), vec![vec![0xB0, CC_VOLUME, 95]]);

        // Audio Freeze Latch pulse_cc(CC_FREEZE): 0 -> 127 -> 0 with pace_us = 2000 must NEVER coalesce.
        let freeze_pulse = vec![
            TxMsg { bytes: vec![0xB0, CC_FREEZE, 0], pace_us: 2000, barrier: None, counted: true },
            TxMsg { bytes: vec![0xB0, CC_FREEZE, 127], pace_us: 2000, barrier: None, counted: true },
            TxMsg { bytes: vec![0xB0, CC_FREEZE, 0], pace_us: 2000, barrier: None, counted: true },
        ];
        assert_eq!(
            send_seq(&freeze_pulse),
            vec![
                vec![0xB0, CC_FREEZE, 0],
                vec![0xB0, CC_FREEZE, 127],
                vec![0xB0, CC_FREEZE, 0],
            ]
        );
    }

    #[test]
    fn sysex_params_go_as_sysex_and_as_cc_only_to_older_firmware() {
        assert_eq!(set_param_msg(false, CC_GAIN, 100), vec![0xF0, 0x7D, 0x4E, 0x32, 0x26, 14, 100, 0xF7]);
        assert_eq!(select_slot_msg(false, 9), vec![0xF0, 0x7D, 0x4E, 0x32, 0x27, 9, 0xF7]);
        assert_eq!(set_param_msg(true, CC_GAIN, 100), vec![0xB0, 14, 100]);
        assert_eq!(select_slot_msg(true, 9), vec![0xC0, 9]);
        assert_eq!(set_param_msg(false, 0xFF, 0xFF)[5..7], [0x7F, 0x7F], "7-bit");
        assert_eq!(select_slot_msg(false, 0x13)[5], 0x13, "slot < 128 uses 1-byte 7-bit");
        assert_eq!(&select_slot_msg(false, 149)[5..7], &[21, 1], "slot >= 128 uses <lo7> <hi7>");
        assert!(SYSEX_PARAMS_FW <= crate::tonex::EXT_PRESET_ALT_FW, "ships with v1.3.46");
    }

    #[test]
    fn sysex_params_reports_parse_like_the_old_cc_and_program_change() {
        let sysex = parse_incoming(&[0xF0, 0x7D, 0x4E, 0x32, 0x5D, CC_BYPASS, 127, 0xF7]);
        assert_eq!(sysex, Some(TonexEvent::Param { id: CC_BYPASS, value: 127 }));
        assert_eq!(parse_incoming(&[0xB0, CC_BYPASS, 127]), sysex, "older firmware: CC on channel 1");
        let slot = parse_incoming(&[0xF0, 0x7D, 0x4E, 0x32, 0x5E, 9, 0xF7]);
        assert_eq!(slot, Some(TonexEvent::SlotSelected(9)));
        assert_eq!(parse_incoming(&[0xC0, 9]), slot, "older firmware: Program Change");
    }

    #[test]
    fn sysex_params_slider_drags_coalesce_per_parameter() {
        let msg = |id: u8, v: u8, pace_us: u32| TxMsg { bytes: set_param_msg(false, id, v), pace_us, barrier: None, counted: true };
        let send_seq = |batch: &[TxMsg]| -> Vec<Vec<u8>> {
            let mut out = Vec::new();
            let mut i = 0;
            while i < batch.len() {
                i = coalesce_cc_end(batch, i);
                out.push(batch[i].bytes.clone());
                i += 1;
            }
            out
        };
        let drags = [msg(CC_VOLUME, 10, 0), msg(CC_VOLUME, 40, 0), msg(CC_VOLUME, 95, 0), msg(CC_GAIN, 5, 0), msg(CC_GAIN, 6, 0)];
        assert_eq!(send_seq(&drags), vec![set_param_msg(false, CC_VOLUME, 95), set_param_msg(false, CC_GAIN, 6)]);
        let pulse = [msg(CC_FREEZE, 0, 2000), msg(CC_FREEZE, 127, 2000), msg(CC_FREEZE, 0, 2000)];
        assert_eq!(send_seq(&pulse).len(), 3, "freeze latch edges never merge");
        let other = [TxMsg { bytes: select_slot_msg(false, 1), pace_us: 0, barrier: None, counted: true }, TxMsg { bytes: select_slot_msg(false, 2), pace_us: 0, barrier: None, counted: true }];
        assert_eq!(send_seq(&other).len(), 2, "preset selects are not slider drags");
    }

    #[test]
    fn meters_sysex_parses_legacy_and_looper_peaks() {
        // Legacy 38-byte 0x42 packet (pre-v1.3.36): looper peaks default to [0, 0, 0].
        let mut legacy = vec![0xF0, 0x7D, 0x4E, 0x32, 0x42, 90, 82];
        legacy.extend_from_slice(&[64; 10]);
        legacy.extend_from_slice(&[50; 10]);
        legacy.extend_from_slice(&[48; 10]);
        legacy.push(0xF7);
        assert_eq!(legacy.len(), 38);
        match parse_incoming(&legacy) {
            Some(TonexEvent::Meters { in_db7, out_db7, looper, .. }) => {
                assert_eq!((in_db7, out_db7), (90, 82));
                assert_eq!(looper, [0, 0, 0]);
            }
            other => panic!("unexpected: {other:?}"),
        }

        // FW v1.3.36+ 41-byte 0x42 packet appends 3 per-loop peak dB7 values.
        let mut ext = legacy[..37].to_vec();
        ext.extend_from_slice(&[105, 74, 0, 0xF7]);
        assert_eq!(ext.len(), 41);
        match parse_incoming(&ext) {
            Some(TonexEvent::Meters { looper, .. }) => {
                assert_eq!(looper, [105, 74, 0]);
            }
            other => panic!("unexpected: {other:?}"),
        }
    }
}

#[cfg(test)]
mod session_tests {
    //! The editor declaration on every new USB session, without a pedal: the TX thread writes to
    //! a recorder instead of a MIDI port.
    use super::*;

    type Log = Arc<Mutex<Vec<Vec<u8>>>>;

    struct Recorder(Log);

    impl MidiSink for Recorder {
        fn send_bytes(&mut self, bytes: &[u8]) -> bool {
            self.0.lock().unwrap().push(bytes.to_vec());
            true
        }
    }

    /// A connection built exactly as [`TonexMidi::connect`] builds it, minus the ports.
    fn recorded_session() -> (TonexMidi, Log, SharedTx) {
        let log: Log = Arc::default();
        let queue = tx_channel();
        let shared: SharedTx = Arc::new(Mutex::new(Some(queue.0.clone())));
        let out = AsyncMidiOut::new(Box::new(Recorder(Arc::clone(&log))), Arc::new(BarrierSignal::new()), queue, None);
        let (_events_tx, events) = channel();
        let dev = TonexMidi::open_session("test".into(), None, out, events, Arc::clone(&shared), proto::editor_opening("OpenRig 1.4.66"), false);
        (dev, log, shared)
    }

    fn wait_for(log: &Log, n: usize) -> Vec<Vec<u8>> {
        let deadline = Instant::now() + Duration::from_secs(3);
        while log.lock().unwrap().len() < n && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(2));
        }
        log.lock().unwrap().clone()
    }

    fn cmd(m: &[u8]) -> u8 {
        m[4]
    }

    #[test]
    fn a_new_session_declares_the_editor_before_anything_else() {
        let (mut dev, log, _) = recorded_session();
        // Private commands right away, as the flash backup and install jobs and finish_connect do.
        dev.save_slot_params(3).unwrap();
        dev.request_flash_info().unwrap();
        dev.set_preset_name(3, "Lead").unwrap();
        let sent = wait_for(&log, 7);
        assert!(sent.len() >= 7, "only {} messages went out", sent.len());
        assert_eq!(cmd(&sent[0]), proto::CMD_HELLO, "HELLO first");
        assert_eq!(sent[0][7], proto::ROLE_EDITOR, "as the editor");
        assert_eq!(&sent[0][10..10 + sent[0][9] as usize], b"OpenRig 1.4.66");
        assert_eq!(sent[1], proto::ping_msg(), "then the legacy PING older firmware needs");
        assert!(sent[2..].iter().all(|m| cmd(m) != proto::CMD_HELLO), "declared once");
        assert_eq!(cmd(&sent[6]), proto::CMD_PRESET_SET_NAME);
    }

    #[test]
    fn a_refused_private_command_declares_the_editor_again_at_most_every_500_ms() {
        let queue = tx_channel();
        let shared: SharedTx = Arc::new(Mutex::new(Some(queue.0.clone())));
        let (events_tx, events) = channel();
        let woken = Arc::new(AtomicU64::new(0));
        let w = Arc::clone(&woken);
        let side = InputSide {
            echo: Arc::new(BarrierSignal::new()),
            events: events_tx,
            redeclare: Redeclare::new(Arc::clone(&shared), proto::editor_opening("OpenRig 1.4.66")),
            waker: Arc::new(move || {
                w.fetch_add(1, Ordering::Relaxed);
            }),
        };
        let refused = [0xF0, 0x7D, 0x4E, 0x32, 0x5F, 0x20, 0x02, 0xF7];
        side.handle(&refused);
        assert_eq!(events.try_recv().ok(), Some(TonexEvent::PedalError { cmd: 0x20, code: PedalErrorCode::NotAllowed }));
        assert_eq!(woken.load(Ordering::Relaxed), 1, "the app hears about it");
        let queued: Vec<Vec<u8>> = queue.1.try_iter().map(|m| m.bytes).collect();
        assert_eq!(queued, proto::editor_opening("OpenRig 1.4.66").to_vec());

        // A burst of refusals (a queue of private commands) re-declares once.
        side.handle(&refused);
        side.handle(&refused);
        assert_eq!(queue.1.try_iter().count(), 0);
        // Other errors never do.
        side.handle(&[0xF0, 0x7D, 0x4E, 0x32, 0x5F, 0x45, 0x04, 0xF7]);
        assert_eq!(queue.1.try_iter().count(), 0);
        assert_eq!(events.try_iter().count(), 3);

        std::thread::sleep(Duration::from_millis(REDECLARE_GAP_MS + 20));
        side.handle(&refused);
        assert_eq!(queue.1.try_iter().count(), 2, "again after the gap");
    }

    #[test]
    fn redeclare_does_not_underflow_queued_counter() {
        let log: Log = Arc::new(Mutex::new(Vec::new()));
        let queue = tx_channel();
        let shared: SharedTx = Arc::new(Mutex::new(Some(queue.0.clone())));
        let out = AsyncMidiOut::new(Box::new(Recorder(Arc::clone(&log))), Arc::new(BarrierSignal::new()), queue, None);
        let r = Redeclare::new(shared, proto::editor_opening("OpenRig test"));
        assert!(r.on_refused());
        let sent = wait_for(&log, 2);
        assert_eq!(sent.len(), 2);
        let deadline = Instant::now() + Duration::from_secs(1);
        while out.sending() && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(out.queued.load(Ordering::Relaxed), 0, "uncounted redeclare frames must not underflow queued");
        assert!(!out.sending());
    }

    #[test]
    fn dropping_the_connection_closes_the_input_sides_way_into_the_queue() {
        let (dev, _log, shared) = recorded_session();
        assert!(shared.lock().unwrap().is_some());
        drop(dev);
        assert!(shared.lock().unwrap().is_none(), "the TX thread (and the output port) can close");
        let r = Redeclare::new(shared, proto::editor_opening("x"));
        assert!(!r.on_refused());
    }

    #[test]
    fn upload_names_are_pedal_safe() {
        let (mut dev, log, _) = recorded_session();
        let ir = [0i16; CAB_IR_SAMPLES];
        dev.upload_ir_unit(2, 0, "Crème 4×12 — V30 cab", &ir, 1.0, true).unwrap();
        let sent = wait_for(&log, 5);
        let begin = sent.iter().find(|m| cmd(m) == 0x15).expect("IR upload begin");
        assert_eq!(&begin[7..begin.len() - 1], b"Creme 4x12 - V30 ca");
    }

    #[test]
    fn namb_and_ir_wav_readback_encoders_roundtrip() {
        // 1871 A2-Lite weights -> .namb v1 -> parse_namb round-trip
        let weights: Vec<f32> = (0..1871).map(|i| ((i as f32) * 0.001) - 0.9).collect();
        let namb = encode_a2lite_namb(&weights, 48_000.0, None).expect("encode .namb");
        let parsed = parse_namb(&namb, "Roundtrip".to_string()).expect("parse .namb back");
        assert_eq!(parsed.weights.len(), 1871);
        for (a, b) in weights.iter().zip(parsed.weights.iter()) {
            assert!((a - b).abs() < 1e-6);
        }

        // 1024-sample int16 + scale IR -> 48 kHz mono float32 WAV -> extract_wav_ir_full round-trip
        let mut pcm = [0i16; CAB_IR_SAMPLES];
        pcm[0] = 32767;
        pcm[1] = -16384;
        pcm[128] = 4096;
        let scale = 0.0001f32;
        let wav = encode_ir_wav_f32(&pcm, scale);
        let tmp = std::env::temp_dir().join("openrig_test_ir_roundtrip.wav");
        std::fs::write(&tmp, &wav).expect("write temp wav");
        let ir = extract_wav_ir_full(&tmp).expect("extract WAV IR");
        let _ = std::fs::remove_file(&tmp);
        assert_eq!(ir.short.len(), CAB_IR_SAMPLES);
        assert!(ir.short[0] > 20000 && ir.short[1] < -10000);
    }

    #[test]
    fn v1360_sysex_replies_and_output_limiter_gr_parse_cleanly() {
        // 0x4A FlashVerifyProgress (moved from 0x67)
        assert_eq!(
            parse_incoming(&[0xF0, 0x7D, 0x4E, 0x32, 0x4A, 2, 1, 75, 0xF7]),
            Some(TonexEvent::FlashVerifyProgress { pass: 2, mode: 1, pct: 75 })
        );
        // 0x4B FlushPersistAck
        assert_eq!(
            parse_incoming(&[0xF0, 0x7D, 0x4E, 0x32, 0x4B, 2, 0xF7]),
            Some(TonexEvent::FlushPersistAck { status: 2 })
        );
        // 0x1F SlotAssetChunk with valid IEEE CRC32
        let payload = b"OpenRig-A2";
        let mut raw = payload.to_vec();
        raw.extend_from_slice(&crc32_ieee(payload).to_le_bytes());
        let packed = pack_7bit_test(&raw);
        let mut pkt = vec![0xF0, 0x7D, 0x4E, 0x32, 0x1F, 0, 3, 0, 0, 16, 0, payload.len() as u8];
        pkt.extend_from_slice(&packed);
        pkt.push(0xF7);
        assert_eq!(
            parse_incoming(&pkt),
            Some(TonexEvent::SlotAssetChunk {
                ok: true,
                slot: 3,
                kind: 0,
                offset: 16,
                len: payload.len() as u16,
                data: payload.to_vec(),
            })
        );
        // 0x42 Meters with FW v1.3.60 output limiter GR byte (0.5 dB steps)
        let mut m = vec![0xF0, 0x7D, 0x4E, 0x32, 0x42, 80, 90];
        m.extend(std::iter::repeat_n(64u8, 30)); // 10 comp slots x 3
        m.extend([10, 20, 30]); // 3 looper peaks
        m.extend([40u8; FX_NUM_BLOCKS]); // 14 block peaks
        m.push(7); // 3.5 dB GR
        m.push(0xF7);
        match parse_incoming(&m) {
            Some(TonexEvent::Meters { out_lim_gr_half_db, block_peaks, .. }) => {
                assert_eq!(out_lim_gr_half_db, 7);
                assert_eq!(block_peaks, Some([40u8; FX_NUM_BLOCKS]));
            }
            other => panic!("expected Meters, got {other:?}"),
        }
        assert!((crate::tonex_out::out_lim_ceil_db(117) - (-1.0)).abs() < 1e-4);
        assert!((crate::tonex_out::out_lim_ceil_db(127) - 0.0).abs() < 1e-4);
    }

    #[test]
    fn nam_cal_and_eq_cut_ext_wire_round_trip() {
        use super::*;
        let one = Board::ToneXOne.level_ref();
        assert_eq!(nam_in_cal_db10(one, 18.0), -60); // 12 - 18 = -6.0 dB
        assert_eq!(nam_in_cal_db10(one, 8.0), 40);   // 12 - 8 = +4.0 dB
        assert!(one.measured && !Board::ToneXPedal.level_ref().measured, "the Pedal's levels aren't measured yet");
        assert_eq!(nam_out_norm_db10(-25.5), 75); // -18 - (-25.5) = +7.5 dB
        assert_eq!(nam_out_cal_db10(one, 18.0), 60);   // 18 - 12 = +6.0 dB (cancels -6.0 dB input on unity wire)
        assert_eq!(nam_out_norm_db10(-50.0), NAM_CAL_DB10_MAX); // clamped to +24.0 dB

        let cfg = TonexNamCalCfg {
            units: [
                TonexNamCalUnit { in_cal_on: true, out_mode: TonexNamOutMode::Normalized, in_db10: -60, out_db10: 115 },
                TonexNamCalUnit { in_cal_on: false, out_mode: TonexNamOutMode::Calibrated, in_db10: 0, out_db10: -35 },
            ],
        };
        let wire = cfg.to_wire();
        let mut msg = vec![0xF0, 0x7D, 0x4E, 0x32, 0x4D, 0x7F];
        msg.extend_from_slice(&wire);
        msg.push(0xF7);
        assert_eq!(parse_incoming(&msg), Some(TonexEvent::NamCalState { target: None, cfg }));

        let mut ext_msg = vec![0xF0, 0x7D, 0x4E, 0x32, 0x4E, 0x7F];
        ext_msg.extend_from_slice(&[FX_DRIVE as u8, 80, 90, 0x0D, 0x7F, 0, 127, 0, 0x7F, 0, 127, 0, 0xF7]);
        let Some(TonexEvent::EqCutBlkState { target: None, ext }) = parse_incoming(&ext_msg) else {
            panic!("expected EqCutBlkState");
        };
        assert!(!ext.is_empty());
        assert_eq!(
            ext.get(FX_DRIVE as u8),
            TonexEqBlockCut { blk: FX_DRIVE as u8, lo_cc: 80, hi_cc: 90, lo_slope: 1, hi_slope: 3 }
        );
        assert!(ext.get(FX_MOD as u8).is_off());
    }

    #[test]
    fn reboot_and_close_closes_input_before_sending_reboot_then_closes_output() {
        let events: Arc<Mutex<Vec<&'static str>>> = Arc::default();

        struct InputGuard(Arc<Mutex<Vec<&'static str>>>);
        impl Drop for InputGuard {
            fn drop(&mut self) {
                self.0.lock().unwrap().push("input_closed");
            }
        }

        struct OrderedSink {
            events: Arc<Mutex<Vec<&'static str>>>,
            sent: Arc<Mutex<Vec<Vec<u8>>>>,
        }
        impl MidiSink for OrderedSink {
            fn send_bytes(&mut self, bytes: &[u8]) -> bool {
                if bytes == [0xF0, 0x7D, 0x4E, 0x32, 0x7F, 0x53, 0x44, 0x50, 0xF7] {
                    self.events.lock().unwrap().push("sent_sdp");
                }
                self.sent.lock().unwrap().push(bytes.to_vec());
                true
            }
        }
        impl Drop for OrderedSink {
            fn drop(&mut self) {
                self.events.lock().unwrap().push("output_closed");
            }
        }

        let sent: Log = Arc::default();
        let queue = tx_channel();
        let shared: SharedTx = Arc::new(Mutex::new(Some(queue.0.clone())));
        let out = AsyncMidiOut::new(
            Box::new(OrderedSink { events: Arc::clone(&events), sent: Arc::clone(&sent) }),
            Arc::new(BarrierSignal::new()),
            queue,
            None,
        );
        let (_ev_tx, ev_rx) = channel();
        let dev = TonexMidi::open_session(
            "test".into(),
            Some(Box::new(InputGuard(Arc::clone(&events)))),
            out,
            ev_rx,
            shared,
            proto::editor_opening("OpenRig 1.5.2"),
            false,
        );
        // Let the opening messages finish first, then trigger reboot_to_sdp_and_close.
        let _ = wait_for(&sent, 4);
        dev.reboot_to_sdp_and_close();

        let deadline = Instant::now() + Duration::from_secs(3);
        while events.lock().unwrap().len() < 3 && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(
            *events.lock().unwrap(),
            vec!["input_closed", "sent_sdp", "output_closed"]
        );
    }

    #[test]
    fn abandoned_pedal_ports_drop_clears_redeclare_and_detaches_input_off_thread() {
        struct InputDropThread(std::sync::mpsc::Sender<std::thread::ThreadId>);
        impl Drop for InputDropThread {
            fn drop(&mut self) {
                let _ = self.0.send(std::thread::current().id());
            }
        }

        let caller_tid = std::thread::current().id();
        let (drop_tx, drop_rx) = channel();
        let queue = tx_channel();
        let shared: SharedTx = Arc::new(Mutex::new(Some(queue.0.clone())));
        let sent: Log = Arc::default();
        let out = AsyncMidiOut::new(
            Box::new(Recorder(Arc::clone(&sent))),
            Arc::new(BarrierSignal::new()),
            queue,
            None,
        );
        let (_ev_tx, ev_rx) = channel();
        let ports = PedalPorts {
            port_name: "probe".into(),
            output: out,
            events: ev_rx,
            opening: proto::editor_opening("OpenRig 1.5.18"),
            guard: Some(PortGuard::new(
                Some(Box::new(InputDropThread(drop_tx))),
                Arc::clone(&shared),
            )),
            is_ble: false,
        };

        drop(ports);
        assert!(shared.lock().unwrap().is_none(), "abandoned PedalPorts must clear redeclare_tx");
        let drop_tid = drop_rx
            .recv_timeout(Duration::from_secs(2))
            .expect("abandoned PedalPorts must drop input on background worker");
        assert_ne!(drop_tid, caller_tid, "MIDI input drop must run off the caller thread");
    }

    #[test]
    fn pedal_ports_open_transfers_ownership_without_dropping_or_clearing_redeclare() {
        struct InputDropThread(std::sync::mpsc::Sender<std::thread::ThreadId>);
        impl Drop for InputDropThread {
            fn drop(&mut self) {
                let _ = self.0.send(std::thread::current().id());
            }
        }

        let caller_tid = std::thread::current().id();
        let (drop_tx, drop_rx) = channel();
        let queue = tx_channel();
        let shared: SharedTx = Arc::new(Mutex::new(Some(queue.0.clone())));
        let sent: Log = Arc::default();
        let out = AsyncMidiOut::new(
            Box::new(Recorder(Arc::clone(&sent))),
            Arc::new(BarrierSignal::new()),
            queue,
            None,
        );
        let (_ev_tx, ev_rx) = channel();
        let ports = PedalPorts {
            port_name: "owned".into(),
            output: out,
            events: ev_rx,
            opening: proto::editor_opening("OpenRig 1.5.18"),
            guard: Some(PortGuard::new(
                Some(Box::new(InputDropThread(drop_tx))),
                Arc::clone(&shared),
            )),
            is_ble: false,
        };

        let dev = ports.open();
        assert!(shared.lock().unwrap().is_some(), "open() must keep redeclare_tx alive");
        assert!(drop_rx.try_recv().is_err(), "open() must not drop input");

        drop(dev);
        assert!(shared.lock().unwrap().is_none(), "dropping TonexMidi clears redeclare_tx");
        let drop_tid = drop_rx
            .recv_timeout(Duration::from_secs(2))
            .expect("dropping TonexMidi drops input off-thread");
        assert_ne!(drop_tid, caller_tid);
    }

    fn pack_7bit_test(src: &[u8]) -> Vec<u8> {
        let mut out = Vec::new();
        for chunk in src.chunks(7) {
            let mut hdr = 0u8;
            for (i, &b) in chunk.iter().enumerate() {
                if (b & 0x80) != 0 {
                    hdr |= 1u8 << i;
                }
            }
            out.push(hdr);
            for &b in chunk {
                out.push(b & 0x7F);
            }
        }
        out
    }
}

#[cfg(test)]
mod board_tests {
    use super::*;

    fn ping(tail: &[u8]) -> Vec<u8> {
        let mut m = vec![0xF0, 0x7D, 0x4E, 0x32, 0x41, 1, 3, 16, 2, 30, 0x7F, 0x7F, 0x03, 64, 64, 64, 64, 64, 0, 0, 1];
        m.extend_from_slice(tail);
        m.push(0xF7);
        m
    }

    #[test]
    fn each_pedals_input_is_paired_with_its_own_output() {
        let v = |n: &[&str]| n.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        // Windows: numbered names; outputs listed in another order than inputs.
        let pairs = pedal_port_pairs(
            &v(&["APC MINI", "ToneX Pedal", "2- ToneX Pedal", "ToneX One"]),
            &v(&["2- ToneX Pedal", "ToneX One", "Microsoft GS Wavetable Synth", "ToneX Pedal"]),
        );
        assert_eq!(pairs, vec![(1, 3, Board::ToneXPedal), (2, 0, Board::ToneXPedal), (3, 1, Board::ToneXOne)]);
        // macOS: two pedals with the very same name pair up in order.
        let pairs = pedal_port_pairs(&v(&["ToneX Pedal", "ToneX Pedal"]), &v(&["ToneX Pedal", "ToneX Pedal"]));
        assert_eq!(pairs, vec![(0, 0, Board::ToneXPedal), (1, 1, Board::ToneXPedal)]);
        // An input whose output is gone isn't a pair.
        assert!(pedal_port_pairs(&v(&["ToneX One"]), &v(&["ToneX Pedal"])).is_empty());
        // A driver that names the output differently: the same model's output still pairs.
        let pairs = pedal_port_pairs(&v(&["ToneX One MIDI In"]), &v(&["ToneX One MIDI Out"]));
        assert_eq!(pairs, vec![(0, 0, Board::ToneXOne)]);
    }

    /// A pedal on a fake port layer that answers PING with chip ID `0123ABCD89EF4567` and logs
    /// everything it is sent.
    struct IdPedal {
        sent: Arc<Mutex<Vec<Vec<u8>>>>,
        sink: Arc<Mutex<Option<openrig_midi::InputSink>>>,
    }
    struct IdPedalOut(Arc<Mutex<Vec<Vec<u8>>>>, Arc<Mutex<Option<openrig_midi::InputSink>>>);
    impl openrig_midi::OutputPort for IdPedalOut {
        fn send(&mut self, b: &[u8]) -> bool {
            self.0.lock().unwrap().push(b.to_vec());
            if b == proto::ping_msg().as_slice() {
                let mut tail = vec![74, 0, 2, 5, 1];
                tail.extend([0, 1, 2, 3, 0xA, 0xB, 0xC, 0xD, 8, 9, 0xE, 0xF, 4, 5, 6, 7]);
                if let Some(sink) = self.1.lock().unwrap().as_mut() {
                    sink(&ping(&tail));
                }
            }
            true
        }
    }
    impl openrig_midi::Backend for IdPedal {
        fn inputs(&mut self) -> Vec<(String, String)> {
            vec![("in".into(), "ToneX Pedal".into())]
        }
        fn outputs(&mut self) -> Vec<(String, String)> {
            vec![("out".into(), "ToneX Pedal".into())]
        }
        fn open_input(&mut self, _: &str, sink: openrig_midi::InputSink) -> Result<openrig_midi::InputConnection, String> {
            *self.sink.lock().unwrap() = Some(sink);
            Ok(Box::new(()))
        }
        fn open_output(&mut self, _: &str) -> Result<Box<dyn openrig_midi::OutputPort>, String> {
            Ok(Box::new(IdPedalOut(Arc::clone(&self.sent), Arc::clone(&self.sink))))
        }
    }

    /// Multi-instance: a window finds out which pedal it reached before it says anything else, so
    /// a pedal another window is editing hears only a PING, never this window's HELLO.
    #[test]
    fn a_pedal_is_identified_before_it_hears_the_editor_hello() {
        let sent = Arc::new(Mutex::new(Vec::new()));
        let mut backend = IdPedal { sent: Arc::clone(&sent), sink: Arc::new(Mutex::new(None)) };
        let mut ports = TonexMidi::ports_via_nth(&mut backend, Arc::new(|| {}), "test", 0).expect("ports");
        let (uid, events) = ports.identify(Duration::from_secs(2));
        assert_eq!(uid, Some(0x0123_ABCD_89EF_4567));
        assert!(matches!(events.last(), Some(TonexEvent::Telemetry(_))));
        assert_eq!(*sent.lock().unwrap(), vec![proto::ping_msg()], "nothing but the PING before open");
        let _dev = ports.open();
        let deadline = Instant::now() + Duration::from_secs(2);
        while sent.lock().unwrap().len() < 2 && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(sent.lock().unwrap()[1], proto::editor_opening("test")[0], "HELLO opens the session");
        assert!(TonexMidi::ports_via_nth(&mut backend, Arc::new(|| {}), "test", 1).is_err_and(|e| e.to_string() == NO_SUCH_PEDAL));
    }

    /// The chip ID comes in 16 bytes of one hex digit each; firmware before it sends none.
    #[test]
    fn ping_reports_the_chip_id() {
        let mut tail = vec![74, 0, 2, 5, 1];
        tail.extend([0, 1, 2, 3, 0xA, 0xB, 0xC, 0xD, 8, 9, 0xE, 0xF, 4, 5, 6, 7]);
        let legacy = ping(&tail);
        assert_eq!(legacy.len(), 43);
        let t = telemetry(&legacy);
        assert_eq!(t.chip_uid, Some(0x0123_ABCD_89EF_4567));
        assert_eq!(t.temp_c, None);
        assert_eq!(telemetry(&ping(&[74, 0, 2, 4, 2])).chip_uid, None);
        tail[7] = 0x10;
        assert_eq!(telemetry(&ping(&tail)).chip_uid, None, "a byte above 15 isn't a hex digit");
    }

    #[test]
    fn ping_reports_die_temperature_after_chip_id() {
        let mut tail = vec![80, 0, 2, 5, 1];
        tail.extend(0..16);
        tail.push(48);
        let mut reply = ping(&tail);
        assert_eq!(reply.len(), 44);
        let t = telemetry(&reply);
        assert_eq!(t.chip_uid, Some(0x0123_4567_89AB_CDEF));
        assert_eq!(t.temp_c, Some(48));

        reply[42] = 127;
        assert_eq!(telemetry(&reply).temp_c, None);
    }

    fn telemetry(bytes: &[u8]) -> TonexTelemetry {
        match parse_incoming(bytes) {
            Some(TonexEvent::Telemetry(t)) => t,
            other => panic!("not telemetry: {other:?}"),
        }
    }

    /// Firmware without the board bytes (every release before exp/tonex-pedal) is a ToneX One; the
    /// TONEX Pedal build says board 2 and its test build.
    #[test]
    fn ping_reports_the_board() {
        let old = telemetry(&ping(&[73, 1]));
        assert_eq!((old.board, old.board_build, old.booted_from_flash), (Board::ToneXOne, 0, Some(true)));
        let one = telemetry(&ping(&[74, 0, 1, 0]));
        assert_eq!((one.board, one.board_build), (Board::ToneXOne, 0));
        let pedal = telemetry(&ping(&[74, 0, 2, 1]));
        assert_eq!((pedal.fw_patch, pedal.board, pedal.board_build, pedal.board_variant), (74, Board::ToneXPedal, 1, 0));
        let v2c = telemetry(&ping(&[74, 0, 2, 4, 2]));
        assert_eq!((v2c.board_build, v2c.board_variant), (4, 2));
        assert!(Board::ToneXPedal.variant_label(2).unwrap().contains("with 0x2C"));
        assert!(Board::ToneXPedal.variant_label(1).unwrap().contains("without 0x2C"));
        assert_eq!((Board::ToneXPedal.variant_label(0), Board::ToneXOne.variant_label(2)), (None, None));
        assert!(!pedal.board.can_install(pedal.board_build) && one.board.can_install(one.board_build));
        assert!(Board::ToneXPedal.can_install(6) && !Board::ToneXPedal.can_install(5));
        // A release build (v1.3.75+) installs and backs up on both pedals.
        assert!(Board::ToneXPedal.can_install(0) && Board::ToneXPedal.can_back_up(0) && !Board::ToneXPedal.can_back_up(1));
        assert_eq!(telemetry(&ping(&[74, 0, 9, 0])).board, Board::Other(9));
    }

    /// Ports and audio devices go to the pedal whose name they carry, the longest name first.
    #[test]
    fn ports_belong_to_their_pedal() {
        assert_eq!(pedal_of_port("ToneX One"), Some(Board::ToneXOne));
        assert_eq!(pedal_of_port("ToneX One:ToneX One MIDI 1 32:0"), Some(Board::ToneXOne));
        assert_eq!(pedal_of_port("3 - ToneX Pedal [0]"), Some(Board::ToneXPedal));
        assert_eq!(pedal_of_port("Line (ToneX Pedal)"), Some(Board::ToneXPedal));
        assert_eq!(pedal_of_port("ToneX One+ MIDI"), Some(Board::ToneXOnePlus));
        assert_eq!(pedal_of_port("APC MINI"), None);
    }

    /// The board check rides at the end of the codec diagnostic from v1.3.74; older replies give none.
    #[test]
    fn board_check_reply() {
        let mut r = vec![0xF0, 0x7D, 0x4E, 0x32, 0x43];
        r.extend(std::iter::repeat_n(0u8, 131));
        let mut old = r.clone();
        old.push(0xF7);
        assert_eq!(old.len(), 137);
        assert!(parse_incoming(&old).is_none());
        for (byte, confirmed) in [(1u8, true), (0u8, false)] {
            let mut new = r.clone();
            new.extend([byte, 0xF7]);
            assert!(matches!(parse_incoming(&new), Some(TonexEvent::BoardCheck { confirmed: c }) if c == confirmed));
        }
    }

    #[test]
    fn bulk_transfer_events_do_not_wake_ui() {
        let queue = tx_channel();
        let shared: SharedTx = Arc::new(Mutex::new(Some(queue.0)));
        let (tx, rx) = channel();
        let wakes = Arc::new(AtomicU64::new(0));
        let wakes_c = Arc::clone(&wakes);
        let side = InputSide {
            echo: Arc::new(BarrierSignal::new()),
            events: tx,
            redeclare: Redeclare::new(shared, [Vec::new(), Vec::new()]),
            waker: Arc::new(move || {
                wakes_c.fetch_add(1, Ordering::Relaxed);
            }),
        };

        let sector_ack = [0xF0, 0x7D, 0x4E, 0x32, 0x6C, 0x00, 0xF7];
        side.handle(&sector_ack);
        assert!(matches!(rx.try_recv(), Ok(TonexEvent::FlashSectorAck { status: 0 })));
        assert_eq!(wakes.load(Ordering::Relaxed), 0);

        let mut vchunk = vec![0xF0, 0x7D, 0x4E, 0x32, 0x2F, 0x00];
        let mut raw = vec![0u8; 13];
        raw[6..10].copy_from_slice(&crc32_ieee(&[]).to_le_bytes());
        pack_7bit_into(&raw, &mut vchunk);
        vchunk.push(0xF7);
        side.handle(&vchunk);
        assert!(matches!(rx.try_recv(), Ok(TonexEvent::FlashVChunk(_))));
        assert_eq!(wakes.load(Ordering::Relaxed), 0);

        side.handle(&[0xB0, CC_GAIN, 64]);
        assert!(matches!(rx.try_recv(), Ok(TonexEvent::Param { id: CC_GAIN, value: 64 })));
        assert_eq!(wakes.load(Ordering::Relaxed), 1);
    }
    #[test]
    fn the_hardware_report_and_led_order_round_trip() {
        let words: Vec<u32> = (0..HW_REPORT_WORDS as u32).map(|i| i.wrapping_mul(0x9E37_79B9)).collect();
        let mut m = vec![0xF0, 0x7D, 0x4E, 0x32, 0x0E, 0, words.len() as u8];
        for w in &words {
            m.extend((0..8).rev().map(|s| ((w >> (s * 4)) & 0x0F) as u8));
        }
        m.push(0xF7);
        assert!(matches!(parse_incoming(&m), Some(TonexEvent::HwReport(w)) if w == words));
        let set = [0xF0, 0x7D, 0x4E, 0x32, 0x0E, 1, 0, 0, 0, 1, 0, 0xF7];
        assert!(matches!(parse_incoming(&set), Some(TonexEvent::LedOrder { orders: [0, 0, 0, 1], saved: Some(0) })));
        let get = [0xF0, 0x7D, 0x4E, 0x32, 0x0E, 1, 0, 0, 0, 1, 0x7F, 0xF7];
        assert!(matches!(parse_incoming(&get), Some(TonexEvent::LedOrder { saved: None, .. })));
        assert_eq!(hw_msg(&[1, 0, 0, 0, 1, 1]), vec![0xF0, 0x7D, 0x4E, 0x32, 0x0E, 1, 0, 0, 0, 1, 1, 0xF7]);
    }

    #[test]
    fn only_firmware_with_the_hardware_check_is_asked_for_it() {
        let v74 = PedalFw(Some((1, 3, 74)));
        assert!(!v74.hw_check(7), "pedal.7 reports v1.3.74 without it");
        assert!(v74.hw_check(8));
        assert!(v74.hw_check(0), "the v1.3.74 release");
        assert!(!PedalFw(Some((1, 3, 73))).hw_check(0));
        assert!(!PedalFw(None).hw_check(8), "never before the pedal said which firmware it runs");
        assert!(Board::ToneXOne.can_install(0) && !Board::ToneXOne.can_install(8), "a ToneX One test build is RAM-only");
    }
}

#[cfg(test)]
mod master_volume_tests {
    use super::*;

    #[test]
    fn master_volume_reads_in_db_as_the_firmware_plays_it() {
        assert_eq!(master_volume_label(64), "0.0 dB", "the knob's middle (50 %) is unity");
        assert_eq!(master_volume_label(127), "+6.0 dB");
        assert_eq!(master_volume_label(0), "Off");
        // The gain itself, against the firmware's master_vol_curve (dsp.c) at CC / 127, to 0.01 dB.
        for (cc, want) in [(1u8, -79.867f32), (32, -14.974), (63, -0.178), (64, 0.068), (96, 3.590), (127, 6.021)] {
            let got = master_volume_db(cc).unwrap();
            assert!((got - want).abs() < 0.01, "CC {cc}: {got} dB, firmware {want} dB");
        }
        assert_eq!(master_volume_db(0), None, "the bottom is off");
        // Louder at every step of the knob.
        for cc in 2..=127u8 {
            assert!(master_volume_db(cc).unwrap() > master_volume_db(cc - 1).unwrap(), "CC {cc}");
        }
    }

    #[test]
    fn slots_150_wire_encoding_and_decoding() {
        use crate::map::{Control, Target};

        for slot in [0u8, 15, 16, 63, 64, 127, 128, 149] {
            // SELECT_SLOT (0x27)
            let msg = select_slot_msg(false, slot);
            if slot < 128 {
                assert_eq!(msg, vec![0xF0, 0x7D, 0x4E, 0x32, 0x27, slot, 0xF7]);
            } else {
                assert_eq!(msg, vec![0xF0, 0x7D, 0x4E, 0x32, 0x27, slot & 0x7F, 1, 0xF7]);
            }

            // REPORT_SLOT (0x5E)
            let rep = if slot < 128 {
                vec![0xF0, 0x7D, 0x4E, 0x32, 0x5E, slot, 0xF7]
            } else {
                vec![0xF0, 0x7D, 0x4E, 0x32, 0x5E, slot & 0x7F, 1, 0xF7]
            };
            assert_eq!(parse_incoming(&rep), Some(TonexEvent::SlotSelected(slot)));

            // MM_ACT_SELECT_SLOT roundtrip
            let target = Target::TonexPreset { slot };
            let (act, arg0, arg1) = pedal_map_entry(&target).expect("select slot entry");
            assert_eq!(act, 1);
            assert_eq!(arg0, slot & 0x7F);
            assert_eq!(arg1, (slot >> 7) & 0x01);
            let entry = PedalMapEntry {
                msg_type: 3,
                channel: 0,
                number: 0,
                action: act,
                arg0,
                arg1,
                scope: None,
                flags: 0,
                on: 0,
                off: 0,
            };
            let decoded = pedal_entry_mapping(&entry).expect("decode entry");
            assert_eq!(decoded.target, target);
            assert_eq!(decoded.control, Control::Pc { channel: 0, program: 0 });
        }

        // CLONE_SLOT (0x21)
        assert_eq!(clone_slot_msg(5, 12), vec![0xF0, 0x7D, 0x4E, 0x32, 0x21, 5, 12, 0xF7]);
        assert_eq!(clone_slot_msg(5, 149), vec![0xF0, 0x7D, 0x4E, 0x32, 0x21, 5, 21, 0, 1, 0xF7]);
        assert_eq!(clone_slot_msg(128, 149), vec![0xF0, 0x7D, 0x4E, 0x32, 0x21, 0, 21, 1, 1, 0xF7]);

        // Extended SaveAck / CloneAck / ClearAck with trailing slot_hi7
        assert_eq!(
            parse_incoming(&[0xF0, 0x7D, 0x4E, 0x32, 0x60, 21, 0, 1, 0xF7]),
            Some(TonexEvent::SaveAck { slot: 149, ok: true })
        );
        assert_eq!(
            parse_incoming(&[0xF0, 0x7D, 0x4E, 0x32, 0x61, 0, 0, 1, 0xF7]),
            Some(TonexEvent::CloneAck { slot: 128, ok: true })
        );
        assert_eq!(
            parse_incoming(&[0xF0, 0x7D, 0x4E, 0x32, 0x5B, 21, 0, 1, 0xF7]),
            Some(TonexEvent::ClearAck { slot: 149, status: 0 })
        );

        // slot_cmd_msg wraps >= 128 in 0x6A
        assert_eq!(
            slot_cmd_msg(15, 0x20, &[]),
            vec![0xF0, 0x7D, 0x4E, 0x32, 0x20, 15, 0xF7]
        );
        assert_eq!(
            slot_cmd_msg(149, 0x20, &[]),
            vec![0xF0, 0x7D, 0x4E, 0x32, 0x6A, 21, 1, 0x20, 21, 0xF7]
        );
    }

    #[test]
    fn slot_127_vs_live_encoding() {
        // Live (None) must NEVER be wrapped in 0x6A; Some(127) MUST wrap in 0x6A.
        let eq = [0u8; 32];
        assert_eq!(TonexMidi::set_eq_ext_opt_msg(None, None, &eq, [0, 127], false)[4], 0x3B);
        assert_eq!(TonexMidi::set_eq_ext_opt_msg(None, None, &eq, [0, 127], false)[5], 0x7F);
        assert_eq!(TonexMidi::set_eq_ext_opt_msg(Some(127), None, &eq, [0, 127], false)[4..8], [0x6A, 127, 0, 0x3B]);

        // 0x3C / 0x57 via slot_or_live_opt_msg
        let wire16 = [0u8; 16];
        assert_eq!(TonexMidi::slot_or_live_opt_msg(None, 0x3C, &wire16)[4], 0x3C);
        assert_eq!(TonexMidi::slot_or_live_opt_msg(Some(127), 0x3C, &wire16)[4..8], [0x6A, 127, 0, 0x3C]);
        assert_eq!(TonexMidi::slot_or_live_opt_msg(None, 0x57, &[1, 2])[4], 0x57);
        assert_eq!(TonexMidi::slot_or_live_opt_msg(Some(127), 0x57, &[1, 2])[4..8], [0x6A, 127, 0, 0x57]);

        // 0x4F tempo msg_set_all_opt
        let tcfg = crate::tonex_tempo::TonexTempoCfg::default();
        assert_eq!(crate::tonex_tempo::msg_set_all_opt(None, &tcfg)[4], 0x4F);
        assert_eq!(crate::tonex_tempo::msg_set_all_opt(Some(127), &tcfg)[4..8], [0x6A, 127, 0, 0x4F]);

        // 0x19 / 0x1A type_mem
        assert_eq!(type_mem_get_msg(None), vec![0xF0, 0x7D, 0x4E, 0x32, 0x19, 0x7F, 0xF7]);
        assert_eq!(type_mem_get_msg(Some(127)), vec![0xF0, 0x7D, 0x4E, 0x32, 0x6A, 127, 0, 0x19, 127, 0xF7]);
        let put_live = type_mem_put_msgs(None, &[]);
        assert_eq!(put_live[0][4], 0x1A);
        let put_127 = type_mem_put_msgs(Some(127), &[]);
        assert_eq!(&put_127[0][4..8], &[0x6A, 127, 0, 0x1A]);

        // CC_AB_SLOT_A / B >= 128 wraps in 0x6A
        assert_eq!(set_param_msg(false, CC_AB_SLOT_A, 15), vec![0xF0, 0x7D, 0x4E, 0x32, 0x26, 27, 15, 0xF7]);
        assert_eq!(set_param_msg(false, CC_AB_SLOT_A, 149), vec![0xF0, 0x7D, 0x4E, 0x32, 0x6A, 21, 1, 0x26, 27, 21, 0xF7]);
        assert_eq!(set_param_msg(false, CC_AB_SLOT_B, 128), vec![0xF0, 0x7D, 0x4E, 0x32, 0x6A, 0, 1, 0x26, 28, 0, 0xF7]);
    }

    #[test]
    fn upload_commit_silent_bit_masking() {
        for slot in [0u8, 63, 64, 127, 128, 149] {
            let non_silent = upload_commit_slot_byte(slot, false);
            assert_eq!(non_silent & 0x40, 0, "slot {slot} non-silent must keep bit 6 clear");
            assert_eq!(non_silent, slot & 0x3F);

            let silent = upload_commit_slot_byte(slot, true);
            assert_eq!(silent & 0x40, 0x40, "slot {slot} silent must set bit 6");
            assert_eq!(silent & 0x3F, slot & 0x3F);
        }
    }

    #[test]
    fn ext_stomp_cfg_packs_high_bits() {
        let mut slots = [0u8; NUM_SLOTS];
        let legacy = TonexMidi::ext_stomp_cfg_msg(4, 0, &[0; 4], &slots);
        assert_eq!(legacy.len(), 6 + 2 + 4 + NUM_SLOTS);

        slots[0] = 128; // bit 0
        slots[7] = 149; // bit 7 -> b1 bit 0, lo = 21
        slots[15] = 130; // bit 15 -> b2 bit 1, lo = 2
        let ext = TonexMidi::ext_stomp_cfg_msg(16, 1, &[1, 2, 3, 4], &slots);
        assert_eq!(ext.len(), 6 + 2 + 4 + NUM_SLOTS + 3);
        assert_eq!(ext[11 + 0], 0);
        assert_eq!(ext[11 + 7], 21);
        assert_eq!(ext[11 + 15], 2);
        let tail = &ext[11 + NUM_SLOTS..ext.len() - 1];
        assert_eq!(tail, &[0x01, 0x01, 0x02]);
    }

    #[test]
    fn extended_replies_decode_unambiguously() {
        // 0x1B TypeMem with more & 0x02 indicating trailing slot_hi7 (slot 149 = 21 + 1*128)
        let r = parse_incoming(&[0xF0, 0x7D, 0x4E, 0x32, 0x1B, 21, 0, 0x02, 1, 0xF7]);
        assert_eq!(r, Some(TonexEvent::TypeMem { slot: Some(149), part: 0, more: false, records: vec![] }));
        let r_more = parse_incoming(&[0xF0, 0x7D, 0x4E, 0x32, 0x1B, 21, 0, 0x03, 1, 0xF7]);
        assert_eq!(r_more, Some(TonexEvent::TypeMem { slot: Some(149), part: 0, more: true, records: vec![] }));

        // 0x1F SlotAssetChunk with status byte (bytes[5]) bit 6 (0x40) indicating trailing slot_hi7
        let data = [0x11u8, 0x22, 0x33, 0x44];
        let crc = crc32_ieee(&data);
        let mut raw = data.to_vec();
        raw.extend_from_slice(&crc.to_le_bytes());
        let mut msg = vec![0xF0, 0x7D, 0x4E, 0x32, 0x1F, 0x40, 21, 0, 0, 0, 0, 4];
        pack_7bit_into(&raw, &mut msg);
        msg.push(1); // slot_hi7 = 1 -> slot 149
        msg.push(0xF7);
        assert_eq!(
            parse_incoming(&msg),
            Some(TonexEvent::SlotAssetChunk { ok: true, slot: 149, kind: 0, offset: 0, len: 4, data: data.to_vec() })
        );

        // 0x4C DynEQ: 39 B legacy blockless, 40 B legacy w/ block, 41 B extended blockless slot=149
        let mut dq39 = vec![0xF0, 0x7D, 0x4E, 0x32, 0x4C, 5];
        dq39.extend(std::iter::repeat_n(0, DYNEQ_WIRE_LEN));
        dq39.push(0xF7);
        assert_eq!(dq39.len(), 39);
        assert!(matches!(parse_incoming(&dq39), Some(TonexEvent::DynEqState { target: Some(5), block: None, .. })));

        let mut dq40 = vec![0xF0, 0x7D, 0x4E, 0x32, 0x4C, 5];
        dq40.extend(std::iter::repeat_n(0, DYNEQ_WIRE_LEN));
        dq40.push(4);
        dq40.push(0xF7);
        assert_eq!(dq40.len(), 40);
        assert!(matches!(parse_incoming(&dq40), Some(TonexEvent::DynEqState { target: Some(5), block: Some(4), .. })));

        let mut dq41 = vec![0xF0, 0x7D, 0x4E, 0x32, 0x4C, 21];
        dq41.extend(std::iter::repeat_n(0, DYNEQ_WIRE_LEN));
        dq41.push(0x7F); // blockless sentinel
        dq41.push(1); // slot_hi7 = 1 -> slot 149
        dq41.push(0xF7);
        assert_eq!(dq41.len(), 41);
        assert!(matches!(parse_incoming(&dq41), Some(TonexEvent::DynEqState { target: Some(149), block: None, .. })));

        // 0x64 MTAP 1-unit & 2-unit extended
        let mut m1 = vec![0xF0, 0x7D, 0x4E, 0x32, 0x64, 21, 1];
        m1.extend(std::iter::repeat_n(0, 22));
        m1.push(1); // slot_hi7
        m1.push(0xF7);
        assert_eq!(parse_mtap_state(&m1).map(|(s, _)| s), Some(Some(149)));

        let mut m2 = vec![0xF0, 0x7D, 0x4E, 0x32, 0x64, 21, 1];
        m2.extend(std::iter::repeat_n(0, 44));
        m2.push(1); // slot_hi7
        m2.push(0xF7);
        assert_eq!(parse_mtap_state(&m2).map(|(s, _)| s), Some(Some(149)));

        // 0x63 / 0x73 deterministic trailing slot_hi7 (no 0x7D magic byte)
        let build_fx_dump = |opcode: u8, slot_lo: u8, eq_last_byte: Option<u8>, scalars: Option<[u8; 7]>, slot_hi7: Option<u8>| {
            let mut dump = vec![0xF0, 0x7D, 0x4E, 0x32, opcode, slot_lo, 1, 0, FX_NUM_BLOCKS as u8];
            dump.extend(DEFAULT_CHAIN_ORDER); // order
            dump.extend(std::iter::repeat_n(0, FX_NUM_BLOCKS * 6)); // blocks
            dump.extend(std::iter::repeat_n(0, FX_NUM_BLOCKS)); // lanes
            dump.extend(std::iter::repeat_n(0, 9 + 2)); // split + ir flags
            dump.extend(std::iter::repeat_n(0, 24)); // cab mics
            dump.extend(std::iter::repeat_n(0, 32)); // eq_ext
            dump.extend(std::iter::repeat_n(
                0,
                12 + 2 + 1 + 4 + 5 + 45 + crate::tonex_tempo::TEMPO_DUMP_LEN + DYNEQ_WIRE_LEN + NAM_CAL_WIRE_LEN + EQ_CUT_EXT_WIRE_LEN + 3,
            ));
            dump.push(0); // n_dyneq
            if let Some(last_b) = eq_last_byte {
                dump.push(1); // n_eq = 1
                dump.push(FX_EQ as u8);
                let mut rec = [0u8; 32];
                rec[30] = last_b;
                dump.extend_from_slice(&rec);
            } else {
                dump.push(0); // n_eq = 0
            }
            if let Some(s) = scalars {
                dump.extend_from_slice(&s);
            }
            if let Some(hi) = slot_hi7 {
                dump.push(hi);
            }
            dump.push(0xF7);
            dump
        };

        // 0x73 live slot 0 whose last EQ record contains 0x7D must decode slot == 0
        let d0 = build_fx_dump(0x73, 0, Some(0x7D), None, None);
        let st0 = parse_fx_state(&d0).expect("0x73 slot 0 with 0x7D in EQ should parse");
        assert_eq!(st0.slot, 0);

        // 0x73 live slot 149 decodes slot == 149
        let d149 = build_fx_dump(0x73, 21, None, None, Some(1));
        let st149 = parse_fx_state(&d149).expect("0x73 slot 149 should parse");
        assert_eq!(st149.slot, 149);

        // 0x63 stored slot 149 with scalars decodes slot == 149 and exact 7 scalars
        let scalars = [64, 55, 60, 65, 80, 3, 2];
        let d63 = build_fx_dump(0x63, 21, None, Some(scalars), Some(1));
        match parse_incoming(&d63) {
            Some(TonexEvent::SlotState { slot, state: Some(sp) }) => {
                assert_eq!(slot, 149);
                assert_eq!(sp.gain, 64);
                assert_eq!(sp.bass, 55);
                assert_eq!(sp.mid, 60);
                assert_eq!(sp.treble, 65);
                assert_eq!(sp.volume, 80);
                assert_eq!(sp.color_idx, 3);
                assert_eq!(sp.route_mode, crate::tonex_out::norm(2));
            }
            other => panic!("expected SlotState 149, got {other:?}"),
        }

        // 0x1F SlotAssetChunk: slot 149, offset 64 (bit 6 set in offset_lo), raw_status = 0x40 (ok + hi7)
        let payload = vec![0x11, 0x22, 0x33, 0x44];
        let mut raw = payload.clone();
        raw.extend_from_slice(&crc32_ieee(&payload).to_le_bytes());
        let mut f1f = vec![0xF0, 0x7D, 0x4E, 0x32, 0x1F, 0x40, 21, 0, 0, 64, 0, payload.len() as u8];
        pack_7bit_into(&raw, &mut f1f);
        f1f.push(1); // slot_hi7 for 149 = (1 << 7) | 21
        f1f.push(0xF7);
        match parse_incoming(&f1f) {
            Some(TonexEvent::SlotAssetChunk { ok, slot, kind, offset, len, data }) => {
                assert!(ok);
                assert_eq!(slot, 149);
                assert_eq!(kind, 0);
                assert_eq!(offset, 64);
                assert_eq!(len, payload.len() as u16);
                assert_eq!(data, payload);
            }
            other => panic!("expected SlotAssetChunk ok slot 149 offset 64, got {other:?}"),
        }

        // 0x50 UploadBeginAck: byte 6 is nam_unit (1 = NAM2 is ok: true), optional slot_hi7 at byte 7
        assert_eq!(
            parse_incoming(&[0xF0, 0x7D, 0x4E, 0x32, 0x50, 21, 1, 1, 0xF7]),
            Some(TonexEvent::UploadBeginAck { slot: 149, nam_unit: 1, ok: true })
        );

        // 0x64 MtapState dispatch via parse_incoming
        assert!(matches!(parse_incoming(&m2), Some(TonexEvent::MtapState { slot: Some(149), .. })));

        // Stored slot 127 vs None (live) on send (0x3F, 0x3C, 0x4F, 0x19, 0x1A) and 0x1B receive
        let m3f_127 = TonexMidi::slot_or_live_opt_msg(Some(127), 0x3F, &[1, 2, 3]);
        assert_eq!(&m3f_127[4..9], &[0x6A, 0x7F, 0x00, 0x3F, 0x7F]);
        let m3f_live = TonexMidi::slot_or_live_opt_msg(None, 0x3F, &[1, 2, 3]);
        assert_eq!(&m3f_live[4..6], &[0x3F, 0x7F]);

        let m3c_127 = TonexMidi::slot_or_live_opt_msg(Some(127), 0x3C, &[0; 16]);
        assert_eq!(&m3c_127[4..9], &[0x6A, 0x7F, 0x00, 0x3C, 0x7F]);
        let m3c_live = TonexMidi::slot_or_live_opt_msg(None, 0x3C, &[0; 16]);
        assert_eq!(&m3c_live[4..6], &[0x3C, 0x7F]);

        let m4f_127 = crate::tonex_tempo::msg_set_all_opt(Some(127), &crate::tonex_tempo::TonexTempoCfg::default());
        assert_eq!(&m4f_127[4..10], &[0x6A, 0x7F, 0x00, 0x4F, 0x03, 0x7F]);
        let m4f_live = crate::tonex_tempo::msg_set_all_opt(None, &crate::tonex_tempo::TonexTempoCfg::default());
        assert_eq!(&m4f_live[4..7], &[0x4F, 0x03, 0x7F]);

        let m19_127 = type_mem_get_msg(Some(127));
        assert_eq!(&m19_127[4..9], &[0x6A, 0x7F, 0x00, 0x19, 0x7F]);
        let m19_live = type_mem_get_msg(None);
        assert_eq!(&m19_live[4..6], &[0x19, 0x7F]);

        let m1a_127 = type_mem_put_msgs(Some(127), &[]);
        assert_eq!(&m1a_127[0][4..9], &[0x6A, 0x7F, 0x00, 0x1A, 0x7F]);
        let m1a_live = type_mem_put_msgs(None, &[]);
        assert_eq!(&m1a_live[0][4..6], &[0x1A, 0x7F]);

        // 0x1B reply: bytes[7] & 0x02 != 0 with bytes[5] == 0x7F, hi7 == 0 -> Some(127)
        assert_eq!(
            parse_incoming(&[0xF0, 0x7D, 0x4E, 0x32, 0x1B, 0x7F, 0, 0x02, 0, 0xF7]),
            Some(TonexEvent::TypeMem { slot: Some(127), part: 0, more: false, records: vec![] })
        );
        // 0x1B reply: bytes[7] & 0x02 == 0 with bytes[5] == 0x7F -> None (live)
        assert_eq!(
            parse_incoming(&[0xF0, 0x7D, 0x4E, 0x32, 0x1B, 0x7F, 0, 0x00, 0xF7]),
            Some(TonexEvent::TypeMem { slot: None, part: 0, more: false, records: vec![] })
        );
    }

    #[test]
    fn ping_45_byte_decodes_active_slot_149_without_aliasing_21() {
        let mut m = vec![0xF0, 0x7D, 0x4E, 0x32, 0x41, 1, 4, 0, 21, 30, 0x7F, 0x7F, 0x03, 64, 64, 64, 64, 64, 0, 0, 1];
        // bytes 21..42: fw_patch(21), flash(22), board(23), build(24), variant(25), chip_uid(26..41), temp_c(42)
        m.push(0); // fw_patch
        m.push(1); // booted_from_flash
        m.push(0); // board
        m.push(0); // build
        m.push(0); // variant
        m.extend(std::iter::repeat_n(0, 16)); // chip_uid
        m.push(42); // temp_c
        assert_eq!(m.len(), 43);
        let mut m44 = m.clone();
        m44.push(0xF7);
        assert_eq!(m44.len(), 44);
        match parse_incoming(&m44) {
            Some(TonexEvent::Telemetry(t)) => assert_eq!(t.active_slot, 21),
            other => panic!("expected 44-byte Telemetry, got {other:?}"),
        }
        let mut m45 = m;
        m45.push(1); // active_slot_hi7 = 1 -> (1 << 7) | 21 = 149
        m45.push(0xF7);
        assert_eq!(m45.len(), 45);
        match parse_incoming(&m45) {
            Some(TonexEvent::Telemetry(t)) => {
                assert_eq!(t.active_slot, 149);
                assert_eq!(t.temp_c, Some(42));
            }
            other => panic!("expected 45-byte Telemetry, got {other:?}"),
        }
    }

    #[test]
    fn stored_slot_127_vs_live_none_on_4c_4d_4e_64_1d() {
        // 0x4C DynEQ: lo=0x7F, trailing hi=0 -> Some(127); no hi -> None (live)
        let mut dq_live = vec![0xF0, 0x7D, 0x4E, 0x32, 0x4C, 0x7F];
        dq_live.extend(std::iter::repeat_n(0, DYNEQ_WIRE_LEN));
        dq_live.push(0xF7);
        assert!(matches!(parse_incoming(&dq_live), Some(TonexEvent::DynEqState { target: None, block: None, .. })));

        let mut dq_127 = vec![0xF0, 0x7D, 0x4E, 0x32, 0x4C, 0x7F];
        dq_127.extend(std::iter::repeat_n(0, DYNEQ_WIRE_LEN));
        dq_127.push(0x7F); // blockless sentinel
        dq_127.push(0); // slot_hi7 = 0 -> stored slot 127
        dq_127.push(0xF7);
        assert_eq!(dq_127.len(), 41);
        assert!(matches!(parse_incoming(&dq_127), Some(TonexEvent::DynEqState { target: Some(127), block: None, .. })));

        // 0x4D NamCal: lo=0x7F, hi=0 -> Some(127); no hi -> None
        let mut nc_live = vec![0xF0, 0x7D, 0x4E, 0x32, 0x4D, 0x7F];
        nc_live.extend(std::iter::repeat_n(0, NAM_CAL_WIRE_LEN));
        nc_live.push(0xF7);
        assert!(matches!(parse_incoming(&nc_live), Some(TonexEvent::NamCalState { target: None, .. })));

        let mut nc_127 = vec![0xF0, 0x7D, 0x4E, 0x32, 0x4D, 0x7F];
        nc_127.extend(std::iter::repeat_n(0, NAM_CAL_WIRE_LEN));
        nc_127.push(0);
        nc_127.push(0xF7);
        assert!(matches!(parse_incoming(&nc_127), Some(TonexEvent::NamCalState { target: Some(127), .. })));

        // 0x4E EqCutBlk: lo=0x7F, hi=0 -> Some(127); no hi -> None
        let mut ec_live = vec![0xF0, 0x7D, 0x4E, 0x32, 0x4E, 0x7F];
        ec_live.extend(std::iter::repeat_n(0, EQ_CUT_EXT_WIRE_LEN));
        ec_live.push(0xF7);
        assert!(matches!(parse_incoming(&ec_live), Some(TonexEvent::EqCutBlkState { target: None, .. })));

        let mut ec_127 = vec![0xF0, 0x7D, 0x4E, 0x32, 0x4E, 0x7F];
        ec_127.extend(std::iter::repeat_n(0, EQ_CUT_EXT_WIRE_LEN));
        ec_127.push(0);
        ec_127.push(0xF7);
        assert!(matches!(parse_incoming(&ec_127), Some(TonexEvent::EqCutBlkState { target: Some(127), .. })));

        // 0x64 Mtap: lo=0x7F, hi=0 -> Some(127); no hi -> None
        let mut mt_live = vec![0xF0, 0x7D, 0x4E, 0x32, 0x64, 0x7F, 1];
        mt_live.extend(std::iter::repeat_n(0, 44));
        mt_live.push(0xF7);
        assert_eq!(parse_mtap_state(&mt_live).map(|(s, _)| s), Some(None));

        let mut mt_127 = vec![0xF0, 0x7D, 0x4E, 0x32, 0x64, 0x7F, 1];
        mt_127.extend(std::iter::repeat_n(0, 44));
        mt_127.push(0);
        mt_127.push(0xF7);
        assert_eq!(parse_mtap_state(&mt_127).map(|(s, _)| s), Some(Some(127)));

        // 0x1D TypeMemAck: lo=0x7F, hi=0 -> Some(127); no hi -> None
        assert_eq!(
            parse_incoming(&[0xF0, 0x7D, 0x4E, 0x32, 0x1D, 0x7F, 1, 0, 0, 0xF7]),
            Some(TonexEvent::TypeMemAck { slot: Some(127), part: 1, ok: true })
        );
        assert_eq!(
            parse_incoming(&[0xF0, 0x7D, 0x4E, 0x32, 0x1D, 0x7F, 1, 0, 0xF7]),
            Some(TonexEvent::TypeMemAck { slot: None, part: 1, ok: true })
        );
    }

    #[test]
    fn autosave_0x62_parses_11_and_12_byte_layouts() {
        // 11-byte legacy: <en> <lo7> <mid7> <hi2> <writable> F7 -> page = 0
        let m11 = [0xF0, 0x7D, 0x4E, 0x32, 0x62, 1, 0x05, 0x02, 0x01, 1, 0xF7];
        assert_eq!(m11.len(), 11);
        assert_eq!(
            parse_incoming(&m11),
            Some(TonexEvent::AutosaveState(AutosaveState {
                enabled: true,
                saved_mask: 0x05 | (0x02 << 7) | (0x01 << 14),
                writable: true,
                page: 0,
            }))
        );
        // 12-byte extended: <en> <lo7> <mid7> <hi2> <writable> <page> F7
        let m12 = [0xF0, 0x7D, 0x4E, 0x32, 0x62, 1, 0x01, 0x00, 0x00, 0, 9, 0xF7];
        assert_eq!(m12.len(), 12);
        assert_eq!(
            parse_incoming(&m12),
            Some(TonexEvent::AutosaveState(AutosaveState {
                enabled: true,
                saved_mask: 0x01,
                writable: false,
                page: 9,
            }))
        );
    }

    #[test]
    fn mtap_adopt_loud_scales_levels_once() {
        let mut u = TonexMtapUnit::original(FX_DELAY as u8);
        let orig_lvls: Vec<u8> = u.taps.iter().map(|t| t.lvl).collect();
        assert!(!u.is_loud());
        assert!(u.adopt_loud());
        assert!(u.is_loud());
        for (i, &old) in orig_lvls.iter().enumerate() {
            let expected = ((old as f32) * (MTAP_LEVEL_MAX / MTAP_LEVEL_LOUD_MAX)).round().clamp(0.0, 127.0) as u8;
            assert_eq!(u.taps[i].lvl, expected);
        }
        let after_first = u;
        assert!(!u.adopt_loud());
        assert_eq!(u, after_first);
    }

    #[test]
    fn v16_sysex_send_and_reply_roundtrips() {
        // Live (None) is never wrapped in 0x6A.
        let flags_live = TonexMidi::v16_set_preset_flags_msg(None, PRESET_V2_FLAGS_NEW_DEFAULT);
        assert_eq!(flags_live, vec![0xF0, 0x7D, 0x4E, 0x32, SYSEX_V16_CMD, V16_SUB_PRESET_FLAGS, 1, 0x7F, 0x03, 0x00, 0xF7]);
        // Stored slot 127 wraps in 0x6A with hi7 = 0.
        let flags_127 = TonexMidi::v16_get_preset_flags_msg(Some(127));
        assert_eq!(&flags_127[4..11], &[0x6A, 127, 0, SYSEX_V16_CMD, V16_SUB_PRESET_FLAGS, 0, 127]);
        // Stored slot 149 wraps in 0x6A with lo7 = 21, hi7 = 1.
        let bulk_149 = TonexMidi::v16_get_bulk_extras_msg(Some(149));
        assert_eq!(bulk_149, vec![0xF0, 0x7D, 0x4E, 0x32, 0x6A, 21, 1, SYSEX_V16_CMD, V16_SUB_BULK_EXTRAS, 21, 0xF7]);

        // Reply decoding: live (0x7F, no trailing hi7) vs stored slot 127 (0x7F, trailing 0) vs slot 149 (21, trailing 1).
        let rep_flags_live = [0xF0, 0x7D, 0x4E, 0x32, SYSEX_V16_REP, V16_SUB_PRESET_FLAGS, 0x7F, 0x05, 0x00, 0xF7];
        assert_eq!(parse_incoming(&rep_flags_live), Some(TonexEvent::V16PresetFlags { target: None, flags: 0x0005 }));
        let rep_flags_127 = [0xF0, 0x7D, 0x4E, 0x32, SYSEX_V16_REP, V16_SUB_PRESET_FLAGS, 0x7F, 0x03, 0x00, 0x00, 0xF7];
        assert_eq!(parse_incoming(&rep_flags_127), Some(TonexEvent::V16PresetFlags { target: Some(127), flags: 0x0003 }));
        let rep_flags_149 = [0xF0, 0x7D, 0x4E, 0x32, SYSEX_V16_REP, V16_SUB_PRESET_FLAGS, 21, 0x01, 0x00, 1, 0xF7];
        assert_eq!(parse_incoming(&rep_flags_149), Some(TonexEvent::V16PresetFlags { target: Some(149), flags: 0x0001 }));

        // FX out vol (0x02)
        let mut rep_vol = vec![0xF0, 0x7D, 0x4E, 0x32, SYSEX_V16_REP, V16_SUB_FX_OUT_VOL, 0x7F];
        rep_vol.extend([FX_OUT_VOL_UNITY; FX_NUM_BLOCKS]);
        rep_vol.push(0xF7);
        let Some(TonexEvent::V16FxOutVol { target: None, fx_out_vol }) = parse_incoming(&rep_vol) else {
            panic!("expected V16FxOutVol");
        };
        assert_eq!(fx_out_vol, [FX_OUT_VOL_UNITY; FX_NUM_BLOCKS]);

        // FX ext params (0x03)
        let rep_ext = [0xF0, 0x7D, 0x4E, 0x32, SYSEX_V16_REP, V16_SUB_FX_EXT_P, 5, 6, 10, 20, 30, 40, 0xF7];
        assert_eq!(parse_incoming(&rep_ext), Some(TonexEvent::V16FxExtP { target: Some(5), blk: 6, params: [10, 20, 30, 40] }));

        // Looper pos (0x04)
        let rep_lp = [0xF0, 0x7D, 0x4E, 0x32, SYSEX_V16_REP, V16_SUB_LOOPER_POS, 0x7F, 1, 0, 0xF7];
        assert_eq!(parse_incoming(&rep_lp), Some(TonexEvent::V16LooperPos { target: Some(127), pos: 1 }));

        // FS mode cfg (0x05) & hold cfg (0x06)
        let mode_cfg = TonexFsModeCfg { mask: 0x1B, order: [2, 0, 1, 3, 4] };
        let mode_tx = TonexMidi::v16_set_fs_mode_cfg_msg(&mode_cfg);
        assert_eq!(mode_tx, vec![0xF0, 0x7D, 0x4E, 0x32, SYSEX_V16_CMD, V16_SUB_FS_MODE_CFG, 1, 0x1B, 2, 0, 1, 3, 4, 0xF7]);
        let mode_rx = [0xF0, 0x7D, 0x4E, 0x32, SYSEX_V16_REP, V16_SUB_FS_MODE_CFG, 0x1B, 2, 0, 1, 3, 4, 0xF7];
        assert_eq!(parse_incoming(&mode_rx), Some(TonexEvent::V16FsModeCfg(mode_cfg)));

        let hold_cfg = TonexFsHoldCfg { action: FS_HOLD_TOGGLE_BLOCK, arg0: FX_DELAY as u8 };
        let hold_tx = TonexMidi::v16_set_fs_hold_cfg_msg(&hold_cfg);
        assert_eq!(hold_tx, vec![0xF0, 0x7D, 0x4E, 0x32, SYSEX_V16_CMD, V16_SUB_FS_HOLD_CFG, 1, FS_HOLD_TOGGLE_BLOCK, FX_DELAY as u8, 0xF7]);
        let hold_rx = [0xF0, 0x7D, 0x4E, 0x32, SYSEX_V16_REP, V16_SUB_FS_HOLD_CFG, FS_HOLD_TOGGLE_BLOCK, FX_DELAY as u8, 0xF7];
        assert_eq!(parse_incoming(&hold_rx), Some(TonexEvent::V16FsHoldCfg(hold_cfg)));

        // FS opts cfg (0x09)
        assert_eq!(
            TonexMidi::v16_get_fs_opts_cfg_msg(),
            vec![0xF0, 0x7D, 0x4E, 0x32, SYSEX_V16_CMD, V16_SUB_FS_OPTS, 0, 0xF7]
        );
        let opts_cfg = TonexFsOptsCfg {
            trigger_mode: FS_TRIG_PRESS_CHORD,
            active_action: FS_ACTIVE_RELOAD,
            ext_cycle_bank: FS_CYCLE_CURRENT_BANK,
            ext_ctrl_mode: EXT_JACK_SW1_NO,
        };
        assert_eq!(
            TonexMidi::v16_set_fs_opts_cfg_msg(&opts_cfg),
            vec![0xF0, 0x7D, 0x4E, 0x32, SYSEX_V16_CMD, V16_SUB_FS_OPTS, 1, 1, 2, 1, 1, 0xF7]
        );
        let opts_rx = [0xF0, 0x7D, 0x4E, 0x32, SYSEX_V16_REP, V16_SUB_FS_OPTS, 1, 2, 1, 1, 0xF7];
        assert_eq!(parse_incoming(&opts_rx), Some(TonexEvent::V16FsOptsCfg(opts_cfg)));
        assert_eq!(opts_cfg.bank_cycle_limit(), Some(15));
        assert_eq!(opts_cfg.ext_switch_count(), 1);
        let opts_range = TonexFsOptsCfg {
            trigger_mode: FS_TRIG_PRESS_INSTANT,
            active_action: FS_ACTIVE_BYPASS,
            ext_cycle_bank: 4,
            ext_ctrl_mode: EXT_JACK_EXP_PEDAL,
        };
        assert_eq!(
            TonexMidi::v16_set_fs_opts_cfg_msg(&opts_range),
            vec![0xF0, 0x7D, 0x4E, 0x32, SYSEX_V16_CMD, V16_SUB_FS_OPTS, 1, 2, 0, 4, 0, 0xF7]
        );
        // Legacy 3-byte reply without ext_ctrl_mode defaults cleanly to Expression Pedal (0).
        let opts_range_rx = [0xF0, 0x7D, 0x4E, 0x32, SYSEX_V16_REP, V16_SUB_FS_OPTS, 2, 0, 4, 0xF7];
        assert_eq!(parse_incoming(&opts_range_rx), Some(TonexEvent::V16FsOptsCfg(opts_range)));
        assert_eq!(opts_range.bank_cycle_limit(), Some(4));
        assert_eq!(opts_range.ext_switch_count(), 0);
        let opts_15_rx = [0xF0, 0x7D, 0x4E, 0x32, SYSEX_V16_REP, V16_SUB_FS_OPTS, 0, 0, 15, 0xF7];
        assert_eq!(
            parse_incoming(&opts_15_rx),
            Some(TonexEvent::V16FsOptsCfg(TonexFsOptsCfg {
                ext_cycle_bank: FS_CYCLE_CURRENT_BANK,
                ..TonexFsOptsCfg::default()
            }))
        );
        let opts_bad = [0xF0, 0x7D, 0x4E, 0x32, SYSEX_V16_REP, V16_SUB_FS_OPTS, 9, 9, 99, 0xF7];
        assert_eq!(parse_incoming(&opts_bad), Some(TonexEvent::V16FsOptsCfg(TonexFsOptsCfg::default())));
        assert_eq!(TonexFsOptsCfg::default().bank_cycle_limit(), None);

        // Runtime DSP audio mode (0x0A)
        assert_eq!(
            TonexMidi::v16_get_audio_mode_msg(),
            vec![0xF0, 0x7D, 0x4E, 0x32, SYSEX_V16_CMD, V16_SUB_AUDIO_MODE, 0, 0xF7]
        );
        assert_eq!(
            TonexMidi::v16_set_audio_mode_msg(DspAudioMode::HighHeadroom, true),
            vec![0xF0, 0x7D, 0x4E, 0x32, SYSEX_V16_CMD, V16_SUB_AUDIO_MODE, 1, 1, 1, 0xF7]
        );
        assert_eq!(
            TonexMidi::v16_set_audio_mode_msg(DspAudioMode::LowLatency, false),
            vec![0xF0, 0x7D, 0x4E, 0x32, SYSEX_V16_CMD, V16_SUB_AUDIO_MODE, 1, 0, 0, 0xF7]
        );
        let am_low_rx = [0xF0, 0x7D, 0x4E, 0x32, SYSEX_V16_REP, V16_SUB_AUDIO_MODE, 0, 12, 4, 48, 0, 0x03, 0x7F, 0xF7];
        assert_eq!(
            parse_incoming(&am_low_rx),
            Some(TonexEvent::V16AudioMode(DspAudioModeReport {
                mode: DspAudioMode::LowLatency,
                block_size: 12,
                codec_osr: 4,
                tx_target_frames: 48,
                supported_mask: 0x03,
                saved: None,
            }))
        );
        // 144 = 16 | (1 << 7) tests 14-bit tx_target_frames unpacking
        let am_hi_rx = [0xF0, 0x7D, 0x4E, 0x32, SYSEX_V16_REP, V16_SUB_AUDIO_MODE, 1, 48, 1, 16, 1, 0x03, 0, 0xF7];
        let Some(TonexEvent::V16AudioMode(am_hi)) = parse_incoming(&am_hi_rx) else {
            panic!("expected V16AudioMode HighHeadroom");
        };
        assert_eq!(am_hi.mode, DspAudioMode::HighHeadroom);
        assert_eq!((am_hi.block_size, am_hi.codec_osr, am_hi.tx_target_frames, am_hi.saved), (48, 1, 144, Some(0)));
        assert!(am_hi.can_switch());
        assert!(am_hi.supports(DspAudioMode::LowLatency) && am_hi.supports(DspAudioMode::HighHeadroom));
        // Invalid mode byte, zero block/OSR, and truncated payload are rejected
        let am_bad_mode = [0xF0, 0x7D, 0x4E, 0x32, SYSEX_V16_REP, V16_SUB_AUDIO_MODE, 2, 12, 4, 48, 0, 0x03, 0x7F, 0xF7];
        assert_eq!(parse_incoming(&am_bad_mode), None);
        let am_zero_blk = [0xF0, 0x7D, 0x4E, 0x32, SYSEX_V16_REP, V16_SUB_AUDIO_MODE, 0, 0, 4, 48, 0, 0x03, 0x7F, 0xF7];
        assert_eq!(parse_incoming(&am_zero_blk), None);
        let am_zero_osr = [0xF0, 0x7D, 0x4E, 0x32, SYSEX_V16_REP, V16_SUB_AUDIO_MODE, 0, 12, 0, 48, 0, 0x03, 0x7F, 0xF7];
        assert_eq!(parse_incoming(&am_zero_osr), None);
        let am_short = [0xF0, 0x7D, 0x4E, 0x32, SYSEX_V16_REP, V16_SUB_AUDIO_MODE, 0, 12, 4, 48, 0, 0x03, 0xF7];
        assert_eq!(parse_incoming(&am_short), None);

        // EXT CONTROL (0x0B, #183) TX/RX roundtrip (live, slot 5, 127, 149, built-in, invalid)
        let ec_fx = Some(TonexKnobTarget { block: FX_DELAY as u8, pidx: 2 });
        let ec_ext = Some(TonexKnobTarget { block: KNOB_BLK_EXT, pidx: KNOB_EXT_VOLUME });
        assert_eq!(
            TonexMidi::v16_get_ext_ctrl_msg(None),
            vec![0xF0, 0x7D, 0x4E, 0x32, SYSEX_V16_CMD, V16_SUB_EXT_CTRL, 0, 0x7F, 0xF7]
        );
        assert_eq!(
            TonexMidi::v16_set_ext_ctrl_msg(Some(5), ec_fx),
            vec![0xF0, 0x7D, 0x4E, 0x32, SYSEX_V16_CMD, V16_SUB_EXT_CTRL, 1, 5, FX_DELAY as u8, 2, 0xF7]
        );
        assert_eq!(
            TonexMidi::v16_set_ext_ctrl_msg(Some(149), None),
            vec![0xF0, 0x7D, 0x4E, 0x32, 0x6A, 21, 1, SYSEX_V16_CMD, V16_SUB_EXT_CTRL, 1, 21, 0x7F, 0, 0xF7]
        );
        assert_eq!(
            TonexMidi::v16_set_ext_ctrl_msg(Some(127), ec_ext),
            vec![0xF0, 0x7D, 0x4E, 0x32, 0x6A, 127, 0, SYSEX_V16_CMD, V16_SUB_EXT_CTRL, 1, 127, KNOB_BLK_EXT, KNOB_EXT_VOLUME, 0xF7]
        );
        assert_eq!(
            parse_incoming(&[0xF0, 0x7D, 0x4E, 0x32, SYSEX_V16_REP, V16_SUB_EXT_CTRL, 0x7F, FX_DELAY as u8, 2, 0xF7]),
            Some(TonexEvent::V16ExtCtrl { target: None, ext_ctrl: ec_fx })
        );
        assert_eq!(
            parse_incoming(&[0xF0, 0x7D, 0x4E, 0x32, SYSEX_V16_REP, V16_SUB_EXT_CTRL, 21, KNOB_BLK_EXT, KNOB_EXT_VOLUME, 1, 0xF7]),
            Some(TonexEvent::V16ExtCtrl { target: Some(149), ext_ctrl: ec_ext })
        );
        assert_eq!(
            parse_incoming(&[0xF0, 0x7D, 0x4E, 0x32, SYSEX_V16_REP, V16_SUB_EXT_CTRL, 3, 0x7F, 0, 0xF7]),
            Some(TonexEvent::V16ExtCtrl { target: Some(3), ext_ctrl: None })
        );
        assert_eq!(
            parse_incoming(&[0xF0, 0x7D, 0x4E, 0x32, SYSEX_V16_REP, V16_SUB_EXT_CTRL, 3, 99, 9, 0xF7]),
            Some(TonexEvent::V16ExtCtrl { target: Some(3), ext_ctrl: None })
        );
        // TonexKnobMap JSON roundtrip + legacy JSON without ext_ctrl
        let mut km = TonexKnobMap::default();
        km.assign_ext_ctrl(TonexKnobTarget { block: FX_DELAY as u8, pidx: 2 });
        let json = serde_json::to_string(&km).unwrap();
        assert_eq!(serde_json::from_str::<TonexKnobMap>(&json).unwrap(), km);
        let legacy: TonexKnobMap = serde_json::from_str(r#"{"layers":[[null,null,null,null],[null,null,null,null]]}"#).unwrap();
        assert_eq!(legacy.ext_ctrl, None);

        // TONEX Pedal Stomp Mode FS A/B/C + Ext FS 1/2 (0x6B 0x0D)
        let pfs = TonexPedalFsCfg {
            switches: [
                TonexPedalFsSlot::toggle_block(FX_NAM2 as u8),
                TonexPedalFsSlot::simple(PEDAL_FS_TAP_TEMPO),
                TonexPedalFsSlot::simple(PEDAL_FS_FREEZE),
            ],
            ext_switches: [
                TonexPedalFsSlot::select_scene(3),
                TonexPedalFsSlot::simple(PEDAL_FS_NONE),
            ],
        };
        assert_eq!(
            TonexMidi::v16_get_pedal_fs_msg(None),
            vec![0xF0, 0x7D, 0x4E, 0x32, SYSEX_V16_CMD, V16_SUB_PEDAL_FS, 0, 0x7F, 0xF7]
        );
        assert_eq!(
            TonexMidi::v16_set_pedal_fs_msg(Some(4), &pfs),
            vec![0xF0, 0x7D, 0x4E, 0x32, SYSEX_V16_CMD, V16_SUB_PEDAL_FS, 1, 4, 1, FX_NAM2 as u8, 5, 0, 6, 0, 13, 3, 0, 0, 0xF7]
        );
        assert_eq!(
            TonexMidi::v16_set_pedal_fs_msg(Some(149), &pfs),
            vec![0xF0, 0x7D, 0x4E, 0x32, 0x6A, 21, 1, SYSEX_V16_CMD, V16_SUB_PEDAL_FS, 1, 21, 1, FX_NAM2 as u8, 5, 0, 6, 0, 13, 3, 0, 0, 0xF7]
        );
        // Atomic bulk SET_ALL_EXT_FS (0x6B 0x0D 0x02) exact 12-byte wire format & 0x53 0x0D 0x02 reply
        let bulk_ext_msg = set_all_ext_fs_msg(&[(PEDAL_FS_TOGGLE_STOMP_MODE, 0), (PEDAL_FS_SCENE | 0x80, 3 | 0x80)]);
        assert_eq!(
            bulk_ext_msg,
            vec![0xF0, 0x7D, 0x4E, 0x32, 0x6B, 0x0D, 0x02, PEDAL_FS_TOGGLE_STOMP_MODE, 0, PEDAL_FS_SCENE, 3, 0xF7]
        );
        assert_eq!(bulk_ext_msg.len(), 12);
        assert_eq!(
            parse_incoming(&[0xF0, 0x7D, 0x4E, 0x32, 0x53, 0x0D, 0x02, PEDAL_FS_TOGGLE_STOMP_MODE, 0, PEDAL_FS_SCENE, 3, 0xF7]),
            None
        );
        // v1.4.41+ 10-byte replies (live + extended slot 149)
        assert_eq!(
            parse_incoming(&[0xF0, 0x7D, 0x4E, 0x32, SYSEX_V16_REP, V16_SUB_PEDAL_FS, 0x7F, 1, FX_NAM2 as u8, 5, 0, 6, 0, 13, 3, 0, 0, 0xF7]),
            Some(TonexEvent::V16PedalFs { target: None, cfg: pfs })
        );
        assert_eq!(
            parse_incoming(&[0xF0, 0x7D, 0x4E, 0x32, SYSEX_V16_REP, V16_SUB_PEDAL_FS, 21, 1, FX_NAM2 as u8, 5, 0, 6, 0, 13, 3, 0, 0, 1, 0xF7]),
            Some(TonexEvent::V16PedalFs { target: Some(149), cfg: pfs })
        );
        // Legacy v1.4.39-1.4.40 6-byte replies still parse cleanly with ext_switches = NONE
        let pfs_legacy = TonexPedalFsCfg {
            switches: pfs.switches,
            ext_switches: [TonexPedalFsSlot::simple(PEDAL_FS_NONE); EXT_FS_COUNT],
        };
        assert_eq!(
            parse_incoming(&[0xF0, 0x7D, 0x4E, 0x32, SYSEX_V16_REP, V16_SUB_PEDAL_FS, 0x7F, 1, FX_NAM2 as u8, 5, 0, 6, 0, 0xF7]),
            Some(TonexEvent::V16PedalFs { target: None, cfg: pfs_legacy })
        );
        assert_eq!(
            parse_incoming(&[0xF0, 0x7D, 0x4E, 0x32, SYSEX_V16_REP, V16_SUB_PEDAL_FS, 21, 1, FX_NAM2 as u8, 5, 0, 6, 0, 1, 0xF7]),
            Some(TonexEvent::V16PedalFs { target: Some(149), cfg: pfs_legacy })
        );
        // OOB action/block gets sanitized to NONE
        assert_eq!(
            parse_incoming(&[0xF0, 0x7D, 0x4E, 0x32, SYSEX_V16_REP, V16_SUB_PEDAL_FS, 2, 1, 99, 99, 5, PEDAL_FS_SAVE, 7, 0xF7]),
            Some(TonexEvent::V16PedalFs {
                target: Some(2),
                cfg: TonexPedalFsCfg {
                    switches: [
                        TonexPedalFsSlot::simple(PEDAL_FS_NONE),
                        TonexPedalFsSlot::simple(PEDAL_FS_NONE),
                        TonexPedalFsSlot::simple(PEDAL_FS_SAVE),
                    ],
                    ext_switches: [TonexPedalFsSlot::simple(PEDAL_FS_NONE); EXT_FS_COUNT],
                },
            })
        );
        let legacy_extras: TonexV16PresetExtras = serde_json::from_str(r#"{"flags":3}"#).unwrap();
        assert_eq!(legacy_extras.pedal_fs, TonexPedalFsCfg::default());

        // Bulk extras (0x07) for stored slot 149
        let mut bulk_rx = vec![0xF0, 0x7D, 0x4E, 0x32, SYSEX_V16_REP, V16_SUB_BULK_EXTRAS, 21, 0x03, 0x00, 1];
        bulk_rx.extend([80u8; FX_NUM_BLOCKS]);
        let mut ext_p = [[0u8; 4]; FX_NUM_BLOCKS];
        ext_p[FX_MOD][0] = 64;
        for row in &ext_p {
            bulk_rx.extend_from_slice(row);
        }
        bulk_rx.push(1); // slot_hi7
        bulk_rx.push(0xF7);
        let Some(TonexEvent::V16BulkExtras { target, extras }) = parse_incoming(&bulk_rx) else {
            panic!("expected V16BulkExtras");
        };
        assert_eq!(target, Some(149));
        assert_eq!(extras.flags, PRESET_V2_FLAGS_NEW_DEFAULT);
        assert_eq!(extras.looper_pos, LOOPER_POS_PRE);
        assert_eq!(extras.fx_out_vol, [80u8; FX_NUM_BLOCKS]);
        assert_eq!(extras.fx_ext_p[FX_MOD][0], 64);
        assert_eq!(extras.env_trig, TonexEnvTrigCfg::default());

        // Env trigger (0x08) TX/RX roundtrip (live + stored slot 149)
        let et_cfg = TonexEnvTrigCfg::with_musical_defaults(FX_DRIVE as u8);
        let et_tx_live = TonexMidi::v16_set_env_trig_msg(None, &et_cfg);
        assert_eq!(&et_tx_live[..8], &[0xF0, 0x7D, 0x4E, 0x32, SYSEX_V16_CMD, V16_SUB_ENV_TRIG, 1, 0x7F]);
        assert_eq!(&et_tx_live[8..8 + ENV_TRIG_WIRE_LEN], &et_cfg.to_wire());
        assert_eq!(et_tx_live.last(), Some(&0xF7));
        let mut et_rx_live = vec![0xF0, 0x7D, 0x4E, 0x32, SYSEX_V16_REP, V16_SUB_ENV_TRIG, 0x7F];
        et_rx_live.extend_from_slice(&et_cfg.to_wire());
        et_rx_live.push(0xF7);
        assert_eq!(parse_incoming(&et_rx_live), Some(TonexEvent::V16EnvTrig { target: None, cfg: et_cfg }));

        let et_tx_149 = TonexMidi::v16_set_env_trig_msg(Some(149), &et_cfg);
        assert_eq!(&et_tx_149[..10], &[0xF0, 0x7D, 0x4E, 0x32, 0x6A, 21, 1, SYSEX_V16_CMD, V16_SUB_ENV_TRIG, 1]);
        let mut et_rx_149 = vec![0xF0, 0x7D, 0x4E, 0x32, SYSEX_V16_REP, V16_SUB_ENV_TRIG, 21];
        et_rx_149.extend_from_slice(&et_cfg.to_wire());
        et_rx_149.push(1);
        et_rx_149.push(0xF7);
        assert_eq!(parse_incoming(&et_rx_149), Some(TonexEvent::V16EnvTrig { target: Some(149), cfg: et_cfg }));

        // Bulk extras (0x07) v1.4.4+ (92 bytes live, 93 bytes stored slot 149)
        let mut bulk_v144_live = vec![0xF0, 0x7D, 0x4E, 0x32, SYSEX_V16_REP, V16_SUB_BULK_EXTRAS, 0x7F, 0x03, 0x00, 1];
        bulk_v144_live.extend([80u8; FX_NUM_BLOCKS]);
        for row in &ext_p {
            bulk_v144_live.extend_from_slice(row);
        }
        bulk_v144_live.extend_from_slice(&et_cfg.to_wire());
        bulk_v144_live.push(0xF7);
        assert_eq!(bulk_v144_live.len(), 92);
        let Some(TonexEvent::V16BulkExtras { target, extras }) = parse_incoming(&bulk_v144_live) else {
            panic!("expected v1.4.4 live V16BulkExtras");
        };
        assert_eq!(target, None);
        assert_eq!(extras.env_trig, et_cfg);

        let mut bulk_v144_149 = bulk_v144_live[..bulk_v144_live.len() - 1].to_vec();
        bulk_v144_149[6] = 21;
        bulk_v144_149.push(1); // slot_hi7
        bulk_v144_149.push(0xF7);
        assert_eq!(bulk_v144_149.len(), 93);
        let Some(TonexEvent::V16BulkExtras { target, extras }) = parse_incoming(&bulk_v144_149) else {
            panic!("expected v1.4.4 slot-149 V16BulkExtras");
        };
        assert_eq!(target, Some(149));
        assert_eq!(extras.env_trig, et_cfg);

        // Meters 0x42 trailing env_trig_cc byte (100 vs 101 bytes)
        let mut meters_100 = vec![0u8; 100];
        meters_100[0] = 0xF0;
        meters_100[1] = 0x7D;
        meters_100[2] = 0x4E;
        meters_100[3] = 0x32;
        meters_100[4] = 0x42;
        meters_100[99] = 0xF7;
        assert!(matches!(parse_incoming(&meters_100), Some(TonexEvent::Meters { env_trig_cc: 0, .. })));

        let mut meters_101 = vec![0u8; 101];
        meters_101[0] = 0xF0;
        meters_101[1] = 0x7D;
        meters_101[2] = 0x4E;
        meters_101[3] = 0x32;
        meters_101[4] = 0x42;
        meters_101[99] = 73;
        meters_101[100] = 0xF7;
        assert!(matches!(
            parse_incoming(&meters_101),
            Some(TonexEvent::Meters { env_trig_cc: 73, comp_wide: None, .. })
        ));

        // Meters 0x42 FW v1.4.29+ 121-byte frame appends 20 wide-range comp bytes while keeping env_trig_cc at len-2.
        let mut meters_121 = vec![0u8; 121];
        meters_121[0] = 0xF0;
        meters_121[1] = 0x7D;
        meters_121[2] = 0x4E;
        meters_121[3] = 0x32;
        meters_121[4] = 0x42;
        meters_121[99] = 12; // slot 0 in wide
        meters_121[109] = 34; // slot 0 out wide
        meters_121[108] = 7; // slot 9 in wide
        meters_121[118] = 99; // slot 9 out wide
        meters_121[119] = 55; // env_trig_cc stays at len - 2
        meters_121[120] = 0xF7;
        let Some(TonexEvent::Meters { env_trig_cc: 55, comp_wide: Some(cw), .. }) =
            parse_incoming(&meters_121)
        else {
            panic!("expected 121-byte Meters with comp_wide");
        };
        assert_eq!(cw[0], [12, 34]);
        assert_eq!(cw[9], [7, 99]);

        // sanitize() matches fw/env_trig.c exactly (invalid target_kind/blk wrap to 0, param & 3)
        let mut bad = TonexEnvTrigCfg {
            flags: 0xFF,
            target_kind: 9,
            target_blk: 99,
            target_param: 0x06,
            thresh_cc: 0x85,
            sens_cc: 0x80,
            attack_cc: 0xFF,
            release_cc: 0x90,
            min_cc: 0x81,
            max_cc: 0xFE,
            rsv: 42,
        };
        bad.sanitize();
        assert_eq!(bad.flags, 0x0F);
        assert_eq!(bad.target_kind, 0);
        assert_eq!(bad.target_blk, 0);
        assert_eq!(bad.target_param, 2);
        assert_eq!(bad.rsv, 0);
        assert_eq!(bad.thresh_cc, 5);
        assert_eq!(bad.max_cc, 0x7E);

        // is_uninitialized() only matches complete Self::default()
        assert!(TonexEnvTrigCfg::default().is_uninitialized());
        let configured_zero = TonexEnvTrigCfg {
            target_kind: ENV_TGT_BLOCK_PARAM,
            target_blk: FX_DRIVE as u8,
            ..Default::default()
        };
        assert!(!configured_zero.is_uninitialized());
    }

    #[test]
    fn fx_out_vol_piecewise_curve_and_unity() {
        assert_eq!(FX_OUT_VOL_UNITY, 0);
        assert_eq!(fx_out_vol_to_db(0), 0.0);
        assert_eq!(fx_out_vol_to_db(64), 0.0);
        assert!((fx_out_vol_to_db(1) - (-18.0)).abs() < 1e-4);
        assert!((fx_out_vol_to_db(127) - 12.0).abs() < 1e-4);
        assert!(fx_out_vol_to_db(76).abs() > 1.0, "76 must not be 0 dB");

        assert_eq!(fx_out_vol_from_db(0.0), 0);
        assert_eq!(fx_out_vol_from_db(-18.0), 1);
        assert_eq!(fx_out_vol_from_db(12.0), 127);
        assert_eq!(fx_out_vol_from_db(fx_out_vol_to_db(1)), 1);
        assert_eq!(fx_out_vol_from_db(fx_out_vol_to_db(76)), 76);
        assert_eq!(fx_out_vol_from_db(fx_out_vol_to_db(127)), 127);

        let mut ext = TonexV16PresetExtras::default();
        assert!(ext.is_default());
        ext.fx_out_vol[0] = 64;
        assert!(ext.is_default(), "0 and 64 are both unity defaults");
        ext.fx_out_vol[0] = 76;
        assert!(!ext.is_default());
    }

    struct MockOutput {
        sent: Arc<Mutex<Vec<Vec<u8>>>>,
    }

    impl openrig_midi::OutputPort for MockOutput {
        fn send(&mut self, bytes: &[u8]) -> bool {
            self.sent.lock().unwrap().push(bytes.to_vec());
            true
        }
    }

    struct MockBackend {
        key: String,
        name: String,
        sent: Arc<Mutex<Vec<Vec<u8>>>>,
        sysex_enabled: bool,
    }

    impl MockBackend {
        fn new(key: &str, name: &str) -> (Self, Arc<Mutex<Vec<Vec<u8>>>>) {
            let sent = Arc::new(Mutex::new(Vec::new()));
            let backend = Self {
                key: key.to_string(),
                name: name.to_string(),
                sent: Arc::clone(&sent),
                sysex_enabled: false,
            };
            (backend, sent)
        }
    }

    impl openrig_midi::Backend for MockBackend {
        fn inputs(&mut self) -> Vec<(String, String)> {
            vec![(self.key.clone(), self.name.clone())]
        }

        fn outputs(&mut self) -> Vec<(String, String)> {
            vec![(self.key.clone(), self.name.clone())]
        }

        fn open_input(
            &mut self,
            key: &str,
            _sink: openrig_midi::InputSink,
        ) -> Result<openrig_midi::InputConnection, String> {
            if key != self.key {
                return Err(format!("unknown input key {key}"));
            }
            Ok(Box::new(()))
        }

        fn open_output(&mut self, key: &str) -> Result<Box<dyn openrig_midi::OutputPort>, String> {
            if key != self.key {
                return Err(format!("unknown output key {key}"));
            }
            Ok(Box::new(MockOutput { sent: Arc::clone(&self.sent) }))
        }

        fn receive_sysex(&mut self, on: bool) {
            self.sysex_enabled = on;
        }
    }

    #[test]
    fn ble_ports_via_key_reports_flag_sends_opening_and_preserves_sysex_order() {
        let (mut backend, sent) = MockBackend::new("ble:widi-uhost-1", "WIDI UHost");
        let waker: Waker = Arc::new(|| {});
        let mut dev = TonexMidi::ports_via_key(
            &mut backend,
            "ble:widi-uhost-1",
            "ble:widi-uhost-1",
            "WIDI UHost".to_string(),
            waker,
            "OpenRig Test",
            true,
        )
        .expect("open ble mock")
        .open();

        assert!(backend.sysex_enabled, "backend must enable sysex");
        assert!(dev.is_ble_transport());
        assert_eq!(dev.port_name(), "WIDI UHost");

        let mut large_a = vec![0xF0, 0x7D, 0x4E, 0x32, 0x55, 0x01];
        large_a.resize(40, 0x11);
        large_a.push(0xF7);
        let mut large_b = vec![0xF0, 0x7D, 0x4E, 0x32, 0x55, 0x02];
        large_b.resize(48, 0x22);
        large_b.push(0xF7);
        dev.output.send(&large_a).unwrap();
        dev.output.send(&large_b).unwrap();

        let deadline = Instant::now() + Duration::from_secs(2);
        while Instant::now() < deadline && sent.lock().unwrap().len() < 6 {
            std::thread::sleep(Duration::from_millis(5));
        }

        let frames = sent.lock().unwrap().clone();
        let opening = proto::editor_opening("OpenRig Test");
        assert!(frames.len() >= 2, "expected opening HELLO and PING");
        assert_eq!(frames[0], opening[0], "first frame must be HELLO");
        assert_eq!(frames[1], opening[1], "second frame must be PING");
        let pos_a = frames.iter().position(|f| f == &large_a).expect("large_a sent");
        let pos_b = frames.iter().position(|f| f == &large_b).expect("large_b sent");
        assert!(pos_a < pos_b, "large SysEx frames must arrive in order");
    }

    #[test]
    fn ble_ports_via_key_usb_flag_is_false() {
        let (mut backend, _sent) = MockBackend::new("usb:tonex-1", "ToneX One");
        let waker: Waker = Arc::new(|| {});
        let dev = TonexMidi::ports_via_key(
            &mut backend,
            "usb:tonex-1",
            "usb:tonex-1",
            "ToneX One".to_string(),
            waker,
            "OpenRig Test",
            false,
        )
        .expect("open usb mock")
        .open();

        assert!(backend.sysex_enabled);
        assert!(!dev.is_ble_transport());
        assert_eq!(dev.port_name(), "ToneX One");
    }

    #[test]
    fn gate_thresh_db_matches_firmware_curve() {
        assert!((gate_thresh_db(0) - (-96.0)).abs() < 1e-4);
        assert!((gate_thresh_db(32) - (-65.0)).abs() < 1e-4);
        assert!((gate_thresh_db(64) - (-49.842106)).abs() < 1e-3);
        assert!((gate_thresh_db(127) - (-20.0)).abs() < 1e-4);
    }

    #[test]
    fn ac200_sysex_parse_and_phase_invert_helpers() {
        // SYSEX_V16_REP 0x0C op 0: GET reply (valid slot 3, named "Taylor 814ce")
        let mut msg = vec![0xF0, 0x7D, 0x4E, 0x32, SYSEX_V16_REP, V16_SUB_AC200_IR, 0x00, 3, 1];
        msg.extend_from_slice(b"Taylor 814ce");
        msg.push(0xF7);
        assert_eq!(
            parse_incoming(&msg),
            Some(TonexEvent::V16Ac200Slot { ac_slot: 3, present: true, name: "Taylor 814ce".into() })
        );

        // SYSEX_V16_REP 0x0C op 3 (COMMIT) and op 4 (CLEAR) ACKs
        let commit_ack = [0xF0, 0x7D, 0x4E, 0x32, SYSEX_V16_REP, V16_SUB_AC200_IR, 0x03, 2, 0, 1, 0xF7];
        assert_eq!(
            parse_incoming(&commit_ack),
            Some(TonexEvent::V16Ac200Ack { op: 3, ac_slot: 2, ok: true, saved: Some(true) })
        );
        let clear_ack = [0xF0, 0x7D, 0x4E, 0x32, SYSEX_V16_REP, V16_SUB_AC200_IR, 0x04, 5, 0, 1, 0xF7];
        assert_eq!(
            parse_incoming(&clear_ack),
            Some(TonexEvent::V16Ac200Ack { op: 4, ac_slot: 5, ok: true, saved: Some(true) })
        );

        // SYSEX_V16_REP 0x0C op 5 (ASSIGN) ACK (with extended slot > 127)
        let assign_ack = [0xF0, 0x7D, 0x4E, 0x32, SYSEX_V16_REP, V16_SUB_AC200_IR, 0x05, 10, 4, 0, 1, 0xF7];
        assert_eq!(
            parse_incoming(&assign_ack),
            Some(TonexEvent::V16Ac200AssignAck { slot: 138, ac_slot: Some(4), ok: true })
        );

        // 0x1E SlotAssetInfo with ac200 flag (0x05 | (slot << 3))
        let mut info = vec![0xF0, 0x7D, 0x4E, 0x32, 0x1E, 7];
        for kind in 0..4u8 {
            if kind == 2 {
                info.push(0x05 | (4 << 3)); // present | ac200 | slot 4
                info.extend_from_slice(&[0, 0, 0, 0, 0, 0, 0, 4]);
                info.extend_from_slice(b"D-28");
            } else {
                info.extend_from_slice(&[0, 0, 0, 0, 0, 0, 0, 0, 0]);
            }
        }
        info.push(0xF7);
        match parse_incoming(&info) {
            Some(TonexEvent::SlotAssetInfo { slot, assets }) => {
                assert_eq!(slot, 7);
                assert!(assets[2].present);
                assert!(!assets[2].long_ir);
                assert_eq!(assets[2].ac200_slot, Some(4));
                assert_eq!(assets[2].len, 0);
                assert_eq!(assets[2].name, "D-28");
            }
            other => panic!("unexpected parse result: {other:?}"),
        }

        // 200 ms WAV extraction keeps all 9,600 samples (with tail fade-out on the last 64)
        let mut pcm = vec![0i16; CAB_IR_AC200_SAMPLES];
        pcm[0] = 32767;
        pcm[5000] = -16384;
        pcm[9400] = 8192;
        pcm[9599] = 8192;
        let wav = encode_ir_wav_f32(&pcm, 1.0 / 32768.0);
        let dir = std::env::temp_dir().join("openrig_ac200_test");
        let _ = std::fs::create_dir_all(&dir);
        let path = dir.join("martin_200ms.wav");
        std::fs::write(&path, &wav).unwrap();
        let (name, samples, scale) = extract_wav_ir_200ms(&path).expect("extract 200 ms IR");
        let _ = std::fs::remove_file(&path);
        assert_eq!(name, "martin_200ms");
        assert!(scale > 0.0 && scale.is_finite());
        assert_eq!(samples.len(), CAB_IR_AC200_SAMPLES);
        assert!(samples[0] > 30000);
        assert!(samples[5000] < -14000);
        assert!(samples[9400] > 7000);
        assert!(samples[9599].abs() < 1000);

        // Leading silence (30 ms = 1440 samples) must be trimmed BEFORE capping at 9,600 samples
        let mut padded = vec![0i16; 1440 + CAB_IR_AC200_SAMPLES];
        padded[1440] = 32767;
        padded[1440 + 9300] = 16384;
        let wav_pad = encode_ir_wav_f32(&padded, 1.0 / 32768.0);
        let path_pad = dir.join("martin_padded_200ms.wav");
        std::fs::write(&path_pad, &wav_pad).unwrap();
        let (_, samples_pad, _) = extract_wav_ir_200ms(&path_pad).expect("extract padded 200 ms IR");
        let _ = std::fs::remove_file(&path_pad);
        assert_eq!(samples_pad.len(), CAB_IR_AC200_SAMPLES);
        let peak_pos = samples_pad.iter().position(|&x| x > 28000).expect("onset near start");
        assert!(peak_pos <= 8, "onset should be trimmed to <= 8 samples, got {peak_pos}");
        let tail_peak = samples_pad[peak_pos + 9290..peak_pos + 9310]
            .iter()
            .copied()
            .max()
            .unwrap_or(0);
        assert!(tail_peak > 12000, "200 ms tail after leading silence must survive (got {tail_peak})");

        // Phase invert flag + PedalFw gating
        let mut extras = TonexV16PresetExtras::default();
        assert!(!extras.out_phase_inv());
        extras.set_out_phase_inv(true);
        assert!(extras.out_phase_inv());
        assert_eq!(extras.flags & PRESET_V2_FLAG_PHASE_INV, PRESET_V2_FLAG_PHASE_INV);
        assert!(PedalFw(Some((1, 4, 37))).out_phase());
        assert!(PedalFw(Some((1, 4, 37))).ac200_ir());
        assert!(!PedalFw(Some((1, 4, 36))).out_phase());
        assert!(!PedalFw(Some((1, 4, 36))).ac200_ir());
        assert!(PedalFw(Some((1, 4, 43))).out_bal_mono());
        assert!(!PedalFw(Some((1, 4, 42))).out_bal_mono());
    }

    #[test]
    fn midi_map_v2_scoped_wire_roundtrip_and_bank_actions() {
        use crate::map::{Control, Light, Mapping, Press, Target};
        let legacy = PedalFw(Some((1, 4, 43)));
        let v2 = PedalFw(Some((1, 4, 44)));
        assert!(!legacy.midi_map_v2());
        assert!(v2.midi_map_v2());
        assert!(PedalFw::CURRENT.midi_map_v2());
        assert_eq!(pedal_midi_map_cap(legacy), 64);
        assert_eq!(pedal_midi_map_cap(v2), 256);

        // Scope wire encoding/decoding (Global + 150 preset slots + out-of-range fallback).
        assert_eq!(encode_midi_scope(None), (0x7F, 0x7F));
        assert_eq!(decode_midi_scope(0x7F, 0x7F), None);
        for slot in [0u8, 1, 127, 128, 149] {
            let (lo, hi) = encode_midi_scope(Some(slot));
            assert_eq!(decode_midi_scope(lo, hi), Some(slot));
        }
        assert_eq!(encode_midi_scope(Some(150)), (0x7F, 0x7F));
        assert_eq!(decode_midi_scope(22, 1), None); // 150 -> Global

        // Standalone Bank MIDI actions (34..36): roundtrip, LED state, and v1.4.44 gating.
        for (target, act, a0) in [
            (Target::TonexNextBank, PEDAL_ACT_NEXT_BANK, 0u8),
            (Target::TonexPreviousBank, PEDAL_ACT_PREV_BANK, 0u8),
            (Target::TonexBank { bank: 0 }, PEDAL_ACT_SELECT_BANK, 0u8),
            (Target::TonexBank { bank: 9 }, PEDAL_ACT_SELECT_BANK, 9u8),
        ] {
            assert_eq!(pedal_map_entry(&target), Some((act, a0, 0)));
            let m = Mapping::new(Control::Cc { channel: 0, cc: 50 }, target.clone());
            assert!(pedal_can_store(&m, v2));
            assert!(!pedal_can_store(&m, legacy));
            let e = PedalMapEntry {
                msg_type: 2, channel: 0, number: 50, action: act, arg0: a0, arg1: 0,
                scope: None, flags: 1, on: 127, off: 0,
            };
            let back = pedal_entry_mapping(&e).expect("bank action roundtrip");
            assert_eq!(back.target, target);
            assert_eq!(back.preset_slot, None);
        }
        assert_eq!(pedal_map_entry(&Target::TonexBank { bank: 10 }), None);
        let mut led = TonexLedState::default();
        led.active_slot = 34; // bank 2 (slots 30..44)
        assert_eq!(target_is_on(&Target::TonexBank { bank: 2 }, &led), Some(true));
        assert_eq!(target_is_on(&Target::TonexBank { bank: 1 }, &led), Some(false));
        assert_eq!(target_is_on(&Target::TonexNextBank, &led), None);

        // Per-preset override storable on v1.4.44+, app-only on v1.4.43.
        let mut ovr = Mapping::new(Control::Cc { channel: 0, cc: 11 }, Target::TonexFxParam { block: 10, pidx: 0 });
        ovr.preset_slot = Some(149);
        assert!(pedal_can_store(&ovr, v2));
        assert!(!pedal_can_store(&ovr, legacy));

        // 0x53 0x0F op 3 (save ack) & op 4 (read entry at high index 200 / count 256 / slot 149).
        assert_eq!(
            parse_incoming(&[0xF0, 0x7D, 0x4E, 0x32, SYSEX_V16_REP, V16_SUB_MIDI_MAP, 3, 0, 2, 0, 0xF7]),
            Some(TonexEvent::MidiMapSaved(MidiMapSave::Saved))
        );
        assert_eq!(
            parse_incoming(&[0xF0, 0x7D, 0x4E, 0x32, SYSEX_V16_REP, V16_SUB_MIDI_MAP, 3, 0, 2, 1, 0xF7]),
            Some(TonexEvent::MidiMapSaved(MidiMapSave::Unchanged))
        );
        let (slo, shi) = encode_midi_scope(Some(149));
        let idx = 200u16;
        let cnt = 256u16;
        let read_pkt = [
            0xF0, 0x7D, 0x4E, 0x32, SYSEX_V16_REP, V16_SUB_MIDI_MAP, 4,
            (idx & 0x7F) as u8, ((idx >> 7) & 0x7F) as u8,
            (cnt & 0x7F) as u8, ((cnt >> 7) & 0x7F) as u8,
            2, 3, 80, 5, FX_DELAY as u8, (1 << PEDAL_MAP_PRESS_SHIFT) | PEDAL_MAP_BY_VALUE,
            slo, shi, 1, 42, 7, 0xF7,
        ];
        let Some(TonexEvent::MidiMapEntry { index, count, entry: Some(e) }) = parse_incoming(&read_pkt) else {
            panic!("expected MidiMapEntry");
        };
        assert_eq!((index, count), (200, 256));
        assert_eq!(e.scope, Some(149));
        let decoded = pedal_entry_mapping(&e).expect("decode scoped entry");
        assert_eq!(decoded.preset_slot, Some(149));
        assert_eq!(decoded.target, Target::TonexToggleBlock { block: FX_DELAY });
        assert_eq!(decoded.light, Some(Light { on: 42, off: 7 }));
        assert!(decoded.by_value);
        assert_eq!(decoded.press, Press::Any); // by_value suppresses Tap/Hold

        // Past-end 0x53 0x0F op 4 reply -> entry: None.
        let past_end = [0xF0, 0x7D, 0x4E, 0x32, SYSEX_V16_REP, V16_SUB_MIDI_MAP, 4, 0, 2, 0, 2, 0xF7];
        assert_eq!(
            parse_incoming(&past_end),
            Some(TonexEvent::MidiMapEntry { index: 256, count: 256, entry: None })
        );
    }
}
