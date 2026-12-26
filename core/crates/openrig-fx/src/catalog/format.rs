//! Knob readouts: how a 0..127 value turns into what the effect does ("622 ms", "-12.0 dB",
//! "4.30 kHz"), and how typed text turns back into a value.
//!
//! A [`Format`] is data: a [`Curve`] (the firmware's own formula for the knob, with the same
//! constants and the same `2^x` / `log2` approximations the DSP uses, see [`Pow2`]), an optional
//! [`Map`] that turns the DSP quantity into a physical one (a one-pole coefficient into its
//! cut-off in Hz, a linear gain into dB), and a [`Unit`] that prints it in at most 9 characters.

use crate::math::{fast_exp2, fast_log2};
use serde::Serialize;

/// Readouts never exceed this many characters (the inspector's value box).
pub const MAX_READOUT_CHARS: usize = 9;

/// Sample rate the firmware formulas assume.
const FS: f32 = 48_000.0;

/// The firmware formula from a 0..127 value to the quantity the DSP uses.
#[derive(Clone, Copy, Debug, PartialEq, Serialize)]
pub enum Curve {
    /// `lo + v * step` (`step` is usually `span / 127`).
    Lin { lo: f32, step: f32 },
    /// `base * 2^(v * oct / div)`, with the `2^x` the firmware computes it with.
    Exp2 { base: f32, oct: f32, div: f32, pow2: Pow2 },
    /// Compressor `log_map`: `base * ratio^(v / 127)`.
    LogMap { base: f32, ratio: f32 },
    /// `lo + span * (a t + b t²)` with `t = v / 127`.
    Poly { lo: f32, span: f32, a: f32, b: f32 },
    /// `mul * t^exp` with `t = v / 127`, multiplied out as the firmware does (`p * p * p`).
    Power { mul: f32, exp: u8 },
    /// `t² (3 - 2t)` with `t = v / 127` (0..1).
    Smoothstep,
    /// Classic EQ band gain `eq_curve(v) * mul` (linear, 0.25 .. 2.5).
    EqCurve { mul: f32 },
    /// `eq_cc_to_db`: 64 = 0 dB exactly, 0 = -range, 127 = +range.
    CenteredDb { range: f32 },
    /// NAM block `input_gain_curve` (linear, 0.25 .. 4).
    InputGain,
    /// Amp / cab level `2^((v / 127 - 0.5) * 4)` (linear, about -12 .. +12 dB, +0.1 dB at 64).
    Level { pow2: Pow2 },
    /// Downward expander ratio as the gain computer applies it (slope capped at 30: 127 = 31:1).
    ExpanderRatio,
    /// Integer step `lo + min((v * mul + add) / div, max)`.
    Index { mul: u16, add: u16, div: u16, max: u8, lo: i8 },
    /// NAM Align Delay in ms: 3 samples a step up to 80, then 5.74 .. 40 ms.
    NamAlign,
    /// Decay time (RT60, seconds) of a comb of average length `len` samples with feedback
    /// `fb_min + v * fb_span / 127`.
    CombRt60 { len: f32, fb_min: f32, fb_span: f32 },
    /// Filter sweep range: the bottom (`top: false`) or top of the sweep, Hz.
    FilterSweep { top: bool },
    /// Exact-midpoint 0..1 curve (`64 -> 0.5`): `lo + span * unit(v)`.
    CenteredUnit { lo: f32, span: f32 },
    /// Stereo widener delay in ms (`modern`: 2.00..20.00 ms, `classic`: 0.00..20.00 ms).
    StereoDelayMs { modern: bool },
    /// Modern Stereo Widener square-root High Cut curve (`20 kHz -> 2 kHz`).
    StereoHiCutHz,
    /// Stereo Expander Width (`0..300%`, anchored at 0/21/42/85/127 -> 0/50/100/200/300%).
    StereoExpanderWidth,
}

