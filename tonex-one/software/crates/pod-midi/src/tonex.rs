//! Live control and capture upload for a ToneX One running the open NAM A2-Lite firmware.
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
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicU8, Ordering};
use std::sync::mpsc::{channel, sync_channel, Receiver, Sender, SyncSender, TrySendError};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

pub const PORT_MATCH: &str = "ToneX One";
pub const NUM_SLOTS: usize = 16;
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
pub const FXCAT_MOD: u8 = 6;
pub const FXCAT_MOD2: u8 = 7;
pub const FXCAT_PITCH: u8 = 8;
pub const FXCAT_DELAY: u8 = 9;
pub const FXCAT_REVERB: u8 = 10;
pub const FXCAT_ACOUSTIC: u8 = 11;
pub const FXCAT_FREEZE: u8 = 12;
/// Boost / Fuzz (FW v1.3.46): 0 = RC Booster, 1 = Fuzz Face (germanium), 2 = Fuzz Face (silicon).
pub const FXCAT_DRIVE2: u8 = 13;
/// Feedbacker (FW v1.3.46): sub bits 0..1 = harmonic (fundamental, octave, octave + fifth, two
/// octaves), bit 2 = Hold (only while the Freeze trigger is held). See [`FEEDBACK_HOLD`].
pub const FXCAT_FEEDBACK: u8 = 14;
pub const FEEDBACK_HOLD: u8 = 4;
/// UI-only category ids. Not chain slots. Firmware v1.3.19+/v1.3.26+ runs them in any assignable slot.
pub const FX_ACOUSTIC: usize = 14;
pub const FX_FREEZE: usize = 15;
pub const FX_DRIVE2: usize = 16;
pub const FX_FEEDBACK: usize = 17;
/// First firmware that runs the Boost / Fuzz category (`FXCAT_DRIVE2`).
pub const DRIVE2_FW: (u8, u8, u8) = (1, 3, 46);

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

/// How many copies of an effect type one preset can hold, when limited: Delay, Reverb, Pitch and
/// Mod 1 keep their own memory on the pedal, two of each (Firmware v1.3.3; before it, one Delay,
/// Reverb and Pitch). The others any number.
pub const fn fx_category_limit(cat_block: usize) -> Option<usize> {
    match cat_block {
        FX_DELAY | FX_REVERB | FX_PITCH | FX_MOD => Some(2),
        _ => None,
    }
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
        _ => None,
    }
}

/// Returns the effective canonical block category currently running in slot `blk`.
#[inline]
pub const fn fx_effective_block(blk: usize, raw_model: u8) -> usize {
    if !fx_is_assignable(blk) {
        return blk;
    }
    let ov = (raw_model >> 3) & 0x0F;
    match fx_cat_to_block(ov) {
        Some(c) => c,
        None => blk,
    }
}

