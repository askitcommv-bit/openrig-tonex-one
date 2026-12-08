//! Pointwise activation functions, with the same names and parameters as NeuralAmpModelerCore.

use serde_json::Value;

use crate::error::{invalid, Result};
use crate::json::opt;

#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Activation {
    Tanh,
    /// NAM's rational tanh approximation ("Fasttanh").
    FastTanh,
    HardTanh,
    ReLU,
    LeakyReLU(f32),
    /// Per-channel negative slopes; channel `c` uses `slopes[c % slopes.len()]`.
    PReLU(Vec<f32>),
    Sigmoid,
    /// Also called Swish: `x * sigmoid(x)`.
    SiLU,
    HardSwish,
    LeakyHardTanh { min_val: f32, max_val: f32, min_slope: f32, max_slope: f32 },
    Softsign,
}

impl Activation {
    /// Parses either a bare name (`"Tanh"`) or an object (`{"type": "LeakyReLU", ...}`).
    pub fn from_json(v: &Value, ctx: &str) -> Result<Activation> {
        let (name, obj) = match v {
            Value::String(s) => (s.as_str(), None),
            Value::Object(_) => (
                v.get("type")
                    .and_then(Value::as_str)
                    .ok_or_else(|| invalid(format!("{ctx}: activation object needs a string 'type'")))?,
                Some(v),
            ),
            _ => return Err(invalid(format!("{ctx}: activation must be a string or an object, got {v}"))),
        };
        let num = |key: &str, default: f32| -> Result<f32> {
            match obj.and_then(|o| opt(o, key)) {
                None => Ok(default),
                Some(x) => x
                    .as_f64()
                    .map(|x| x as f32)
                    .ok_or_else(|| invalid(format!("{ctx}: activation parameter '{key}' must be a number"))),
            }
        };
        Ok(match name {
            "Tanh" => Activation::Tanh,
            "Fasttanh" => Activation::FastTanh,
            "Hardtanh" => Activation::HardTanh,
            "ReLU" => Activation::ReLU,
            "LeakyReLU" => Activation::LeakyReLU(num("negative_slope", 0.01)?),
            "PReLU" => {
                let slopes = match obj.and_then(|o| opt(o, "negative_slopes")) {
                    Some(Value::Array(a)) if obj.and_then(|o| opt(o, "negative_slope")).is_none() => a
                        .iter()
                        .map(|x| {
                            x.as_f64()
                                .map(|x| x as f32)
                                .ok_or_else(|| invalid(format!("{ctx}: PReLU negative_slopes must be numbers")))
                        })
                        .collect::<Result<Vec<f32>>>()?,
                    _ => vec![num("negative_slope", 0.01)?],
                };
                if slopes.is_empty() {
                    return Err(invalid(format!("{ctx}: PReLU needs at least one slope")));
                }
                Activation::PReLU(slopes)
            }
            "Sigmoid" => Activation::Sigmoid,
            "SiLU" => Activation::SiLU,
            "Hardswish" => Activation::HardSwish,
            "LeakyHardtanh" | "LeakyHardTanh" => Activation::LeakyHardTanh {
                min_val: num("min_val", -1.0)?,
                max_val: num("max_val", 1.0)?,
                min_slope: num("min_slope", 0.01)?,
                max_slope: num("max_slope", 0.01)?,
            },
            "Softsign" => Activation::Softsign,
            other => return Err(invalid(format!("{ctx}: unknown activation '{other}'"))),
        })
    }

    /// Checks that a per-channel activation fits a tensor with `channels` rows.
    pub fn check_channels(&self, channels: usize, ctx: &str) -> Result<()> {
        if let Activation::PReLU(s) = self {
            if !channels.is_multiple_of(s.len()) {
                return Err(invalid(format!(
                    "{ctx}: PReLU has {} slopes, which does not divide {channels} channels",
                    s.len()
                )));
            }
        }
        Ok(())
    }

