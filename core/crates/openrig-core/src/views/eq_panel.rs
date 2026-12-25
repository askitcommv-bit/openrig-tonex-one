//! Reusable 10-Band Graphic & 3-Band / 10-Band Parametric EQ data model, RBJ frequency-response
//! math, and interactive `egui` panel shared across all OpenRig desktop applications.
//!
//! All parameters are 7-bit clean (`0..=127`) so the 32-byte payload transfers directly over
//! standard MIDI SysEx with zero 7-bit bit-packing overhead.

use super::eq_q_handles;
pub use super::eq_q_handles::q_to_q_cc;
use super::eq_spectrum::{self, Smoothed, SpectrumFeed, SpectrumShow};
use crate::adaptive::FitWidth;
use crate::theme;
use crate::widgets::{apply_wheel_u8, apply_wheel_u8_distinct, wheel_steps};
use eframe::egui::{
    self, pos2, vec2, Color32, CornerRadius, FontId, Pos2, Rect, RichText, Sense, Stroke,
};
use serde::{Deserialize, Serialize};
use std::f32::consts::PI;

pub const EQ_MAX_BANDS: usize = 10;
pub const EQ_FLAG_LOW_SHELF: u8 = 0x01;
pub const EQ_FLAG_HIGH_SHELF: u8 = 0x02;
pub const EQ_FLAG_VALID: u8 = 0x40;

/// Standard 10-band ISO guitar graphic EQ center frequencies (Hz).
pub const ISO_10_FREQS_HZ: [f32; EQ_MAX_BANDS] = [
    31.25, 62.5, 125.0, 250.0, 500.0, 1000.0, 2000.0, 4000.0, 8000.0, 16000.0,
];

/// Short labels for the 10-band ISO graphic EQ faders.
pub const ISO_10_LABELS: [&str; EQ_MAX_BANDS] = [
    "31", "62", "125", "250", "500", "1k", "2k", "4k", "8k", "16k",
];

/// Classic Mesa Boogie Mark-series 5-band graphic EQ center frequencies (Hz).
pub const MESA_5_FREQS_HZ: [f32; 5] = [80.0, 240.0, 750.0, 2200.0, 6600.0];

/// Short labels for the 5-band Mesa Mark graphic EQ faders.
pub const MESA_5_LABELS: [&str; 5] = ["80", "240", "750", "2.2k", "6.6k"];

/// Default 3-band parametric center frequencies (Hz): Low, Mid, High.
pub const PARAM_3_DEFAULT_FREQS_HZ: [f32; 3] = [120.0, 800.0, 4000.0];

/// Default 5-band parametric center frequencies (Hz).
pub const PARAM_5_DEFAULT_FREQS_HZ: [f32; 5] = [80.0, 250.0, 800.0, 2400.0, 6500.0];

/// Distinct, readable band accent palette for parametric nodes & pills.
const BAND_COLORS: [Color32; EQ_MAX_BANDS] = [
    Color32::from_rgb(235, 105, 105), // 1: Sub / Low
    Color32::from_rgb(240, 145, 85),  // 2: Bass
    Color32::from_rgb(240, 190, 75),  // 3: Low-Mid
    Color32::from_rgb(175, 215, 85),  // 4: Warm Mid
    Color32::from_rgb(90, 215, 130),  // 5: Mid
    Color32::from_rgb(70, 210, 185),  // 6: Upper-Mid
    Color32::from_rgb(75, 185, 235),  // 7: Presence
    Color32::from_rgb(115, 155, 245), // 8: Bite
    Color32::from_rgb(175, 135, 245), // 9: Brilliance
    Color32::from_rgb(235, 125, 205), // 10: Air
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EqPanelMode {
    Parametric3,
    Graphic10,
    Parametric10,
    Graphic5Mesa,
    Parametric5,
}

impl EqPanelMode {
    pub fn active_bands(self) -> usize {
        match self {
            Self::Parametric3 => 3,
            Self::Graphic5Mesa | Self::Parametric5 => 5,
            Self::Graphic10 | Self::Parametric10 => 10,
        }
    }

    pub fn is_parametric(self) -> bool {
        !matches!(self, Self::Graphic10 | Self::Graphic5Mesa)
    }
}

/// Single EQ band stored as 7-bit CC values (`0..=127`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct EqBandCfg {
    pub freq_cc: u8,
    pub gain_cc: u8,
    pub q_cc: u8,
}

impl Default for EqBandCfg {
    fn default() -> Self {
        Self {
            freq_cc: hz_to_freq_cc(1000.0),
            gain_cc: 64,
            q_cc: 50, // Q ≈ 1.41
        }
    }
}

/// Low Cut value that means off (`low_cut_cc`).
pub const LOW_CUT_OFF: u8 = 0;
/// High Cut value that means off (`high_cut_cc`).
pub const HIGH_CUT_OFF: u8 = 127;

fn high_cut_off() -> u8 {
    HIGH_CUT_OFF
}

/// Low Cut corner frequency: `None` when off, else 20..600 Hz (log scale over 1..127).
pub fn low_cut_hz(cc: u8) -> Option<f32> {
    let cc = cc & 0x7F;
    (cc != LOW_CUT_OFF).then(|| 20.0 * 30.0_f32.powf(cc as f32 / 127.0))
}

/// High Cut corner frequency: `None` when off, else 1.5..20 kHz (log scale over 0..126).
pub fn high_cut_hz(cc: u8) -> Option<f32> {
    (cc < HIGH_CUT_OFF).then(|| 1500.0 * (20_000.0_f32 / 1500.0).powf(cc as f32 / 126.0))
}

/// Butterworth Low/High Cut filter slope (wire-encoded in 2 bits: 0=12 dB default, 1=6, 2=18, 3=24).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum CutSlope {
    Db6,
    Db12,
    Db18,
    Db24,
}

impl CutSlope {
    pub const ALL: [CutSlope; 4] = [Self::Db6, Self::Db12, Self::Db18, Self::Db24];

    pub fn from_bits(bits: u8) -> Self {
        match bits & 3 {
            1 => Self::Db6,
            2 => Self::Db18,
            3 => Self::Db24,
            _ => Self::Db12,
        }
    }

    pub fn to_bits(self) -> u8 {
        match self {
            Self::Db12 => 0,
            Self::Db6 => 1,
            Self::Db18 => 2,
            Self::Db24 => 3,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Db6 => "6 dB/oct",
            Self::Db12 => "12 dB/oct",
            Self::Db18 => "18 dB/oct",
            Self::Db24 => "24 dB/oct",
        }
    }

    pub fn short_label(self) -> &'static str {
        match self {
            Self::Db6 => "6 dB",
            Self::Db12 => "12 dB",
            Self::Db18 => "18 dB",
            Self::Db24 => "24 dB",
        }
    }
}

/// Hardware-agnostic multi-band EQ configuration: 10 bands + output trim + shelf flags (the
/// 32-byte block of [`Self::to_bytes`]), plus Low Cut / High Cut frequencies and slopes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct MultiBandEqCfg {
    pub bands: [EqBandCfg; EQ_MAX_BANDS],
    pub level_cc: u8,
    pub flags: u8,
    /// See [`low_cut_hz`]. Not part of the 32-byte block.
    #[serde(default)]
    pub low_cut_cc: u8,
    /// See [`high_cut_hz`]. Not part of the 32-byte block.
    #[serde(default = "high_cut_off")]
    pub high_cut_cc: u8,
    /// Low Cut slope bits (`CutSlope::to_bits`: 0=12 dB default, 1=6, 2=18, 3=24).
    #[serde(default)]
    pub low_cut_slope: u8,
    /// High Cut slope bits (`CutSlope::to_bits`: 0=12 dB default, 1=6, 2=18, 3=24).
    #[serde(default)]
    pub high_cut_slope: u8,
}

impl Default for MultiBandEqCfg {
    fn default() -> Self {
        Self::default_10band()
    }
}

impl MultiBandEqCfg {
    /// Flat 10-band EQ initialized to standard ISO octave centers (`31 Hz .. 16 kHz`, `Q = 1.41`).
    pub fn default_10band() -> Self {
        let mut bands = [EqBandCfg::default(); EQ_MAX_BANDS];
        for (i, &hz) in ISO_10_FREQS_HZ.iter().enumerate() {
            bands[i] = EqBandCfg {
                freq_cc: hz_to_freq_cc(hz),
                gain_cc: 64,
                q_cc: 50,
            };
        }
        Self {
            bands,
            level_cc: 64,
            flags: EQ_FLAG_VALID,
            low_cut_cc: LOW_CUT_OFF,
            high_cut_cc: HIGH_CUT_OFF,
            low_cut_slope: 0,
            high_cut_slope: 0,
        }
    }

    /// Flat 3-band parametric layout in bands `0..3` (`120 Hz` Low Shelf, `800 Hz` Mid Bell,
    /// `4 kHz` High Shelf) with ISO defaults in `3..10`.
    pub fn default_3band_parametric() -> Self {
        let mut cfg = Self::default_10band();
        cfg.bands[0] = EqBandCfg {
            freq_cc: hz_to_freq_cc(PARAM_3_DEFAULT_FREQS_HZ[0]),
            gain_cc: 64,
            q_cc: 24, // Q ≈ 0.71 shelf
        };
        cfg.bands[1] = EqBandCfg {
            freq_cc: hz_to_freq_cc(PARAM_3_DEFAULT_FREQS_HZ[1]),
            gain_cc: 64,
            q_cc: 38, // Q ≈ 1.05 musical bell
        };
        cfg.bands[2] = EqBandCfg {
            freq_cc: hz_to_freq_cc(PARAM_3_DEFAULT_FREQS_HZ[2]),
            gain_cc: 64,
            q_cc: 24, // Q ≈ 0.71 shelf
        };
        cfg.flags = EQ_FLAG_VALID | EQ_FLAG_LOW_SHELF | EQ_FLAG_HIGH_SHELF;
        cfg
    }

    /// Flat 5-band Mesa Mark graphic layout in bands `0..5` (`80 / 240 / 750 / 2200 / 6600 Hz`).
    pub fn default_5band_mesa() -> Self {
        let mut cfg = Self::default_10band();
        for (i, &hz) in MESA_5_FREQS_HZ.iter().enumerate() {
            cfg.bands[i] = EqBandCfg {
                freq_cc: hz_to_freq_cc(hz),
                gain_cc: 64,
                q_cc: 50,
            };
        }
        cfg.flags = EQ_FLAG_VALID;
        cfg
    }

    /// Flat 5-band parametric layout in bands `0..5` (Low Shelf, 3 Bells, High Shelf).
    pub fn default_5band_parametric() -> Self {
        let mut cfg = Self::default_10band();
        for (i, &hz) in PARAM_5_DEFAULT_FREQS_HZ.iter().enumerate() {
            cfg.bands[i] = EqBandCfg {
                freq_cc: hz_to_freq_cc(hz),
                gain_cc: 64,
                q_cc: if i == 0 || i == 4 { 24 } else { 42 },
            };
        }
        cfg.flags = EQ_FLAG_VALID | EQ_FLAG_LOW_SHELF | EQ_FLAG_HIGH_SHELF;
        cfg
    }