/// Returns the sub-model index (`0..7` for assignable FX slots; `0..16` for NAM/CAB).
#[inline]
pub const fn fx_sub_model(blk: usize, raw_model: u8) -> u8 {
    if fx_is_assignable(blk) {
        raw_model & 0x07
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
    let sub = sub_model & 0x07;
    if eff_blk == blk {
        sub
    } else {
        match fx_block_to_cat(eff_blk) {
            Some(cat) => ((cat & 0x0F) << 3) | sub,
            None => sub,
        }
    }
}

/// Boost / Fuzz knobs mean different things on the RC Booster (Gain, Treble, Volume, Bass) and on
/// the Fuzz Faces (Fuzz, Bias, Volume, Input), so switching between them loads these.
pub const fn drive2_circuit_defaults(sub: u8) -> [u8; 4] {
    if sub == 0 {
        [40, 64, 64, 64] // RC Booster: +5 dB, tone flat
    } else {
        [100, 64, 60, 127] // Fuzz Face: Bias at the sweet spot, guitar volume full up
    }
}

/// Pitch sub-model 7: glides to its Interval while on, back to unison when switched off (v1.3.53+).
pub const PITCH_GLIDE: u8 = 7;

/// Pitch Glide's knobs: +12 st, 150 ms rise, 300 ms fall, 100 % glide (no dry).
pub const PITCH_GLIDE_DEFAULTS: [u8; 4] = [95, 34, 49, 127];

/// The knobs a model switch loads when the old and the new model's knobs mean different things
/// (another circuit); `None` keeps them. Boost / Fuzz: the RC Booster vs the Fuzz Faces. Pitch:
/// Pitch Glide (Interval, Rise, Fall, Mix) vs the other pitch models.
pub const fn circuit_switch_defaults(eff_blk: usize, prev_sub: u8, sub: u8) -> Option<[u8; 4]> {
    match eff_blk {
        FX_DRIVE2 if (prev_sub == 0) != (sub == 0) => Some(drive2_circuit_defaults(sub)),
        FX_PITCH if (prev_sub == PITCH_GLIDE) != (sub == PITCH_GLIDE) => {
            Some(if sub == PITCH_GLIDE { PITCH_GLIDE_DEFAULTS } else { default_fx_params_for_category(FX_PITCH).1 })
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
        FX_DELAY => (1, [84, 46, 36, 72]),
        FX_REVERB => (0, [62, 44, 34, 90]),
        FX_ACOUSTIC => (0, [110, 64, 28, 64]),
        FX_FREEZE => (0, [96, 24, 56, 86]),
        FX_DRIVE2 => (0, drive2_circuit_defaults(0)),
        FX_FEEDBACK => (0, [96, 64, 90, 30]), // Auto, fundamental: blooms after ~0.6 s, a little drift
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
/// First firmware that empties a preset slot on request (SysEx 0x4D CLEAR_SLOT, GitHub #26). Older
/// firmware ignores the command: the slot stays filled on the pedal until it is overwritten.
pub const CLEAR_SLOT_FW: (u8, u8, u8) = (1, 3, 49);
/// First firmware with 24-bit High-Speed USB audio (UAC2) and the USB audio setting (SysEx 0x51 /
/// 0x58). Older firmware streams 16-bit Full-Speed (UAC1) only and ignores the setting.
pub const USB_AUDIO_FW: (u8, u8, u8) = (1, 3, 53);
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
    /// The type in the memory: `category << 3 | sub-model` in an effect slot, the model for amps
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
    let wire = slot.map_or(TYPE_MEM_LIVE, |s| s & 0x0F);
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
            let mut m = vec![0xF0, 0x7D, 0x4E, 0x32, 0x1A, wire, (k as u8) & 0x7F, u8::from(k < last)];
            m.extend(body);
            m.push(0xF7);
            m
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
    vec![0xF0, 0x7D, 0x4E, 0x32, 0x19, slot.map_or(TYPE_MEM_LIVE, |s| s & 0x0F), 0xF7]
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

    /// Keeps the tempo and counts taps itself; a tap mapping runs on the pedal
    /// ([`crate::tonex_tempo::TEMPO_FW`]).
    pub fn tempo(self) -> bool {
        self.0.is_none_or(|v| v >= crate::tonex_tempo::TEMPO_FW)
    }

    /// Empties a preset slot when asked ([`CLEAR_SLOT_FW`]).
    pub fn clears_slots(self) -> bool {
        self.0.is_none_or(|v| v >= CLEAR_SLOT_FW)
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
}
const SYSEX_SET_PARAM: u8 = 0x26;
const SYSEX_SELECT_SLOT: u8 = 0x27;
const SYSEX_REPORT_PARAM: u8 = 0x5D;
const SYSEX_REPORT_SLOT: u8 = 0x5E;

/// Sets pedal parameter `id`: SysEx SET_PARAM, or a CC on channel 1 for firmware before `SYSEX_PARAMS_FW`.
fn set_param_msg(legacy_cc: bool, id: u8, value: u8) -> Vec<u8> {
    if legacy_cc {
        vec![0xB0, id & 0x7F, value & 0x7F]
    } else {
        vec![0xF0, 0x7D, 0x4E, 0x32, SYSEX_SET_PARAM, id & 0x7F, value & 0x7F, 0xF7]
    }
}

/// Selects preset `slot`: SysEx SELECT_SLOT, or a Program Change for firmware before `SYSEX_PARAMS_FW`.
fn select_slot_msg(legacy_cc: bool, slot: u8) -> Vec<u8> {
    if legacy_cc {
        vec![0xC0, slot & 0x0F]
    } else {
        vec![0xF0, 0x7D, 0x4E, 0x32, SYSEX_SELECT_SLOT, slot & 0x0F, 0xF7]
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
pub const KNOB_EXT_COUNT: u8 = 33;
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
        _ => "Extended Param",
    }
}

/// A preset's knob assignments: per layer (Main, ALT) and knob (Bass, Mid, Treble, Main), the block
/// setting it controls, or `None` for its built-in job.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct TonexKnobMap {
    #[serde(deserialize_with = "deserialize_knob_layers")]
    pub layers: [[Option<TonexKnobTarget>; 4]; 2],
}

impl TonexKnobMap {
    /// Wire value of a knob left on its built-in job.
    const BUILTIN: u8 = 0x7F;

    /// Assigns `target` to `layer`/`knob`; a setting sits on one knob at most, so it leaves any other.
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
        TonexFxBlock { enabled: false, model: 1, p: [84, 46, 36, 72] },  // Delay (Ping-Pong)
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

/// Per-preset Delay/Reverb Low & High Cut + Delay Kill Dry + Gate Clean-Input Sidechain
/// + EQ Low/High Cut Slopes (FW v1.3.28+ / v1.3.32+).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct TonexFxToneCfg {
    pub dly_lo_cc: u8, // 0 = Off, 1..127 -> 20..1000 Hz
    pub dly_hi_cc: u8, // 127 = Off, 0..126 -> 800..16000 Hz
    pub rev_lo_cc: u8, // 0 = Off, 1..127 -> 20..1000 Hz
    pub rev_hi_cc: u8, // 127 = Off, 0..126 -> 800..16000 Hz
    pub flags: u8,     // bit 0 = dly_kill_dry, bit 1 = gate_sidechain, bits 2..3 = eq_lo_slope, bits 4..5 = eq_hi_slope
}

impl Default for TonexFxToneCfg {
    fn default() -> Self {
        Self {
            dly_lo_cc: 0,
            dly_hi_cc: 127,
            rev_lo_cc: 0,
            rev_hi_cc: 127,
            flags: 0,
        }
    }
}

impl TonexFxToneCfg {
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
}

/// 4-Tap Modulated delay: per-tap settings (Firmware v1.3.46+). Mirrors the firmware's
/// `mtap_cfg_t`: two units (one per delay the DSP can run), each tied to one FX block.
pub const MTAP_TAPS: usize = 4;
/// `block` of a unit nobody uses.
pub const MTAP_BLOCK_NONE: u8 = 0x7F;
/// Unit flag: tap times in milliseconds (Free) instead of shares of the block's Time (Sync).
pub const MTAP_FLAG_FREE: u8 = 0x01;
/// Sync time value meaning "100 % of Time" (the 14-bit value runs to ~200 %).
pub const MTAP_SYNC_ONE: u16 = 8192;
/// Free time value 16383 = this many milliseconds.
pub const MTAP_FREE_MS_MAX: f32 = 2000.0;
/// Level 127 = this linear gain per side.
pub const MTAP_LEVEL_MAX: f32 = 0.6;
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
    pub fn is_free(&self) -> bool {
        self.flags & MTAP_FLAG_FREE != 0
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
    /// `<1 = stored> 2 x 22 bytes`, as the firmware's FX state dump carries it.
    pub fn from_dump(w: &[u8]) -> Option<Self> {
        if w.len() < 45 {
            return None;
        }
        Some(Self { units: [TonexMtapUnit::from_wire(&w[1..23])?, TonexMtapUnit::from_wire(&w[23..45])?] })
    }
}

pub const CAB_FLAG_MIC1_MUTE: u8 = 0x01;
pub const CAB_FLAG_MIC2_MUTE: u8 = 0x02;
pub const CAB_FLAG_LO_SLOPE_SH: u8 = 2;
pub const CAB_FLAG_HI_SLOPE_SH: u8 = 4;
pub const CAB_FLAG_DUAL_IR_MIX: u8 = 0x40;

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
    pub order: [u8; FX_NUM_BLOCKS],
    pub lanes: [u8; FX_NUM_BLOCKS],
    pub split: TonexSplitCfg,
    pub cab_mics: [TonexCabMicCfg; 2],
    pub eq_ext: Option<[u8; 32]>,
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

/// What pedal parameter `id` sets, and how its value 0..127 reads, as the release notes and the
/// "Restore the classic CC chart" list say it. `None` outside [`PARAM_IDS`].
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
    pub len: u16,
    pub scale: f32,
    pub name: String,
}

impl Default for SlotAssetMeta {
    fn default() -> Self {
        Self { present: false, long_ir: false, len: 0, scale: 0.0, name: String::new() }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum TonexEvent {
    Telemetry(TonexTelemetry),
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
    },
    Tuner { active: bool, note: u8, cents: i8, locked: bool },
    /// The pedal changed one of its parameters (`CC_*` id): SysEx 0x5D from v1.3.46, a CC on
    /// channel 1 from older firmware.
    Param { id: u8, value: u8 },
    /// A preset was selected on the pedal: SysEx 0x5E from v1.3.46, a Program Change from older firmware.
    SlotSelected(u8),
    UploadBeginAck { slot: u8, ok: bool },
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
    /// Answer to [`TonexMidi::request_slot_asset_info`] (`0x1E`, FW v1.3.60+): NAM1, NAM2, CAB1, CAB2.
    SlotAssetInfo { slot: u8, assets: [SlotAssetMeta; 4] },
    /// Answer to [`TonexMidi::request_slot_asset_chunk`] (`0x1F`, FW v1.3.60+): CRC32-checked chunk.
    SlotAssetChunk { ok: bool, slot: u8, kind: u8, offset: u16, len: u16, data: Vec<u8> },
    FlashSha256 { status: u8, sha256: [u8; 32] },
    FlashChunk { ok: bool, offset: u32, len: u16, crc32: u32, data: Vec<u8> },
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
    /// Answer to [`TonexMidi::request_midi_map_entry`] (Firmware v1.3.0+): the pedal's table has
    /// `count` mappings; `entry` is `None` when `index` is past the end.
    MidiMapEntry { index: u8, count: u8, entry: Option<PedalMapEntry> },
    /// The pedal's auto-save setting (Firmware v1.3.6+): answer to [`TonexMidi::request_autosave_state`],
    /// [`TonexMidi::set_autosave`] and [`TonexMidi::autosave_taken`], and sent when it is switched on
    /// the pedal (5 taps on ALT) or a write changed the auto-saved list.
    AutosaveState(AutosaveState),
    /// A preset as stored on the pedal (answer to [`TonexMidi::request_slot_state`]); `None` when
    /// the slot holds no preset.
    SlotState { slot: u8, state: Option<Box<StoredPreset>> },
    /// HELLO_REPLY (Firmware v1.3.46+): the role granted, the firmware and its features.
    HelloReply(HelloReply),
    /// PRESETS (Firmware v1.3.46+): every slot's state and stored name, answer to
    /// [`TonexMidi::request_presets`] and sent after a preset is renamed, filled or cleared.
    Presets { active_slot: u8, slots: Vec<PresetEntry> },
    /// Answer to [`TonexMidi::set_preset_name`] (Firmware v1.3.46+).
    PresetNameAck { slot: u8, status: PresetNameStatus },
    /// The pedal refused command `cmd` (Firmware v1.3.46+; older firmware sends no errors).
    PedalError { cmd: u8, code: PedalErrorCode },
    /// BLOCKS / BLOCK / PARAMS: the public controller view of the preset (Firmware v1.3.46+).
    /// An editor has the richer private dumps; decoded for completeness.
    Blocks { active_slot: u8, blocks: Vec<BlockRecord> },
    Block(BlockRecord),
    Params { first: u8, values: Vec<u8> },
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

/// One mapping of the pedal's own table, as the pedal reports it (Firmware v1.3.0+).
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
            let _ = tx.try_send(TxMsg { bytes: m.clone(), pace_us: 0, barrier: None });
        }
        true
    }
}

/// What the MIDI input callback does with each message from the pedal.
struct InputSide {
    /// The last barrier token the pedal answered, for the TX thread.
    echo: Arc<AtomicU8>,
    events: Sender<TonexEvent>,
    redeclare: Redeclare,
    waker: Waker,
}

impl InputSide {
    fn handle(&self, bytes: &[u8]) {
        // Upload flow-control echoes are for the TX thread only, never the app.
        if let Some(token) = barrier_echo(bytes) {
            self.echo.store(token, Ordering::Relaxed);
            return;
        }
        let Some(ev) = parse_incoming(bytes) else { return };
        if matches!(ev, TonexEvent::PedalError { code: PedalErrorCode::NotAllowed, .. }) {
            self.redeclare.on_refused();
        }
        if self.events.send(ev).is_ok() {
            (self.waker)();
        }
    }
}

struct AsyncMidiOut {
    tx: SyncSender<TxMsg>,
    dead: Arc<AtomicBool>,
    in_flight_ms: Arc<AtomicU64>,
    epoch: Instant,
    next_token: u8,
    /// Set when the connection is dropped, so a barrier wait never holds the port open.
    closed: Arc<AtomicBool>,
}

impl Drop for AsyncMidiOut {
    fn drop(&mut self) {
        self.closed.store(true, Ordering::Relaxed);
    }
}

impl AsyncMidiOut {
    /// `echo` holds the last barrier token the pedal answered (set by the MIDI input callback);
    /// `(tx, rx)` is the queue from [`tx_channel`].
    fn new(mut output: Box<dyn MidiSink>, echo: Arc<AtomicU8>, (tx, rx): (SyncSender<TxMsg>, Receiver<TxMsg>)) -> Self {
        let dead = Arc::new(AtomicBool::new(false));
        let closed = Arc::new(AtomicBool::new(false));
        let closed_bg = Arc::clone(&closed);
        let in_flight_ms = Arc::new(AtomicU64::new(0));
        let epoch = Instant::now();

        let dead_bg = Arc::clone(&dead);
        let flight_bg = Arc::clone(&in_flight_ms);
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
                    i = coalesce_cc_end(&pending, i);
                    if pending[i].barrier.is_some() {
                        // Tokens repeat every 28 barriers, so an old echo must not release this one; and an
                        // echo that came after its wait timed out still shows the firmware answers.
                        if echo.swap(0, Ordering::Relaxed) >= BARRIER_TOKEN_FIRST {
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
                    if pending[i].pace_us > 0 {
                        pace_us(pending[i].pace_us as u64);
                    }
                    if let Some(token) = pending[i].barrier.filter(|_| barriers_answered || missed_barriers < 3) {
                        let wait = if barriers_answered { BARRIER_TIMEOUT } else { BARRIER_FIRST_TIMEOUT };
                        let deadline = Instant::now() + wait;
                        while echo.load(Ordering::Relaxed) != token && Instant::now() < deadline && !closed_bg.load(Ordering::Relaxed) {
                            std::thread::sleep(Duration::from_micros(200));
                        }
                        if echo.load(Ordering::Relaxed) == token {
                            barriers_answered = true;
                        } else {
                            missed_barriers += 1;
                        }
                    }
                    i += 1;
                }
            }
        });

        Self { tx, dead, in_flight_ms, epoch, next_token: BARRIER_TOKEN_FIRST, closed }
    }

    fn is_stalled(&self) -> bool {
        if self.dead.load(Ordering::Relaxed) {
            return true;
        }
        let started = self.in_flight_ms.load(Ordering::Relaxed);
        if started != 0 {
            let now = self.epoch.elapsed().as_millis() as u64;
            if now.saturating_sub(started) > 1500 {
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
        self.enqueue(TxMsg { bytes: bytes.to_vec(), pace_us, barrier: None })
    }

    /// Holds everything queued after it until the pedal has handled everything queued before it,
    /// so a busy pedal (dual NAM, a capture commit) can never lose chunks of an upload.
    fn barrier(&mut self) -> Result<()> {
        let token = self.next_token;
        self.enqueue(TxMsg { bytes: vec![0xF0, 0x7D, 0x4E, 0x32, 0x36, 5, token, 0xF7], pace_us: 0, barrier: Some(token) })?;
        self.next_token = if token == 127 { BARRIER_TOKEN_FIRST } else { token + 1 };
        Ok(())
    }

    fn enqueue(&mut self, item: TxMsg) -> Result<()> {
        if self.is_stalled() {
            bail!("ToneX One USB MIDI output stalled/disconnected");
        }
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
            let _ = std::thread::Builder::new()
                .name("tonex-midi-close".into())
                .spawn(move || drop(input));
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
    /// Finds and opens the `"ToneX One NAM A2-Lite"` USB MIDI IN + OUT ports and opens the editor
    /// session: the first things the pedal hears are HELLO (role editor, named `editor_name`, e.g.
    /// "OpenRig 1.4.66") and PING (see [`proto::editor_opening`]). Opening the ports blocks on a
    /// wedged driver: call this off the UI thread.
    ///
    /// Android: through Android's MIDI API ([`Self::connect_via`] with `openrig_midi::OsBackend`).
    #[cfg(target_os = "android")]
    pub fn connect(waker: Waker, editor_name: &str) -> Result<Self> {
        Self::connect_via(&mut openrig_midi::OsBackend::new(MIDI_IN_CLIENT), waker, editor_name)
    }

    /// Finds and opens the `"ToneX One NAM A2-Lite"` USB MIDI IN + OUT ports and opens the editor
    /// session: the first things the pedal hears are HELLO (role editor, named `editor_name`, e.g.
    /// "OpenRig 1.4.66") and PING (see [`proto::editor_opening`]). Opening the ports blocks on a
    /// wedged driver: call this off the UI thread.
    #[cfg(not(target_os = "android"))]
    pub fn connect(waker: Waker, editor_name: &str) -> Result<Self> {
        let midi_in = MidiInput::new(MIDI_IN_CLIENT)?;
        let in_port = midi_in
            .ports()
            .into_iter()
            .find(|p| midi_in.port_name(p).is_ok_and(|n| n.contains(PORT_MATCH)))
            .ok_or_else(|| anyhow!("ToneX One NAM A2-Lite MIDI input not found"))?;
        let port_name = midi_in.port_name(&in_port).unwrap_or_else(|_| PORT_MATCH.to_string());

        let midi_out = MidiOutput::new(MIDI_OUT_CLIENT)?;
        let out_port = midi_out
            .ports()
            .into_iter()
            .find(|p| midi_out.port_name(p).is_ok_and(|n| n.contains(PORT_MATCH)))
            .ok_or_else(|| anyhow!("ToneX One NAM A2-Lite MIDI output not found"))?;

        let opening = proto::editor_opening(editor_name);
        let (ev_tx, ev_rx) = channel();
        let echo = Arc::new(AtomicU8::new(0));
        let queue = tx_channel();
        let redeclare_tx: SharedTx = Arc::new(Mutex::new(Some(queue.0.clone())));
        let side = InputSide {
            echo: Arc::clone(&echo),
            events: ev_tx,
            redeclare: Redeclare::new(Arc::clone(&redeclare_tx), opening.clone()),
            waker,
        };
        let input = midi_in
            .connect(&in_port, "tonex-a2-in", move |_, bytes, _| side.handle(bytes), ())
            .map_err(|e| anyhow!("opening ToneX MIDI input: {e}"))?;

        let output = midi_out
            .connect(&out_port, "tonex-a2-out")
            .map_err(|e| anyhow!("opening ToneX MIDI output: {e}"))?;
        let output = AsyncMidiOut::new(Box::new(output), echo, queue);
        Ok(Self::open_session(port_name, Some(Box::new(input)), output, ev_rx, redeclare_tx, opening))
    }

    /// [`Self::connect`] through any `openrig_midi` port layer: the first input and output port
    /// whose name contains [`PORT_MATCH`]. The layer must hand over whole messages, one per call
    /// (every `openrig_midi` backend does). Blocks while the ports open: off the UI thread.
    pub fn connect_via<B: openrig_midi::Backend>(backend: &mut B, waker: Waker, editor_name: &str) -> Result<Self> {
        let (in_key, port_name) = backend
            .inputs()
            .into_iter()
            .find(|(_, name)| name.contains(PORT_MATCH))
            .ok_or_else(|| anyhow!("ToneX One NAM A2-Lite MIDI input not found"))?;
        let (out_key, _) = backend
            .outputs()
            .into_iter()
            .find(|(_, name)| name.contains(PORT_MATCH))
            .ok_or_else(|| anyhow!("ToneX One NAM A2-Lite MIDI output not found"))?;

        let opening = proto::editor_opening(editor_name);
        let (ev_tx, ev_rx) = channel();
        let echo = Arc::new(AtomicU8::new(0));
        let queue = tx_channel();
        let redeclare_tx: SharedTx = Arc::new(Mutex::new(Some(queue.0.clone())));
        let side = InputSide {
            echo: Arc::clone(&echo),
            events: ev_tx,
            redeclare: Redeclare::new(Arc::clone(&redeclare_tx), opening.clone()),
            waker,
        };
        let input = backend
            .open_input(&in_key, Box::new(move |bytes: &[u8]| side.handle(bytes)))
            .map_err(|e| anyhow!("opening ToneX MIDI input: {e}"))?;
        let output = backend.open_output(&out_key).map_err(|e| anyhow!("opening ToneX MIDI output: {e}"))?;
        let output = AsyncMidiOut::new(Box::new(output), echo, queue);
        Ok(Self::open_session(port_name, Some(input), output, ev_rx, redeclare_tx, opening))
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
    ) -> Self {
        let mut dev = TonexMidi { port_name, input, output, events, fw: PedalFw::CURRENT, redeclare_tx };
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

    pub fn port_name(&self) -> &str {
        &self.port_name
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

    /// Asks for every slot's stored name and state (Firmware v1.3.46+; answered by
    /// [`TonexEvent::Presets`]).
    pub fn request_presets(&mut self) -> Result<()> {
        self.output.send(&proto::presets_get_msg()).map_err(|e| anyhow!("{e}"))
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
        self.output.send(&[0xF0, 0x7D, 0x4E, 0x32, 0x20, slot & 0x0F, 0xF7]).map_err(|e| anyhow!("{e}"))
    }

    /// Empties `slot` on the pedal (Firmware v1.3.49+; slot 0 is refused, the active slot is
    /// switched away from first). Answer: [`TonexEvent::ClearAck`].
    pub fn clear_slot(&mut self, slot: u8) -> Result<()> {
        self.output.send(&[0xF0, 0x7D, 0x4E, 0x32, 0x4D, slot & 0x0F, 0xF7]).map_err(|e| anyhow!("{e}"))
    }

    pub fn clone_slot(&mut self, src_slot: u8, dst_slot: u8) -> Result<()> {
        self.output
            .send(&[0xF0, 0x7D, 0x4E, 0x32, 0x21, src_slot & 0x0F, dst_slot & 0x0F, 0xF7])
            .map_err(|e| anyhow!("{e}"))
    }

    pub fn set_ext_stomp_cfg(
        &mut self,
        count: u8,
        led_mode: u8,
        bank_colors: &[u8; 4],
        slots: &[u8; NUM_SLOTS],
    ) -> Result<()> {
        let mut msg = [0u8; 6 + 2 + 4 + NUM_SLOTS];
        msg[0] = 0xF0;
        msg[1] = 0x7D;
        msg[2] = 0x4E;
        msg[3] = 0x32;
        msg[4] = 0x34;
        msg[5] = count.clamp(2, NUM_SLOTS as u8);
        msg[6] = led_mode.min(EXT_LED_MODE_MAX);
        for i in 0..4 {
            msg[7 + i] = bank_colors[i] & 7;
        }
        for i in 0..NUM_SLOTS {
            msg[11 + i] = slots[i] & 0x0F;
        }
        msg[11 + NUM_SLOTS] = 0xF7;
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
            slot & 0x0F,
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

    /// Sets per-slot (`0..=15`) or live (`0x7F`) Delay/Reverb Low & High Cut, Kill Dry, and Gate Sidechain (`0x3F`).
    pub fn set_fx_tone(&mut self, slot_or_live: u8, t: &TonexFxToneCfg) -> Result<()> {
        let msg = [
            0xF0,
            0x7D,
            0x4E,
            0x32,
            0x3F,
            slot_or_live & 0x7F,
            t.dly_lo_cc & 0x7F,
            t.dly_hi_cc & 0x7F,
            t.rev_lo_cc & 0x7F,
            t.rev_hi_cc & 0x7F,
            t.flags & 0x7F,
            0xF7,
        ];
        self.output.send(&msg).map_err(|e| anyhow!("{e}"))
    }

    /// Sets one 4-Tap unit (`0..=1`) of a slot (`0..=15`) or the live preset (`0x7F`) (`0x4B`,
    /// Firmware v1.3.46+; the pedal answers `0x64`). A unit whose block is `MTAP_BLOCK_NONE` frees it.
    pub fn set_mtap_unit(&mut self, slot_or_live: u8, unit: u8, u: &TonexMtapUnit) -> Result<()> {
        let mut msg = vec![0xF0, 0x7D, 0x4E, 0x32, 0x4B, slot_or_live & 0x7F, unit & 1];
        msg.extend_from_slice(&u.to_wire());
        msg.push(0xF7);
        self.output.send(&msg).map_err(|e| anyhow!("{e}"))
    }

    /// Sends both 4-Tap units of a preset.
    pub fn set_mtap(&mut self, slot_or_live: u8, c: &TonexMtapCfg) -> Result<()> {
        for (i, u) in c.units.iter().enumerate() {
            self.set_mtap_unit(slot_or_live, i as u8, u)?;
        }
        Ok(())
    }

    /// Every block's beat division of a slot (`0..=15`) or the live preset (`0x7F`) (`0x4F` 03,
    /// Firmware v1.3.52+; the pedal answers with the `0x73` dump).
    pub fn set_tempo_sync(&mut self, slot_or_live: u8, c: &crate::tonex_tempo::TonexTempoCfg) -> Result<()> {
        self.output.send(&crate::tonex_tempo::msg_set_all(slot_or_live, c)).map_err(|e| anyhow!("{e}"))
    }

    /// The pedal's BPM (`0x4F` 00, Firmware v1.3.52+).
    pub fn set_bpm(&mut self, bpm: f32) -> Result<()> {
        self.output.send(&crate::tonex_tempo::msg_set_bpm(bpm)).map_err(|e| anyhow!("{e}"))
    }

    /// One tap: the pedal counts it (`0x4F` 01, Firmware v1.3.52+).
    pub fn tap_tempo(&mut self) -> Result<()> {
        self.output.send(&crate::tonex_tempo::msg_tap()).map_err(|e| anyhow!("{e}"))
    }

    /// Sends the 32-byte 7-bit clean 10-band Graphic / 3- & 10-band Parametric EQ config (`0x3B`).
    /// `slot_or_live`: `0..=15` for per-slot write, or `0x7F` for live active slot update.
    /// Sets a slot's (0..15) or the live preset's (0x7F) multi-band EQ block plus its
    /// Low Cut / High Cut (`cuts`: 0 / 127 = off; Firmware v1.2.11+, ignored by older firmware).
    pub fn set_eq_ext(&mut self, slot_or_live: u8, eq_bytes: &[u8; 32], cuts: [u8; 2]) -> Result<()> {
        let mut msg = [0u8; 41];
        msg[0..5].copy_from_slice(&[0xF0, 0x7D, 0x4E, 0x32, 0x3B]);
        msg[5] = slot_or_live & 0x7F;
        for i in 0..32 {
            msg[6 + i] = eq_bytes[i] & 0x7F;
        }
        msg[38] = cuts[0] & 0x7F;
        msg[39] = cuts[1] & 0x7F;
        msg[40] = 0xF7;
        self.output.send(&msg).map_err(|e| anyhow!("{e}"))
    }

    /// Asks whether the firmware installed in flash is the one running (Firmware v1.2.14+; the
    /// pedal compares in slices so audio keeps running) -> [`TonexEvent::InstalledFirmware`].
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

    /// Starts, or keeps going for 3 s, the live spectrum of `block`'s input and output; `None`
    /// stops it ([`SPECTRUM_FW`], answers [`TonexEvent::Spectrum`]).
    pub fn request_spectrum(&mut self, block: Option<u8>) -> Result<()> {
        self.output.send(&spectrum_msg(block)).map_err(|e| anyhow!("{e}"))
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
        self.output.send(&[0xF0, 0x7D, 0x4E, 0x32, 0x3E, slot & 0x0F, draft as u8, 0xF7]).map_err(|e| anyhow!("{e}"))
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

    /// Sets a slot's (0..15) or the live preset's (0x7F) knob assignments (Firmware v1.2.10+;
    /// trailing 4 bytes carry Main / ALT Main on v1.3.10+ and are ignored by older firmware).
    pub fn set_knob_map(&mut self, slot_or_live: u8, wire: &[u8; 16]) -> Result<()> {
        let mut msg = [0u8; 23];
        msg[0..5].copy_from_slice(&[0xF0, 0x7D, 0x4E, 0x32, 0x3C]);
        msg[5] = slot_or_live & 0x7F;
        for i in 0..16 {
            msg[6 + i] = wire[i] & 0x7F;
        }
        msg[22] = 0xF7;
        self.output.send(&msg).map_err(|e| anyhow!("{e}"))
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
    /// ([`pedal_map_entry`]), the first [`PEDAL_MIDI_MAP_MAX`] of them. Returns how many were sent.
    ///
    /// `lights` (Firmware v1.3.0+): also send each mapping's light values, so a controller plugged
    /// into the pedal lights its pads like it does on the computer; `lit` = the value for mappings
    /// without their own (the controller's usual "lit" value).
    pub fn sync_midi_map(&mut self, map: &crate::map::MidiMap, lights: bool, lit: u8) -> Result<usize> {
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

    /// Asks for entry `index` of the pedal's MIDI mapping table (Firmware v1.3.0+; answered by
    /// [`TonexEvent::MidiMapEntry`]).
    pub fn request_midi_map_entry(&mut self, index: u8) -> Result<()> {
        self.output.send(&[0xF0, 0x7D, 0x4E, 0x32, 0x36, 0x05, index & 0x7F, 0xF7]).map_err(|e| anyhow!("{e}"))
    }

    /// Saves the pedal's MIDI mapping table to flash, presets untouched (Firmware v1.2.15+;
    /// answered by [`TonexEvent::MidiMapSaved`]). The pedal only does it when it was started from
    /// flash, and only writes when the table changed.
    pub fn save_midi_map(&mut self) -> Result<()> {
        self.output.send(&[0xF0, 0x7D, 0x4E, 0x32, 0x36, 0x03, 0xF7]).map_err(|e| anyhow!("{e}"))
    }

    /// Asks for the auto-save setting (Firmware v1.3.6+; answered by [`TonexEvent::AutosaveState`],
    /// older firmware doesn't answer).
    pub fn request_autosave_state(&mut self) -> Result<()> {
        self.output.send(&[0xF0, 0x7D, 0x4E, 0x32, 0x22, 0xF7]).map_err(|e| anyhow!("{e}"))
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

    /// Asks for slot `slot`'s preset as stored on the pedal (answered by [`TonexEvent::SlotState`]).
    pub fn request_slot_state(&mut self, slot: u8) -> Result<()> {
        self.output.send(&[0xF0, 0x7D, 0x4E, 0x32, 0x25, slot & 0x0F, 0xF7]).map_err(|e| anyhow!("{e}"))
    }

    /// Flushes the pedal's entire RAM preset bank to QSPI flash once (`0x54`, FW v1.3.60+).
    /// Answered by [`TonexEvent::FlushPersistAck`]. Safe in RAM-only mode (returns status 1).
    pub fn flush_persist(&mut self) -> Result<()> {
        self.output.send(&[0xF0, 0x7D, 0x4E, 0x32, 0x54, 0xF7]).map_err(|e| anyhow!("{e}"))
    }

    /// Queries the stored capture & IR metadata (names, lengths, scales) of `slot` (`0x55`, FW v1.3.60+).
    /// Answered by [`TonexEvent::SlotAssetInfo`].
    pub fn request_slot_asset_info(&mut self, slot: u8) -> Result<()> {
        self.output.send(&[0xF0, 0x7D, 0x4E, 0x32, 0x55, slot & 0x0F, 0xF7]).map_err(|e| anyhow!("{e}"))
    }

    /// Reads a chunk (up to 256 raw bytes) of a slot's stored capture/IR (`0x56`, FW v1.3.60+).
    /// `kind`: `0 = NAM1`, `1 = NAM2`, `2 = CAB1 IR`, `3 = CAB2 IR`. Answered by [`TonexEvent::SlotAssetChunk`].
    pub fn request_slot_asset_chunk(&mut self, slot: u8, kind: u8, offset: u16, len: u16) -> Result<()> {
        let off = offset & 0x3FFF;
        let len = len.min(256) & 0x3FFF;
        self.output
            .send(&[
                0xF0,
                0x7D,
                0x4E,
                0x32,
                0x56,
                slot & 0x0F,
                kind & 0x03,
                ((off >> 7) & 0x7F) as u8,
                (off & 0x7F) as u8,
                ((len >> 7) & 0x7F) as u8,
                (len & 0x7F) as u8,
                0xF7,
            ])
            .map_err(|e| anyhow!("{e}"))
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
        self.output.send(&[0xF0, 0x7D, 0x4E, 0x32, 0x14, slot & 0x0F, 0xF7]).map_err(|e| anyhow!("{e}"))
    }

    pub fn clear_ir_unit(&mut self, slot: u8, cab_unit: u8) -> Result<()> {
        self.output
            .send(&[0xF0, 0x7D, 0x4E, 0x32, 0x17, slot & 0x0F, cab_unit & 1, 0xF7])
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
        let slot = slot & 0x0F;
        let commit_slot = if silent { slot | 0x40 } else { slot };
        let mut raw = Vec::with_capacity(4 + pcm.len() * 2);
        raw.extend_from_slice(&scale.to_le_bytes());
        for &s in pcm {
            raw.extend_from_slice(&s.to_le_bytes());
        }

        // 1. UPLOAD_BEGIN_IR (0x15 <slot> <cab_unit> [name...])
        let mut begin = vec![0xF0, 0x7D, 0x4E, 0x32, 0x15, slot, unit];
        begin.extend_from_slice(proto::pedal_name(name, PRESET_NAME_MAX).as_bytes());
        begin.push(0xF7);
        self.output.send_paced(&begin, 600).map_err(|e| anyhow!("{e}"))?;

        // 2. UPLOAD_CHUNK (reuses 0x11)
        const CHUNK_RAW: usize = 168;
        let mut msg = Vec::with_capacity(210);
        for (idx, chunk) in raw.chunks(CHUNK_RAW).enumerate() {
            let off = idx * CHUNK_RAW;
            msg.clear();
            msg.extend_from_slice(&[
                0xF0,
                0x7D,
                0x4E,
                0x32,
                0x11,
                slot,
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

        // 3. UPLOAD_COMMIT_IR (0x16 <slot | (silent?0x40:0)> <cab_unit>)
        let commit = [0xF0, 0x7D, 0x4E, 0x32, 0x16, commit_slot, unit, 0xF7];
        self.output.send(&commit).map_err(|e| anyhow!("{e}"))?;
        // Nothing else goes out until the pedal has taken the IR in.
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
        let slot = slot & 0x0F;
        let commit_slot = if silent { slot | 0x40 } else { slot };
        let unit = nam_unit & 1;
        let mut raw = Vec::with_capacity(A2LITE_WEIGHT_COUNT * 4);
        for &w in weights {
            raw.extend_from_slice(&w.to_le_bytes());
        }

        // 1. UPLOAD_BEGIN (0x10 for NAM1, 0x13 <slot> <unit> for NAM1/NAM2)
        let mut begin = if unit == 0 {
            vec![0xF0, 0x7D, 0x4E, 0x32, 0x10, slot]
        } else {
            vec![0xF0, 0x7D, 0x4E, 0x32, 0x13, slot, unit]
        };
        // The pedal keeps the capture's name as the preset's name until one is set (0x2B).
        begin.extend_from_slice(proto::pedal_name(name, PRESET_NAME_MAX).as_bytes());
        begin.push(0xF7);
        self.output.send_paced(&begin, 600).map_err(|e| anyhow!("{e}"))?;

        // 2. UPLOAD_CHUNK (168 raw bytes = 24 groups of 7 -> 192 packed 7-bit bytes per SysEx)
        const CHUNK_RAW: usize = 168;
        let mut msg = Vec::with_capacity(210);
        for (idx, chunk) in raw.chunks(CHUNK_RAW).enumerate() {
            let off = idx * CHUNK_RAW;
            msg.clear();
            msg.extend_from_slice(&[0xF0, 0x7D, 0x4E, 0x32, 0x11, slot, ((off >> 7) & 0x7F) as u8, (off & 0x7F) as u8]);
            pack_7bit_into(chunk, &mut msg);
            msg.push(0xF7);
            self.output.send_paced(&msg, 450).map_err(|e| anyhow!("{e}"))?;
            if idx % CHUNKS_PER_BARRIER == CHUNKS_PER_BARRIER - 1 {
                self.output.barrier().map_err(|e| anyhow!("{e}"))?;
            }
        }

        // 3. UPLOAD_COMMIT (bit 0x40 on slot = silent background commit, zero audio switch!)
        let commit = upload_commit_msg(unit, commit_slot, [gain, bass, mid, treble, volume, color], level);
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

/// The state dump of a preset (0x73: the live one; 0x63: a stored one, Firmware v1.3.6+, with 7
/// scalar bytes after it). Same layout for both, from the slot byte on.
fn parse_fx_state(bytes: &[u8]) -> Option<TonexFxState> {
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
        let mut knobs_parsed = None;
        let mut cuts_parsed = None;
        let mut fx_tone_parsed = None;
        let mut mtap_parsed = None;
        let mut tempo_parsed = None;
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
                    knobs_parsed = Some(k);
                }
            }
        }
        return Some(TonexFxState {
            slot: bytes[5] & 0x0F,
            nam1_ready: bytes[6] != 0,
            nam2_ready: bytes[7] != 0,
            cab1_ir_ready,
            cab2_ir_ready,
            order,
            lanes,
            split,
            cab_mics,
            eq_ext: eq_ext_parsed,
            knobs: knobs_parsed,
            eq_cuts: cuts_parsed,
            fx_tone: fx_tone_parsed,
            mtap: mtap_parsed,
            tempo: tempo_parsed,
            blocks,
        });
    }
    return Some(TonexFxState {
        slot: bytes[5] & 0x0F,
        nam1_ready: bytes[6] != 0,
        nam2_ready: bytes[7] != 0,
        cab1_ir_ready,
        cab2_ir_ready,
        order,
        lanes,
        split,
        cab_mics,
        eq_ext: None,
        knobs: None,
        eq_cuts: None,
        fx_tone: None,
        mtap: None,
        tempo: None,
        blocks,
    });
}

/// USB_AUDIO (0x51): no payload asks; 0 / 1 saves UAC2 / UAC1; 2 clears the stream counters.
fn spectrum_msg(block: Option<u8>) -> Vec<u8> {
    vec![0xF0, 0x7D, 0x4E, 0x32, 0x53, block.map_or(0x7F, |b| b & 0x0F), 0xF7]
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

fn parse_incoming(bytes: &[u8]) -> Option<TonexEvent> {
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
            SYSEX_REPORT_SLOT => return Some(TonexEvent::SlotSelected(bytes[5] & 0x0F)),
            0x41 if bytes.len() >= 22 => {
                let valid_mask = (bytes[10] as u16) | ((bytes[11] as u16) << 7) | (((bytes[12] & 0x03) as u16) << 14);
                let fw_patch = if bytes.len() >= 23 && bytes[21] != 0xF7 {
                    bytes[21] & 0x7F
                } else {
                    0
                };
                return Some(TonexEvent::Telemetry(TonexTelemetry {
                    fw_major: bytes[5],
                    fw_minor: bytes[6],
                    fw_patch,
                    num_slots: bytes[7],
                    active_slot: bytes[8],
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
                }));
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
                    flags: bytes[14],
                    on: bytes[15],
                    off: bytes[16],
                });
                return Some(TonexEvent::MidiMapEntry { index: bytes[6], count: bytes[7], entry });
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
                return Some(TonexEvent::Meters {
                    in_db7: bytes[5] & 0x7F,
                    out_db7: bytes[6] & 0x7F,
                    comp,
                    looper,
                    block_peaks,
                    out_lim_gr_half_db,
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
                let slot = (bytes[5] != TYPE_MEM_LIVE).then_some(bytes[5] & 0x0F);
                let body = &bytes[8..bytes.len() - usize::from(bytes.last() == Some(&0xF7))];
                return Some(TonexEvent::TypeMem {
                    slot,
                    part: bytes[6] & 0x7F,
                    more: bytes[7] != 0,
                    records: parse_type_records(body)?,
                });
            }
            0x1D if bytes.len() >= 9 => {
                return Some(TonexEvent::TypeMemAck {
                    slot: (bytes[5] != TYPE_MEM_LIVE).then_some(bytes[5] & 0x0F),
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
            0x50 if bytes.len() >= 8 => return Some(TonexEvent::UploadBeginAck { slot: bytes[5], ok: bytes[6] == 0 }),
            0x52 if bytes.len() >= 8 => return Some(TonexEvent::UploadCommitAck { slot: bytes[5], ok: bytes[6] == 0 }),
            0x56 if bytes.len() >= 9 => {
                return Some(TonexEvent::IrCommitAck { slot: bytes[5] & 0x0F, unit: bytes[6] & 1, ok: bytes[7] == 0 });
            }
            0x60 if bytes.len() >= 8 => return Some(TonexEvent::SaveAck { slot: bytes[5], ok: bytes[6] == 0 }),
            0x61 if bytes.len() >= 8 => return Some(TonexEvent::CloneAck { slot: bytes[5], ok: bytes[6] == 0 }),
            0x5B if bytes.len() >= 8 => return Some(TonexEvent::ClearAck { slot: bytes[5], status: bytes[6] }),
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
            0x1E if bytes.len() >= 7 => {
                let end = bytes.len() - usize::from(*bytes.last().unwrap_or(&0) == 0xF7);
                let slot = bytes[5] & 0x0F;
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
                        len,
                        scale: if scale.is_finite() { scale } else { 0.0 },
                        name,
                    };
                }
                return Some(TonexEvent::SlotAssetInfo { slot, assets });
            }
            0x1F if bytes.len() >= 13 => {
                let end = bytes.len() - usize::from(*bytes.last().unwrap_or(&0) == 0xF7);
                let ok_flag = bytes[5] == 0;
                let slot = bytes[6] & 0x0F;
                let kind = bytes[7] & 0x03;
                let offset = (((bytes[8] & 0x7F) as u16) << 7) | ((bytes[9] & 0x7F) as u16);
                let len = (((bytes[10] & 0x7F) as u16) << 7) | ((bytes[11] & 0x7F) as u16);
                if !ok_flag {
                    return Some(TonexEvent::SlotAssetChunk { ok: false, slot, kind, offset, len, data: Vec::new() });
                }
                let raw = unpack_7bit(&bytes[12..end]);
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
                    writable: bytes.len() >= 11 && bytes[9] & 1 == 1,
                }));
            }
            0x63 if bytes.len() == 7 => return Some(TonexEvent::SlotState { slot: bytes[5] & 0x0F, state: None }),
            0x63 => {
                // The dump, then Gain / Bass / Mid / Treble / Volume / colour / routing before F7.
                let n = bytes.len();
                if n >= 8 + 8 {
                    if let Some(fx) = parse_fx_state(&bytes[..n - 8].iter().copied().chain([0xF7]).collect::<Vec<u8>>()) {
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
pub const PEDAL_MAP_BLOCK_SHIFT: u8 = 3;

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

/// How many MIDI mappings the pedal holds and runs without the app.
pub const PEDAL_MIDI_MAP_MAX: usize = 64;

/// The pedal's table entry (action, arg0, arg1) for a mapping to `target`, or `None` when only the
/// app can do it.
pub fn pedal_map_entry(target: &crate::map::Target) -> Option<(u8, u8, u8)> {
    use crate::map::Target;
    match target {
        Target::TonexPreset { slot } => Some((1, slot & 0x0F, 0)),
        Target::TonexBypass => Some((2, 0, 0)),
        Target::TonexTuner => Some((3, 0, 0)),
        Target::TonexTrails => Some((4, 0, 0)),
        Target::TonexToggleBlock { block } => Some((5, (*block as u8) & 0x0F, 0)),
        Target::TonexFxParam { block, pidx } => Some((6, (*block as u8) & 0x0F, (*pidx as u8) & 3)),
        Target::TonexParam { cc } => Some((7, cc & 0x7F, 0)),
        Target::TonexStompMode { mode } => Some((8, (*mode).min(4), 0)),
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
        Target::TonexLoopTone { index, band } => Some((21, (*index).min(ALL_LOOPS), (*band).min(2))),
        Target::TonexLoopReverse { index } => Some((22, (*index).min(ALL_LOOPS), 0)),
        Target::TonexLoopHalf { index } => Some((23, (*index).min(ALL_LOOPS), 0)),
        Target::TonexTapTempo => Some((crate::tonex_tempo::PEDAL_ACT_TAP_TEMPO, 0, 0)),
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
        1 => Target::TonexPreset { slot: e.arg0 & 0x0F },
        2 => Target::TonexBypass,
        3 => Target::TonexTuner,
        4 => Target::TonexTrails,
        5 => Target::TonexToggleBlock { block: (e.arg0 & 0x0F) as usize },
        6 => Target::TonexFxParam { block: (e.arg0 & 0x0F) as usize, pidx: (e.arg1 & 3) as usize },
        7 => Target::TonexParam { cc: e.arg0 & 0x7F },
        8 => Target::TonexStompMode { mode: e.arg0.min(4) },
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
        21 => Target::TonexLoopTone { index: e.arg0.min(ALL_LOOPS), band: e.arg1.min(2) },
        22 => Target::TonexLoopReverse { index: e.arg0.min(ALL_LOOPS) },
        23 => Target::TonexLoopHalf { index: e.arg0.min(ALL_LOOPS) },
        crate::tonex_tempo::PEDAL_ACT_TAP_TEMPO => Target::TonexTapTempo,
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
    Some(Mapping { control, target, light, by_value, press })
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
    let mut sub = model & 0x07;
    if cat == FXCAT_FEEDBACK {
        sub &= 3;
    }
    (cat << 3) | sub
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
/// [`crate::tonex_tempo::TEMPO_FW`] (older firmware stores it and does nothing).
pub fn pedal_can_store(m: &crate::map::Mapping, fw: PedalFw) -> bool {
    pedal_map_entry(&m.target).is_some()
        && (fw.tempo() || m.target != crate::map::Target::TonexTapTempo)
        && (fw.type_switch() || !matches!(m.target, crate::map::Target::TonexSetBlockType { .. }))
        && !pedal_reserved(m.control, fw)
        && !(fw.legacy_cc() && !m.press.is_any())
        && (fw.runs_mmc() || !matches!(m.control, crate::map::Control::Mmc { .. }))
}

/// [`PEDAL_MIDI_MAP_MAX`] mappings the pedal can run are; the rest work only while the app runs.
pub fn pedal_stored(map: &crate::map::MidiMap, fw: PedalFw) -> Vec<bool> {
    let mut n = 0usize;
    map.mappings
        .iter()
        .map(|m| {
            let fits = pedal_can_store(m, fw) && n < PEDAL_MIDI_MAP_MAX;
            n += fits as usize;
            fits
        })
        .collect()
}

/// Would learning a mapping for `target` find the pedal's table full? (Re-learning a target that
/// already has a mapping replaces it, so that never counts.)
pub fn pedal_map_full_for(map: &crate::map::MidiMap, target: &crate::map::Target, fw: PedalFw) -> bool {
    pedal_map_entry(target).is_some()
        && map.mappings.iter().filter(|m| &m.target != target && pedal_can_store(m, fw)).count() >= PEDAL_MIDI_MAP_MAX
}

/// Long cab IR length (Firmware v1.2.11+: CAB 1 only, using CAB 2's memory).
pub const CAB_IR_LONG_SAMPLES: usize = 2048;
/// An IR counts as long when cutting it at 1024 samples would drop more than this much of its energy.
const LONG_IR_TAIL_DB: f32 = -35.0;

/// A cab IR read from a `.wav`, ready for the pedal: always a 1024-sample version, plus a
/// 2048-sample version when the IR rings on past 1024 samples (see [`LONG_IR_TAIL_DB`]).
pub struct WavIr {
    pub name: String,
    pub short: [i16; CAB_IR_SAMPLES],
    pub short_scale: f32,
    pub long: Option<(Vec<i16>, f32)>,
}

/// Cuts `src` to `n` samples with a 32-sample fade-out, RMS-normalizes it to 0.85 (custom IRs
/// then match the built-in cabs) and packs it as int16 + peak scale.
fn shape_ir(src: &[f32], n: usize) -> (Vec<i16>, f32) {
    let mut ir: Vec<f32> = (0..n).map(|i| src.get(i).copied().unwrap_or(0.0)).collect();
    for i in (n - 32)..n {
        ir[i] *= (n - 1 - i) as f32 / 31.0;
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

/// The 1024-sample version only: `(name, pcm, scale)`.
pub fn extract_wav_ir(path: &Path) -> Result<(String, [i16; CAB_IR_SAMPLES], f32)> {
    let ir = extract_wav_ir_full(path)?;
    Ok((ir.name, ir.short, ir.short_scale))
}

/// Loads any standard RIFF `.wav` Cabinet Impulse Response (16/24/32-bit PCM or 32-bit IEEE float,
/// mono or stereo, any sample rate), resamples it band-limited to 48 kHz, trims leading silence,
/// and shapes it for the pedal ([`WavIr`]).
pub fn extract_wav_ir_full(path: &Path) -> Result<WavIr> {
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

    // Band-limited resample to 48 kHz (anti-aliased when downsampling).
    let resampled = crate::resample::resample(&mono, sample_rate, 48_000, CAB_IR_SAMPLES * 4);

    // Trim excessive leading digital silence (> 8 samples below -80 dB of peak) to keep zero latency!
    let raw_peak = resampled.iter().fold(0.0f32, |m, &x| m.max(x.abs()));
    if raw_peak < 1e-7 {
        bail!("WAV IR file is silent");
    }
    let thresh = raw_peak * 1e-4;
    let first_nz = resampled.iter().position(|&x| x.abs() >= thresh).unwrap_or(0);
    let start = if first_nz > 8 { first_nz - 4 } else { 0 };

    let src = &resampled[start.min(resampled.len())..];

    let (short_vec, short_scale) = shape_ir(src, CAB_IR_SAMPLES);
    let mut short = [0i16; CAB_IR_SAMPLES];
    short.copy_from_slice(&short_vec);

    let head: f32 = src.iter().take(CAB_IR_SAMPLES).map(|&x| x * x).sum();
    let tail: f32 = src.iter().skip(CAB_IR_SAMPLES).take(CAB_IR_LONG_SAMPLES - CAB_IR_SAMPLES).map(|&x| x * x).sum();
    let is_long = tail > (head + tail) * 10f32.powf(LONG_IR_TAIL_DB / 10.0);
    let long = is_long.then(|| shape_ir(src, CAB_IR_LONG_SAMPLES));

    Ok(WavIr { name, short, short_scale, long })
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
            out.push(f as f32);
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
fn parse_namb(bytes: &[u8], name: String) -> Result<ExtractedNam> {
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
    let weights = bytes[weights_off..end].chunks_exact(4).map(|c| f32::from_le_bytes([c[0], c[1], c[2], c[3]])).collect();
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
pub fn nam_level_cc_for_db(db: f32) -> (u8, f32) {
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
        let e = PedalMapEntry { msg_type: 4, channel: 127, number: 0x02, action, arg0, arg1, flags: 0, on: 0, off: 0 };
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
            let e = PedalMapEntry { msg_type: 2, channel: 0, number: 70, action: a, arg0, arg1: arg1 | PEDAL_MAP_BY_VALUE, flags: 0, on: 0, off: 0 };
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
    fn stored_preset_reply_parses_dump_and_scalars() {
        let msg = state_dump(0x63, 5, Some([11, 22, 33, 44, 55, 3, 1]));
        let Some(TonexEvent::SlotState { slot, state: Some(sp) }) = parse_incoming(&msg) else {
            panic!("not a stored preset: {:?}", parse_incoming(&msg));
        };
        assert_eq!(slot, 5);
        assert_eq!((sp.gain, sp.bass, sp.mid, sp.treble, sp.volume, sp.color_idx, sp.route_mode), (11, 22, 33, 44, 55, 3, crate::tonex_out::norm(1))); // old L wet / R dry: both outputs Per preset, L amp · R dry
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
    fn mtap_units_round_trip_and_the_original_taps() {
        let o = TonexMtapUnit::original(FX_DELAY as u8);
        assert_eq!(TonexMtapUnit::from_wire(&o.to_wire()), Some(o));
        assert!(o.to_wire().iter().all(|b| b & 0x80 == 0));
        for (i, &(rat, l, r)) in MTAP_ORIGINAL.iter().enumerate() {
            assert!((o.tap_share(i, 500.0) - rat).abs() < 1e-3);
            let g = o.taps[i].lvl as f32 / 127.0 * MTAP_LEVEL_MAX;
            let p = o.taps[i].pan as f32 / 127.0;
            assert!((g * (1.0 - p) - l).abs() < 0.01 && (g * p - r).abs() < 0.01, "tap {i}");
        }
        // Sync <-> Free keeps every tap where it is in time.
        let mut u = o;
        u.set_free(true, 400.0);
        assert!(u.is_free());
        for i in 0..MTAP_TAPS {
            assert!((u.tap_ms(i, 400.0) - o.tap_ms(i, 400.0)).abs() < 0.2, "tap {i}");
            assert!((u.tap_ms(i, 999.0) - o.tap_ms(i, 400.0)).abs() < 0.2, "Free ignores Time");
        }
        u.set_free(false, 400.0);
        for i in 0..MTAP_TAPS {
            // Free steps (0.12 ms) are coarser than Sync steps at this Time: back within a step or two
            assert!((u.taps[i].time as i32 - o.taps[i].time as i32).abs() <= 2, "tap {i}");
        }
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
        assert_eq!(r, Some(TonexEvent::AutosaveState(AutosaveState { enabled: true, saved_mask: 0x8101, writable: true })));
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
        let e = PedalMapEntry { msg_type: 2, channel: 0, number: 64, action, arg0, arg1, flags: 0, on: 0, off: 0 };
        assert_eq!(pedal_entry_mapping(&e), Some(Mapping::new(Control::Cc { channel: 0, cc: 64 }, Target::TonexTapTempo)));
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
        let mut e = PedalMapEntry { msg_type: 2, channel: 0, number: 30, action: 25, arg0: 1, arg1: (FX_REVERB as u8) << 3, flags: 0, on: 0, off: 0 };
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
    fn pedal_midi_map_holds_the_first_64_pedal_mappings() {
        use crate::map::{Control, MidiMap, Target};
        let mut map = MidiMap::default();
        map.assign(Control::Cc { channel: 0, cc: 1 }, Target::TonexAbCompare); // app only
        for i in 0..70u8 {
            map.assign(Control::Cc { channel: 1, cc: i }, Target::TonexParam { cc: i });
        }
        let stored = pedal_stored(&map, PedalFw::CURRENT);
        assert!(!stored[0], "A/B compare is not something the pedal does");
        assert_eq!(stored.iter().filter(|&&b| b).count(), PEDAL_MIDI_MAP_MAX);
        assert!(stored[1..65].iter().all(|&b| b) && stored[65..].iter().all(|&b| !b));
        assert!(pedal_map_full_for(&map, &Target::TonexBypass, PedalFw::CURRENT));
        assert!(!pedal_map_full_for(&map, &Target::TonexAbCompare, PedalFw::CURRENT), "app-only targets never fill it");
        assert!(pedal_map_full_for(&map, &Target::TonexParam { cc: 69 }, PedalFw::CURRENT), "#70 was already past the limit");
        // Re-learning a stored target replaces it.
        let mut small = MidiMap::default();
        for i in 0..64u8 {
            small.assign(Control::Cc { channel: 1, cc: i }, Target::TonexParam { cc: i });
        }
        assert!(!pedal_map_full_for(&small, &Target::TonexParam { cc: 5 }, PedalFw::CURRENT));
        assert!(pedal_map_full_for(&small, &Target::TonexBypass, PedalFw::CURRENT));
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
                entry: Some(PedalMapEntry { msg_type: 1, channel: 0, number: 62, action: 1, arg0: 2, arg1: 0, flags: 3, on: 127, off: 0 })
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
            Target::TonexLoopTap { index: ALL_LOOPS },
            Target::TonexLoopClear { index: ALL_LOOPS },
            Target::TonexLoopTone { index: 1, band: 2 },
            Target::TonexLoopTone { index: ALL_LOOPS, band: 0 },
        ];
        for (i, t) in targets.iter().enumerate() {
            let (action, arg0, arg1) = pedal_map_entry(t).expect("the pedal can store it");
            let e = PedalMapEntry { msg_type: 2, channel: 4, number: i as u8, action, arg0, arg1, flags: 1, on: 5, off: 3 };
            let m = pedal_entry_mapping(&e).expect("back to an app mapping");
            assert_eq!(&m.target, t);
            assert_eq!(m.control, Control::Cc { channel: 4, cc: i as u8 });
            assert_eq!(m.light, Some(Light { on: 5, off: 3 }));
        }
        let pc = PedalMapEntry { msg_type: 3, channel: 127, number: 1, action: 1, arg0: 0, arg1: 0, flags: 0, on: 0, off: 0 };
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
                let e = PedalMapEntry { msg_type: 2, channel: 0, number: 80, action, arg0, arg1, flags: 0, on: 0, off: 0 };
                assert_eq!(pedal_entry_mapping(&e).unwrap(), *m, "back the same");
            }
            let mut knob = Mapping::new(Control::Cc { channel: 0, cc: 7 }, Target::TonexFxParam { block: 2, pidx: 3 });
            knob.press = Press::Hold; // can't happen through the map, but the encoding must not touch a pidx
            assert_eq!(pedal_map_arg1(&knob, 3), 3, "a knob's arg1 is its parameter");
            assert!(pedal_can_store(&hold, PedalFw::CURRENT));
            assert!(!pedal_can_store(&hold, PedalFw(Some((1, 3, 40)))), "older firmware would run a hold on every press: app only");
        }
        // "On/Off by value" travels in arg1 for on/off targets only.
        let (action, arg0, arg1) = pedal_map_entry(&Target::TonexToggleBlock { block: FX_DELAY }).unwrap();
        let e = PedalMapEntry { msg_type: 2, channel: 0, number: 80, action, arg0, arg1: arg1 | PEDAL_MAP_BY_VALUE, flags: 0, on: 0, off: 0 };
        assert!(pedal_entry_mapping(&e).unwrap().by_value);
        let fx = pedal_map_entry(&Target::TonexFxParam { block: FX_DELAY, pidx: 1 }).unwrap();
        let e = PedalMapEntry { msg_type: 2, channel: 0, number: 81, action: fx.0, arg0: fx.1, arg1: fx.2, flags: 0, on: 0, off: 0 };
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
    fn sdram_delay_curve_and_fx_tone_flags() {
        assert!((delay_time_ms_sdram(0, 0) - 20.0).abs() < 0.1);
        assert!((delay_time_ms_sdram(0, 127) - 2000.0).abs() < 0.5);
        for target in [40.0, 250.0, 600.0, 1250.0, 1950.0] {
            let p0 = delay_p0_for_ms_sdram(0, target);
            let got = delay_time_ms_sdram(0, p0);
            assert!((got - target).abs() < 30.0, "target={target} p0={p0} got={got}");
        }
        assert!((delay_time_ms_sdram(5, 127) - 150.0).abs() < 0.1);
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
        assert_eq!(tone.flags & 0x80, 0);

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
            TxMsg { bytes: vec![0xB0, CC_VOLUME, 10], pace_us: 0, barrier: None },
            TxMsg { bytes: vec![0xB0, CC_VOLUME, 40], pace_us: 0, barrier: None },
            TxMsg { bytes: vec![0xB0, CC_VOLUME, 95], pace_us: 0, barrier: None },
        ];
        assert_eq!(send_seq(&drags), vec![vec![0xB0, CC_VOLUME, 95]]);

        // Audio Freeze Latch pulse_cc(CC_FREEZE): 0 -> 127 -> 0 with pace_us = 2000 must NEVER coalesce.
        let freeze_pulse = vec![
            TxMsg { bytes: vec![0xB0, CC_FREEZE, 0], pace_us: 2000, barrier: None },
            TxMsg { bytes: vec![0xB0, CC_FREEZE, 127], pace_us: 2000, barrier: None },
            TxMsg { bytes: vec![0xB0, CC_FREEZE, 0], pace_us: 2000, barrier: None },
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
        assert_eq!(select_slot_msg(false, 0x13)[5], 3, "slot 0..15");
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
        let msg = |id: u8, v: u8, pace_us: u32| TxMsg { bytes: set_param_msg(false, id, v), pace_us, barrier: None };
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
        let other = [TxMsg { bytes: select_slot_msg(false, 1), pace_us: 0, barrier: None }, TxMsg { bytes: select_slot_msg(false, 2), pace_us: 0, barrier: None }];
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
        let out = AsyncMidiOut::new(Box::new(Recorder(Arc::clone(&log))), Arc::new(AtomicU8::new(0)), queue);
        let (_events_tx, events) = channel();
        let dev = TonexMidi::open_session("test".into(), None, out, events, Arc::clone(&shared), proto::editor_opening("OpenRig 1.4.66"));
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
            echo: Arc::new(AtomicU8::new(0)),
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