    /// Applies the activation to one value of channel `c`.
    #[inline]
    pub fn eval(&self, x: f32, c: usize) -> f32 {
        match self {
            Activation::Tanh => tanh(x),
            Activation::FastTanh => fast_tanh(x),
            Activation::HardTanh => x.clamp(-1.0, 1.0),
            Activation::ReLU => relu(x),
            Activation::LeakyReLU(s) => leaky(x, *s),
            Activation::PReLU(s) => leaky(x, s[c % s.len()]),
            Activation::Sigmoid => sigmoid(x),
            Activation::SiLU => x * sigmoid(x),
            Activation::HardSwish => x * (x + 3.0).clamp(0.0, 6.0) * (1.0 / 6.0),
            Activation::LeakyHardTanh { min_val, max_val, min_slope, max_slope } => {
                if x < *min_val {
                    (x - min_val) * min_slope + min_val
                } else if x > *max_val {
                    (x - max_val) * max_slope + max_val
                } else {
                    x
                }
            }
            Activation::Softsign => x / (1.0 + x.abs()),
        }
    }

    /// Applies the activation in place to a frame-major buffer with `rows` channels per frame.
    pub fn apply(&self, data: &mut [f32], rows: usize) {
        // The match is hoisted out of the loops so each arm compiles to a tight loop.
        match self {
            Activation::Tanh => data.iter_mut().for_each(|x| *x = tanh(*x)),
            Activation::FastTanh => data.iter_mut().for_each(|x| *x = fast_tanh(*x)),
            Activation::ReLU => data.iter_mut().for_each(|x| *x = relu(*x)),
            Activation::LeakyReLU(s) => {
                let s = *s;
                data.iter_mut().for_each(|x| *x = leaky(*x, s))
            }
            Activation::PReLU(_) => {
                for col in data.chunks_exact_mut(rows) {
                    for (c, x) in col.iter_mut().enumerate() {
                        *x = self.eval(*x, c);
                    }
                }
            }
            _ => data.iter_mut().for_each(|x| *x = self.eval(*x, 0)),
        }
    }
}

#[inline]
fn relu(x: f32) -> f32 {
    if x > 0.0 {
        x
    } else {
        0.0
    }
}

#[inline]
fn leaky(x: f32, slope: f32) -> f32 {
    if x > 0.0 {
        x
    } else {
        slope * x
    }
}

#[inline]
pub(crate) fn sigmoid(x: f32) -> f32 {
    1.0 / (1.0 + (-x).exp())
}

/// `tanh` to within a few float ulps (|error| < 3e-7), written without branches or libm
/// calls so that loops over it vectorise. The C runtime's `tanhf` is the single largest cost
/// of an A1 WaveNet otherwise.
#[inline(always)]
pub(crate) fn tanh(x: f32) -> f32 {
    // Small |x|: odd Taylor series (truncation error 62/2835 |x|^9 < 1e-12 here).
    let x2 = x * x;
    let small = x * (1.0 + x2 * (-1.0 / 3.0 + x2 * (2.0 / 15.0 + x2 * (-17.0 / 315.0))));
    // Otherwise tanh(x) = (e - 1) / (e + 1) with e = exp(2x); |x| > 9 saturates in f32.
    let e = exp(2.0 * x.clamp(-9.0, 9.0));
    let large = (e - 1.0) / (e + 1.0);
    if x.abs() < 0.0625 {
        small
    } else {
        large
    }
}