impl Curve {
    /// The quantity the DSP computes for `v`.
    pub fn eval(&self, v: u8) -> f32 {
        let vf = v as f32;
        match *self {
            Curve::Lin { lo, step } => lo + vf * step,
            Curve::Exp2 { base, oct, div, pow2 } => base * pow2.eval(vf * (oct / div)),
            Curve::LogMap { base, ratio } => base * fast_exp2(fast_log2(ratio) * (vf * (1.0 / 127.0))),
            Curve::Poly { lo, span, a, b } => {
                let t = vf * (1.0 / 127.0);
                lo + span * (a * t + b * t * t)
            }
            Curve::Power { mul, exp } => {
                let t = vf * (1.0 / 127.0);
                let mut x = 1.0;
                for _ in 0..exp {
                    x *= t;
                }
                mul * x
            }
            Curve::Smoothstep => {
                let t = vf * (1.0 / 127.0);
                t * t * (3.0 - 2.0 * t)
            }
            Curve::EqCurve { mul } => {
                let n = vf * (1.0 / 127.0);
                let g = if n <= 0.5 { 0.25 + n * 1.5 } else { 1.0 + (n - 0.5) * 3.0 };
                g * mul
            }
            Curve::CenteredDb { range } => match v {
                64 => 0.0,
                0..=63 => (vf - 64.0) * (range / 64.0),
                _ => (vf - 64.0) * (range / 63.0),
            },
            Curve::InputGain => {
                let n = vf * (1.0 / 127.0);
                if n <= 0.5 {
                    0.25 + n * 1.5
                } else {
                    let t = (n - 0.5) * 2.0;
                    1.0 + t * t * 3.0
                }
            }
            Curve::Level { pow2 } => pow2.eval((vf * (1.0 / 127.0) - 0.5) * 4.0),
            Curve::ExpanderRatio => {
                let ratio = if v >= 127 {
                    40.0
                } else {
                    let n = vf * (1.0 / 126.0);
                    1.5 + n * n * 18.5
                };
                1.0 + (ratio - 1.0).min(30.0)
            }
            Curve::Index { mul, add, div, max, lo } => {
                let i = ((v as u32 * mul as u32 + add as u32) / div as u32).min(max as u32);
                lo as f32 + i as f32
            }
            Curve::NamAlign => match v {
                0 => 0.0,
                1..=80 => vf * 3.0 / 48.0,
                _ => (240.0 + (vf - 80.0) * (1680.0 / 47.0)) / 48.0,
            },
            Curve::CombRt60 { len, fb_min, fb_span } => {
                let g = fb_min + vf * (fb_span / 127.0);
                3.0 * len / FS / -g.log10()
            }
            Curve::FilterSweep { top } => {
                let r = vf * (1.0 / 127.0);
                let oct = if top { 0.6 * r + (1.6 + 1.8 * r) } else { 0.6 * r };
                (260.0 * fast_exp2(oct)).min(4200.0)
            }
            Curve::CenteredUnit { lo, span } => lo + span * crate::dsp::modulation::stereo_unit_cc(v.min(127)),
            Curve::StereoDelayMs { modern } => {
                let u = crate::dsp::modulation::stereo_unit_cc(v.min(127));
                if modern { 2.0 + 18.0 * u } else { 20.0 * u }
            }
            Curve::StereoHiCutHz => {
                let hi = crate::dsp::modulation::stereo_hicut_eval(crate::dsp::modulation::stereo_unit_cc(v.min(127)));
                2000.0 + 18_000.0 * (1.0 - hi)
            }
            Curve::StereoExpanderWidth => crate::dsp::modulation::expander_width_cc(v.min(127)) * 100.0,
        }
    }
}

/// Turns the DSP quantity into the physical one shown.
#[derive(Clone, Copy, Debug, PartialEq, Serialize)]
pub enum Map {
    /// Shown as is.
    Id,
    /// Linear gain → dB (0 → -inf).
    Db,
    /// One-pole low-pass coefficient (`y += c (x - y)`) → its -3 dB frequency in Hz (∞ when it
    /// has none: the filter is open).
    OnePoleHz,
    /// Reverb damping: `c = 1 - min(x, max)` is the comb loop's low-pass coefficient → Hz.
    DampHz { max: f32 },
    /// Multiplied by a constant (e.g. samples → ms, fraction → %).
    Scale(f32),
    /// `1 / x` (a state-variable filter's damping → its Q).
    Recip,
}

impl Map {
    fn apply(self, x: f32) -> f32 {
        match self {
            Map::Id => x,
            Map::Db => {
                if x <= 0.0 {
                    f32::NEG_INFINITY
                } else {
                    20.0 * x.log10()
                }
            }
            Map::OnePoleHz => one_pole_hz(x),
            Map::DampHz { max } => one_pole_hz(1.0 - x.min(max)),
            Map::Scale(k) => x * k,
            Map::Recip => 1.0 / x,
        }
    }
}

/// -3 dB frequency of `y += c (x - y)` at 48 kHz.
pub fn one_pole_hz(c: f32) -> f32 {
    if c >= 1.0 {
        return f32::INFINITY;
    }
    if c <= 0.0 {
        return 0.0;
    }
    let a = 1.0 - c;
    let cos_w = (1.0 + a * a - 2.0 * c * c) / (2.0 * a);
    if cos_w <= -1.0 {
        return f32::INFINITY;
    }
    if cos_w >= 1.0 {
        return 0.0;
    }
    cos_w.acos() * (FS / std::f32::consts::TAU)
}