    /// True if all active bands are flat (`0.0 dB`) and output level is `0.0 dB`.
    pub fn is_flat(&self, num_bands: usize) -> bool {
        self.level_cc == 64 && self.bands.iter().take(num_bands).all(|b| b.gain_cc == 64)
    }

    /// Resets all band gains and output level to `0.0 dB` (preserving frequencies & Q).
    pub fn flatten_gains(&mut self) {
        for b in &mut self.bands {
            b.gain_cc = 64;
        }
        self.level_cc = 64;
        self.flags |= EQ_FLAG_VALID;
    }

    /// Encodes to exact 32-byte 7-bit clean payload (`0..=127` per byte).
    pub fn to_bytes(&self) -> [u8; 32] {
        let mut out = [0u8; 32];
        for (i, b) in self.bands.iter().enumerate() {
            out[i * 3] = b.freq_cc & 0x7F;
            out[i * 3 + 1] = b.gain_cc & 0x7F;
            out[i * 3 + 2] = b.q_cc & 0x7F;
        }
        out[30] = self.level_cc & 0x7F;
        out[31] = (self.flags | EQ_FLAG_VALID) & 0x7F;
        out
    }

    /// Decodes from a 32-byte payload; falls back to `default_10band()` if `EQ_FLAG_VALID` is clear.
    pub fn from_bytes(raw: &[u8]) -> Self {
        if raw.len() < 32 || (raw[31] & EQ_FLAG_VALID) == 0 {
            return Self::default_10band();
        }
        let mut bands = [EqBandCfg::default(); EQ_MAX_BANDS];
        for (i, b) in bands.iter_mut().enumerate() {
            b.freq_cc = raw[i * 3] & 0x7F;
            b.gain_cc = raw[i * 3 + 1] & 0x7F;
            b.q_cc = raw[i * 3 + 2] & 0x7F;
        }
        Self {
            bands,
            level_cc: raw[30] & 0x7F,
            flags: (raw[31] | EQ_FLAG_VALID) & 0x7F,
            low_cut_cc: LOW_CUT_OFF,
            high_cut_cc: HIGH_CUT_OFF,
            low_cut_slope: 0,
            high_cut_slope: 0,
        }
    }
}

/// Maps `freq_cc` (`0..=127`) logarithmically to `20.0 .. 20_000.0 Hz`.
pub fn freq_cc_to_hz(cc: u8) -> f32 {
    20.0 * 1000.0_f32.powf((cc & 0x7F) as f32 / 127.0)
}

/// Inverse of [`freq_cc_to_hz`].
pub fn hz_to_freq_cc(hz: f32) -> u8 {
    let clamped = hz.clamp(20.0, 20_000.0);
    let norm = (clamped / 20.0).log10() / 3.0;
    (norm * 127.0).round().clamp(0.0, 127.0) as u8
}

/// Maps `gain_cc` (`0..=127`) to `-12.0 .. +12.0 dB` with exact `0.0 dB` at `64`.
pub fn gain_cc_to_db(cc: u8) -> f32 {
    let v = cc & 0x7F;
    if v == 64 {
        0.0
    } else if v < 64 {
        (v as f32 - 64.0) * (12.0 / 64.0)
    } else {
        (v as f32 - 64.0) * (12.0 / 63.0)
    }
}

/// Inverse of [`gain_cc_to_db`].
pub fn db_to_gain_cc(db: f32) -> u8 {
    let clamped = db.clamp(-12.0, 12.0);
    if clamped.abs() < 0.08 {
        64
    } else if clamped < 0.0 {
        (64.0 + clamped * (64.0 / 12.0)).round().clamp(0.0, 64.0) as u8
    } else {
        (64.0 + clamped * (63.0 / 12.0)).round().clamp(64.0, 127.0) as u8
    }
}

/// Maps `q_cc` (`0..=127`) logarithmically to `Q = 0.40 .. 10.00`.
pub fn q_cc_to_q(cc: u8) -> f32 {
    0.4 * 25.0_f32.powf((cc & 0x7F) as f32 / 127.0)
}

/// Formats frequency nicely (`31 Hz`, `820 Hz`, `1.25 kHz`, `16.0 kHz`).
pub fn fmt_freq_hz(hz: f32) -> String {
    if hz >= 10_000.0 {
        format!("{:.1} kHz", hz / 1000.0)
    } else if hz >= 1000.0 {
        format!("{:.2} kHz", hz / 1000.0)
    } else {
        format!("{:.0} Hz", hz)
    }
}

pub fn fmt_db(db: f32) -> String {
    let clean = if db.abs() < 0.05 { 0.0 } else { db };
    format!("{clean:+.1} dB")
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BandKind {
    Peak,
    LowShelf,
    HighShelf,
}

/// Normalized RBJ Audio EQ Cookbook biquad coefficients (`a0 = 1.0`).
#[derive(Debug, Clone, Copy)]
pub struct BiquadCoeffs {
    pub b0: f32,
    pub b1: f32,
    pub b2: f32,
    pub a1: f32,
    pub a2: f32,
}

impl BiquadCoeffs {
    pub const IDENTITY: Self = Self {
        b0: 1.0,
        b1: 0.0,
        b2: 0.0,
        a1: 0.0,
        a2: 0.0,
    };

    /// 1st-order (6 dB/oct) bilinear high-pass (`highpass`) or low-pass at `freq_hz`.
    pub fn first_order(highpass: bool, freq_hz: f32, fs: f32) -> Self {
        let w0 = 2.0 * PI * freq_hz.clamp(10.0, fs * 0.45) / fs;
        let (sin_w, cos_w) = w0.sin_cos();
        let k = sin_w / (1.0 + cos_w);
        let inv = 1.0 / (1.0 + k);
        Self {
            b0: if highpass { inv } else { k * inv },
            b1: if highpass { -inv } else { k * inv },
            b2: 0.0,
            a1: (k - 1.0) * inv,
            a2: 0.0,
        }
    }

    /// 2nd-order high-pass (`highpass`) or low-pass with custom `q` at `freq_hz`.
    pub fn second_order_q(highpass: bool, freq_hz: f32, q: f32, fs: f32) -> Self {
        let w0 = 2.0 * PI * freq_hz.clamp(10.0, fs * 0.45) / fs;
        let (sin_w, cos_w) = w0.sin_cos();
        let alpha = sin_w / (2.0 * q);
        let k = if highpass { 1.0 + cos_w } else { 1.0 - cos_w };
        let inv_a0 = 1.0 / (1.0 + alpha);
        Self {
            b0: 0.5 * k * inv_a0,
            b1: if highpass { -k } else { k } * inv_a0,
            b2: 0.5 * k * inv_a0,
            a1: -2.0 * cos_w * inv_a0,
            a2: (1.0 - alpha) * inv_a0,
        }
    }

    /// 12 dB/oct Butterworth high-pass (`highpass`) or low-pass at `freq_hz`.
    pub fn butterworth(highpass: bool, freq_hz: f32, fs: f32) -> Self {
        Self::second_order_q(highpass, freq_hz, std::f32::consts::FRAC_1_SQRT_2, fs)
    }

    /// 6 / 12 / 18 / 24 dB/oct Butterworth cut sections (1 or 2 cascaded biquads).
    pub fn cut_sections(
        highpass: bool,
        freq_hz: f32,
        slope_bits: u8,
        fs: f32,
    ) -> (Self, Option<Self>) {
        match CutSlope::from_bits(slope_bits) {
            CutSlope::Db6 => (Self::first_order(highpass, freq_hz, fs), None),
            CutSlope::Db12 => (Self::butterworth(highpass, freq_hz, fs), None),
            CutSlope::Db18 => (
                Self::second_order_q(highpass, freq_hz, 1.0, fs),
                Some(Self::first_order(highpass, freq_hz, fs)),
            ),
            CutSlope::Db24 => (
                Self::second_order_q(highpass, freq_hz, 0.541_196_1, fs),
                Some(Self::second_order_q(highpass, freq_hz, 1.306_563, fs)),
            ),
        }
    }

    /// Computes normalized biquad coefficients at `fs` Hz (default 48 kHz to match hardware DSP).
    pub fn design(kind: BandKind, freq_hz: f32, gain_db: f32, q: f32, fs: f32) -> Self {
        if gain_db.abs() < 0.05 {
            return Self::IDENTITY;
        }
        let f0 = freq_hz.clamp(20.0, fs * 0.45);
        let q = q.clamp(0.4, 10.0);
        let a = 10.0_f32.powf(gain_db / 40.0);
        let w0 = 2.0 * PI * f0 / fs;
        let cos_w = w0.cos();
        let sin_w = w0.sin();
        let alpha = sin_w / (2.0 * q);

        let (b0, b1, b2, a0, a1, a2) = match kind {
            BandKind::Peak => (
                1.0 + alpha * a,
                -2.0 * cos_w,
                1.0 - alpha * a,
                1.0 + alpha / a,
                -2.0 * cos_w,
                1.0 - alpha / a,
            ),
            BandKind::LowShelf => {
                let beta = 2.0 * a.sqrt() * alpha;
                (
                    a * ((a + 1.0) - (a - 1.0) * cos_w + beta),
                    2.0 * a * ((a - 1.0) - (a + 1.0) * cos_w),
                    a * ((a + 1.0) - (a - 1.0) * cos_w - beta),
                    (a + 1.0) + (a - 1.0) * cos_w + beta,
                    -2.0 * ((a - 1.0) + (a + 1.0) * cos_w),
                    (a + 1.0) + (a - 1.0) * cos_w - beta,
                )
            }
            BandKind::HighShelf => {
                let beta = 2.0 * a.sqrt() * alpha;
                (
                    a * ((a + 1.0) + (a - 1.0) * cos_w + beta),
                    -2.0 * a * ((a - 1.0) + (a + 1.0) * cos_w),
                    a * ((a + 1.0) + (a - 1.0) * cos_w - beta),
                    (a + 1.0) - (a - 1.0) * cos_w + beta,
                    2.0 * ((a - 1.0) - (a + 1.0) * cos_w),
                    (a + 1.0) - (a - 1.0) * cos_w - beta,
                )
            }
        };

        let inv_a0 = 1.0 / a0.max(1e-9);
        Self {
            b0: b0 * inv_a0,
            b1: b1 * inv_a0,
            b2: b2 * inv_a0,
            a1: a1 * inv_a0,
            a2: a2 * inv_a0,
        }
    }

    /// Squared magnitude response `|H(e^{jw})|^2` given precomputed `(c1, s1, c2, s2)`.
    #[inline(always)]
    fn mag_sq(&self, c1: f32, s1: f32, c2: f32, s2: f32) -> f32 {
        let nr = self.b0 + self.b1 * c1 + self.b2 * c2;
        let ni = -self.b1 * s1 - self.b2 * s2;
        let dr = 1.0 + self.a1 * c1 + self.a2 * c2;
        let di = -self.a1 * s1 - self.a2 * s2;
        let num = nr * nr + ni * ni;
        let den = (dr * dr + di * di).max(1e-18);
        num / den
    }

    /// Evaluates exact dB magnitude response at frequency `hz` for sample rate `fs`.
    pub fn mag_db(&self, hz: f32, fs: f32) -> f32 {
        let w = 2.0 * PI * hz / fs;
        let (s1, c1) = w.sin_cos();
        let c2 = 2.0 * c1 * c1 - 1.0;
        let s2 = 2.0 * s1 * c1;
        10.0 * self.mag_sq(c1, s1, c2, s2).max(1e-12).log10()
    }
}

/// Returns the active `(kind, freq_hz, gain_db, q)` for band `idx` in `mode`.
pub fn band_params(
    cfg: &MultiBandEqCfg,
    mode: EqPanelMode,
    idx: usize,
) -> (BandKind, f32, f32, f32) {
    let b = cfg.bands[idx];
    let gain_db = gain_cc_to_db(b.gain_cc);
    match mode {
        EqPanelMode::Graphic10 => (BandKind::Peak, ISO_10_FREQS_HZ[idx], gain_db, 1.414),
        EqPanelMode::Graphic5Mesa => (BandKind::Peak, MESA_5_FREQS_HZ[idx.min(4)], gain_db, 1.414),
        EqPanelMode::Parametric3 | EqPanelMode::Parametric5 | EqPanelMode::Parametric10 => {
            let last = mode.active_bands() - 1;
            let kind = if idx == 0 && (cfg.flags & EQ_FLAG_LOW_SHELF) != 0 {
                BandKind::LowShelf
            } else if idx == last && (cfg.flags & EQ_FLAG_HIGH_SHELF) != 0 {
                BandKind::HighShelf
            } else {
                BandKind::Peak
            };
            (kind, freq_cc_to_hz(b.freq_cc), gain_db, q_cc_to_q(b.q_cc))
        }
    }
}

/// Evaluates combined EQ frequency response (in dB, including output trim and HP/LP cuts) at `hz` (@ 48 kHz).
pub fn eval_total_mag_db(cfg: &MultiBandEqCfg, mode: EqPanelMode, hz: f32) -> f32 {
    let w = 2.0 * PI * hz / 48_000.0;
    let (s1, c1) = w.sin_cos();
    let c2 = 2.0 * c1 * c1 - 1.0;
    let s2 = 2.0 * s1 * c1;
    let mut mag_sq = 1.0_f64;
    for i in 0..mode.active_bands() {
        let (kind, f0, g, q) = band_params(cfg, mode, i);
        if g.abs() >= 0.05 {
            mag_sq *= BiquadCoeffs::design(kind, f0, g, q, 48_000.0).mag_sq(c1, s1, c2, s2) as f64;
        }
    }
    if let Some(f) = low_cut_hz(cfg.low_cut_cc) {
        let (s0, s1_cut) = BiquadCoeffs::cut_sections(true, f, cfg.low_cut_slope, 48_000.0);
        mag_sq *= s0.mag_sq(c1, s1, c2, s2) as f64;
        if let Some(b) = s1_cut {
            mag_sq *= b.mag_sq(c1, s1, c2, s2) as f64;
        }
    }
    if let Some(f) = high_cut_hz(cfg.high_cut_cc) {
        let (s0, s1_cut) = BiquadCoeffs::cut_sections(false, f, cfg.high_cut_slope, 48_000.0);
        mag_sq *= s0.mag_sq(c1, s1, c2, s2) as f64;
        if let Some(b) = s1_cut {
            mag_sq *= b.mag_sq(c1, s1, c2, s2) as f64;
        }
    }
    gain_cc_to_db(cfg.level_cc) + (10.0 * mag_sq.max(1e-12).log10()) as f32
}

/// Renders the shared interactive EQ panel (10-Band Graphic faders OR 3/10-Band Parametric curve
/// editor) and returns `true` if `cfg` was modified.
pub fn show_multiband_eq_panel(
    ui: &mut egui::Ui,
    id_salt: impl std::hash::Hash,
    mode: EqPanelMode,
    cfg: &mut MultiBandEqCfg,
    accent: Color32,
) -> bool {
    show_multiband_eq_panel_saved(ui, id_salt, mode, cfg, accent, None)
}

/// [`show_multiband_eq_panel`] with unsaved markers against `saved` (the EQ as saved; `None` =
/// nothing to compare): the saved response as a faint red curve under the live one, a red tick
/// on each graphic fader where its saved gain sits, and red labels with saved ticks on the cuts
/// and the output level (see `rig::unsaved`).
pub fn show_multiband_eq_panel_saved(
    ui: &mut egui::Ui,
    id_salt: impl std::hash::Hash,
    mode: EqPanelMode,
    cfg: &mut MultiBandEqCfg,
    accent: Color32,
    saved: Option<&MultiBandEqCfg>,
) -> bool {
    show_multiband_eq_panel_with(ui, id_salt, mode, cfg, accent, EqPanelApp { saved, ..Default::default() })
}

/// [`show_multiband_eq_panel_with`] for an app that adds only the live signal.
pub fn show_multiband_eq_panel_live(
    ui: &mut egui::Ui,
    id_salt: impl std::hash::Hash,
    mode: EqPanelMode,
    cfg: &mut MultiBandEqCfg,
    accent: Color32,
    saved: Option<&MultiBandEqCfg>,
    live: Option<Option<SpectrumFeed>>,
) -> bool {
    show_multiband_eq_panel_with(ui, id_salt, mode, cfg, accent, EqPanelApp { saved, live, level_menu: None })
}

/// What an app adds to a control of the panel: called with the control's name and with its slider, for the
/// app's own right-click menu and badge (mapping it to a key or a controller).
pub type ControlMenu<'a> = &'a mut dyn FnMut(&mut egui::Ui, &egui::Response, ControlPart);

/// Which part of a control a [`ControlMenu`] is called for. A badge goes behind the name only.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ControlPart {
    Name,
    Slider,
}

