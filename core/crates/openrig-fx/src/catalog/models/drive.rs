//! Overdrive / Fuzz / Boost (`fx_process_drive`).
//!
//! Every model: p0 = Drive (the clipper's input gain), p1 = Tone (a one-pole low-pass after the
//! clipper), p2 = Level (`p2 * 2.2 / 127`), p3 = Clean Blend (`clean = base + p3 * 0.75 / 127 *
//! (1 - base)`, where `base` is the model's own clean share).

use super::*;
use crate::catalog::{Fallback, Family, ModelSpec};

/// Drive gain `lo .. lo + span` shown in dB, Tone coefficient `tlo .. tlo + tspan` shown in Hz,
/// clean share `base` (`None`: it moves with Drive, so show the blend's own share).
const fn params(lo: f32, span: f32, tlo: f32, tspan: f32, base: Option<f32>) -> [ParamSpec; 4] {
    let blend = match base {
        Some(b) => pct(b * 100.0, 75.0 * (1.0 - b)),
        None => pct(0.0, 75.0),
    };
    [
        p("Drive", "Drive", db_of(lin(lo, span), Unit::SignedDb)),
        p("Tone", "Tone", hz_of(lin(tlo, tspan))),
        p("Level", "Level", db_of(lin(0.0, 2.2), Unit::SignedDb)).special(MUTE),
        p("Clean Blend", "Blend", blend),
    ]
}

const fn drive(sub: u8, id: &'static str, name: &'static str, short: &'static str, blurb: &'static str, params: [ParamSpec; 4]) -> ModelSpec {
    ModelSpec::new(Family::Drive, sub, id, name, short, blurb, params)
}

const MODELS: [ModelSpec; 7] = [
    drive(
        0,
        "drive.ts808",
        "TS808 Overdrive",
        "TS808 Drive",
        "Tube Screamer: warm symmetric clipping, the famous mid hump and a little clean always mixed in.",
        params(1.8, 18.0, 0.07, 0.36, Some(0.14)),
    )
    .defaults([42, 68, 72, 0])
    .presets(&[preset("Tight Metal TS808 Boost", [14, 78, 96, 0]), preset("Blues TS808 Grit", [68, 64, 74, 14])]),
    drive(
        1,
        "drive.klon",
        "Klon Centaur",
        "Klon Centaur",
        "Transparent overdrive: lots of clean at low Drive, thinning out as you turn it up.",
        params(1.2, 11.0, 0.12, 0.45, None),
    )
    .defaults([36, 72, 86, 28])
    .presets(&[preset("Transparent Klon Edge", [36, 72, 86, 28])]),
    drive(
        2,
        "drive.rat",
        "ProCo RAT",
        "ProCo RAT",
        "Hard asymmetric distortion with a wide gain range, from gritty crunch to thick fuzz.",
        params(3.2, 34.0, 0.06, 0.42, Some(0.0)),
    )
    .defaults([72, 58, 76, 0])
    .presets(&[preset("Classic ProCo RAT", [72, 58, 76, 0])]),
    drive(
        3,
        "drive.muff",
        "Big Muff Fuzz",
        "Big Muff Fuzz",
        "Two cascaded clipping stages and a scooped tone: endless singing sustain.",
        params(6.0, 55.0, 0.05, 0.48, Some(0.0)),
    )
    .defaults([88, 62, 74, 0])
    .presets(&[preset("Singing Big Muff Fuzz", [88, 62, 74, 0])]),
    drive(
        4,
        "drive.bluesbreaker",
        "Bluesbreaker",
        "Bluesbreaker",
        "Open, amp-like light grit that keeps the guitar's own voice.",
        params(1.4, 9.0, 0.14, 0.50, Some(0.22)),
    )
    .defaults([48, 74, 82, 18])
    .presets(&[preset("Open Bluesbreaker", [48, 74, 82, 18])]),
    drive(
        5,
        "drive.treble_boost",
        "Treble Booster",
        "Treble Boost",
        "Rangemaster-style germanium treble booster: bright upper-mid bite to push an amp.",
        params(1.8, 12.0, 0.25, 0.60, Some(0.10)),
    )
    .defaults([64, 82, 92, 0])
    .presets(&[preset("Classic Treble Boost", [64, 82, 92, 0])]),
    drive(
        6,
        "drive.sd1",
        "Boss SD-1 Super OD",
        "SD-1 Drive",
        "Super Overdrive: asymmetric diode crunch, tighter bass and brighter upper mids than a TS.",
        params(2.6, 28.0, 0.14, 0.56, Some(0.0)),
    )
    .defaults([48, 64, 72, 0]),
];

pub(super) const FAMILY: FamilySpec =
    FamilySpec { family: Family::Drive, name: "Drive / Fuzz", default_sub: 0, mix_param: None, fallback: Fallback::Sub(0), models: &MODELS };
