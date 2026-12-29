//! Per-preset gapless Scenes / Snapshots (`0x6B 0x0E` / `0x53 0x0E`, FW v1.4.40+).
//!
//! Each preset supports 1..=4 scenes sharing the preset's loaded NAM 1/2 captures and Cab 1/2 IRs
//! so scene switches execute in < 0.1 ms with zero audio dropout and preserved Delay/Reverb trails.
//!
//! Binary layout of [`TonexSceneSnap`] matches `scene_snap_t` (`fw/scenes.h`, 272 bytes exact)
//! byte-for-byte, transported over SysEx as two 136-byte raw halves packed into 156 7-bit bytes each.

use crate::tonex::{
    default_fx_blocks, slot_with_opt_hi, TonexCabMicCfg, TonexEvent, TonexFxBlock, TonexFxToneCfg,
    TonexSplitCfg, FX_NUM_BLOCKS, FX_OUT_VOL_UNITY, SYSEX_V16_CMD,
};
use crate::tonex_proto::{pedal_name, wrap_slot_ext};
use serde::{Deserialize, Serialize};

const TEMPO_FREE: u8 = 0;
const TEMPO_DIV_COUNT: usize = 7;

/// First firmware supporting per-preset gapless Scenes (`0x6B 0x0E` / `PROTO_FEAT_SCENES`).
pub const SCENES_FW: (u8, u8, u8) = (1, 4, 40);
/// First firmware supporting atomic `SELECT_SLOT_SCENE` (op 7), `SET_STARTUP_SCENE` (op 8),
/// and onboard MIDI `MM_ACT_SELECT_SLOT_SCENE` (action 33).
pub const SCENES_SLOT_JUMP_FW: (u8, u8, u8) = (1, 4, 41);
/// `0x6B` / `0x53` sub-command for Scenes.
pub const V16_SUB_SCENES: u8 = 0x0E;

pub const SCENE_MAX_COUNT: usize = 4;
pub const SCENE_EXTRA_COUNT: usize = SCENE_MAX_COUNT - 1;
pub const SCENE_MAGIC: u8 = 0x5C;
pub const SCENE_NAME_LEN: usize = 11;
pub const SCENE_ORDER_PACKED: usize = 7;
pub const SCENE_LANE_PACKED: usize = 4;
pub const SCENE_TEMPO_PACKED: usize = 7;
pub const SCENE_SNAP_BYTES: usize = 272;
pub const SCENE_PART_RAW: usize = 136;
pub const SCENE_PART_WIRE: usize = 156;

const FX_TONE_MAGIC: u8 = 0x54;
const EQ_CUT_MAGIC: u8 = 0x43;
const EQ_FLAG_VALID: u8 = 0x40;

pub const SCENE_OP_META_GET: u8 = 0;
pub const SCENE_OP_SELECT_LIVE: u8 = 1;
pub const SCENE_OP_ADD_DUPLICATE: u8 = 2;
pub const SCENE_OP_DELETE: u8 = 3;
pub const SCENE_OP_RENAME: u8 = 4;
pub const SCENE_OP_GET_PART: u8 = 5;
pub const SCENE_OP_SET_PART: u8 = 6;
pub const SCENE_OP_SELECT_SLOT_SCENE: u8 = 7;
pub const SCENE_OP_SET_STARTUP_SCENE: u8 = 8;

const HEADER: [u8; 4] = [0xF0, 0x7D, 0x4E, 0x32];

fn default_chain_order() -> [u8; FX_NUM_BLOCKS] {
    [0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13]
}

fn default_fx_out_vol() -> [u8; FX_NUM_BLOCKS] {
    [FX_OUT_VOL_UNITY; FX_NUM_BLOCKS]
}

fn default_eq_cuts() -> [u8; 2] {
    [0, 127]
}

fn default_mid_cc() -> u8 {
    64
}

fn default_vol_cc() -> u8 {
    100
}

/// Default 10-band Multi-band EQ wire block (`fw/fx.c: fx_eq_ext_default`, 32 bytes).
pub fn default_eq_ext_bytes() -> [u8; 32] {
    const FREQ_CC: [u8; 10] = [9, 21, 34, 46, 59, 72, 84, 97, 110, 122];
    const Q_CC: u8 = 42;
    let mut b = [0u8; 32];
    for (i, &f) in FREQ_CC.iter().enumerate() {
        b[i * 3] = f;
        b[i * 3 + 1] = 64; // 0.0 dB
        b[i * 3 + 2] = Q_CC;
    }
    b[30] = 64; // 0.0 dB output trim
    b[31] = EQ_FLAG_VALID;
    b
}

/// Sanitizes a scene name to printable 7-bit ASCII, max 11 chars (`SCENE_NAME_LEN`).
pub fn sanitize_scene_name(s: &str) -> String {
    pedal_name(s, SCENE_NAME_LEN)
}

/// Default display label for a scene (`"Scene 1"`..`"Scene 4"`) when its custom name is empty.
pub fn scene_display_name(idx: usize, custom: &str) -> String {
    let trimmed = custom.trim();
    if trimmed.is_empty() {
        format!("Scene {}", idx + 1)
    } else {
        trimmed.to_string()
    }
}