/// What the app has for the panel beyond the EQ's own settings.
#[derive(Default)]
pub struct EqPanelApp<'a> {
    /// The EQ as saved, see [`show_multiband_eq_panel_saved`].
    pub saved: Option<&'a MultiBandEqCfg>,
    /// The live signal (`crate::views::eq_spectrum`): `Some` = the app can feed frames (the "Live signal"
    /// choice shows; `Some(None)` = none yet), its newest frame behind the parametric curve and as level
    /// columns behind the graphic faders. The app asks its device for frames while [`eq_spectrum::show`] is
    /// not `Off` and this panel is on screen.
    pub live: Option<Option<SpectrumFeed<'a>>>,
    pub level_menu: Option<ControlMenu<'a>>,
}

/// [`show_multiband_eq_panel`] with what the app adds to it.
pub fn show_multiband_eq_panel_with(
    ui: &mut egui::Ui,
    id_salt: impl std::hash::Hash,
    mode: EqPanelMode,
    cfg: &mut MultiBandEqCfg,
    accent: Color32,
    app: EqPanelApp,
) -> bool {
    let EqPanelApp { saved, live, level_menu } = app;
    let prev = *cfg;
    let base_id = ui.make_persistent_id(id_salt);
    let saved = saved.filter(|s| **s != *cfg);
    let spectrum = live.map(|feed| {
        let shown = eq_spectrum::show_picker(ui, feed.is_some());
        (
            eq_spectrum::smoothed(
                ui.ctx(),
                base_id,
                feed.filter(|_| shown != SpectrumShow::Off),
            ),
            shown,
        )
    });
    let spectrum = spectrum.filter(|(_, shown)| *shown != SpectrumShow::Off);

    match mode {
        EqPanelMode::Graphic10 | EqPanelMode::Graphic5Mesa => {
            show_graphic_ui(ui, base_id, mode, cfg, accent, saved, spectrum);
        }
        EqPanelMode::Parametric3 | EqPanelMode::Parametric5 | EqPanelMode::Parametric10 => {
            show_parametric_ui(ui, base_id, mode, cfg, accent, saved, spectrum);
        }
    }
    show_eq_footer_controls(ui, cfg, saved, level_menu);

    if *cfg != prev {
        cfg.flags |= EQ_FLAG_VALID;
        true
    } else {
        false
    }
}

fn hz_to_x(rect: Rect, hz: f32) -> f32 {
    let norm = ((hz.clamp(20.0, 20_000.0) / 20.0).log10() / 3.0).clamp(0.0, 1.0);
    rect.left() + norm * rect.width()
}

fn x_to_hz(rect: Rect, x: f32) -> f32 {
    let norm = ((x - rect.left()) / rect.width().max(1.0)).clamp(0.0, 1.0);
    20.0 * 1000.0_f32.powf(norm)
}

fn db_to_y(rect: Rect, db: f32) -> f32 {
    let norm = (1.0 - (db.clamp(-15.0, 15.0) + 15.0) / 30.0).clamp(0.0, 1.0);
    rect.top() + norm * rect.height()
}

fn y_to_db(rect: Rect, y: f32) -> f32 {
    let norm = ((y - rect.top()) / rect.height().max(1.0)).clamp(0.0, 1.0);
    (15.0 - norm * 30.0).clamp(-12.0, 12.0)
}

/// The live signal the panel draws, after ballistics, and which of it to draw (never `Off`).
type LiveSpectrum = Option<(Smoothed, SpectrumShow)>;

