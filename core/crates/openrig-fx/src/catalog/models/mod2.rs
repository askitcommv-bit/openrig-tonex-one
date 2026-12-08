//! Modulation 2 (`fx_process_mod2`, stacks with Modulation 1): phasers, Uni-Vibe, tremolos and
//! a rotary speaker. p0 = Rate (follows the tempo), p1 = Depth, p2 = Mix, p3 = Feedback / Spread.

use super::*;
use crate::catalog::{Fallback, Family, ModelSpec, TempoSync};

/// LFO rate `lo + p0 * span / 127` Hz.
const fn rate(lo: f32, span: f32) -> ParamSpec {
    p("Rate", "Rate", num(lin(lo, span), Unit::Hz)).tempo(TempoSync::Rate)
}

const DEPTH: ParamSpec = knob("Depth", "Depth");
const MIX: ParamSpec = knob("Mix", "Mix");

/// Stereo phase offset between the sides, `p3 * max / 127` degrees.
const fn spread(max: f32) -> ParamSpec {
    p("Stereo Spread", "Spread", num(lin(0.0, max), Unit::Degrees))
}

const fn m2(sub: u8, id: &'static str, name: &'static str, short: &'static str, blurb: &'static str, params: [ParamSpec; 4]) -> ModelSpec {
    ModelSpec::new(Family::Mod2, sub, id, name, short, blurb, params)
}

const MODELS: [ModelSpec; 6] = [
    m2(
        0,
        "mod2.phaser4",
        "4-Stage Phaser",
        "4-Stage Phaser",
        "Script Phase 90 style: four all-pass stages, a smooth vocal swirl.",
        [rate(0.15, 6.5), DEPTH, MIX, p("Feedback", "Fdbk", pct(12.0, 62.0))],
    )
    .defaults([34, 72, 64, 56])
    .presets(&[preset("Script Phase 90", [28, 74, 66, 58])]),
    m2(
        1,
        "mod2.phaser8",
        "8-Stage Phaser",
        "8-Stage Phaser",
        "Eight all-pass stages for a deeper, more dramatic sweep with two notches.",
        [rate(0.15, 6.5), DEPTH, MIX, p("Feedback", "Fdbk", pct(12.0, 62.0))],
    )
    .defaults([20, 84, 72, 76])
    .presets(&[preset("Deep 8-Stage Swirl", [20, 84, 72, 76])]),
    m2(
        2,
        "mod2.univibe",
        "Uni-Vibe",
        "Uni-Vibe",
        "Asymmetric optical phase stages: the throbbing, liquid 60s psychedelic chorus-vibe.",
        [rate(0.15, 6.5), DEPTH, MIX, p("Feedback", "Fdbk", pct(15.0, 45.0))],
    )
    .defaults([36, 80, 74, 52])
    .presets(&[preset("Psychedelic Uni-Vibe", [36, 80, 74, 52])]),
    m2(
        3,
        "mod2.opto_trem",
        "Optical Tremolo",
        "Optical Trem",
        "Blackface-style optical tremolo: a soft, choppy volume pulse; Spread pans it across the sides.",
        [rate(0.15, 10.5), DEPTH, MIX, spread(180.0)],
    )
    .defaults([44, 74, 86, 12])
    .presets(&[preset("Twin Optical Tremolo", [44, 74, 86, 12])]),
    m2(
        4,
        "mod2.harmonic_trem",
        "Harmonic Tremolo",
        "Harmonic Trem",
        "Brownface harmonic tremolo: lows and highs pulse in turn for a subtle phasey throb.",
        [rate(0.15, 10.5), DEPTH, MIX, spread(90.0)],
    )
    .defaults([38, 80, 92, 64])
    .presets(&[preset("Brownface Harmonic Trem", [38, 80, 92, 64])]),
    m2(
        5,
        "mod2.rotary",
        "Rotary Speaker",
        "Rotary Speaker",
        "Leslie: a Doppler horn and a slower drum swirling in stereo; Rate sets the horn speed.",
        [p("Horn Speed", "Speed", num(lin(0.8, 7.2), Unit::Hz)).tempo(TempoSync::Rate), DEPTH, MIX, unused()],
    )
    .defaults([18, 66, 84, 70])
    .presets(&[preset("Slow Leslie Swirl", [18, 66, 84, 70]), preset("Fast Leslie Rotary", [84, 78, 88, 80])]),
];

pub(super) const FAMILY: FamilySpec =
    FamilySpec { family: Family::Mod2, name: "Modulation 2", default_sub: 0, mix_param: Some(2), fallback: Fallback::Sub(5), models: &MODELS };