/// All per-scene signal-chain parameters (mirrors `scene_snap_t` in `fw/scenes.h`, 272 bytes).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TonexSceneSnap {
    #[serde(default)]
    pub name: String,
    #[serde(default = "default_fx_blocks")]
    pub fx: [TonexFxBlock; FX_NUM_BLOCKS],
    #[serde(default = "default_fx_out_vol")]
    pub fx_out_vol: [u8; FX_NUM_BLOCKS],
    #[serde(default)]
    pub fx_ext_p: [[u8; 4]; FX_NUM_BLOCKS],
    #[serde(default = "default_chain_order")]
    pub chain_order: [u8; FX_NUM_BLOCKS],
    #[serde(default)]
    pub block_lane: [u8; FX_NUM_BLOCKS],
    #[serde(default)]
    pub tempo_div: [u8; FX_NUM_BLOCKS],
    #[serde(default)]
    pub cab_mic: [TonexCabMicCfg; 2],
    #[serde(default)]
    pub split: TonexSplitCfg,
    #[serde(default)]
    pub fx_tone: TonexFxToneCfg,
    #[serde(default = "default_eq_cuts")]
    pub eq_cuts: [u8; 2],
    #[serde(default = "default_mid_cc")]
    pub gain: u8,
    #[serde(default = "default_mid_cc")]
    pub bass: u8,
    #[serde(default = "default_mid_cc")]
    pub mid: u8,
    #[serde(default = "default_mid_cc")]
    pub treble: u8,
    #[serde(default = "default_vol_cc")]
    pub volume: u8,
    #[serde(default)]
    pub preset_flags: u16,
    #[serde(default = "default_eq_ext_bytes")]
    pub eq_ext: [u8; 32],
}

impl Default for TonexSceneSnap {
    fn default() -> Self {
        Self {
            name: String::new(),
            fx: default_fx_blocks(),
            fx_out_vol: default_fx_out_vol(),
            fx_ext_p: [[0; 4]; FX_NUM_BLOCKS],
            chain_order: default_chain_order(),
            block_lane: [0; FX_NUM_BLOCKS],
            tempo_div: [TEMPO_FREE; FX_NUM_BLOCKS],
            cab_mic: [TonexCabMicCfg::default(); 2],
            split: TonexSplitCfg::default(),
            fx_tone: TonexFxToneCfg::default(),
            eq_cuts: default_eq_cuts(),
            gain: 64,
            bass: 64,
            mid: 64,
            treble: 64,
            volume: 100,
            preset_flags: 0,
            eq_ext: default_eq_ext_bytes(),
        }
    }
}

fn sanitize_order(order: [u8; FX_NUM_BLOCKS]) -> [u8; FX_NUM_BLOCKS] {
    let mut mask = 0u16;
    for &b in &order {
        if (b as usize) >= FX_NUM_BLOCKS || (mask & (1u16 << b)) != 0 {
            return default_chain_order();
        }
        mask |= 1u16 << b;
    }
    order
}

fn pack_order(order: &[u8; FX_NUM_BLOCKS]) -> [u8; SCENE_ORDER_PACKED] {
    let clean = sanitize_order(*order);
    let mut out = [0u8; SCENE_ORDER_PACKED];
    for i in 0..SCENE_ORDER_PACKED {
        out[i] = (clean[i * 2] & 0x0F) | ((clean[i * 2 + 1] & 0x0F) << 4);
    }
    out
}

fn unpack_order(packed: &[u8]) -> [u8; FX_NUM_BLOCKS] {
    let mut out = [0u8; FX_NUM_BLOCKS];
    let mut mask = 0u16;
    for i in 0..SCENE_ORDER_PACKED {
        let a = packed[i] & 0x0F;
        let b = (packed[i] >> 4) & 0x0F;
        if (a as usize) >= FX_NUM_BLOCKS
            || (b as usize) >= FX_NUM_BLOCKS
            || a == b
            || (mask & ((1u16 << a) | (1u16 << b))) != 0
        {
            return default_chain_order();
        }
        mask |= (1u16 << a) | (1u16 << b);
        out[i * 2] = a;
        out[i * 2 + 1] = b;
    }
    out
}

fn pack_lanes(lanes: &[u8; FX_NUM_BLOCKS]) -> [u8; SCENE_LANE_PACKED] {
    let mut out = [0u8; SCENE_LANE_PACKED];
    for (i, &l) in lanes.iter().enumerate() {
        out[i >> 2] |= (l & 0x03) << ((i & 3) * 2);
    }
    out
}

fn unpack_lanes(packed: &[u8]) -> [u8; FX_NUM_BLOCKS] {
    let mut out = [0u8; FX_NUM_BLOCKS];
    for (i, dst) in out.iter_mut().enumerate() {
        *dst = (packed[i >> 2] >> ((i & 3) * 2)) & 0x03;
    }
    out
}

fn valid_tempo_div(d: u8) -> u8 {
    if (d as usize) < TEMPO_DIV_COUNT { d } else { TEMPO_FREE }
}

fn pack_tempo(divs: &[u8; FX_NUM_BLOCKS]) -> [u8; SCENE_TEMPO_PACKED] {
    let mut out = [0u8; SCENE_TEMPO_PACKED];
    for i in 0..SCENE_TEMPO_PACKED {
        let a = valid_tempo_div(divs[i * 2]) & 0x0F;
        let b = valid_tempo_div(divs[i * 2 + 1]) & 0x0F;
        out[i] = a | (b << 4);
    }
    out
}

