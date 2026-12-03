//! Live control and capture upload for a ToneX One running the open NAM A2-Lite firmware.
//!
//! Speaks standard USB MIDI (Program Change + CC + 7-bit SysEx `F0 7D 4E 32 ... F7`) over `midir`,
//! so it works natively in Windows alongside DAWs and the existing APC mini MIDI surface.

use anyhow::{anyhow, bail, Context, Result};
use midir::{MidiInput, MidiInputConnection, MidiOutput, MidiOutputConnection};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{channel, sync_channel, Receiver, SyncSender, TrySendError};
use std::sync::Arc;
use std::time::{Duration, Instant};

pub const PORT_MATCH: &str = "ToneX One";
pub const NUM_SLOTS: usize = 16;
pub const A2LITE_WEIGHT_COUNT: usize = 1871;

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

/// Musical out-of-the-box default `(sub_model, params)` when switching an FX slot to `eff_blk`.
pub const fn default_fx_params_for_category(eff_blk: usize) -> (u8, [u8; 4]) {
    match eff_blk {
        FX_GATE => (0, [38, 32, 24, 0]),
        FX_COMP => (0, [52, 46, 20, 52]),
        FX_PITCH => (1, [62, 112, 98, 44]),   // Musical 12-string / Octave Up default
        FX_FILTER => (0, [68, 76, 68, 96]),
        FX_DRIVE => (0, [48, 72, 82, 0]),
        FX_EQ => (0, [64, 64, 64, 64]),
        FX_MOD => (0, [32, 54, 48, 16]),
        FX_MOD2 => (0, [28, 70, 56, 48]),
        FX_DELAY => (1, [84, 46, 36, 72]),
        FX_REVERB => (0, [62, 44, 34, 90]),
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

/// The pedal's Bass / Mid / Treble knobs whose job a preset can reassign.
pub const KNOB_NAMES: [&str; 3] = ["Bass", "Mid", "Treble"];
/// Knob layers: Main, and ALT (after pressing the ALT button).
pub const KNOB_LAYER_NAMES: [&str; 2] = ["Main", "ALT"];
/// What each knob does when not reassigned, per layer.
pub const KNOB_BUILTIN_JOBS: [[&str; 3]; 2] = [["Bass", "Mid", "Treble"], ["Gate threshold", "Delay mix", "Reverb mix"]];

/// A preset's knob assignments: per layer (Main, ALT) and knob (Bass, Mid, Treble), the block
/// setting it controls, or `None` for its built-in job. The Volume knob is never reassigned.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct TonexKnobMap {
    pub layers: [[Option<TonexKnobTarget>; 3]; 2],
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
        (0..2).flat_map(|l| (0..3).map(move |k| (l, k))).find(|&(l, k)| self.layers[l][k] == Some(target))
    }

    pub fn to_wire(&self) -> [u8; 12] {
        let mut w = [0u8; 12];
        for l in 0..2 {
            for k in 0..3 {
                let i = (l * 3 + k) * 2;
                match self.layers[l][k] {
                    Some(t) if (t.block as usize) < FX_NUM_BLOCKS && t.pidx < 4 => {
                        w[i] = t.block;
                        w[i + 1] = t.pidx;
                    }
                    _ => w[i] = Self::BUILTIN,
                }
            }
        }
        w
    }

    pub fn from_wire(w: &[u8; 12]) -> Self {
        let mut m = Self::default();
        for l in 0..2 {
            for k in 0..3 {
                let i = (l * 3 + k) * 2;
                let (block, pidx) = (w[i] & 0x7F, w[i + 1] & 0x7F);
                if (block as usize) < FX_NUM_BLOCKS && pidx < 4 {
                    m.layers[l][k] = Some(TonexKnobTarget { block, pidx });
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
}

impl TonexCabMicCfg {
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
    /// Knob assignments (Firmware v1.2.10+; `None` from older firmware).
    pub knobs: Option<[u8; 12]>,
    /// EQ block Low Cut / High Cut (Firmware v1.2.11+; `None` from older firmware).
    pub eq_cuts: Option<[u8; 2]>,
    pub blocks: [TonexFxBlock; FX_NUM_BLOCKS],
}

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

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TonexEvent {
    Telemetry(TonexTelemetry),
    FxState(TonexFxState),
    Meters { in_db7: u8, out_db7: u8 },
    Tuner { active: bool, note: u8, cents: i8, locked: bool },
    Cc { cc: u8, value: u8 },
    ProgramChange(u8),
    UploadBeginAck { slot: u8, ok: bool },
    UploadCommitAck { slot: u8, ok: bool },
    IrCommitAck { slot: u8, unit: u8, ok: bool },
    SaveAck { slot: u8, ok: bool },
    CloneAck { slot: u8, ok: bool },
    ExtStompAck,
    FlashInfo(TonexFlashInfo),
    FlashSha256 { status: u8, sha256: [u8; 32] },
    FlashChunk { ok: bool, offset: u32, len: u16, crc32: u32, data: Vec<u8> },
    FlashFcbPart { part: u8, data: Vec<u8> },
    FlashWriteBeginAck { ok: bool },
    FlashSectorAck { status: u8 },
    FlashWriteEndAck { ok: bool, sha256: [u8; 32] },
    /// Answer to [`TonexMidi::request_installed_match`] (Firmware v1.2.14+).
    InstalledFirmware(InstalledFirmware),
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
}

struct AsyncMidiOut {
    tx: SyncSender<TxMsg>,
    dead: Arc<AtomicBool>,
    in_flight_ms: Arc<AtomicU64>,
    epoch: Instant,
}

impl AsyncMidiOut {
    fn new(mut output: MidiOutputConnection) -> Self {
        let (tx, rx) = sync_channel::<TxMsg>(2048);
        let dead = Arc::new(AtomicBool::new(false));
        let in_flight_ms = Arc::new(AtomicU64::new(0));
        let epoch = Instant::now();

        let dead_bg = Arc::clone(&dead);
        let flight_bg = Arc::clone(&in_flight_ms);
        std::thread::spawn(move || {
            let mut pending: Vec<TxMsg> = Vec::new();
            while let Ok(first) = rx.recv() {
                pending.clear();
                pending.push(first);
                while let Ok(more) = rx.try_recv() {
                    pending.push(more);
                }
                // Coalesce consecutive CC updates for the same CC number (e.g. rapid Volume drags)
                // so we never flood Windows WinMM with stale intermediate slider values!
                let mut i = 0;
                while i < pending.len() {
                    let msg = &pending[i].bytes;
                    if pending[i].pace_us == 0 && msg.len() == 3 && (msg[0] & 0xF0) == 0xB0 {
                        let cc = msg[1];
                        let mut last = i;
                        while last + 1 < pending.len()
                            && pending[last + 1].pace_us == 0
                            && pending[last + 1].bytes.len() == 3
                            && (pending[last + 1].bytes[0] & 0xF0) == 0xB0
                            && pending[last + 1].bytes[1] == cc
                        {
                            last += 1;
                        }
                        i = last;
                    }
                    let ms = epoch.elapsed().as_millis().max(1) as u64;
                    flight_bg.store(ms, Ordering::Relaxed);
                    let res = output.send(&pending[i].bytes);
                    flight_bg.store(0, Ordering::Relaxed);
                    if res.is_err() {
                        dead_bg.store(true, Ordering::Relaxed);
                        return;
                    }
                    if pending[i].pace_us > 0 {
                        pace_us(pending[i].pace_us as u64);
                    }
                    i += 1;
                }
            }
        });

        Self { tx, dead, in_flight_ms, epoch }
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
        if self.is_stalled() {
            bail!("ToneX One USB MIDI output stalled/disconnected");
        }
        let item = TxMsg { bytes: bytes.to_vec(), pace_us };
        match self.tx.try_send(item) {
            Ok(()) => Ok(()),
            Err(TrySendError::Full(mut payload)) => {
                // If queue is saturated (e.g. huge upload), wait briefly up to 250ms before failing
                let deadline = Instant::now() + Duration::from_millis(250);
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
    input: Option<MidiInputConnection<()>>,
    output: AsyncMidiOut,
    events: Receiver<TonexEvent>,
}

impl Drop for TonexMidi {
    fn drop(&mut self) {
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

/// Case-insensitive port name match for ToneX One USB MIDI endpoints (Windows WinMM, Linux ALSA, macOS CoreMIDI).
pub fn matches_port_name(name: &str) -> bool {
    name.to_ascii_lowercase().contains(&PORT_MATCH.to_ascii_lowercase())
}

impl TonexMidi {
    /// Finds and opens the `"ToneX One NAM A2-Lite"` USB MIDI IN + OUT ports.
    pub fn connect(waker: Waker) -> Result<Self> {
        let midi_in = MidiInput::new("pod-tonex-in")?;
        let in_port = midi_in
            .ports()
            .into_iter()
            .find(|p| midi_in.port_name(p).is_ok_and(|n| matches_port_name(&n)))
            .ok_or_else(|| anyhow!("ToneX One NAM A2-Lite MIDI input not found"))?;
        let port_name = midi_in.port_name(&in_port).unwrap_or_else(|_| PORT_MATCH.to_string());

        let midi_out = MidiOutput::new("pod-tonex-out")?;
        let out_port = midi_out
            .ports()
            .into_iter()
            .find(|p| midi_out.port_name(p).is_ok_and(|n| matches_port_name(&n)))
            .ok_or_else(|| anyhow!("ToneX One NAM A2-Lite MIDI output not found"))?;

        let (tx, rx) = channel();
        let input = midi_in
            .connect(
                &in_port,
                "tonex-a2-in",
                move |_, bytes, _| {
                    if let Some(ev) = parse_incoming(bytes) {
                        if tx.send(ev).is_ok() {
                            waker();
                        }
                    }
                },
                (),
            )
            .map_err(|e| anyhow!("opening ToneX MIDI input: {e}"))?;

        let output = AsyncMidiOut::new(
            midi_out
                .connect(&out_port, "tonex-a2-out")
                .map_err(|e| anyhow!("opening ToneX MIDI output: {e}"))?,
        );

        let mut dev = TonexMidi { port_name, input: Some(input), output, events: rx };
        let _ = dev.ping();
        let _ = dev.request_fx_state();
        Ok(dev)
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

    pub fn ping(&mut self) -> Result<()> {
        self.output.send(&[0xF0, 0x7D, 0x4E, 0x32, 0x01, 0xF7]).map_err(|e| anyhow!("{e}"))
    }

    pub fn select_slot(&mut self, slot: u8) -> Result<()> {
        self.output.send(&[0xC0, slot & 0x0F]).map_err(|e| anyhow!("{e}"))
    }

    pub fn set_cc(&mut self, cc: u8, value: u8) -> Result<()> {
        self.output.send(&[0xB0, cc & 0x7F, value & 0x7F]).map_err(|e| anyhow!("{e}"))
    }

    pub fn save_slot_params(&mut self, slot: u8) -> Result<()> {
        self.output.send(&[0xF0, 0x7D, 0x4E, 0x32, 0x20, slot & 0x0F, 0xF7]).map_err(|e| anyhow!("{e}"))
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
        msg[6] = led_mode.min(3);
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
            route_mode & 3,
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
                0,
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
            0,
            0xF7,
        ];
        self.output.send(&msg).map_err(|e| anyhow!("{e}"))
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

    /// Marks `slot` as holding unsaved edits in the pedal's RAM (`true`) or saved (`false`): a
    /// flash save then keeps the slot's saved copy (Firmware v1.2.12+; ignored by older firmware).
    pub fn set_slot_draft(&mut self, slot: u8, draft: bool) -> Result<()> {
        self.output.send(&[0xF0, 0x7D, 0x4E, 0x32, 0x3E, slot & 0x0F, draft as u8, 0xF7]).map_err(|e| anyhow!("{e}"))
    }

    /// Sets a slot's (0..15) or the live preset's (0x7F) knob assignments (Firmware v1.2.10+).
    pub fn set_knob_map(&mut self, slot_or_live: u8, wire: &[u8; 12]) -> Result<()> {
        let mut msg = [0u8; 19];
        msg[0..5].copy_from_slice(&[0xF0, 0x7D, 0x4E, 0x32, 0x3C]);
        msg[5] = slot_or_live & 0x7F;
        for i in 0..12 {
            msg[6 + i] = wire[i] & 0x7F;
        }
        msg[18] = 0xF7;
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
    pub fn sync_midi_map(&mut self, map: &crate::map::MidiMap) -> Result<usize> {
        // Clear existing table first
        self.output
            .send(&[0xF0, 0x7D, 0x4E, 0x32, 0x36, 0x00, 0xF7])
            .map_err(|e| anyhow!("{e}"))?;
        let mut count = 0usize;
        for m in &map.mappings {
            if count >= 64 {
                break;
            }
            let (msg_type, ch, num) = match m.control {
                crate::map::Control::Note { channel, note } => (1u8, channel & 0x0F, note & 0x7F),
                crate::map::Control::Cc { channel, cc } => (2u8, channel & 0x0F, cc & 0x7F),
            };
            let Some((action, arg0, arg1)) = (match &m.target {
                crate::map::Target::TonexPreset { slot } => Some((1u8, slot & 0x0F, 0u8)),
                crate::map::Target::TonexBypass => Some((2u8, 0, 0)),
                crate::map::Target::TonexTuner => Some((3u8, 0, 0)),
                crate::map::Target::TonexTrails => Some((4u8, 0, 0)),
                crate::map::Target::TonexToggleBlock { block } => Some((5u8, (*block as u8) & 0x0F, 0)),
                crate::map::Target::TonexParam { cc } => Some((7u8, cc & 0x7F, 0)),
                crate::map::Target::TonexStompMode { mode } => Some((8u8, mode & 3, 0)),
                crate::map::Target::TonexSave => Some((11u8, 0, 0)),
                crate::map::Target::TonexSplitBlend => Some((12u8, 0, 0)),
                crate::map::Target::TonexSplitToggle => Some((13u8, 0, 0)),
                _ => None,
            }) else {
                continue;
            };
            let pkt = [0xF0, 0x7D, 0x4E, 0x32, 0x36, 0x01, msg_type, ch, num, action, arg0, arg1, 0xF7];
            self.output.send(&pkt).map_err(|e| anyhow!("{e}"))?;
            count += 1;
        }
        Ok(count)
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
        for b in name.bytes().take(19) {
            begin.push(if b.is_ascii_graphic() || b == b' ' { b & 0x7F } else { b'_' });
        }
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
        }

        // 3. UPLOAD_COMMIT_IR (0x16 <slot | (silent?0x40:0)> <cab_unit>)
        let commit = [0xF0, 0x7D, 0x4E, 0x32, 0x16, commit_slot, unit, 0xF7];
        self.output.send(&commit).map_err(|e| anyhow!("{e}"))?;
        Ok(())
    }

    pub fn reboot_to_sdp(&mut self) -> Result<()> {
        self.output.send(&[0xF0, 0x7D, 0x4E, 0x32, 0x7F, 0x53, 0x44, 0x50, 0xF7]).map_err(|e| anyhow!("{e}"))
    }

    /// Streams 1,871 float32 NAM A2-Lite weights into `slot` (unit 0 = NAM 1 Amp, unit 1 = NAM 2 Pedal/2nd Amp).
    /// When `silent` is true, loads weights into RAM in the background without switching the active audio slot!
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
        for b in name.bytes().take(19) {
            begin.push(if b.is_ascii_graphic() || b == b' ' { b & 0x7F } else { b'_' });
        }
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
        }

        // 3. UPLOAD_COMMIT (bit 0x40 on slot = silent background commit, zero audio switch!)
        if unit == 0 {
            let commit = [
                0xF0, 0x7D, 0x4E, 0x32, 0x12, commit_slot,
                gain & 0x7F, bass & 0x7F, mid & 0x7F, treble & 0x7F, volume & 0x7F, color & 0x07,
                0xF7,
            ];
            self.output.send(&commit).map_err(|e| anyhow!("{e}"))?;
        } else {
            let commit = [0xF0, 0x7D, 0x4E, 0x32, 0x12, commit_slot, 0xF7];
            self.output.send(&commit).map_err(|e| anyhow!("{e}"))?;
        }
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
        self.upload_capture_unit_ex(slot, nam_unit, name, weights, gain, bass, mid, treble, volume, color, false)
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

fn parse_incoming(bytes: &[u8]) -> Option<TonexEvent> {
    if bytes.len() >= 3 && (bytes[0] & 0xF0) == 0xB0 {
        return Some(TonexEvent::Cc { cc: bytes[1] & 0x7F, value: bytes[2] & 0x7F });
    }
    if bytes.len() >= 2 && (bytes[0] & 0xF0) == 0xC0 {
        return Some(TonexEvent::ProgramChange(bytes[1] & 0x7F));
    }
    if bytes.len() >= 7 && bytes[0] == 0xF0 && bytes[1] == 0x7D && bytes[2] == 0x4E && bytes[3] == 0x32 {
        let cmd = bytes[4];
        match cmd {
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
            0x42 if bytes.len() >= 8 => {
                return Some(TonexEvent::Meters {
                    in_db7: bytes[5] & 0x7F,
                    out_db7: bytes[6] & 0x7F,
                });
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
            0x73 if bytes.len() >= 9 + FX_NUM_BLOCKS + FX_NUM_BLOCKS * 6 + 1 && bytes[8] as usize == FX_NUM_BLOCKS => {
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
                            };
                        }
                        let eo = mo + 24;
                        if bytes.len() >= eo + 32 + 1 {
                            let mut raw = [0u8; 32];
                            raw.copy_from_slice(&bytes[eo..eo + 32]);
                            eq_ext_parsed = Some(raw);
                            let ko = eo + 32;
                            if bytes.len() >= ko + 12 + 1 {
                                let mut k = [0u8; 12];
                                k.copy_from_slice(&bytes[ko..ko + 12]);
                                knobs_parsed = Some(k);
                                if bytes.len() >= ko + 12 + 2 + 1 {
                                    cuts_parsed = Some([bytes[ko + 12] & 0x7F, bytes[ko + 13] & 0x7F]);
                                }
                            }
                        }
                    }
                    return Some(TonexEvent::FxState(TonexFxState {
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
                        blocks,
                    }));
                }
                return Some(TonexEvent::FxState(TonexFxState {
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
                    blocks,
                }));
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
}

/// Extracts the 1,871 float32 NAM A2-Lite weights + optional loudness/calibration metadata
/// from either a `.namb` binary file or a `.nam` JSON file.
pub fn extract_a2lite_with_meta(path: &Path) -> Result<ExtractedNam> {
    let fallback_name = path.file_stem().and_then(|s| s.to_str()).unwrap_or("A2-Lite").to_string();
    let bytes = std::fs::read(path).with_context(|| format!("reading {}", path.display()))?;

    // Binary .namb format: u32 LE magic 0x4E414D42 ("BMAN" in bytes)
    if bytes.len() >= 32 && u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]) == 0x4E41_4D42 {
        let weights_off = u32::from_le_bytes([bytes[12], bytes[13], bytes[14], bytes[15]]) as usize;
        let weight_count = u32::from_le_bytes([bytes[16], bytes[17], bytes[18], bytes[19]]) as usize;
        if weight_count != A2LITE_WEIGHT_COUNT {
            bail!(
                ".namb file has {weight_count} weights (expected {A2LITE_WEIGHT_COUNT} for NAM A2-Lite)"
            );
        }
        let end = weights_off.saturating_add(weight_count * 4);
        if end > bytes.len() {
            bail!(".namb file truncated (need {end} bytes, have {})", bytes.len());
        }
        let mut w = Vec::with_capacity(A2LITE_WEIGHT_COUNT);
        for chunk in bytes[weights_off..end].chunks_exact(4) {
            w.push(f32::from_le_bytes([chunk[0], chunk[1], chunk[2], chunk[3]]));
        }
        return Ok(ExtractedNam {
            name: fallback_name,
            weights: w,
            loudness_db: None,
            input_level_dbu: None,
            output_level_dbu: None,
        });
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

    if let Some(weights) = find_a2lite_in_json(&root) {
        return Ok(ExtractedNam {
            name: meta_name,
            weights,
            loudness_db,
            input_level_dbu,
            output_level_dbu,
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

fn find_a2lite_in_json(v: &Value) -> Option<Vec<f32>> {
    let arch = v.get("architecture").and_then(|a| a.as_str())?;
    if arch == "WaveNet" {
        if let Some(arr) = v.get("weights").and_then(|w| w.as_array()) {
            if arr.len() == A2LITE_WEIGHT_COUNT {
                let mut out = Vec::with_capacity(A2LITE_WEIGHT_COUNT);
                for x in arr {
                    out.push(x.as_f64()? as f32);
                }
                return Some(out);
            }
        }
        return None;
    }
    // Walk SlimmableContainer / Sequential nested models
    if let Some(cfg) = v.get("config") {
        for key in ["submodels", "models"] {
            if let Some(list) = cfg.get(key).and_then(|m| m.as_array()) {
                for item in list {
                    let candidate = item.get("model").unwrap_or(item);
                    if let Some(w) = find_a2lite_in_json(candidate) {
                        return Some(w);
                    }
                }
            }
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn knob_map_wire_round_trip_and_one_knob_per_setting() {
        let mut m = TonexKnobMap::default();
        assert_eq!(m.to_wire(), [0x7F, 0, 0x7F, 0, 0x7F, 0, 0x7F, 0, 0x7F, 0, 0x7F, 0]);
        let delay_mix = TonexKnobTarget { block: FX_DELAY as u8, pidx: 2 };
        m.assign(1, 1, delay_mix);
        m.assign(0, 2, TonexKnobTarget { block: FX_DRIVE as u8, pidx: 0 });
        assert_eq!(TonexKnobMap::from_wire(&m.to_wire()), m);
        m.assign(0, 0, delay_mix); // moves, not duplicates
        assert_eq!(m.knob_of(delay_mix), Some((0, 0)));
        assert_eq!(m.layers[1][1], None);
        // Out-of-range bytes from the wire fall back to the built-in job.
        let mut w = m.to_wire();
        w[4] = 40;
        assert_eq!(TonexKnobMap::from_wire(&w).layers[0][2], None);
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
                    { "architecture": "WaveNet", "weights": weights }
                ]
            },
            "weights": []
        });
        let found = find_a2lite_in_json(&doc).expect("should find 1871-weight A2-Lite submodel");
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
    #[ignore = "requires live ToneX One running NAM A2-Lite firmware over USB"]
    fn live_hardware_smoke_test() {
        let mut dev = TonexMidi::connect(Arc::new(|| {})).expect("connect to live ToneX One");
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

        let namb = std::path::Path::new(r"C:\AIdev\ToneX One\nam-a2\deps\tone3000-embedded\weights\a2lite.namb");
        let (name, weights) = extract_a2lite_weights(namb).expect("parse a2lite.namb");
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
}