#[allow(clippy::too_many_arguments)]
fn paint_response_canvas(
    ui: &egui::Ui,
    rect: Rect,
    cfg: &MultiBandEqCfg,
    mode: EqPanelMode,
    selected_band: Option<usize>,
    accent: Color32,
    show_labels: bool,
    saved: Option<&MultiBandEqCfg>,
    spectrum: LiveSpectrum,
) {
    let p = ui.painter().with_clip_rect(rect);
    p.rect_filled(rect, CornerRadius::same(8), Color32::from_rgb(16, 18, 24));

    // Frequency gridlines (log scale)
    for &(hz, lbl) in &[
        (50.0, "50"),
        (100.0, "100"),
        (250.0, "250"),
        (500.0, "500"),
        (1000.0, "1k"),
        (2000.0, "2k"),
        (4000.0, "4k"),
        (8000.0, "8k"),
        (16000.0, "16k"),
    ] {
        let x = hz_to_x(rect, hz);
        p.line_segment(
            [pos2(x, rect.top()), pos2(x, rect.bottom())],
            Stroke::new(1.0_f32, Color32::from_rgb(30, 34, 42)),
        );
        if show_labels {
            p.text(
                pos2(x + 3.0, rect.bottom() - 4.0),
                egui::Align2::LEFT_BOTTOM,
                lbl,
                FontId::monospace(9.0),
                Color32::from_rgb(95, 102, 118),
            );
        }
    }

    // dB horizontal gridlines
    for &(db, lbl) in &[
        (12.0, "+12"),
        (6.0, "+6"),
        (0.0, "0 dB"),
        (-6.0, "-6"),
        (-12.0, "-12"),
    ] {
        let y = db_to_y(rect, db);
        let col = if db == 0.0 {
            Color32::from_rgb(60, 66, 80)
        } else {
            Color32::from_rgb(28, 31, 40)
        };
        p.line_segment(
            [pos2(rect.left(), y), pos2(rect.right(), y)],
            Stroke::new(1.0_f32, col),
        );
        if show_labels && (db == 12.0 || db == 0.0 || db == -12.0) {
            let (ty, align) = if db == 12.0 {
                (y + 2.0, egui::Align2::LEFT_TOP)
            } else {
                (y - 2.0, egui::Align2::LEFT_BOTTOM)
            };
            p.text(
                pos2(rect.left() + 5.0, ty),
                align,
                lbl,
                FontId::monospace(9.0),
                Color32::from_rgb(95, 102, 118),
            );
        }
    }

    // The live signal, on its own scale, behind the curves
    if let Some((s, shown)) = spectrum {
        eq_spectrum::paint_curves(&p, rect, &s, shown, |hz| hz_to_x(rect, hz));
    }

    // One point per 2 px: the response is exact at every point, and narrow (high-Q) bands need
    // this density to draw as curves rather than corners.
    let steps = ((rect.width() / 2.0) as usize).clamp(96, 1024);
    let cache_key = EqCurveCacheKey {
        cfg: *cfg,
        saved: saved.copied(),
        mode,
        selected_band,
        steps,
    };
    let cache_id = egui::Id::new((
        "openrig_eq_curve_cache",
        mode as u8,
        selected_band.is_some(),
    ));
    let cached = p.ctx().data_mut(|d| {
        let entry = d.get_temp::<std::sync::Arc<EqCurveCache>>(cache_id);
        if let Some(hit) = entry.filter(|c| c.key == cache_key) {
            hit
        } else {
            let built = std::sync::Arc::new(EqCurveCache::build(cache_key));
            d.insert_temp(cache_id, built.clone());
            built
        }
    });

    let inv_steps = 1.0 / (steps as f32);
    let to_screen = |dbs: &[f32]| -> Vec<Pos2> {
        let mut pts = Vec::with_capacity(dbs.len());
        for (s, &db) in dbs.iter().enumerate() {
            let x = rect.left() + (s as f32 * inv_steps) * rect.width();
            pts.push(pos2(x, db_to_y(rect, db)));
        }
        pts
    };

    if let Some(ghost_db) = &cached.ghost_db {
        let ghost = to_screen(ghost_db);
        p.add(egui::Shape::line(
            ghost,
            Stroke::new(1.5_f32, crate::rig::unsaved::UNSAVED.gamma_multiply(0.55)),
        ));
    }
    let curve = to_screen(&cached.curve_db);
    let zero_y = db_to_y(rect, 0.0);

    // Optional selected-band highlight curve
    if let (Some(sel), Some(sel_db)) = (selected_band, &cached.sel_db) {
        let bcol = BAND_COLORS[sel % BAND_COLORS.len()];
        let pts = to_screen(sel_db);
        p.add(egui::Shape::line(
            pts,
            Stroke::new(1.5_f32, bcol.gamma_multiply(0.7)),
        ));
    }

    // Single triangle-strip Mesh instead of hundreds of convex_polygon allocations per frame.
    let fill_col = Color32::from_rgba_unmultiplied(accent.r(), accent.g(), accent.b(), 26);
    if curve.len() >= 2 {
        let mut mesh = egui::Mesh::default();
        mesh.vertices.reserve(curve.len() * 2);
        mesh.indices.reserve((curve.len() - 1) * 6);
        let uv = egui::epaint::WHITE_UV;
        for &pt in &curve {
            mesh.vertices.push(egui::epaint::Vertex {
                pos: pt,
                uv,
                color: fill_col,
            });
            mesh.vertices.push(egui::epaint::Vertex {
                pos: pos2(pt.x, zero_y),
                uv,
                color: fill_col,
            });
        }
        for i in 0..(curve.len() - 1) as u32 {
            let v = i * 2;
            mesh.indices
                .extend_from_slice(&[v, v + 2, v + 3, v, v + 3, v + 1]);
        }
        p.add(egui::Shape::mesh(mesh));
    }
    p.add(egui::Shape::line(curve, Stroke::new(2.0_f32, accent)));

    p.rect_stroke(
        rect,
        CornerRadius::same(8),
        Stroke::new(1.0_f32, Color32::from_rgb(48, 52, 64)),
        egui::StrokeKind::Inside,
    );
}

#[derive(Clone, PartialEq, Eq)]
struct EqCurveCacheKey {
    cfg: MultiBandEqCfg,
    saved: Option<MultiBandEqCfg>,
    mode: EqPanelMode,
    selected_band: Option<usize>,
    steps: usize,
}

struct EqCurveCache {
    key: EqCurveCacheKey,
    curve_db: Vec<f32>,
    ghost_db: Option<Vec<f32>>,
    sel_db: Option<Vec<f32>>,
}

impl EqCurveCache {
    fn build(key: EqCurveCacheKey) -> Self {
        let steps = key.steps;
        let inv_steps = 1.0 / (steps as f32);
        // Compute trig pairs (c1, s1, c2, s2) once per frequency step and reuse across all bands/cuts/ghost.
        let mut trig = Vec::with_capacity(steps + 1);
        for s in 0..=steps {
            let hz = 20.0 * 1000.0_f32.powf(s as f32 * inv_steps);
            let w = 2.0 * PI * hz / 48_000.0;
            let (s1, c1) = w.sin_cos();
            trig.push((c1, s1, 2.0 * c1 * c1 - 1.0, 2.0 * s1 * c1));
        }
        let (biquads, active_mask, curve_db) = response_curve_db(&key.cfg, key.mode, &trig);
        let ghost_db = key
            .saved
            .as_ref()
            .map(|s| response_curve_db(s, key.mode, &trig).2);
        let sel_db = key.selected_band.and_then(|sel| {
            if sel < key.mode.active_bands() && active_mask[sel] {
                let bq = biquads[sel];
                let pts = trig
                    .iter()
                    .map(|&(c1, s1, c2, s2)| 10.0 * bq.mag_sq(c1, s1, c2, s2).max(1e-12).log10())
                    .collect();
                Some(pts)
            } else {
                None
            }
        });
        Self {
            key,
            curve_db,
            ghost_db,
            sel_db,
        }
    }
}

/// Evaluates `cfg`'s combined response in dB at precomputed `(c1, s1, c2, s2)` trig steps,
/// multiplying squared magnitudes across bands + cuts so `log10` runs only once per step.
fn response_curve_db(
    cfg: &MultiBandEqCfg,
    mode: EqPanelMode,
    trig: &[(f32, f32, f32, f32)],
) -> ([BiquadCoeffs; EQ_MAX_BANDS], [bool; EQ_MAX_BANDS], Vec<f32>) {
    let n_bands = mode.active_bands();
    let mut biquads = [BiquadCoeffs::IDENTITY; EQ_MAX_BANDS];
    let mut active_mask = [false; EQ_MAX_BANDS];
    let mut active_list = Vec::with_capacity(n_bands + 4);
    for i in 0..n_bands {
        let (kind, f0, g, q) = band_params(cfg, mode, i);
        if g.abs() >= 0.05 {
            let bq = BiquadCoeffs::design(kind, f0, g, q, 48_000.0);
            biquads[i] = bq;
            active_mask[i] = true;
            active_list.push(bq);
        }
    }
    let trim_db = gain_cc_to_db(cfg.level_cc);
    if let Some(f) = low_cut_hz(cfg.low_cut_cc) {
        let (s0, s1) = BiquadCoeffs::cut_sections(true, f, cfg.low_cut_slope, 48_000.0);
        active_list.push(s0);
        if let Some(b) = s1 {
            active_list.push(b);
        }
    }
    if let Some(f) = high_cut_hz(cfg.high_cut_cc) {
        let (s0, s1) = BiquadCoeffs::cut_sections(false, f, cfg.high_cut_slope, 48_000.0);
        active_list.push(s0);
        if let Some(b) = s1 {
            active_list.push(b);
        }
    }

    let mut curve_db = Vec::with_capacity(trig.len());
    for &(c1, s1, c2, s2) in trig {
        let mut mag_sq = 1.0_f64;
        for bq in &active_list {
            mag_sq *= bq.mag_sq(c1, s1, c2, s2) as f64;
        }
        curve_db.push(trim_db + (10.0 * mag_sq.max(1e-12).log10()) as f32);
    }
    (biquads, active_mask, curve_db)
}