/// How a physical value is printed.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub enum Unit {
    /// `"85%"`.
    Percent,
    /// `"+50%"`, `"0%"`, `"-100%"`.
    SignedPercent,
    /// `"-80.0 dB"` (-inf: `"Mute"`).
    Db,
    /// `"+6.8 dB"`, `"0.0 dB"`, `"-12.0 dB"` (-inf: `"Mute"`).
    SignedDb,
    /// `"0.12 Hz"`, `"554 Hz"`, `"4.30 kHz"`, `"16.0 kHz"` (∞: `"Open"`).
    Hz,
    /// `"2.50 ms"`, `"18.7 ms"`, `"622 ms"`, `"1.25 s"`.
    Ms,
    /// A modulation swing: `"±5.42 ms"`.
    PlusMinusMs,
    /// `"0.32 s"`, `"12.5 s"`.
    Seconds,
    /// A detune: `"±12.3 c"`.
    Cents,
    /// `"+7 st"`, `"0 st"`.
    Semitones,
    /// `"4.0:1"`.
    Ratio,
    /// `"Q 1.41"`.
    Q,
    /// `"180°"`.
    Degrees,
    /// `"12.3\""`.
    Inches,
}

/// Decimal places: the unit's own rule, or a fixed count.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub enum Dec {
    Auto,
    Fixed(u8),
}

/// A knob's readout.
#[derive(Clone, Copy, Debug, PartialEq, Serialize)]
pub enum Format {
    /// A number: `unit(map(curve(v)))`.
    Num { curve: Curve, map: Map, unit: Unit, dec: Dec },
    /// Named choices: `names[index(v)]` (`index` is a [`Curve::Index`] or anything integer).
    Steps { index: Curve, names: &'static [&'static str] },
    /// A frequency range `"260-788"`, `"393-4.2k"` (Hz; the readout's number is the top).
    Range { lo: Curve, hi: Curve },
    /// A two-way share `"65/35"`: `curve` is the second side's share in % (the readout's number
    /// is the first side's).
    Split { curve: Curve },
}

/// A value (or range of values) shown as a word instead of a number ("Off", "Mute", "Limiter").
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub struct Special {
    pub lo: u8,
    pub hi: u8,
    pub text: &'static str,
}

impl Special {
    pub const fn at(v: u8, text: &'static str) -> Self {
        Self { lo: v, hi: v, text }
    }
    pub const fn span(lo: u8, hi: u8, text: &'static str) -> Self {
        Self { lo, hi, text }
    }
    pub fn covers(&self, v: u8) -> bool {
        (self.lo..=self.hi).contains(&v)
    }
}

impl Format {
    /// The number the readout stands for (steps: the step's index), before any special word.
    pub fn value(&self, v: u8) -> f32 {
        match *self {
            Format::Num { curve, map, .. } => map.apply(curve.eval(v)),
            Format::Steps { index, .. } => index.eval(v),
            Format::Range { hi, .. } => hi.eval(v),
            Format::Split { curve } => curve.eval(v),
        }
    }

    /// The readout of `v` (special words are the caller's: see `ParamSpec::format`).
    pub fn text(&self, v: u8) -> String {
        match *self {
            Format::Num { unit, dec, .. } => num_text(self.value(v), unit, dec),
            Format::Steps { index, names } => {
                let i = (index.eval(v).max(0.0) as usize).min(names.len().saturating_sub(1));
                names.get(i).copied().unwrap_or("").to_string()
            }
            Format::Range { lo, hi } => format!("{}-{}", compact_hz(lo.eval(v)), compact_hz(hi.eval(v))),
            Format::Split { curve } => {
                let b = curve.eval(v).round().clamp(0.0, 100.0) as i32;
                format!("{}/{}", 100 - b, b)
            }
        }
    }

    /// The number a typed value is compared against (in the unit the readout prints).
    fn typed_number(&self, v: u8) -> Option<f32> {
        match *self {
            Format::Num { .. } | Format::Range { .. } => Some(self.value(v)).filter(|x| x.is_finite()),
            Format::Steps { .. } => leading_number(&self.text(v)).map(|(_, n, _)| n as f32),
            Format::Split { curve } => Some(100.0 - curve.eval(v)),
        }
    }

