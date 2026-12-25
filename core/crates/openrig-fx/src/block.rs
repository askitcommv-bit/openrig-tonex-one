//! The per-block data the DSP families read: the pedal's `fx_block_t` plus the settings the
//! firmware keeps per preset (tone cuts, EQ bands, EQ cuts), which openrig keeps per block.

use crate::dsp::tuner::PitchRead;
use crate::math::Buf;

/// One effect block's knobs, as the pedal stores them (`fx_block_t`): a sub-model and four
/// 0..127 values. The category lives in the block's [`crate::catalog::Family`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct FxBlock {
    pub enabled: bool,
    /// Sub-model 0..7 within the family, 8 the Delay's ninth (amp sims and cabs: the model number).
    pub sub: u8,
    pub p: [u8; 4],
}

impl FxBlock {
    pub const fn new(sub: u8, p: [u8; 4]) -> Self {
        Self { enabled: true, sub, p }
    }
}

/// Delay / Reverb wet cuts, Kill Dry, Gate sidechain and EQ cut slopes (`fx_tone_cfg_t`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct ToneCfg {
    /// 0 = Off, 1..127 → 20..1000 Hz Delay wet Low Cut.
    pub dly_lo_cc: u8,
    /// 127 = Off, 0..126 → 800..16000 Hz Delay wet High Cut.
    pub dly_hi_cc: u8,
    pub rev_lo_cc: u8,
    pub rev_hi_cc: u8,
    /// `TONE_FLAG_*`.
    pub flags: u8,
    /// 0 = Off, 1..127 -> 0..100% Delay wet ducking (v1.3.67).
    #[serde(default)]
    pub dly_duck_cc: u8,
    /// Audio Freeze Motion: 0 = default (25 %), 1..127 -> 0..100 % (v1.3.68).
    #[serde(default)]
    pub frz_motion_cc: u8,
    /// Reverb extras (v1.3.71): bits 0..1 the Shimmer Plate's interval ([`SHIMMER_INTERVALS`]),
    /// bits 2..3 reserved. 0 = +1 octave.
    #[serde(default)]
    pub rev_ext: u8,
}

/// The Shimmer Plate's intervals, in `rev_ext` bit order: name and what it does.
pub const SHIMMER_INTERVALS: [(&str, &str); 4] = [
    ("+1 Oct", "Each pass round the tank adds a copy an octave up: the classic shimmer"),
    ("+5th", "Each pass adds a copy a fifth up: an open, organ-like bloom"),
    ("+1 Oct & +5th", "One half of the tank climbs in octaves, the other in fifths: a big, choral pad"),
    ("-1 Oct", "Each pass adds a copy an octave down: a dark swell under the note"),
];

pub const TONE_FLAG_KILL_DRY: u8 = 0x01;
pub const TONE_FLAG_GATE_SC: u8 = 0x02;
pub const TONE_EQ_LO_SLOPE_SH: u8 = 2;
pub const TONE_EQ_HI_SLOPE_SH: u8 = 4;
/// Compressor hiss guard disabled (bit 6 clear = ON by default).
pub const FX_TONE_FLAG_COMP_NO_HISS: u8 = 0x40;

impl Default for ToneCfg {
    fn default() -> Self {
        Self { dly_lo_cc: 0, dly_hi_cc: 127, rev_lo_cc: 0, rev_hi_cc: 127, flags: 0, dly_duck_cc: 0, frz_motion_cc: 0, rev_ext: 0 }
    }
}