fn show_graphic_ui(
    ui: &mut egui::Ui,
    base_id: egui::Id,
    mode: EqPanelMode,
    cfg: &mut MultiBandEqCfg,
    accent: Color32,
    saved: Option<&MultiBandEqCfg>,
    spectrum: LiveSpectrum,
) {
    let n_bands = mode.active_bands();
    let is_mesa = mode == EqPanelMode::Graphic5Mesa;
    let centers: Vec<f32> = (0..n_bands).map(|i| band_params(cfg, mode, i).1).collect();
    let labels: &[&str] = if is_mesa {
        &MESA_5_LABELS
    } else {
        &ISO_10_LABELS
    };

    // 1. Live frequency-response preview strip (tall enough that +12 / 0 / -12 dB and 50..16k
    // labels never collide or clip on desktop or mobile).
    let visible_w = ui.clip_rect().width();
    let avail_w = if visible_w.is_finite() && visible_w > 0.0 {
        ui.available_width().min(visible_w)
    } else {
        ui.available_width()
    };
    let graph_w = avail_w.max(220.0);
    let (graph_rect, _) = ui.allocate_exact_size(vec2(graph_w, 116.0), Sense::hover());
    paint_response_canvas(ui, graph_rect, cfg, mode, None, accent, true, saved, None);

    if is_mesa {
        ui.add_space(4.0);
        ui.horizontal_wrapped(|ui| {
            eq_inline_label(
                ui,
                RichText::new("Mark Presets:")
                    .size(11.0)
                    .color(theme::MUTED),
            );
            if ui
                .small_button("Classic V-Scoop")
                .on_hover_text(
                    "80Hz +6 dB · 240Hz +2 dB · 750Hz -8 dB · 2.2kHz +3 dB · 6.6kHz +5 dB",
                )
                .clicked()
            {
                for (i, db) in [6.0, 2.0, -8.0, 3.0, 5.0].into_iter().enumerate() {
                    cfg.bands[i].gain_cc = db_to_gain_cc(db);
                }
            }
            if ui
                .small_button("Lead Mid Punch")
                .on_hover_text(
                    "80Hz +2 dB · 240Hz +1 dB · 750Hz +4 dB · 2.2kHz +3 dB · 6.6kHz +1 dB",
                )
                .clicked()
            {
                for (i, db) in [2.0, 1.0, 4.0, 3.0, 1.0].into_iter().enumerate() {
                    cfg.bands[i].gain_cc = db_to_gain_cc(db);
                }
            }
            if ui
                .small_button("Tight Rhythm")
                .on_hover_text(
                    "80Hz +3 dB · 240Hz -2 dB · 750Hz -4 dB · 2.2kHz +4 dB · 6.6kHz +2 dB",
                )
                .clicked()
            {
                for (i, db) in [3.0, -2.0, -4.0, 4.0, 2.0].into_iter().enumerate() {
                    cfg.bands[i].gain_cc = db_to_gain_cc(db);
                }
            }
        });
    }

    ui.add_space(8.0);

    // Track which band was explicitly clicked so scrolling the inspector page never accidentally
    // moves a GEQ fader under the cursor (mouse wheel only edits the selected band).
    let active_band_id = base_id.with("geq_active_band");
    let mut active_band: Option<usize> = ui.ctx().data(|d| d.get_temp(active_band_id));

    // 2. Crisp vertical graphic EQ faders (5 or 10 bands): always keep every band on ONE row by
    // subtracting the 30 px dB-scale column AND all 2 px inter-column gaps before dividing.
    let fader_h = 128.0_f32;
    let gaps = 2.0 * (n_bands as f32 + 1.0);
    let min_col = if crate::layout::get(ui.ctx()).compact() {
        24.0
    } else {
        28.0
    };
    let col_w = ((avail_w - 30.0 - gaps - 2.0) / n_bands as f32)
        .floor()
        .clamp(min_col, 86.0);

    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 2.0;

        // Left dB scale column (+12 / 0 / -12)
        let (scale_rect, _) = ui.allocate_exact_size(vec2(30.0, fader_h + 34.0), Sense::hover());
        let sp = ui.painter();
        let top_y = scale_rect.top() + 18.0;
        let mid_y = top_y + fader_h * 0.5;
        let bot_y = top_y + fader_h;
        sp.text(pos2(scale_rect.right() - 4.0, top_y), egui::Align2::RIGHT_CENTER, "+12", FontId::monospace(9.5), theme::MUTED);
        sp.text(pos2(scale_rect.right() - 4.0, mid_y), egui::Align2::RIGHT_CENTER, "0", FontId::monospace(9.5), theme::TEXT);
        sp.text(pos2(scale_rect.right() - 4.0, bot_y), egui::Align2::RIGHT_CENTER, "-12", FontId::monospace(9.5), theme::MUTED);

        for i in 0..n_bands {
            let (col_rect, _) = ui.allocate_exact_size(vec2(col_w, fader_h + 34.0), Sense::hover());
            let track_rect = Rect::from_min_max(
                pos2(col_rect.left() + 2.0, col_rect.top() + 18.0),
                pos2(col_rect.right() - 2.0, col_rect.top() + 18.0 + fader_h),
            );
            let mut resp = ui.interact(track_rect, base_id.with(("geq_band", i)), Sense::click_and_drag());

            if resp.double_clicked() {
                cfg.bands[i].gain_cc = 64;
                active_band = Some(i);
                resp.mark_changed();
            } else if resp.dragged() || resp.clicked() {
                active_band = Some(i);
                if let Some(ptr) = resp.interact_pointer_pos() {
                    let norm = (1.0 - (ptr.y - track_rect.top()) / track_rect.height().max(1.0)).clamp(0.0, 1.0);
                    let db = -12.0 + norm * 24.0;
                    cfg.bands[i].gain_cc = db_to_gain_cc(db);
                    resp.mark_changed();
                }
            }
            // Only wheel-edit the band after clicking it (prevents accidental edits when scrolling page).
            if active_band == Some(i) {
                apply_wheel_u8(ui, &mut resp, &mut cfg.bands[i].gain_cc, 0..=127, 1);
            }

            let db = gain_cc_to_db(cfg.bands[i].gain_cc);
            let cx = track_rect.center().x;
            let mid_y = track_rect.center().y;
            let norm = ((db + 12.0) / 24.0).clamp(0.0, 1.0);
            let thumb_y = track_rect.bottom() - norm * track_rect.height();

            let p = ui.painter();
            let saved_gain = saved.map(|s| s.bands[i].gain_cc).filter(|g| *g != cfg.bands[i].gain_cc);
            // Frequency header label
            p.text(
                pos2(cx, col_rect.top() + 7.0),
                egui::Align2::CENTER_CENTER,
                labels[i],
                FontId::proportional(11.0),
                if saved_gain.is_some() {
                    crate::rig::unsaved::UNSAVED
                } else if active_band == Some(i) || db.abs() >= 0.1 {
                    theme::TEXT
                } else {
                    theme::MUTED
                },
            );
            if let Some(g) = saved_gain {
                let sy = track_rect.bottom() - ((gain_cc_to_db(g) + 12.0) / 24.0).clamp(0.0, 1.0) * track_rect.height();
                p.line_segment([pos2(cx - 11.0, sy), pos2(cx + 11.0, sy)], Stroke::new(2.0_f32, crate::rig::unsaved::UNSAVED.gamma_multiply(0.8)));
            }

            // The live level of this band, behind the groove
            if let Some((s, shown)) = spectrum {
                let (lo, hi) = eq_spectrum::graphic_band_range(&centers, i);
                eq_spectrum::paint_columns(p, track_rect, &s, shown, lo, hi);
            }

            // Track groove + center tick
            let groove = Rect::from_center_size(pos2(cx, mid_y), vec2(6.0, track_rect.height()));
            p.rect_filled(groove, CornerRadius::same(3), Color32::from_rgb(20, 23, 30));
            p.line_segment(
                [pos2(cx - 8.0, mid_y), pos2(cx + 8.0, mid_y)],
                Stroke::new(1.0_f32, Color32::from_rgb(65, 70, 84)),
            );

            // Colored gain bar from 0 dB center to thumb
            if (thumb_y - mid_y).abs() > 1.0 {
                let fill = Rect::from_min_max(
                    pos2(cx - 3.0, thumb_y.min(mid_y)),
                    pos2(cx + 3.0, thumb_y.max(mid_y)),
                );
                p.rect_filled(fill, CornerRadius::same(2), accent.gamma_multiply(0.85));
            }

            // Fader cap
            let cap = Rect::from_center_size(pos2(cx, thumb_y), vec2(22.0, 11.0));
            let cap_fill = if resp.dragged() {
                accent
            } else if active_band == Some(i) || resp.hovered() {
                Color32::from_rgb(76, 84, 100)
            } else {
                Color32::from_rgb(54, 60, 74)
            };
            p.rect_filled(cap, CornerRadius::same(3), cap_fill);
            p.rect_stroke(
                cap,
                CornerRadius::same(3),
                Stroke::new(
                    1.0_f32,
                    if active_band == Some(i) || db.abs() >= 0.1 || resp.hovered() {
                        accent
                    } else {
                        Color32::from_rgb(90, 96, 112)
                    },
                ),
                egui::StrokeKind::Inside,
            );
            p.line_segment(
                [pos2(cap.left() + 4.0, cap.center().y), pos2(cap.right() - 4.0, cap.center().y)],
                Stroke::new(1.0_f32, Color32::from_rgb(225, 230, 240)),
            );

            // Live dB readout underneath
            let db_txt = if db.abs() < 0.05 { "0.0".into() } else { format!("{db:+.1}") };
            p.text(
                pos2(cx, col_rect.bottom() - 6.0),
                egui::Align2::CENTER_CENTER,
                db_txt,
                FontId::monospace(9.5),
                if db.abs() >= 0.1 { accent } else { theme::MUTED },
            );

            let saved_line = saved_gain.map(|g| format!("\n\nSaved: {}", fmt_db(gain_cc_to_db(g)))).unwrap_or_default();
            resp.on_hover_text(format!(
                "{} Hz: {} · Drag to adjust · Click then scroll/arrows to fine-tune · Double-click to reset to 0.0 dB{saved_line}",
                labels[i],
                fmt_db(db)
            ));
        }
    });
    ui.ctx().data_mut(|d| {
        if let Some(b) = active_band {
            d.insert_temp(active_band_id, b);
        }
    });

    ui.add_space(6.0);
    ui.separator();
    ui.add_space(4.0);
}