    /// Scale of a typed number with its unit suffix, into the unit this format compares in.
    fn suffix_scale(&self, suffix: &str) -> f32 {
        let unit = match *self {
            Format::Num { unit, .. } => Some(unit),
            Format::Range { .. } => Some(Unit::Hz),
            _ => None,
        };
        match unit {
            Some(Unit::Hz) if suffix.starts_with('k') => 1000.0,
            Some(Unit::Ms | Unit::PlusMinusMs) if suffix.starts_with('s') => 1000.0,
            Some(Unit::Seconds) if suffix.starts_with("ms") => 0.001,
            _ => 1.0,
        }
    }
}

/// `0.0` for anything that rounds to zero at `d` decimals, so a readout never shows "-0.0".
fn unsigned_zero(x: f32, d: usize) -> f32 {
    let p = 10f32.powi(d as i32);
    if (x * p).round() == 0.0 {
        0.0
    } else {
        x
    }
}

fn dec_or(dec: Dec, auto: usize) -> usize {
    match dec {
        Dec::Auto => auto,
        Dec::Fixed(d) => d as usize,
    }
}

fn ms_text(x: f32, dec: Dec) -> String {
    match dec {
        Dec::Fixed(d) => format!("{:.*} ms", d as usize, x),
        Dec::Auto if x < 9.995 => format!("{x:.2} ms"),
        Dec::Auto if x < 99.95 => format!("{x:.1} ms"),
        Dec::Auto if x < 999.5 => format!("{x:.0} ms"),
        Dec::Auto => format!("{:.2} s", x / 1000.0),
    }
}

fn compact_hz(x: f32) -> String {
    if x < 999.5 {
        format!("{x:.0}")
    } else {
        format!("{:.1}k", x / 1000.0)
    }
}

/// Prints a physical value in its unit.
pub fn num_text(x: f32, unit: Unit, dec: Dec) -> String {
    match unit {
        Unit::Percent => {
            let d = dec_or(dec, 0);
            format!("{:.*}%", d, unsigned_zero(x, d))
        }
        Unit::SignedPercent => {
            let d = dec_or(dec, 0);
            let x = unsigned_zero(x, d);
            if x == 0.0 {
                format!("{:.*}%", d, 0.0)
            } else {
                format!("{:+.*}%", d, x)
            }
        }
        Unit::Db | Unit::SignedDb => {
            if x == f32::NEG_INFINITY {
                return "Mute".into();
            }
            let d = dec_or(dec, 1);
            let x = unsigned_zero(x, d);
            if unit == Unit::SignedDb && x != 0.0 {
                format!("{:+.*} dB", d, x)
            } else {
                format!("{:.*} dB", d, x)
            }
        }
        Unit::Hz => {
            if !x.is_finite() {
                return "Open".into();
            }
            match dec {
                Dec::Fixed(d) => format!("{:.*} Hz", d as usize, x),
                Dec::Auto if x < 9.995 => format!("{x:.2} Hz"),
                Dec::Auto if x < 99.95 => format!("{x:.1} Hz"),
                Dec::Auto if x < 999.5 => format!("{x:.0} Hz"),
                Dec::Auto if x < 9995.0 => format!("{:.2} kHz", x / 1000.0),
                Dec::Auto => format!("{:.1} kHz", x / 1000.0),
            }
        }
        Unit::Ms => ms_text(x, dec),
        Unit::PlusMinusMs => format!("±{}", ms_text(x.abs(), dec)),
        Unit::Seconds => match dec {
            Dec::Fixed(d) => format!("{:.*} s", d as usize, x),
            Dec::Auto if x < 9.995 => format!("{x:.2} s"),
            Dec::Auto => format!("{x:.1} s"),
        },
        Unit::Cents => format!("±{:.*} c", dec_or(dec, 1), x.abs()),
        Unit::Semitones => {
            let s = x.round() as i32;
            if s == 0 {
                "0 st".into()
            } else {
                format!("{s:+} st")
            }
        }
        Unit::Ratio => format!("{:.*}:1", dec_or(dec, 1), x),
        Unit::Q => format!("Q {:.*}", dec_or(dec, 2), x),
        Unit::Degrees => format!("{:.*}°", dec_or(dec, 0), x),
        Unit::Inches => format!("{:.*}\"", dec_or(dec, 1), x),
    }
}