impl ToneCfg {
    /// Firmware `fx_set_tone_cfg` input rule: every byte 7-bit.
    pub fn sanitized(&self) -> Self {
        Self {
            dly_lo_cc: self.dly_lo_cc & 0x7F,
            dly_hi_cc: self.dly_hi_cc & 0x7F,
            rev_lo_cc: self.rev_lo_cc & 0x7F,
            rev_hi_cc: self.rev_hi_cc & 0x7F,
            flags: self.flags & 0x7F,
            dly_duck_cc: self.dly_duck_cc & 0x7F,
            frz_motion_cc: self.frz_motion_cc & 0x7F,
            rev_ext: self.rev_ext & 0x0F,
        }
    }
    /// The Shimmer Plate's interval, an index into [`SHIMMER_INTERVALS`].
    pub fn shimmer_interval(&self) -> u8 {
        self.rev_ext & 3
    }
    pub fn set_shimmer_interval(&mut self, i: u8) {
        self.rev_ext = (self.rev_ext & !3) | (i & 3);
    }
    pub fn kill_dry(&self) -> bool {
        self.flags & TONE_FLAG_KILL_DRY != 0
    }
    pub fn gate_sidechain(&self) -> bool {
        self.flags & TONE_FLAG_GATE_SC != 0
    }
    /// EQ Low Cut slope code (0 = 12 dB/oct, 1 = 6, 2 = 18, 3 = 24).
    pub fn eq_lo_slope(&self) -> u8 {
        (self.flags >> TONE_EQ_LO_SLOPE_SH) & 3
    }
    pub fn eq_hi_slope(&self) -> u8 {
        (self.flags >> TONE_EQ_HI_SLOPE_SH) & 3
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

pub const EQ_EXT_MAX_BANDS: usize = 10;
pub const EQ_FLAG_LOW_SHELF: u8 = 0x01;
pub const EQ_FLAG_HIGH_SHELF: u8 = 0x02;
pub const EQ_FLAG_PARAM5: u8 = 0x04;
pub const EQ_FLAG_VALID: u8 = 0x40;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct EqBand {
    /// 0..127 → 20 Hz .. 20 kHz logarithmic.
    pub freq_cc: u8,
    /// 0..127 → -12 .. +12 dB (64 = 0 dB).
    pub gain_cc: u8,
    /// 0..127 → Q 0.40 .. 10.00 logarithmic.
    pub q_cc: u8,
}

/// Multi-band EQ configuration (`eq_ext_cfg_t`, matches `openrig_core::views::eq_panel::MultiBandEqCfg`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct EqExtCfg {
    pub bands: [EqBand; EQ_EXT_MAX_BANDS],
    /// 0..127 → -12 .. +12 dB output trim (64 = 0 dB).
    pub level_cc: u8,
    pub flags: u8,
}

/// ISO 10-band centres as `freq_cc` (firmware `k_iso10_freq_cc`).
pub const ISO10_FREQ_CC: [u8; EQ_EXT_MAX_BANDS] = [8, 21, 34, 46, 59, 72, 85, 97, 110, 123];

impl Default for EqExtCfg {
    /// Firmware `fx_eq_ext_default`: ISO centres, 0 dB, Q code 50, level 0 dB, valid.
    fn default() -> Self {
        let mut bands = [EqBand::default(); EQ_EXT_MAX_BANDS];
        for (b, f) in bands.iter_mut().zip(ISO10_FREQ_CC) {
            *b = EqBand { freq_cc: f, gain_cc: 64, q_cc: 50 };
        }
        Self { bands, level_cc: 64, flags: EQ_FLAG_VALID }
    }
}

impl EqExtCfg {
    /// Firmware `fx_set_eq_ext` input rule: no VALID flag means defaults; every byte 7-bit.
    pub fn sanitized(&self) -> Self {
        if self.flags & EQ_FLAG_VALID == 0 {
            return Self::default();
        }
        let mut c = *self;
        for b in &mut c.bands {
            b.freq_cc &= 0x7F;
            b.gain_cc &= 0x7F;
            b.q_cc &= 0x7F;
        }
        c.level_cc &= 0x7F;
        c.flags = (self.flags | EQ_FLAG_VALID) & 0x7F;
        c
    }
}

/// EQ block Low Cut / High Cut. lo: 0 = off, 1..127 = 20..600 Hz. hi: 127 = off, 0..126 = 1.5..20 kHz.
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct EqCut {
    pub lo_cc: u8,
    pub hi_cc: u8,
}

impl EqCut {
    /// Firmware `fx_set_eq_cut` input rule: 7-bit.
    pub fn sanitized(&self) -> Self {
        Self { lo_cc: self.lo_cc & 0x7F, hi_cc: self.hi_cc & 0x7F }
    }
}

impl Default for EqCut {
    fn default() -> Self {
        Self { lo_cc: 0, hi_cc: 127 }
    }
}

/// What the engine hands every block for one 48-sample step, besides its own knobs.
#[derive(Clone, Copy)]
pub struct BlockCtx<'a> {
    /// The clean guitar input before the chain (Gate sidechain detector, tuner).
    pub dry: &'a Buf,
    /// Gain already applied to the signal reaching Delay / Reverb (firmware `g_time_lvl`).
    pub time_lvl: f32,
    pub time_lvl_inv: f32,
    /// Delay / Reverb: 1 feeds the input into the effect, 0 lets the tail ring out (bypass, trails).
    /// Feedbacker: the block is on (0 = switched off, fading out its howl).
    pub input_en: bool,
    /// The tuner's pitch tracking this block (the Feedbacker follows it).
    pub pitch: PitchRead,
}

impl<'a> BlockCtx<'a> {
    pub fn new(dry: &'a Buf) -> Self {
        Self { dry, time_lvl: 1.0, time_lvl_inv: 1.0, input_en: true, pitch: PitchRead::default() }
    }
}