fn unpack_tempo(packed: &[u8]) -> [u8; FX_NUM_BLOCKS] {
    let mut out = [TEMPO_FREE; FX_NUM_BLOCKS];
    for i in 0..SCENE_TEMPO_PACKED {
        out[i * 2] = valid_tempo_div(packed[i] & 0x0F);
        out[i * 2 + 1] = valid_tempo_div((packed[i] >> 4) & 0x0F);
    }
    out
}

impl TonexSceneSnap {
    pub fn sanitized(mut self) -> Self {
        self.name = sanitize_scene_name(&self.name);
        for b in &mut self.fx {
            b.model &= 0x7F;
            for p in &mut b.p {
                *p &= 0x7F;
            }
        }
        for v in &mut self.fx_out_vol {
            *v &= 0x7F;
        }
        for row in &mut self.fx_ext_p {
            for v in row {
                *v &= 0x7F;
            }
        }
        self.chain_order = sanitize_order(self.chain_order);
        for l in &mut self.block_lane {
            *l &= 0x03;
        }
        for d in &mut self.tempo_div {
            *d = valid_tempo_div(*d);
        }
        self.split.split_type &= 1;
        self.split.xover_cc &= 0x7F;
        self.split.level_a &= 0x7F;
        self.split.level_b &= 0x7F;
        self.split.pan_a &= 0x7F;
        self.split.pan_b &= 0x7F;
        self.split.flags &= 1;
        self.split.blend_cc &= 0x7F;
        self.fx_tone.dly_lo_cc &= 0x7F;
        self.fx_tone.dly_hi_cc &= 0x7F;
        self.fx_tone.rev_lo_cc &= 0x7F;
        self.fx_tone.rev_hi_cc &= 0x7F;
        self.fx_tone.flags &= 0x7F;
        self.fx_tone.dly_duck_cc &= 0x7F;
        self.fx_tone.frz_motion_cc &= 0x7F;
        self.fx_tone.rev_ext &= 0x0F;
        self.eq_cuts[0] &= 0x7F;
        self.eq_cuts[1] &= 0x7F;
        self.gain &= 0x7F;
        self.bass &= 0x7F;
        self.mid &= 0x7F;
        self.treble &= 0x7F;
        self.volume &= 0x7F;
        self.fx[crate::tonex::FX_NAM1].p[0] = self.gain;
        self.fx[crate::tonex::FX_EQ].p[0] = self.bass;
        self.fx[crate::tonex::FX_EQ].p[1] = self.mid;
        self.fx[crate::tonex::FX_EQ].p[2] = self.treble;
        if (self.eq_ext[31] & EQ_FLAG_VALID) == 0 {
            self.eq_ext = default_eq_ext_bytes();
        }
        self
    }

    /// Serializes into the exact 272-byte `scene_snap_t` layout (`fw/scenes.h`).
    pub fn to_raw(&self) -> [u8; SCENE_SNAP_BYTES] {
        let s = self.clone().sanitized();
        let mut raw = [0u8; SCENE_SNAP_BYTES];
        // 0..12: name
        let nb = s.name.as_bytes();
        let nlen = nb.len().min(SCENE_NAME_LEN);
        raw[..nlen].copy_from_slice(&nb[..nlen]);
        // 12..96: fx[14] (6 bytes each)
        for (i, b) in s.fx.iter().enumerate() {
            let off = 12 + i * 6;
            raw[off] = u8::from(b.enabled);
            raw[off + 1] = b.model & 0x7F;
            raw[off + 2] = b.p[0] & 0x7F;
            raw[off + 3] = b.p[1] & 0x7F;
            raw[off + 4] = b.p[2] & 0x7F;
            raw[off + 5] = b.p[3] & 0x7F;
        }
        // 96..110: fx_out_vol[14]
        raw[96..110].copy_from_slice(&s.fx_out_vol);
        // 110..166: fx_ext_p[14][4]
        for (i, row) in s.fx_ext_p.iter().enumerate() {
            raw[110 + i * 4..110 + i * 4 + 4].copy_from_slice(row);
        }
        // 166..173: order_packed[7]
        raw[166..173].copy_from_slice(&pack_order(&s.chain_order));
        // 173..177: lane_packed[4]
        raw[173..177].copy_from_slice(&pack_lanes(&s.block_lane));
        // 177..184: tempo_packed[7]
        raw[177..184].copy_from_slice(&pack_tempo(&s.tempo_div));
        // 184..208: cab_mic[2] (12 bytes each)
        for (c, m) in s.cab_mic.iter().enumerate() {
            let off = 184 + c * 12;
            raw[off] = m.mic1_type;
            raw[off + 1] = m.mic1_pos;
            raw[off + 2] = m.mic1_angle;
            raw[off + 3] = m.mic1_dist;
            raw[off + 4] = m.mic2_type;
            raw[off + 5] = m.mic2_pos;
            raw[off + 6] = m.mic2_angle;
            raw[off + 7] = m.mic2_dist;
            raw[off + 8] = m.mic_blend;
            raw[off + 9] = m.mic2_phase;
            raw[off + 10] = m.room_mix;
            raw[off + 11] = m.flags;
        }
        // 208..217: split (9 bytes)
        raw[208] = u8::from(s.split.enabled);
        raw[209] = s.split.split_type & 1;
        raw[210] = s.split.xover_cc & 0x7F;
        raw[211] = s.split.level_a & 0x7F;
        raw[212] = s.split.level_b & 0x7F;
        raw[213] = s.split.pan_a & 0x7F;
        raw[214] = s.split.pan_b & 0x7F;
        raw[215] = s.split.flags & 1;
        raw[216] = s.split.blend_cc & 0x7F;
        // 217..225: fx_tone (8 bytes)
        raw[217] = FX_TONE_MAGIC;
        raw[218] = s.fx_tone.dly_lo_cc & 0x7F;
        raw[219] = s.fx_tone.dly_hi_cc & 0x7F;
        raw[220] = s.fx_tone.rev_lo_cc & 0x7F;
        raw[221] = s.fx_tone.rev_hi_cc & 0x7F;
        raw[222] = s.fx_tone.flags & 0x7F;
        raw[223] = s.fx_tone.dly_duck_cc & 0x7F;
        raw[224] = s.fx_tone.frz_motion_cc & 0x7F;
        // 225..229: eq_cut (4 bytes)
        raw[225] = EQ_CUT_MAGIC;
        raw[226] = s.eq_cuts[0] & 0x7F;
        raw[227] = s.eq_cuts[1] & 0x7F;
        raw[228] = 0;
        // 229..237: gain..flags_hi
        raw[229] = s.gain & 0x7F;
        raw[230] = s.bass & 0x7F;
        raw[231] = s.mid & 0x7F;
        raw[232] = s.treble & 0x7F;
        raw[233] = s.volume & 0x7F;
        raw[234] = s.fx_tone.rev_ext & 0x0F;
        raw[235] = (s.preset_flags & 0xFF) as u8;
        raw[236] = ((s.preset_flags >> 8) & 0xFF) as u8;
        // 237..269: eq_ext (32 bytes)
        raw[237..269].copy_from_slice(&s.eq_ext);
        // 269..272: rsv[3] = 0
        raw
    }

