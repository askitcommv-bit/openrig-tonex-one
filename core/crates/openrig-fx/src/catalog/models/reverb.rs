//! Stereo Reverb (`fx_process_reverb_trails`): parallel damped combs into all-passes.
//! p0 = Decay (comb feedback, shown as the RT60 it gives), p1 = Damping (the combs' low-pass,
//! shown as its cut-off), p2 = Mix (the reverb's level; the dry guitar stays at full level),
//! p3 = Stereo Width (Shimmer: the octave-up amount).

use super::*;
use crate::catalog::{Extras, Fallback, Family, ModelSpec};

/// RT60 of combs averaging `len` samples with feedback `fb_min + p0 * fb_span / 127`.
const fn decay(len: f32, fb_min: f32, fb_span: f32) -> ParamSpec {
    p("Decay", "Decay", num(Curve::CombRt60 { len, fb_min, fb_span }, Unit::Seconds))
}

/// Comb damping `off + p1 * 0.68 / 127` (at most 0.88), shown as the loop low-pass cut-off.
const fn damping(off: f32) -> ParamSpec {
    p("Damping", "Damp", mapped(lin(off, 0.68), Map::DampHz { max: 0.88 }, Unit::Hz))
}

/// Reverb level `p2 * 0.78 / 127`.
const MIX: ParamSpec = p("Mix", "Mix", pct(0.0, 78.0));
/// Stereo width `0.5 + p3 * 0.5 / 127`.
const WIDTH: ParamSpec = p("Stereo Width", "Width", pct(50.0, 50.0));

const EXTRAS: Extras = Extras { wet_cuts: true, ..Extras::NONE };

const fn reverb(sub: u8, id: &'static str, name: &'static str, short: &'static str, blurb: &'static str, params: [ParamSpec; 4]) -> ModelSpec {
    ModelSpec::new(Family::Reverb, sub, id, name, short, blurb, params).extras(EXTRAS)
}

const MODELS: [ModelSpec; 5] = [
    reverb(0, "reverb.hall", "Hall", "Hall Reverb", "Big, wide concert hall with a long smooth tail.", [decay(1343.5, 0.55, 0.39), damping(0.12), MIX, WIDTH])
        .defaults([62, 54, 34, 96])
        .presets(&[preset("Lush Concert Hall", [74, 48, 42, 98])]),
    reverb(1, "reverb.plate", "Plate", "Plate Reverb", "Dense, bright studio plate that sits behind vocals and leads.", [decay(995.0, 0.60, 0.35), damping(0.04), MIX, WIDTH])
        .defaults([64, 34, 38, 90])
        .presets(&[preset("Studio Gold Plate", [64, 34, 38, 90])]),
    reverb(2, "reverb.spring", "Spring", "Spring Reverb", "Amp spring tank: the boingy drip of surf and vintage clean tones.", [decay(590.0, 0.50, 0.40), damping(0.12), MIX, WIDTH])
        .defaults([70, 38, 52, 72])
        .presets(&[preset("Surf Drip Spring", [70, 38, 52, 72])]),
    reverb(3, "reverb.room", "Studio Room", "Studio Room", "A small live room: natural space without washing out.", [decay(670.0, 0.42, 0.36), damping(0.12), MIX, WIDTH])
        .defaults([46, 56, 32, 76])
        .presets(&[preset("Intimate Studio Room", [46, 56, 32, 76])]),
    reverb(
        4,
        "reverb.shimmer",
        "Ambient Shimmer (+1 Oct)",
        "Shimmer (+1)",
        "Long hall with an octave-up voice blooming in the tail: angelic ambient pads.",
        [decay(1343.5, 0.56, 0.28), damping(0.14), MIX, p("Shimmer Amount", "Shimmer", pct(12.0, 42.0))],
    )
    .defaults([98, 36, 58, 86])
    .presets(&[preset("Angelic Ambient Shimmer", [98, 36, 58, 86])]),
];

pub(super) const FAMILY: FamilySpec =
    FamilySpec { family: Family::Reverb, name: "Stereo Reverb", default_sub: 0, mix_param: Some(2), fallback: Fallback::Sub(0), models: &MODELS };