/// Firmware `fx_set_time_fx_level`: rises at once, falls with a ~1.5 s time constant (per 1 ms block).
#[derive(Clone, Copy, Debug)]
pub struct TimeLevel {
    pub lvl: f32,
    pub inv: f32,
}

impl Default for TimeLevel {
    fn default() -> Self {
        Self { lvl: 1.0, inv: 1.0 }
    }
}

impl TimeLevel {
    pub fn set(&mut self, mut g: f32) {
        if g < 1e-3 {
            g = 1e-3;
        }
        self.lvl = if g >= self.lvl { g } else { g + (self.lvl - g) * 0.999_33 };
        self.inv = 1.0 / self.lvl;
    }
}

/// An effect family: one DSP module. The numbers are the pedal's category codes (`FXCAT_*`) for
/// the assignable families; Amp, Cab and Nam are the fixed-slot blocks (32 and up: openrig's own,
/// clear of the pedal's category range and never sent to the pedal).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Family {
    Gate = 1,
    Comp = 2,
    Drive = 3,
    Eq = 4,
    Filter = 5,
    Mod = 6,
    Mod2 = 7,
    Pitch = 8,
    Delay = 9,
    Reverb = 10,
    Acoustic = 11,
    Freeze = 12,
    /// Boost / Fuzz (`FXCAT_DRIVE2`, fw v1.3.46).
    Drive2 = 13,
    /// Feedbacker (`FXCAT_FEEDBACK`, fw v1.3.46).
    Feedback = 14,
    /// Extended FX (`FXCAT_EXT`, fw v1.3.61: sub 0 = Dynamic EQ).
    Ext = 15,
    Amp = 32,
    Cab = 33,
    Nam = 34,
}

impl Family {
    /// Every family in menu order (Boost / Fuzz and Feedbacker next to Drive, Dynamic EQ next to EQ).
    pub const ALL: [Family; 18] = [
        Family::Gate,
        Family::Comp,
        Family::Drive,
        Family::Drive2,
        Family::Feedback,
        Family::Eq,
        Family::Ext,
        Family::Filter,
        Family::Mod,
        Family::Mod2,
        Family::Pitch,
        Family::Delay,
        Family::Reverb,
        Family::Acoustic,
        Family::Freeze,
        Family::Amp,
        Family::Cab,
        Family::Nam,
    ];

    /// Stable lowercase key, the prefix of every model id in this family (`"drive"` → `"drive.sd1"`).
    pub const fn key(self) -> &'static str {
        match self {
            Family::Gate => "gate",
            Family::Comp => "comp",
            Family::Drive => "drive",
            Family::Drive2 => "drive2",
            Family::Feedback => "feedback",
            Family::Eq => "eq",
            Family::Ext => "ext",
            Family::Filter => "filter",
            Family::Mod => "mod",
            Family::Mod2 => "mod2",
            Family::Pitch => "pitch",
            Family::Delay => "delay",
            Family::Reverb => "reverb",
            Family::Acoustic => "acoustic",
            Family::Freeze => "freeze",
            Family::Amp => "amp",
            Family::Cab => "cab",
            Family::Nam => "nam",
        }
    }

    pub fn from_key(k: &str) -> Option<Family> {
        Family::ALL.into_iter().find(|f| f.key() == k)
    }

    /// The pedal's assignable category code (`FXCAT_*`), None for the fixed-slot blocks.
    pub const fn fx_cat(self) -> Option<u8> {
        match self {
            Family::Amp | Family::Cab | Family::Nam => None,
            f => Some(f as u8),
        }
    }

    pub fn from_fx_cat(cat: u8) -> Option<Family> {
        Family::ALL.into_iter().find(|f| f.fx_cat() == Some(cat))
    }

    /// Delay and Reverb: their tails ring on across preset switches (trails) and the preset
    /// volume may be applied before them.
    pub const fn is_time(self) -> bool {
        matches!(self, Family::Delay | Family::Reverb)
    }

    /// The Feedbacker: fades itself on and off (no engine crossfade) and rings on while off.
    pub const fn fades_itself(self) -> bool {
        matches!(self, Family::Feedback)
    }

    /// Models that run whether on or off, with no crossfade: they read `FxBlock::enabled`
    /// themselves (Pitch Glide glides back to unison when switched off, then keeps its ring
    /// fresh; firmware `dsp.c` calls it while off).
    pub const fn runs_while_off(self, sub: u8) -> bool {
        matches!(self, Family::Pitch) && sub & 7 == 7
    }

    /// Families whose sound doesn't depend on input level, so a gain can move across them
    /// (firmware `block_is_linear`).
    pub const fn is_linear(self) -> bool {
        matches!(self, Family::Cab | Family::Eq | Family::Mod | Family::Mod2 | Family::Delay | Family::Reverb)
    }
}