/// `exp(x)` for `|x| <= 18`, relative error ~1e-7, branch-free (Cody-Waite reduction by ln 2
/// and a degree-7 Taylor polynomial on |r| <= ln2 / 2).
#[inline(always)]
fn exp(x: f32) -> f32 {
    const LOG2E: f32 = std::f32::consts::LOG2_E;
    const LN2_HI: f32 = 0.693_145_75;
    const LN2_LO: f32 = 1.428_606_8e-6;
    // Round to nearest integer by the 1.5 * 2^23 trick (no libm call, vectorises on SSE2).
    const SHIFTER: f32 = 12_582_912.0;
    let shifted = x * LOG2E + SHIFTER;
    let k = shifted - SHIFTER;
    // The integer k also sits in the low mantissa bits of `shifted`: no float-to-int conversion.
    let ki = shifted.to_bits().wrapping_sub(SHIFTER.to_bits()) as i32;
    let r = (x - k * LN2_HI) - k * LN2_LO;
    let p = 1.0
        + r * (1.0
            + r * (0.5
                + r * (1.0 / 6.0 + r * (1.0 / 24.0 + r * (1.0 / 120.0 + r * (1.0 / 720.0 + r * (1.0 / 5040.0)))))));
    let scale = f32::from_bits(((ki + 127) as u32) << 23);
    p * scale
}

/// NeuralAmpModelerCore's `fast_tanh` rational approximation.
#[inline]
pub(crate) fn fast_tanh(x: f32) -> f32 {
    let ax = x.abs();
    let x2 = x * x;
    (x * (2.455_507_5 + 2.455_507_5 * ax + (0.893_229_85 + 0.821_226_7 * ax) * x2))
        / (2.445_066_3 + (2.445_066_3 + x2) * (x + 0.814_642_7 * x * ax).abs())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn parses_names_and_objects() {
        assert_eq!(Activation::from_json(&json!("Tanh"), "t").unwrap(), Activation::Tanh);
        assert_eq!(
            Activation::from_json(&json!({"type": "LeakyReLU", "negative_slope": 0.2}), "t").unwrap(),
            Activation::LeakyReLU(0.2)
        );
        assert_eq!(Activation::from_json(&json!("LeakyReLU"), "t").unwrap(), Activation::LeakyReLU(0.01));
        assert_eq!(
            Activation::from_json(&json!({"type": "PReLU", "negative_slopes": [0.1, 0.2]}), "t").unwrap(),
            Activation::PReLU(vec![0.1, 0.2])
        );
        assert!(Activation::from_json(&json!("Nope"), "t").is_err());
        assert!(Activation::from_json(&json!(""), "t").is_err());
    }

    #[test]
    fn values() {
        let a = Activation::LeakyHardTanh { min_val: 0.0, max_val: 0.9, min_slope: 0.0, max_slope: 0.02 };
        assert_eq!(a.eval(-1.0, 0), 0.0);
        assert!((a.eval(1.9, 0) - 0.92).abs() < 1e-6);
        assert_eq!(Activation::HardSwish.eval(-4.0, 0), 0.0);
        assert_eq!(Activation::HardSwish.eval(4.0, 0), 4.0);
        assert!((Activation::Softsign.eval(1.0, 0) - 0.5).abs() < 1e-7);
        let p = Activation::PReLU(vec![0.5, 0.25]);
        let mut d = [-1.0, -1.0, -2.0, 3.0];
        p.apply(&mut d, 2);
        assert_eq!(d, [-0.5, -0.25, -1.0, 3.0]);
        for x in [-3.0f32, -0.5, 0.0, 0.3, 2.0] {
            assert!((fast_tanh(x) - x.tanh()).abs() < 2e-3);
        }
    }

    #[test]
    fn vectorisable_tanh_is_accurate() {
        let mut worst = 0.0f64;
        for i in -2_000_000..=2_000_000 {
            let x = i as f32 * 1e-5; // -20 .. 20
            let err = (tanh(x) as f64 - (x as f64).tanh()).abs();
            worst = worst.max(err);
        }
        assert!(worst < 3e-7, "max error {worst}");
        assert_eq!(tanh(0.0), 0.0);
        assert_eq!(tanh(50.0), 1.0);
        assert_eq!(tanh(-50.0), -1.0);
        assert!(tanh(f32::NAN).is_nan());
    }
}