/// The first number in `s`: (letters before it, value, letters after it). A `-` / `−` right
/// before the digits makes it negative; `,` works as the decimal point.
pub(crate) fn leading_number(s: &str) -> Option<(String, f64, String)> {
    let chars: Vec<char> = s.chars().collect();
    let start = (0..chars.len()).find(|&i| {
        chars[i].is_ascii_digit() || (chars[i] == '.' || chars[i] == ',') && chars.get(i + 1).is_some_and(|c| c.is_ascii_digit())
    })?;
    let mut end = start;
    while end < chars.len() && (chars[end].is_ascii_digit() || chars[end] == '.' || chars[end] == ',') {
        end += 1;
    }
    let digits: String = chars[start..end].iter().map(|&c| if c == ',' { '.' } else { c }).collect();
    let mut v: f64 = digits.parse().ok()?;
    let head: String = chars[..start].iter().collect();
    let head_t = head.trim_end();
    if head_t.ends_with('-') || head_t.ends_with('\u{2212}') {
        v = -v;
    }
    let letters = |t: &str| t.chars().filter(|c| c.is_alphabetic()).collect::<String>().to_lowercase();
    let tail: String = chars[end..].iter().collect();
    Some((letters(head_t), v, letters(&tail)))
}

/// What `text` stands for on a knob of `max + 1` values with this format and these specials:
/// the value whose readout it is, else a special word or a step name (a unique start is
/// enough: "maj" → "Major"), else the value whose number is nearest (with unit suffixes:
/// "1.2 s", "800ms", "4k", "4.3 kHz").
pub(crate) fn parse(format: &Format, specials: &[Special], values: std::ops::RangeInclusive<u8>, text: &str, show: &dyn Fn(u8) -> String) -> Option<u8> {
    let t = text.trim().to_lowercase();
    if t.is_empty() {
        return None;
    }
    if let Some(v) = values.clone().find(|&v| show(v).to_lowercase() == t) {
        return Some(v);
    }
    let is_special = |v: u8| specials.iter().any(|s| s.covers(v));
    if let Some(s) = specials.iter().find(|s| s.text.to_lowercase().starts_with(&t)) {
        return Some(s.lo);
    }
    if let Format::Steps { .. } = format {
        let hits: Vec<u8> = values.clone().filter(|&v| !is_special(v) && show(v).to_lowercase().starts_with(&t)).collect();
        if let Some(&first) = hits.first() {
            let same = hits.iter().all(|&v| show(v) == show(first));
            if same {
                return Some(first);
            }
        }
    }
    let (_, n, suffix) = leading_number(&t)?;
    let x = n as f32 * format.suffix_scale(&suffix);
    values
        .filter(|&v| !is_special(v))
        .filter_map(|v| format.typed_number(v).map(|y| (v, (y - x).abs())))
        .min_by(|a, b| a.1.total_cmp(&b.1))
        .map(|(v, _)| v)
}

/// Which `2^x` approximation a firmware module uses: they differ by up to 0.6 %, enough to move
/// a readout's last digit.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub enum Pow2 {
    /// `fast_exp2` (`dsp_math.h`, quartic mantissa polynomial).
    Fast,
    /// Audio Freeze `frz_exp2` (cubic, input clamped to ±16).
    Freeze,
    /// Amp sim `amp_pow2` (cubic tuned to hit 2 exactly, input clamped to ±8).
    Amp,
    /// Cab `cab_pow2` = `cab_exp(x ln 2)` (range-reduced quartic, about exact).
    Cab,
}

impl Pow2 {
    #[allow(clippy::approx_constant, clippy::excessive_precision)] // the firmware's own coefficients
    pub fn eval(self, x: f32) -> f32 {
        let scale = |i: i32| f32::from_bits(((i + 127).clamp(0, 254) as u32) << 23);
        match self {
            Pow2::Fast => fast_exp2(x),
            Pow2::Freeze => {
                let x = x.clamp(-16.0, 16.0);
                let i = x.floor();
                let f = x - i;
                (1.0 + f * (0.693_147 + f * (0.240_226 + f * 0.055_504))) * scale(i as i32)
            }
            Pow2::Amp => {
                let x = x.clamp(-8.0, 8.0);
                let i = if x >= 0.0 { x as i32 } else { x as i32 - 1 };
                let f = x - i as f32;
                (1.0 + f * (0.693_147_2 + f * (0.240_226_5 + f * 0.066_626_3))) * scale(i)
            }
            Pow2::Cab => {
                let x = x * 0.693_147_180_559_945_3;
                if x < -20.0 {
                    return 0.0;
                }
                let x = x.min(6.0);
                let k = x * 1.442_695_040_888_963_4;
                let i = if k >= 0.0 { (k + 0.5) as i32 } else { (k - 0.5) as i32 };
                let f = x - i as f32 * 0.693_147_180_559_945_3;
                (1.0 + f * (1.0 + f * (0.5 + f * (0.166_666_67 + f * 0.041_666_67)))) * scale(i)
            }
        }
    }
}