    /// Deserializes from the exact 272-byte `scene_snap_t` layout (`fw/scenes.h`).
    pub fn from_raw(raw: &[u8; SCENE_SNAP_BYTES]) -> Self {
        let name_end = raw[..SCENE_NAME_LEN]
            .iter()
            .position(|&b| b == 0)
            .unwrap_or(SCENE_NAME_LEN);
        let name = sanitize_scene_name(&String::from_utf8_lossy(&raw[..name_end]));

        let mut fx = default_fx_blocks();
        for (i, b) in fx.iter_mut().enumerate() {
            let off = 12 + i * 6;
            b.enabled = raw[off] != 0;
            b.model = raw[off + 1] & 0x7F;
            b.p = [
                raw[off + 2] & 0x7F,
                raw[off + 3] & 0x7F,
                raw[off + 4] & 0x7F,
                raw[off + 5] & 0x7F,
            ];
        }
        let mut fx_out_vol = [FX_OUT_VOL_UNITY; FX_NUM_BLOCKS];
        fx_out_vol.copy_from_slice(&raw[96..110]);
        let mut fx_ext_p = [[0u8; 4]; FX_NUM_BLOCKS];
        for (i, row) in fx_ext_p.iter_mut().enumerate() {
            row.copy_from_slice(&raw[110 + i * 4..110 + i * 4 + 4]);
        }
        let chain_order = unpack_order(&raw[166..173]);
        let block_lane = unpack_lanes(&raw[173..177]);
        let tempo_div = unpack_tempo(&raw[177..184]);

        let mut cab_mic = [TonexCabMicCfg::default(); 2];
        for (c, m) in cab_mic.iter_mut().enumerate() {
            let off = 184 + c * 12;
            m.mic1_type = raw[off];
            m.mic1_pos = raw[off + 1];
            m.mic1_angle = raw[off + 2];
            m.mic1_dist = raw[off + 3];
            m.mic2_type = raw[off + 4];
            m.mic2_pos = raw[off + 5];
            m.mic2_angle = raw[off + 6];
            m.mic2_dist = raw[off + 7];
            m.mic_blend = raw[off + 8];
            m.mic2_phase = raw[off + 9];
            m.room_mix = raw[off + 10];
            m.flags = raw[off + 11];
        }

        let split = TonexSplitCfg {
            enabled: raw[208] != 0,
            split_type: raw[209] & 1,
            xover_cc: raw[210] & 0x7F,
            level_a: raw[211] & 0x7F,
            level_b: raw[212] & 0x7F,
            pan_a: raw[213] & 0x7F,
            pan_b: raw[214] & 0x7F,
            flags: raw[215] & 1,
            blend_cc: raw[216] & 0x7F,
        };

        let fx_tone = TonexFxToneCfg {
            dly_lo_cc: raw[218] & 0x7F,
            dly_hi_cc: raw[219] & 0x7F,
            rev_lo_cc: raw[220] & 0x7F,
            rev_hi_cc: raw[221] & 0x7F,
            flags: raw[222] & 0x7F,
            dly_duck_cc: raw[223] & 0x7F,
            frz_motion_cc: raw[224] & 0x7F,
            rev_ext: raw[234] & 0x0F,
        };
        let eq_cuts = [raw[226] & 0x7F, raw[227] & 0x7F];
        let preset_flags = u16::from(raw[235]) | (u16::from(raw[236]) << 8);
        let mut eq_ext = [0u8; 32];
        eq_ext.copy_from_slice(&raw[237..269]);

        Self {
            name,
            fx,
            fx_out_vol,
            fx_ext_p,
            chain_order,
            block_lane,
            tempo_div,
            cab_mic,
            split,
            fx_tone,
            eq_cuts,
            gain: raw[229] & 0x7F,
            bass: raw[230] & 0x7F,
            mid: raw[231] & 0x7F,
            treble: raw[232] & 0x7F,
            volume: raw[233] & 0x7F,
            preset_flags,
            eq_ext,
        }
        .sanitized()
    }
}

