//! Modulation 1 (`fx_process_mod`): chorus, flanger and vibrato on a modulated delay line.
//! p0 = Rate (follows the tempo), p1 = Depth (the delay's swing), p2 = Mix, p3 = Feedback.

use super::*;
use crate::catalog::{Fallback, Family, ModelSpec, TempoSync};

/// LFO rate `0.12 + p0 * span / 127` Hz.
const fn rate(span: f32) -> ParamSpec {
    p("Rate", "Rate", num(lin(0.12, span), Unit::Hz)).tempo(TempoSync::Rate)
}

/// Delay swing `p1 * samples / 127` samples, shown in ms.
const fn depth(samples: f32) -> ParamSpec {
    p("Depth", "Depth", num(lin(0.0, samples / 48.0), Unit::PlusMinusMs))
}

const MIX: ParamSpec = knob("Mix", "Mix");

const fn feedback(format: Format) -> ParamSpec {
    p("Feedback", "Fdbk", format)
}

const fn modm(sub: u8, id: &'static str, name: &'static str, short: &'static str, blurb: &'static str, params: [ParamSpec; 4]) -> ModelSpec {
    ModelSpec::new(Family::Mod, sub, id, name, short, blurb, params)
}

const MODELS: [ModelSpec; 5] = [
    modm(
        0,
        "mod.chorus",
        "Stereo Chorus",
        "Stereo Chorus",
        "Classic stereo chorus, the two sides swinging in opposite phase.",
        [rate(5.5), depth(260.0), MIX, feedback(pct(0.0, 25.0))],
    )
    .defaults([28, 52, 48, 24])
    .presets(&[preset("Clean Jazz Chorus", [26, 48, 46, 18])]),
    modm(
        1,
        "mod.tri_chorus",
        "Tri-Chorus",
        "Tri-Chorus",
        "Lush 80s rack chorus: three voices 120° apart spread across the stereo field.",
        [rate(5.5), depth(220.0), MIX, unused()],
    )
    .defaults([22, 62, 58, 36])
    .presets(&[preset("Lush 80s Tri-Chorus", [22, 62, 58, 36])]),
    modm(
        2,
        "mod.flanger",
        "Classic Flanger",
        "Flanger",
        "Short swept delay with feedback: the classic jet-plane whoosh.",
        [rate(5.5), depth(92.0), MIX, feedback(pct(20.0, 62.0))],
    )
    .defaults([18, 68, 60, 72])
    .presets(&[preset("Classic Electric Flanger", [18, 68, 60, 72])]),
    modm(
        3,
        "mod.jet_flanger",
        "Jet Thru-Zero Flanger",
        "Jet Flanger",
        "Through-zero flanger with inverted feedback: a deep, resonant tape-style swoosh.",
        [rate(5.5), depth(86.0), MIX, feedback(num(lin(-28.0, -58.0), Unit::SignedPercent))],
    )
    .defaults([14, 82, 76, 86])
    .presets(&[preset("70s Jet Flanger", [14, 82, 76, 86])]),
    modm(
        4,
        "mod.vibrato",
        "Pitch Vibrato",
        "Pitch Vibrato",
        "Pure pitch warble: turn Mix fully up for true vibrato, lower for a chorus-like shimmer.",
        [rate(8.5), depth(180.0), MIX, unused()],
    )
    .defaults([46, 52, 118, 0])
    .presets(&[preset("Lo-Fi Pitch Vibrato", [46, 52, 118, 0])]),
];

pub(super) const FAMILY: FamilySpec =
    FamilySpec { family: Family::Mod, name: "Modulation 1", default_sub: 0, mix_param: Some(2), fallback: Fallback::Sub(0), models: &MODELS };