fn show_parametric_ui(
    ui: &mut egui::Ui,
    base_id: egui::Id,
    mode: EqPanelMode,
    cfg: &mut MultiBandEqCfg,
    accent: Color32,
    saved: Option<&MultiBandEqCfg>,
    spectrum: LiveSpectrum,
) {
    let n_bands = mode.active_bands();
    let sel_id = base_id.with("sel_band");
    let mut sel: usize = ui
        .ctx()
        .data_mut(|d| *d.get_temp_mut_or(sel_id, 0usize))
        .min(n_bands - 1);

    // 1. Large interactive 20 Hz .. 20 kHz curve canvas with draggable band nodes
    let graph_w = ui.available_width().max(220.0);
    let (graph_rect, _) = ui.allocate_exact_size(vec2(graph_w, 168.0), Sense::hover());
    paint_response_canvas(
        ui,
        graph_rect,
        cfg,
        mode,
        Some(sel),
        accent,
        true,
        saved,
        spectrum,
    );

    // Draggable numbered band nodes first; selected band's Q handles win hit-testing over any
    // overlapping neighbor band nodes and paint on top.
    let ptr_for_hit = ui.input(|i| i.pointer.press_origin().or_else(|| i.pointer.hover_pos()));
    let orig_sel = sel;
    let sel_center = (n_bands > 0).then(|| {
        let (_, sf0, sg, sq) = band_params(cfg, mode, orig_sel);
        (pos2(hz_to_x(graph_rect, sf0), db_to_y(graph_rect, sg)), sq)
    });
    let q_blocks_node = |i: usize, node_center: Pos2| -> bool {
        let Some((sc, sq)) = sel_center else {
            return false;
        };
        if i == orig_sel {
            return false;
        }
        eq_q_handles::handles_contain(graph_rect, sc, sq, node_center)
            || ptr_for_hit.is_some_and(|pos| eq_q_handles::handles_contain(graph_rect, sc, sq, pos))
    };
    let p = ui.painter().with_clip_rect(graph_rect);
    for i in 0..n_bands {
        let (_, f0, g, q) = band_params(cfg, mode, i);
        let center = pos2(hz_to_x(graph_rect, f0), db_to_y(graph_rect, g));
        let hit = Rect::from_center_size(center, vec2(20.0, 20.0));
        let sense = if q_blocks_node(i, center) {
            Sense::hover()
        } else {
            Sense::click_and_drag()
        };
        let mut resp = ui.interact(hit, base_id.with(("peq_node", i)), sense);

        if resp.clicked() || resp.dragged() {
            sel = i;
        }
        if resp.double_clicked() {
            cfg.bands[i].gain_cc = 64;
            sel = i;
            resp.mark_changed();
        } else if resp.dragged() {
            if let Some(ptr) = resp.interact_pointer_pos() {
                cfg.bands[i].freq_cc = hz_to_freq_cc(x_to_hz(graph_rect, ptr.x));
                cfg.bands[i].gain_cc = db_to_gain_cc(y_to_db(graph_rect, ptr.y));
                resp.mark_changed();
            }
        }
        // Mouse wheel directly on a node adjusts its Q bandwidth!
        let w_steps = wheel_steps(ui, &resp);
        if w_steps != 0 {
            sel = i;
            let next_q = (cfg.bands[i].q_cc as i32 + w_steps * 2).clamp(0, 127) as u8;
            if next_q != cfg.bands[i].q_cc {
                cfg.bands[i].q_cc = next_q;
                resp.mark_changed();
            }
        }

        let bcol = BAND_COLORS[i % BAND_COLORS.len()];
        let is_sel = sel == i;
        let r = if is_sel {
            9.5
        } else if resp.hovered() {
            8.5
        } else {
            7.5
        };
        if is_sel {
            p.circle_stroke(
                center,
                r + 3.0,
                Stroke::new(1.5_f32, bcol.gamma_multiply(0.55)),
            );
        }
        p.circle_filled(
            center,
            r,
            if is_sel || g.abs() >= 0.1 {
                bcol
            } else {
                Color32::from_rgb(44, 48, 60)
            },
        );
        p.circle_stroke(
            center,
            r,
            Stroke::new(1.2_f32, Color32::from_rgb(18, 20, 26)),
        );
        p.text(
            center,
            egui::Align2::CENTER_CENTER,
            format!("{}", i + 1),
            FontId::proportional(if is_sel { 10.5 } else { 9.5 }),
            if is_sel || g.abs() >= 0.1 {
                Color32::from_rgb(14, 16, 20)
            } else {
                theme::TEXT
            },
        );

        resp.on_hover_text(format!(
            "Band {} · {} · {} · Q {:.2}\nDrag: Freq / Gain · Drag handles or scroll wheel: Q · Double-click: Reset 0 dB",
            i + 1,
            fmt_freq_hz(f0),
            fmt_db(g),
            q
        ));
    }

    if n_bands > 0 {
        let (skind, sf0, sg, sq) = band_params(cfg, mode, sel);
        let s_center = pos2(hz_to_x(graph_rect, sf0), db_to_y(graph_rect, sg));
        let default_q = if skind == BandKind::Peak { 1.41 } else { 0.71 };
        let bcol = BAND_COLORS[sel % BAND_COLORS.len()];
        if let Some(new_q) = eq_q_handles::show_q_handles(
            ui,
            &p,
            graph_rect,
            base_id.with(("peq_q", sel)),
            s_center,
            9.5,
            sq,
            default_q,
            bcol,
        ) {
            let next_q = q_to_q_cc(new_q);
            if next_q != cfg.bands[sel].q_cc {
                cfg.bands[sel].q_cc = next_q;
            }
        }
    }

    ui.ctx().data_mut(|d| d.insert_temp(sel_id, sel));
    ui.add_space(6.0);

    // 2. Band selector pills + optional Low/High Shelf & Reset Band
    ui.horizontal_wrapped(|ui| {
        eq_inline_label(ui, RichText::new("Band:").size(11.5).color(theme::MUTED));
        for i in 0..n_bands {
            let bcol = BAND_COLORS[i % BAND_COLORS.len()];
            let active = gain_cc_to_db(cfg.bands[i].gain_cc).abs() >= 0.1;
            let lbl = if active {
                format!("{}●", i + 1)
            } else {
                format!("{}", i + 1)
            };
            let mut txt = RichText::new(lbl).size(11.5);
            if sel == i || active {
                txt = txt.color(bcol);
            }
            if crate::widgets::choice_chip(ui, sel == i, txt, bcol).clicked() {
                sel = i;
                ui.ctx().data_mut(|d| d.insert_temp(sel_id, sel));
            }
        }

        let last = n_bands - 1;
        if sel == 0 {
            let mut shelf = (cfg.flags & EQ_FLAG_LOW_SHELF) != 0;
            if ui
                .checkbox(
                    &mut shelf,
                    RichText::new("Low Shelf").size(11.5).color(theme::MUTED),
                )
                .on_hover_text("Switch Band 1 between Peaking Bell and Low Shelf")
                .changed()
            {
                if shelf {
                    cfg.flags |= EQ_FLAG_LOW_SHELF;
                } else {
                    cfg.flags &= !EQ_FLAG_LOW_SHELF;
                }
            }
        } else if sel == last {
            let mut shelf = (cfg.flags & EQ_FLAG_HIGH_SHELF) != 0;
            if ui
                .checkbox(
                    &mut shelf,
                    RichText::new("High Shelf").size(11.5).color(theme::MUTED),
                )
                .on_hover_text("Switch top band between Peaking Bell and High Shelf")
                .changed()
            {
                if shelf {
                    cfg.flags |= EQ_FLAG_HIGH_SHELF;
                } else {
                    cfg.flags &= !EQ_FLAG_HIGH_SHELF;
                }
            }
        }

        if ui.small_button("Reset Band").clicked() {
            let def_hz = if mode == EqPanelMode::Parametric3 {
                PARAM_3_DEFAULT_FREQS_HZ[sel]
            } else {
                ISO_10_FREQS_HZ[sel]
            };
            cfg.bands[sel] = EqBandCfg {
                freq_cc: hz_to_freq_cc(def_hz),
                gain_cc: 64,
                q_cc: if mode == EqPanelMode::Parametric3 {
                    38
                } else {
                    50
                },
            };
        }
    });

    // 3. Selected band fine sliders (Frequency, Gain, Q — flush-left + mouse-wheel + double-click reset!)
    let bcol = BAND_COLORS[sel % BAND_COLORS.len()];
    let def_hz = if mode == EqPanelMode::Parametric3 {
        PARAM_3_DEFAULT_FREQS_HZ[sel]
    } else if mode == EqPanelMode::Parametric5 {
        MESA_5_FREQS_HZ[sel]
    } else {
        ISO_10_FREQS_HZ[sel]
    };
    let def_q = if mode == EqPanelMode::Parametric3 {
        38
    } else {
        50
    };
    let narrow = ui.available_width() < 430.0;
    let draw_band_slider =
        |ui: &mut egui::Ui,
         id_salt: &str,
         label: RichText,
         val: &mut u8,
         def_v: u8,
         fmt: &dyn Fn(u8) -> String,
         distinct_wheel: bool| {
            if narrow {
                ui.vertical(|ui| {
                    ui.horizontal(|ui| {
                        eq_inline_label(ui, label);
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            crate::rig::typable_u8(
                                ui,
                                (id_salt, sel),
                                72.0,
                                val,
                                0..=127,
                                fmt,
                                |t: String| {
                                    RichText::new(t).monospace().size(11.5).color(theme::MUTED)
                                },
                            );
                        });
                    });
                    ui.scope(|ui| {
                        ui.spacing_mut().slider_width = (ui.available_width() - 4.0).max(60.0);
                        let mut r =
                            ui.add(crate::rig::primary_slider(ui, val, 0..=127).show_value(false));
                        crate::rig::reset_on_double_click(ui, &mut r, val, def_v);
                        if distinct_wheel {
                            apply_wheel_u8_distinct(ui, &mut r, val, 0..=127, fmt);
                        } else {
                            apply_wheel_u8(ui, &mut r, val, 0..=127, 1);
                        }
                    });
                });
            } else {
                crate::adaptive::row(ui, |ui| {
                    eq_left_label(ui, 128.0, label);
                    let mut r =
                        ui.add(crate::rig::primary_slider(ui, val, 0..=127).show_value(false));
                    crate::rig::reset_on_double_click(ui, &mut r, val, def_v);
                    if distinct_wheel {
                        apply_wheel_u8_distinct(ui, &mut r, val, 0..=127, fmt);
                    } else {
                        apply_wheel_u8(ui, &mut r, val, 0..=127, 1);
                    }
                    crate::rig::typable_u8(ui, (id_salt, sel), 72.0, val, 0..=127, fmt, |t: String| {
                        RichText::new(t).monospace().size(11.5).color(theme::MUTED)
                    });
                });
            }
        };
    draw_band_slider(
        ui,
        "eq_freq",
        RichText::new(format!("Band {} Freq", sel + 1))
            .size(12.0)
            .color(bcol),
        &mut cfg.bands[sel].freq_cc,
        hz_to_freq_cc(def_hz),
        &|v| fmt_freq_hz(freq_cc_to_hz(v)),
        false,
    );
    draw_band_slider(
        ui,
        "eq_gain",
        RichText::new(format!("Band {} Gain", sel + 1)).size(12.0),
        &mut cfg.bands[sel].gain_cc,
        64,
        &|v| fmt_db(gain_cc_to_db(v)),
        true,
    );
    draw_band_slider(
        ui,
        "eq_q",
        RichText::new(format!("Band {} Q (Width)", sel + 1)).size(12.0),
        &mut cfg.bands[sel].q_cc,
        def_q,
        &|v| format!("{:.2}", q_cc_to_q(v)),
        false,
    );

    ui.add_space(4.0);
}

fn cut_label(hz: Option<f32>) -> String {
    match hz {
        None => "Off".into(),
        Some(f) if f >= 1000.0 => format!("{:.1} kHz", f / 1000.0),
        Some(f) => format!("{f:.0} Hz"),
    }
}

/// Low Cut and High Cut sliders with 6 / 12 / 18 / 24 dB/oct slope selectors (double-click: off).
/// Returns true when either cutoff or slope changed.
pub fn cut_sliders(ui: &mut egui::Ui, cfg: &mut MultiBandEqCfg) -> bool {
    cut_sliders_saved(ui, cfg, None)
}

/// [`cut_sliders`] with unsaved markers against `saved`: a cut (or its slope) that differs gets a
/// red label with "Saved: …" on hover and a red tick where the saved cut-off sits.
pub fn cut_sliders_saved(
    ui: &mut egui::Ui,
    cfg: &mut MultiBandEqCfg,
    saved: Option<&MultiBandEqCfg>,
) -> bool {
    let prev = (
        cfg.low_cut_cc,
        cfg.high_cut_cc,
        cfg.low_cut_slope,
        cfg.high_cut_slope,
    );
    let saved_lo = saved.map(|s| (s.low_cut_cc, s.low_cut_slope));
    let saved_hi = saved.map(|s| (s.high_cut_cc, s.high_cut_slope));
    let narrow = ui.available_width() < 430.0;
    for (label, hint, value, slope_bits, off, fmt, saved) in [
        (
            "Low Cut",
            "Removes lows below this · double-click: Off",
            &mut cfg.low_cut_cc,
            &mut cfg.low_cut_slope,
            LOW_CUT_OFF,
            low_cut_hz as fn(u8) -> Option<f32>,
            saved_lo,
        ),
        (
            "High Cut",
            "Removes highs above this · double-click: Off",
            &mut cfg.high_cut_cc,
            &mut cfg.high_cut_slope,
            HIGH_CUT_OFF,
            high_cut_hz as fn(u8) -> Option<f32>,
            saved_hi,
        ),
    ] {
        let saved = saved.filter(|s| *s != (*value, *slope_bits));
        let saved_text = saved.map(|(v, sl)| {
            format!(
                "{} · {}",
                cut_label(fmt(v)),
                CutSlope::from_bits(sl).label()
            )
        });
        if narrow {
            ui.vertical(|ui| {
                ui.horizontal(|ui| {
                    let lbl_w = (ui.available_width() - 148.0).clamp(64.0, 128.0);
                    crate::rig::unsaved::setting_label(
                        ui,
                        lbl_w,
                        label,
                        12.0,
                        saved_text.as_deref(),
                    );
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        let cur_slope = CutSlope::from_bits(*slope_bits);
                        egui::ComboBox::from_id_salt(ui.id().with(("eq_cut_slope", label)))
                            .selected_text(cur_slope.short_label())
                            .fit_width(ui, 64.0)
                            .show_ui(ui, |ui| {
                                for s in CutSlope::ALL {
                                    if ui.selectable_label(cur_slope == s, s.label()).clicked() {
                                        *slope_bits = s.to_bits();
                                    }
                                }
                            });
                        crate::rig::typable_u8(
                            ui,
                            ("eq_cut", label),
                            64.0,
                            value,
                            0..=127,
                            |v| cut_label(fmt(v)),
                            |t: String| RichText::new(t).monospace().size(11.5).color(theme::MUTED),
                        );
                    });
                });
                ui.scope(|ui| {
                    ui.spacing_mut().slider_width = (ui.available_width() - 4.0).max(60.0);
                    let mut r = ui
                        .add(crate::rig::primary_slider(ui, value, 0..=127).show_value(false))
                        .on_hover_text(hint);
                    if let Some((v, _)) = saved.filter(|(v, _)| *v != *value) {
                        crate::rig::unsaved::saved_tick(ui, &r, v as f32 / 127.0);
                    }
                    crate::rig::reset_on_double_click(ui, &mut r, value, off);
                    apply_wheel_u8_distinct(ui, &mut r, value, 0..=127, |v| cut_label(fmt(v)));
                });
            });
        } else {
            crate::adaptive::row(ui, |ui| {
                crate::rig::unsaved::setting_label(ui, 128.0, label, 12.0, saved_text.as_deref());
                let mut r = ui
                    .add(crate::rig::primary_slider(ui, value, 0..=127).show_value(false))
                    .on_hover_text(hint);
                if let Some((v, _)) = saved.filter(|(v, _)| *v != *value) {
                    crate::rig::unsaved::saved_tick(ui, &r, v as f32 / 127.0);
                }
                crate::rig::reset_on_double_click(ui, &mut r, value, off);
                apply_wheel_u8_distinct(ui, &mut r, value, 0..=127, |v| cut_label(fmt(v)));
                crate::rig::typable_u8(
                    ui,
                    ("eq_cut", label),
                    64.0,
                    value,
                    0..=127,
                    |v| cut_label(fmt(v)),
                    |t: String| RichText::new(t).monospace().size(11.5).color(theme::MUTED),
                );
                let cur_slope = CutSlope::from_bits(*slope_bits);
                egui::ComboBox::from_id_salt(ui.id().with(("eq_cut_slope", label)))
                    .selected_text(cur_slope.short_label())
                    .fit_width(ui, 64.0)
                    .show_ui(ui, |ui| {
                        for s in CutSlope::ALL {
                            if ui.selectable_label(cur_slope == s, s.label()).clicked() {
                                *slope_bits = s.to_bits();
                            }
                        }
                    });
            });
        }
    }
    prev != (
        cfg.low_cut_cc,
        cfg.high_cut_cc,
        cfg.low_cut_slope,
        cfg.high_cut_slope,
    )
}