/// Per-preset scene bank (1..=4 scenes).
///
/// Legacy presets without `scenes` in JSON deserialize to a 1-scene default bank (empty `scenes`
/// vec, `count = 1`, `active = 0`) so Scene 1 transparently represents the preset's base fields.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TonexSceneBank {
    #[serde(default = "default_scene_count")]
    pub count: u8,
    #[serde(default)]
    pub active: u8,
    /// Snapshots for scenes `0..count`. When `count == 1` and `scenes` is empty or holds 1 unnamed
    /// snap, the preset's top-level fields are authoritative for Scene 1.
    #[serde(default)]
    pub scenes: Vec<TonexSceneSnap>,
}

fn default_scene_count() -> u8 {
    1
}

impl Default for TonexSceneBank {
    fn default() -> Self {
        Self { count: 1, active: 0, scenes: Vec::new() }
    }
}

impl TonexSceneBank {
    /// True when the preset has only a single unnamed scene (so JSON omits the `scenes` field).
    pub fn is_single_unnamed(&self) -> bool {
        self.count <= 1
            && self.active == 0
            && self.scenes.first().is_none_or(|s| s.name.trim().is_empty())
    }

    pub fn count_clamped(&self) -> usize {
        (self.count as usize).clamp(1, SCENE_MAX_COUNT)
    }

    pub fn active_clamped(&self) -> usize {
        let c = self.count_clamped();
        let a = self.active as usize;
        if a < c { a } else { 0 }
    }

    pub fn scene_name(&self, idx: usize) -> &str {
        self.scenes.get(idx).map(|s| s.name.as_str()).unwrap_or("")
    }

    pub fn display_name(&self, idx: usize) -> String {
        scene_display_name(idx, self.scene_name(idx))
    }

    /// Ensures `scenes.len() == count` (1..=4), cloning `fallback` for missing entries and clamping `active`.
    pub fn normalize(&mut self, fallback: &TonexSceneSnap) {
        let c = (self.count as usize).clamp(1, SCENE_MAX_COUNT);
        self.count = c as u8;
        if self.scenes.len() > c {
            self.scenes.truncate(c);
        }
        while self.scenes.len() < c {
            let mut s = fallback.clone().sanitized();
            if !self.scenes.is_empty() {
                s.name.clear();
            }
            self.scenes.push(s);
        }
        for s in &mut self.scenes {
            *s = s.clone().sanitized();
        }
        if (self.active as usize) >= c {
            self.active = 0;
        }
    }
}

/// 7-bit SysEx packing matching `fw/scenes.c: scene_pack_7bit`.
pub fn pack_7bit(raw: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(raw.len() + raw.len().div_ceil(7));
    for chunk in raw.chunks(7) {
        let mut msb = 0u8;
        for (k, &b) in chunk.iter().enumerate() {
            if (b & 0x80) != 0 {
                msb |= 1u8 << k;
            }
        }
        out.push(msb);
        for &b in chunk {
            out.push(b & 0x7F);
        }
    }
    out
}

/// 7-bit SysEx unpacking matching `fw/scenes.c: scene_unpack_7bit`.
pub fn unpack_7bit(wire: &[u8], raw_len: usize) -> Option<Vec<u8>> {
    let mut raw = Vec::with_capacity(raw_len);
    let mut wi = 0usize;
    let mut i = 0usize;
    while i < raw_len {
        let cnt = (raw_len - i).min(7);
        if wi + 1 + cnt > wire.len() {
            return None;
        }
        let msb = wire[wi] & 0x7F;
        for k in 0..cnt {
            let b = (wire[wi + 1 + k] & 0x7F) | (((msb >> k) & 1) << 7);
            raw.push(b);
        }
        wi += 1 + cnt;
        i += cnt;
    }
    Some(raw)
}

fn build_scenes_msg(slot: Option<u8>, op: u8, rest: &[u8]) -> Vec<u8> {
    let slot_lo = slot.map(|s| s & 0x7F).unwrap_or(0x7F);
    let mut inner = Vec::with_capacity(3 + rest.len());
    inner.push(V16_SUB_SCENES);
    inner.push(op & 0x7F);
    inner.push(slot_lo);
    inner.extend(rest.iter().map(|b| b & 0x7F));
    if let Some(s) = slot.filter(|&s| s >= 127) {
        wrap_slot_ext(s as usize, SYSEX_V16_CMD, &inner)
    } else {
        let mut msg = Vec::with_capacity(6 + inner.len());
        msg.extend_from_slice(&HEADER);
        msg.push(SYSEX_V16_CMD);
        msg.extend_from_slice(&inner);
        msg.push(0xF7);
        msg
    }
}

fn build_scenes_live_msg(op: u8, rest: &[u8]) -> Vec<u8> {
    let mut msg = Vec::with_capacity(8 + rest.len());
    msg.extend_from_slice(&HEADER);
    msg.push(SYSEX_V16_CMD);
    msg.push(V16_SUB_SCENES);
    msg.push(op & 0x7F);
    msg.extend(rest.iter().map(|b| b & 0x7F));
    msg.push(0xF7);
    msg
}

/// `0x6B 0x0E 0x00 <slot_lo7>` (wrapped in `0x6A` for slot >= 127).
pub fn v16_scenes_meta_get_msg(slot: Option<u8>) -> Vec<u8> {
    build_scenes_msg(slot, SCENE_OP_META_GET, &[])
}

/// `0x6B 0x0E 0x01 <scene_idx>`.
pub fn v16_scene_select_msg(scene_idx: u8) -> Vec<u8> {
    build_scenes_live_msg(SCENE_OP_SELECT_LIVE, &[scene_idx.min((SCENE_MAX_COUNT - 1) as u8)])
}

/// `0x6B 0x0E 0x02 <src_idx>`.
pub fn v16_scene_add_msg(src_idx: u8) -> Vec<u8> {
    build_scenes_live_msg(SCENE_OP_ADD_DUPLICATE, &[src_idx.min((SCENE_MAX_COUNT - 1) as u8)])
}

/// `0x6B 0x0E 0x03 <scene_idx>`.
pub fn v16_scene_delete_msg(scene_idx: u8) -> Vec<u8> {
    build_scenes_live_msg(SCENE_OP_DELETE, &[scene_idx.min((SCENE_MAX_COUNT - 1) as u8)])
}

/// `0x6B 0x0E 0x04 <slot_lo7> <scene_idx> <11B name>`.
pub fn v16_scene_rename_msg(slot: Option<u8>, scene_idx: u8, name: &str) -> Vec<u8> {
    let clean = sanitize_scene_name(name);
    let mut rest = [0u8; 1 + SCENE_NAME_LEN];
    rest[0] = scene_idx.min((SCENE_MAX_COUNT - 1) as u8);
    let bytes = clean.as_bytes();
    let n = bytes.len().min(SCENE_NAME_LEN);
    rest[1..1 + n].copy_from_slice(&bytes[..n]);
    build_scenes_msg(slot, SCENE_OP_RENAME, &rest)
}

/// `0x6B 0x0E 0x05 <slot_lo7> <scene_idx> <part 0|1>`.
pub fn v16_scene_part_get_msg(slot: Option<u8>, scene_idx: u8, part: u8) -> Vec<u8> {
    build_scenes_msg(
        slot,
        SCENE_OP_GET_PART,
        &[scene_idx.min((SCENE_MAX_COUNT - 1) as u8), part & 1],
    )
}

/// `0x6B 0x0E 0x06 <slot_lo7> <scene_idx> <part 0|1> <count> <active> <156B 7-bit packed half>`.
pub fn v16_scene_part_set_msg(
    slot: Option<u8>,
    scene_idx: u8,
    part: u8,
    count: u8,
    active: u8,
    raw_half: &[u8; SCENE_PART_RAW],
) -> Vec<u8> {
    let wire = pack_7bit(raw_half);
    debug_assert_eq!(wire.len(), SCENE_PART_WIRE);
    let mut rest = Vec::with_capacity(4 + SCENE_PART_WIRE);
    rest.push(scene_idx.min((SCENE_MAX_COUNT - 1) as u8));
    rest.push(part & 1);
    rest.push(count.clamp(1, SCENE_MAX_COUNT as u8));
    rest.push(active.min((SCENE_MAX_COUNT - 1) as u8));
    rest.extend_from_slice(&wire);
    build_scenes_msg(slot, SCENE_OP_SET_PART, &rest)
}

/// `0x6B 0x0E 0x07 <slot_lo7> <scene_idx>` (wrapped in `0x6A` for slot >= 127).
/// Atomically switches to `slot` directly on `scene_idx` (or gaplessly switches scene if already on `slot`).
pub fn v16_scene_select_slot_msg(slot: u8, scene_idx: u8) -> Vec<u8> {
    build_scenes_msg(
        Some(slot),
        SCENE_OP_SELECT_SLOT_SCENE,
        &[scene_idx.min((SCENE_MAX_COUNT - 1) as u8)],
    )
}

/// `0x6B 0x0E 0x08 <slot_lo7> <scene_idx>` (wrapped in `0x6A` for slot >= 127).
/// Updates `slot`'s saved Startup Scene without changing live playback or active slot.
pub fn v16_scene_set_startup_msg(slot: u8, scene_idx: u8) -> Vec<u8> {
    build_scenes_msg(
        Some(slot),
        SCENE_OP_SET_STARTUP_SCENE,
        &[scene_idx.min((SCENE_MAX_COUNT - 1) as u8)],
    )
}