fn show_eq_footer_controls(
    ui: &mut egui::Ui,
    cfg: &mut MultiBandEqCfg,
    saved: Option<&MultiBandEqCfg>,
    mut level_menu: Option<ControlMenu>,
) {
    let mut menu = |ui: &mut egui::Ui, r: &egui::Response, part| {
        if let Some(m) = level_menu.as_mut() {
            m(ui, r, part);
        }
    };
    cut_sliders_saved(ui, cfg, saved);
    let saved_lvl = saved.map(|s| s.level_cc).filter(|l| *l != cfg.level_cc);
    let saved_text = saved_lvl.map(|l| fmt_db(gain_cc_to_db(l)));
    if ui.available_width() < 430.0 {
        ui.vertical(|ui| {
            ui.horizontal(|ui| {
                let lbl_w = (ui.available_width() - 148.0).clamp(72.0, 128.0);
                let name = crate::rig::unsaved::setting_label(
                    ui,
                    lbl_w,
                    "Output Level",
                    12.0,
                    saved_text.as_deref(),
                );
                menu(ui, &name, ControlPart::Name);
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui
                        .small_button("Flat All")
                        .on_hover_text("Reset all band gains and output level to 0.0 dB")
                        .clicked()
                    {
                        cfg.flatten_gains();
                    }
                    crate::rig::typable_u8(
                        ui,
                        "eq_level",
                        64.0,
                        &mut cfg.level_cc,
                        0..=127,
                        |v| fmt_db(gain_cc_to_db(v)),
                        |t: String| RichText::new(t).monospace().size(11.5).color(theme::MUTED),
                    );
                });
            });
            ui.scope(|ui| {
                ui.spacing_mut().slider_width = (ui.available_width() - 4.0).max(60.0);
                let mut r = ui.add(
                    crate::rig::primary_slider(ui, &mut cfg.level_cc, 0..=127).show_value(false),
                );
                if let Some(l) = saved_lvl {
                    crate::rig::unsaved::saved_tick(ui, &r, l as f32 / 127.0);
                }
                crate::rig::reset_on_double_click(ui, &mut r, &mut cfg.level_cc, 64);
                apply_wheel_u8_distinct(ui, &mut r, &mut cfg.level_cc, 0..=127, |v| {
                    fmt_db(gain_cc_to_db(v))
                });
                menu(ui, &r, ControlPart::Slider);
            });
        });
    } else {
        crate::adaptive::row(ui, |ui| {
            let name = crate::rig::unsaved::setting_label(
                ui,
                128.0,
                "Output Level",
                12.0,
                saved_text.as_deref(),
            );
            let mut r = ui
                .add(crate::rig::primary_slider(ui, &mut cfg.level_cc, 0..=127).show_value(false));
            if let Some(l) = saved_lvl {
                crate::rig::unsaved::saved_tick(ui, &r, l as f32 / 127.0);
            }
            crate::rig::reset_on_double_click(ui, &mut r, &mut cfg.level_cc, 64);
            apply_wheel_u8_distinct(ui, &mut r, &mut cfg.level_cc, 0..=127, |v| {
                fmt_db(gain_cc_to_db(v))
            });
            menu(ui, &r, ControlPart::Slider);
            crate::rig::typable_u8(
                ui,
                "eq_level",
                72.0,
                &mut cfg.level_cc,
                0..=127,
                |v| fmt_db(gain_cc_to_db(v)),
                |t: String| RichText::new(t).monospace().size(11.5).color(theme::MUTED),
            );
            menu(ui, &name, ControlPart::Name);
            if ui
                .small_button("Flat All")
                .on_hover_text("Reset all band gains and output level to 0.0 dB")
                .clicked()
            {
                cfg.flatten_gains();
            }
        });
    }
}

fn eq_inline_label(ui: &mut egui::Ui, text: impl Into<egui::WidgetText>) {
    let widget_text: egui::WidgetText = text.into();
    let galley = widget_text.into_galley(
        ui,
        Some(egui::TextWrapMode::Extend),
        f32::INFINITY,
        egui::TextStyle::Body,
    );
    let row_h = ui
        .spacing()
        .interact_size
        .y
        .max(galley.size().y + ui.spacing().button_padding.y * 2.0);
    let (rect, _) = ui.allocate_exact_size(vec2(galley.size().x, row_h), Sense::hover());
    if ui.is_rect_visible(rect) {
        let pos = Pos2::new(rect.left(), rect.center().y - galley.size().y * 0.5);
        ui.painter().galley(pos, galley, ui.visuals().text_color());
    }
}