/// Decodes a `SYSEX_V16_REP` (`0x53`) payload starting at `p[0] == V16_SUB_SCENES` (`0x0E`).
pub fn parse_v16_scenes_reply(p: &[u8]) -> Option<TonexEvent> {
    if p.len() < 3 || p[0] != V16_SUB_SCENES {
        return None;
    }
    let decode_target = |slot_lo: u8, opt_hi: Option<u8>| -> Option<u8> {
        if let Some(hi) = opt_hi {
            Some(slot_with_opt_hi(slot_lo, Some(hi)))
        } else if (slot_lo & 0x7F) == 0x7F {
            None
        } else {
            Some(slot_lo & 0x7F)
        }
    };
    let op = p[1] & 0x7F;
    match op {
        SCENE_OP_META_GET if p.len() >= 5 + SCENE_MAX_COUNT * SCENE_NAME_LEN => {
            // p = [0x0E, 0, slot_lo, count, active, 44B names, opt_slot_hi]
            let target = decode_target(p[2], p.get(5 + SCENE_MAX_COUNT * SCENE_NAME_LEN).copied());
            let count = (p[3] & 0x7F).clamp(1, SCENE_MAX_COUNT as u8);
            let active = (p[4] & 0x7F).min(count - 1);
            let mut names: [String; SCENE_MAX_COUNT] = Default::default();
            for (i, dst) in names.iter_mut().enumerate() {
                let start = 5 + i * SCENE_NAME_LEN;
                let slice = &p[start..start + SCENE_NAME_LEN];
                let end = slice.iter().position(|&b| b == 0).unwrap_or(SCENE_NAME_LEN);
                *dst = sanitize_scene_name(&String::from_utf8_lossy(&slice[..end]));
            }
            Some(TonexEvent::V16ScenesMeta { target, count, active, names })
        }
        SCENE_OP_SELECT_LIVE if p.len() >= 4 => {
            // p = [0x0E, 1, active, count]
            let count = (p[3] & 0x7F).clamp(1, SCENE_MAX_COUNT as u8);
            let active = (p[2] & 0x7F).min(count - 1);
            Some(TonexEvent::V16SceneSelected { active, count })
        }
        SCENE_OP_GET_PART if p.len() >= 7 + SCENE_PART_WIRE => {
            // p = [0x0E, 5, slot_lo, scene, part, count, active, 156B wire, opt_slot_hi]
            let target = decode_target(p[2], p.get(7 + SCENE_PART_WIRE).copied());
            let scene = (p[3] & 0x7F).min((SCENE_MAX_COUNT - 1) as u8);
            let part = p[4] & 1;
            let count = (p[5] & 0x7F).clamp(1, SCENE_MAX_COUNT as u8);
            let active = (p[6] & 0x7F).min(count - 1);
            let raw = unpack_7bit(&p[7..7 + SCENE_PART_WIRE], SCENE_PART_RAW)?;
            let mut data = [0u8; SCENE_PART_RAW];
            data.copy_from_slice(&raw);
            Some(TonexEvent::V16ScenePart { target, scene, part, count, active, data })
        }
        SCENE_OP_SET_PART if p.len() >= 6 => {
            // p = [0x0E, 6, slot_lo, scene, part, ok, opt_slot_hi]
            // Firmware encodes ok = 1 for success, 0 for failure (`main.c:handle_v16_scenes`).
            let target = decode_target(p[2], p.get(6).copied());
            let scene = (p[3] & 0x7F).min((SCENE_MAX_COUNT - 1) as u8);
            let part = p[4] & 1;
            let ok = p[5] != 0;
            Some(TonexEvent::V16SceneSetAck { target, scene, part, ok })
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tonex::{parse_incoming, SYSEX_V16_REP};

    #[test]
    fn scene_snap_272b_roundtrip_and_7bit_wire() {
        let mut s = TonexSceneSnap::default();
        s.name = "Lead Boost".into();
        s.fx[2].enabled = true;
        s.fx[2].model = 0x1A;
        s.fx[2].p = [12, 34, 56, 78];
        s.fx_out_vol[7] = 110;
        s.fx_ext_p[7] = [1, 2, 3, 4];
        s.chain_order = [13, 12, 11, 10, 9, 8, 7, 6, 5, 4, 3, 2, 1, 0];
        s.block_lane = [0, 1, 2, 3, 0, 1, 2, 3, 0, 1, 2, 3, 1, 2];
        s.tempo_div[7] = 3;
        s.cab_mic[0].mic1_type = 4;
        s.cab_mic[1].flags = 0x35;
        s.split.enabled = true;
        s.split.blend_cc = 99;
        s.fx_tone.dly_lo_cc = 40;
        s.fx_tone.rev_ext = 2;
        s.eq_cuts = [22, 108];
        s.gain = 91;
        s.bass = 55;
        s.mid = 77;
        s.treble = 82;
        s.volume = 115;
        s.preset_flags = 0x000B;
        s.eq_ext[1] = 88;
        s.eq_ext[30] = 70;

        let raw = s.to_raw();
        assert_eq!(raw.len(), SCENE_SNAP_BYTES);
        assert_eq!(raw[217], FX_TONE_MAGIC);
        assert_eq!(raw[225], EQ_CUT_MAGIC);
        assert_eq!(raw[269..272], [0, 0, 0]);
        let back = TonexSceneSnap::from_raw(&raw);
        assert_eq!(back, s.clone().sanitized());
        assert_eq!(back.fx[crate::tonex::FX_NAM1].p[0], 91);
        assert_eq!(&back.fx[crate::tonex::FX_EQ].p[0..3], &[55, 77, 82]);

        let w0 = pack_7bit(&raw[..SCENE_PART_RAW]);
        let w1 = pack_7bit(&raw[SCENE_PART_RAW..]);
        assert_eq!(w0.len(), SCENE_PART_WIRE);
        assert_eq!(w1.len(), SCENE_PART_WIRE);
        assert!(w0.iter().all(|&b| b < 0x80));
        assert!(w1.iter().all(|&b| b < 0x80));
        let u0 = unpack_7bit(&w0, SCENE_PART_RAW).unwrap();
        let u1 = unpack_7bit(&w1, SCENE_PART_RAW).unwrap();
        let mut combined = [0u8; SCENE_SNAP_BYTES];
        combined[..SCENE_PART_RAW].copy_from_slice(&u0);
        combined[SCENE_PART_RAW..].copy_from_slice(&u1);
        assert_eq!(combined, raw);
    }

    #[test]
    fn scenes_sysex_builders_and_parsers_extended_slots() {
        assert_eq!(
            v16_scenes_meta_get_msg(None),
            vec![0xF0, 0x7D, 0x4E, 0x32, SYSEX_V16_CMD, V16_SUB_SCENES, 0, 0x7F, 0xF7]
        );
        assert_eq!(
            v16_scenes_meta_get_msg(Some(149)),
            vec![0xF0, 0x7D, 0x4E, 0x32, 0x6A, 21, 1, SYSEX_V16_CMD, V16_SUB_SCENES, 0, 21, 0xF7]
        );
        assert_eq!(
            v16_scene_select_msg(2),
            vec![0xF0, 0x7D, 0x4E, 0x32, SYSEX_V16_CMD, V16_SUB_SCENES, 1, 2, 0xF7]
        );
        assert_eq!(
            v16_scene_select_slot_msg(4, 2),
            vec![0xF0, 0x7D, 0x4E, 0x32, SYSEX_V16_CMD, V16_SUB_SCENES, 7, 4, 2, 0xF7]
        );
        assert_eq!(
            v16_scene_select_slot_msg(149, 3),
            vec![0xF0, 0x7D, 0x4E, 0x32, 0x6A, 21, 1, SYSEX_V16_CMD, V16_SUB_SCENES, 7, 21, 3, 0xF7]
        );
        assert_eq!(
            v16_scene_set_startup_msg(4, 1),
            vec![0xF0, 0x7D, 0x4E, 0x32, SYSEX_V16_CMD, V16_SUB_SCENES, 8, 4, 1, 0xF7]
        );
        assert_eq!(
            v16_scene_set_startup_msg(149, 2),
            vec![0xF0, 0x7D, 0x4E, 0x32, 0x6A, 21, 1, SYSEX_V16_CMD, V16_SUB_SCENES, 8, 21, 2, 0xF7]
        );

        // Parse META_GET reply for slot 149 (lo=21, hi=1)
        let mut meta = vec![0xF0, 0x7D, 0x4E, 0x32, SYSEX_V16_REP, V16_SUB_SCENES, 0, 21, 3, 2];
        let mut nbuf = [0u8; SCENE_MAX_COUNT * SCENE_NAME_LEN];
        nbuf[..5].copy_from_slice(b"Clean");
        nbuf[11..17].copy_from_slice(b"Crunch");
        nbuf[22..26].copy_from_slice(b"Lead");
        meta.extend_from_slice(&nbuf);
        meta.push(1); // slot_hi = 1 -> 128 + 21 = 149
        meta.push(0xF7);
        assert_eq!(
            parse_incoming(&meta),
            Some(TonexEvent::V16ScenesMeta {
                target: Some(149),
                count: 3,
                active: 2,
                names: ["Clean".into(), "Crunch".into(), "Lead".into(), String::new()],
            })
        );

        // Parse SELECT_LIVE reply
        let sel = [0xF0, 0x7D, 0x4E, 0x32, SYSEX_V16_REP, V16_SUB_SCENES, 1, 3, 4, 0xF7];
        assert_eq!(
            parse_incoming(&sel),
            Some(TonexEvent::V16SceneSelected { active: 3, count: 4 })
        );

        // Parse GET_PART reply (live) + SET_PART ack (slot 127)
        let snap = TonexSceneSnap::default();
        let raw = snap.to_raw();
        let mut part_msg = vec![0xF0, 0x7D, 0x4E, 0x32, SYSEX_V16_REP, V16_SUB_SCENES, 5, 0x7F, 1, 0, 2, 1];
        part_msg.extend_from_slice(&pack_7bit(&raw[..SCENE_PART_RAW]));
        part_msg.push(0xF7);
        let mut expected_half = [0u8; SCENE_PART_RAW];
        expected_half.copy_from_slice(&raw[..SCENE_PART_RAW]);
        assert_eq!(
            parse_incoming(&part_msg),
            Some(TonexEvent::V16ScenePart {
                target: None,
                scene: 1,
                part: 0,
                count: 2,
                active: 1,
                data: expected_half,
            })
        );

        let ack_127_ok = [0xF0, 0x7D, 0x4E, 0x32, SYSEX_V16_REP, V16_SUB_SCENES, 6, 0x7F, 2, 1, 1, 0, 0xF7];
        assert_eq!(
            parse_incoming(&ack_127_ok),
            Some(TonexEvent::V16SceneSetAck { target: Some(127), scene: 2, part: 1, ok: true })
        );
        let ack_127_fail = [0xF0, 0x7D, 0x4E, 0x32, SYSEX_V16_REP, V16_SUB_SCENES, 6, 0x7F, 2, 1, 0, 0, 0xF7];
        assert_eq!(
            parse_incoming(&ack_127_fail),
            Some(TonexEvent::V16SceneSetAck { target: Some(127), scene: 2, part: 1, ok: false })
        );
    }
}