fn eq_left_label(ui: &mut egui::Ui, width: f32, text: RichText) {
    let widget_text: egui::WidgetText = text.into();
    let galley = widget_text.into_galley(
        ui,
        Some(egui::TextWrapMode::Truncate),
        width,
        egui::TextStyle::Body,
    );
    let row_h = ui.spacing().interact_size.y.max(galley.size().y);
    let (rect, _) = ui.allocate_exact_size(vec2(width, row_h), Sense::hover());
    if ui.is_rect_visible(rect) {
        let pos = Pos2::new(rect.left(), rect.center().y - galley.size().y * 0.5);
        ui.painter().galley(pos, galley, ui.visuals().text_color());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cuts_off_by_default_and_minus_3_db_at_corner() {
        let cfg = MultiBandEqCfg::default_10band();
        assert_eq!(
            (low_cut_hz(cfg.low_cut_cc), high_cut_hz(cfg.high_cut_cc)),
            (None, None)
        );
        assert!(
            (low_cut_hz(1).unwrap() - 20.5).abs() < 0.5
                && (low_cut_hz(127).unwrap() - 600.0).abs() < 0.5
        );
        assert!(
            (high_cut_hz(0).unwrap() - 1500.0).abs() < 0.5
                && (high_cut_hz(126).unwrap() - 20_000.0).abs() < 1.0
        );
        let hp = BiquadCoeffs::butterworth(true, 100.0, 48_000.0);
        assert!((hp.mag_db(100.0, 48_000.0) + 3.01).abs() < 0.05);
        assert!(hp.mag_db(10_000.0, 48_000.0).abs() < 0.05);
        let lp = BiquadCoeffs::butterworth(false, 5000.0, 48_000.0);
        assert!((lp.mag_db(5000.0, 48_000.0) + 3.01).abs() < 0.05);
        assert!(lp.mag_db(100.0, 48_000.0).abs() < 0.05);
        // Older saved configs without the fields load with both cuts off.
        let mut v = serde_json::to_value(cfg).unwrap();
        v.as_object_mut().unwrap().remove("low_cut_cc");
        v.as_object_mut().unwrap().remove("high_cut_cc");
        let back: MultiBandEqCfg = serde_json::from_value(v).unwrap();
        assert_eq!(back, cfg);
    }

    #[test]
    fn bytes_roundtrip_and_uninitialized_defaults() {
        let mut cfg = MultiBandEqCfg::default_3band_parametric();
        cfg.bands[1].gain_cc = db_to_gain_cc(6.0);
        cfg.level_cc = db_to_gain_cc(-3.0);
        let bytes = cfg.to_bytes();
        assert!(
            bytes.iter().all(|&b| b <= 127),
            "all SysEx bytes must be 7-bit clean"
        );
        assert_eq!(MultiBandEqCfg::from_bytes(&bytes), cfg);

        // Zeroed bytes from legacy flash fall back cleanly to flat 10-band defaults
        let legacy = [0u8; 32];
        let decoded = MultiBandEqCfg::from_bytes(&legacy);
        assert!(decoded.is_flat(10));
        assert_eq!(decoded.level_cc, 64);
    }

    #[test]
    fn rbj_peaking_and_shelf_responses_match_target_db() {
        let flat = MultiBandEqCfg::default_10band();
        for &hz in &[31.25, 250.0, 1000.0, 4000.0, 16000.0] {
            assert!(eval_total_mag_db(&flat, EqPanelMode::Graphic10, hz).abs() < 1e-4);
        }

        // +6 dB peaking bell at 1000 Hz hits +6.0 dB at 1 kHz and ~0 dB far away
        let peak = BiquadCoeffs::design(BandKind::Peak, 1000.0, 6.0, 1.414, 48_000.0);
        assert!((peak.mag_db(1000.0, 48_000.0) - 6.0).abs() < 0.05);
        assert!(peak.mag_db(50.0, 48_000.0).abs() < 0.15);

        // -6 dB low shelf at 200 Hz hits ~-6 dB at 20 Hz and ~0 dB at 10 kHz
        let ls = BiquadCoeffs::design(BandKind::LowShelf, 200.0, -6.0, 0.707, 48_000.0);
        assert!((ls.mag_db(20.0, 48_000.0) - (-6.0)).abs() < 0.25);
        assert!(ls.mag_db(10_000.0, 48_000.0).abs() < 0.1);

        // +6 dB high shelf at 4 kHz hits ~+6 dB at 18 kHz and ~0 dB at 50 Hz
        let hs = BiquadCoeffs::design(BandKind::HighShelf, 4000.0, 6.0, 0.707, 48_000.0);
        assert!((hs.mag_db(18_000.0, 48_000.0) - 6.0).abs() < 0.35);
        assert!(hs.mag_db(50.0, 48_000.0).abs() < 0.1);
    }


    #[test]
    fn butterworth_cut_slopes_match_6_12_18_24_db_per_octave() {
        let eval_lp = |slope: CutSlope, hz: f32| {
            let (s0, s1) = BiquadCoeffs::cut_sections(false, 2000.0, slope.to_bits(), 48_000.0);
            s0.mag_db(hz, 48_000.0) + s1.map_or(0.0, |b| b.mag_db(hz, 48_000.0))
        };
        // All 4 slopes cross -3.0 dB right at the cutoff frequency (2000 Hz)
        for s in CutSlope::ALL {
            assert!((eval_lp(s, 2000.0) - (-3.01)).abs() < 0.15, "slope={s:?}");
        }
        // 1 octave above cutoff (4000 Hz): 6 < 12 < 18 < 24 dB/oct attenuation
        let d6 = eval_lp(CutSlope::Db6, 4000.0);
        let d12 = eval_lp(CutSlope::Db12, 4000.0);
        let d18 = eval_lp(CutSlope::Db18, 4000.0);
        let d24 = eval_lp(CutSlope::Db24, 4000.0);
        assert!(
            d6 > d12 + 4.0 && d12 > d18 + 4.0 && d18 > d24 + 4.0,
            "d6={d6} d12={d12} d18={d18} d24={d24}"
        );
    }

    #[test]
    fn graphic10_keeps_all_ten_bands_on_one_row_on_foldable_widths() {
        use crate::layout::{Layout, SizeClass};
        for width in [540.0_f32, 680.0, 820.0] {
            let ctx = egui::Context::default();
            let mut cfg = MultiBandEqCfg::default();
            let raw = egui::RawInput {
                screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), vec2(width, 600.0))),
                ..Default::default()
            };
            let mut shapes = Vec::new();
            for _ in 0..2 {
                shapes = ctx
                    .run(raw.clone(), |ctx| {
                        ctx.data_mut(|d| {
                            d.insert_temp(
                                egui::Id::new("openrig_layout"),
                                Layout {
                                    class: if width >= 840.0 {
                                        SizeClass::Expanded
                                    } else {
                                        SizeClass::Medium
                                    },
                                    touch: true,
                                    portrait: width < 700.0,
                                    size: vec2(width, 600.0),
                                },
                            );
                        });
                        egui::CentralPanel::default().show(ctx, |ui| {
                            show_multiband_eq_panel(
                                ui,
                                "geq10_test",
                                EqPanelMode::Graphic10,
                                &mut cfg,
                                theme::OK,
                            );
                        });
                    })
                    .shapes;
            }
            // Skip the response-curve grid labels above y=125 and inspect the fader header row.
            let band_pos = |lbl: &str| {
                shapes.iter().find_map(|s| match &s.shape {
                    egui::Shape::Text(t) if t.galley.text() == lbl && t.pos.y > 125.0 => {
                        Some(t.pos)
                    }
                    _ => None,
                })
            };
            let p31 = band_pos("31").expect("31 Hz fader label drawn");
            let p16k = band_pos("16k").expect("16k fader label drawn");
            assert!(
                (p16k.y - p31.y).abs() < 2.0,
                "16k band wrapped onto a second row at width={width}: y31={}, y16k={}",
                p31.y,
                p16k.y
            );
            assert!(
                p16k.x < width,
                "16k band overflowed right edge at width={width}: x16k={}",
                p16k.x
            );
        }
    }

    #[test]
    fn parametric_q_handles_drag_double_click_and_center_move() {
        let ctx = egui::Context::default();
        let mut cfg = MultiBandEqCfg::default_3band_parametric();
        // Band 0 is LowShelf (default Q 0.71); set custom Q so we can test reset too.
        let start_q_cc = q_to_q_cc(2.0);
        cfg.bands[0].q_cc = start_q_cc;
        let orig_freq_cc = cfg.bands[0].freq_cc;
        let orig_gain_cc = cfg.bands[0].gain_cc;

        let graph_rect = Rect::from_min_size(pos2(0.0, 0.0), vec2(520.0, 168.0));
        let (_, sf0, sg, sq) = band_params(&cfg, EqPanelMode::Parametric3, 0);
        let center = pos2(hz_to_x(graph_rect, sf0), db_to_y(graph_rect, sg));
        let arm = eq_q_handles::arm_px_for_q(graph_rect.width(), sq);
        let r_tip = pos2(center.x + arm, center.y);

        let run_frame = |t: f64, events: Vec<egui::Event>, c: &mut MultiBandEqCfg| -> bool {
            let mut changed = false;
            let raw = egui::RawInput {
                screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), vec2(520.0, 320.0))),
                time: Some(t),
                events,
                ..Default::default()
            };
            let _ = ctx.run(raw, |ctx| {
                egui::CentralPanel::default()
                    .frame(egui::Frame::NONE)
                    .show(ctx, |ui| {
                        changed = show_multiband_eq_panel(
                            ui,
                            "peq_q_handle_test",
                            EqPanelMode::Parametric3,
                            c,
                            theme::OK,
                        );
                    });
            });
            changed
        };
        let press = |pos: Pos2| {
            vec![
                egui::Event::PointerMoved(pos),
                egui::Event::PointerButton {
                    pos,
                    button: egui::PointerButton::Primary,
                    pressed: true,
                    modifiers: Default::default(),
                },
            ]
        };
        let release = |pos: Pos2| {
            vec![egui::Event::PointerButton {
                pos,
                button: egui::PointerButton::Primary,
                pressed: false,
                modifiers: Default::default(),
            }]
        };

        let _ = run_frame(0.0, vec![], &mut cfg);
        let _ = run_frame(0.05, vec![], &mut cfg);

        // Drag right handle outward -> Q cc decreases.
        let _ = run_frame(0.10, press(r_tip), &mut cfg);
        assert!(run_frame(
            0.13,
            vec![egui::Event::PointerMoved(pos2(r_tip.x + 26.0, r_tip.y))],
            &mut cfg
        ));
        assert!(
            cfg.bands[0].q_cc < start_q_cc,
            "outward drag must lower q_cc: {} vs {start_q_cc}",
            cfg.bands[0].q_cc
        );
        // Drag inward past start -> Q cc increases.
        let after_out = cfg.bands[0].q_cc;
        let _ = run_frame(
            0.16,
            vec![egui::Event::PointerMoved(pos2(r_tip.x - 18.0, r_tip.y))],
            &mut cfg,
        );
        assert!(
            cfg.bands[0].q_cc > after_out,
            "inward drag must raise q_cc: {} vs {after_out}",
            cfg.bands[0].q_cc
        );
        let _ = run_frame(0.19, release(pos2(r_tip.x - 18.0, r_tip.y)), &mut cfg);
        assert_eq!(cfg.bands[0].freq_cc, orig_freq_cc);
        assert_eq!(cfg.bands[0].gain_cc, orig_gain_cc);

        // Double-click right handle resets LowShelf Q to 0.71.
        let cur_q = q_cc_to_q(cfg.bands[0].q_cc);
        let cur_tip = pos2(center.x + eq_q_handles::arm_px_for_q(graph_rect.width(), cur_q), center.y);
        let _ = run_frame(0.50, vec![], &mut cfg);
        let _ = run_frame(0.55, press(cur_tip), &mut cfg);
        let _ = run_frame(0.57, release(cur_tip), &mut cfg);
        let _ = run_frame(0.62, press(cur_tip), &mut cfg);
        let _ = run_frame(0.64, release(cur_tip), &mut cfg);
        assert_eq!(cfg.bands[0].q_cc, q_to_q_cc(0.71));

        // Center-node drag moves Freq/Gain without changing Q.
        let q_before_move = cfg.bands[0].q_cc;
        let _ = run_frame(1.20, press(center), &mut cfg);
        let _ = run_frame(
            1.23,
            vec![egui::Event::PointerMoved(pos2(center.x + 25.0, center.y - 22.0))],
            &mut cfg,
        );
        assert_ne!(cfg.bands[0].freq_cc, orig_freq_cc);
        assert_ne!(cfg.bands[0].gain_cc, orig_gain_cc);
        assert_eq!(cfg.bands[0].q_cc, q_before_move);
    }

    #[test]
    fn parametric10_q_handle_wins_over_neighbor_node_at_760px() {
        let ctx = egui::Context::default();
        let mut cfg = MultiBandEqCfg::default_10band();
        let graph_rect = Rect::from_min_size(pos2(0.0, 0.0), vec2(760.0, 168.0));
        let (_, b4_f, b4_g, b4_q) = band_params(&cfg, EqPanelMode::Parametric10, 4);
        let b4_center = pos2(hz_to_x(graph_rect, b4_f), db_to_y(graph_rect, b4_g));
        let arm = eq_q_handles::arm_px_for_q(graph_rect.width(), b4_q);
        let r_tip = pos2(b4_center.x + arm, b4_center.y);
        let orig_q_cc = cfg.bands[4].q_cc;
        let orig_neighbor_freq = cfg.bands[5].freq_cc;

        let run_frame = |t: f64, events: Vec<egui::Event>, c: &mut MultiBandEqCfg| {
            let raw = egui::RawInput {
                screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), vec2(760.0, 320.0))),
                time: Some(t),
                events,
                ..Default::default()
            };
            let _ = ctx.run(raw, |ctx| {
                egui::CentralPanel::default()
                    .frame(egui::Frame::NONE)
                    .show(ctx, |ui| {
                        show_multiband_eq_panel(
                            ui,
                            "peq10_overlap_test",
                            EqPanelMode::Parametric10,
                            c,
                            theme::OK,
                        );
                    });
            });
        };

        // Prime layout, then click band 4 (index 4) to select it like a real user.
        run_frame(0.0, vec![], &mut cfg);
        run_frame(
            0.02,
            vec![
                egui::Event::PointerMoved(b4_center),
                egui::Event::PointerButton {
                    pos: b4_center,
                    button: egui::PointerButton::Primary,
                    pressed: true,
                    modifiers: Default::default(),
                },
            ],
            &mut cfg,
        );
        run_frame(
            0.03,
            vec![egui::Event::PointerButton {
                pos: b4_center,
                button: egui::PointerButton::Primary,
                pressed: false,
                modifiers: Default::default(),
            }],
            &mut cfg,
        );
        // Drag band 4's right Q handle (directly overlapping band 5 at 760 px width).
        run_frame(
            0.05,
            vec![
                egui::Event::PointerMoved(r_tip),
                egui::Event::PointerButton {
                    pos: r_tip,
                    button: egui::PointerButton::Primary,
                    pressed: true,
                    modifiers: Default::default(),
                },
            ],
            &mut cfg,
        );
        run_frame(
            0.08,
            vec![egui::Event::PointerMoved(pos2(r_tip.x - 24.0, r_tip.y))],
            &mut cfg,
        );
        assert!(
            cfg.bands[4].q_cc > orig_q_cc,
            "Q handle must win over overlapping neighbor node: band4.q_cc={} vs {orig_q_cc}, band5.freq_cc={} vs {orig_neighbor_freq}",
            cfg.bands[4].q_cc,
            cfg.bands[5].freq_cc
        );
        assert_eq!(cfg.bands[5].freq_cc, orig_neighbor_freq);
    }
}
