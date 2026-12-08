//! Boost / Fuzz (`fx_process_drive2`, fw v1.3.46).
//!
//! RC Booster: p0 = Gain (`1 + 9 g²`, 0..+20 dB), p1 = Treble and p3 = Bass (`(v - 64) * 15 / 63`
//! dB, flat at 64), p2 = Volume (`p2 * 2.2 / 127`).
//! Fuzz Face: p0 = Fuzz and p1 = Bias as plain percentages (a stage gain in dB reads like an output
//! level), p2 = Volume (`p2 * 2.2 / 127 * 0.8`), p3 = Input (`t³`, the guitar's volume knob).
//! The two circuits' knobs mean different things, so switching between them loads the other's
//! defaults (`circuit`); Germanium <-> Silicon keeps them.

use super::*;
use crate::catalog::{Fallback, Family, ModelSpec};

/// RC Booster Bass / Treble: the firmware's `(v - 64) * 15 / 63` dB (both sides over 63).
const SHELF: Format = num(Curve::Lin { lo: -64.0 * (15.0 / 63.0), step: 15.0 / 63.0 }, Unit::SignedDb);

const RC: [ParamSpec; 4] = [
    p("Gain", "Gain", db_of(Curve::Poly { lo: 1.0, span: 9.0, a: 0.0, b: 1.0 }, Unit::SignedDb)),
    p("Treble", "Treble", SHELF),
    p("Volume", "Volume", db_of(lin(0.0, 2.2), Unit::SignedDb)).special(MUTE),
    p("Bass", "Bass", SHELF),
];

const FUZZ: [ParamSpec; 4] = [
    knob("Fuzz", "Fuzz"),
    knob("Bias", "Bias"),
    p("Volume", "Volume", db_of(lin(0.0, 2.2 * 0.8), Unit::SignedDb)).special(MUTE),
    p("Input", "Input", db_of(Curve::Power { mul: 1.0, exp: 3 }, Unit::SignedDb)).special(MUTE),
];

const fn drive2(sub: u8, id: &'static str, name: &'static str, short: &'static str, blurb: &'static str, params: [ParamSpec; 4]) -> ModelSpec {
    ModelSpec::new(Family::Drive2, sub, id, name, short, blurb, params)
}

const MODELS: [ModelSpec; 3] = [
    drive2(
        0,
        "drive2.rc_booster",
        "RC Booster",
        "RC Booster",
        "Clean boost up to +20 dB with Bass and Treble shelves, flat at noon; a touch of grit at full Gain.",
        RC,
    )
    .defaults([40, 64, 64, 64])
    .presets(&[preset("RC Booster: Clean Lift", [40, 64, 64, 64]), preset("RC Booster: Bright Lead Push", [96, 84, 58, 56])]),
    drive2(
        1,
        "drive2.fuzz_ge",
        "Fuzz Face (Germanium)",
        "Fuzz Face Ge",
        "Warm germanium fuzz. Bias 42-60% is the sweet spot, lower gates and sputters. Roll Input back to clean up.",
        FUZZ,
    )
    .circuit(1)
    .defaults([100, 64, 60, 127])
    .presets(&[preset("Fuzz Face Ge: Hendrix Smooth", [110, 64, 60, 127]), preset("Fuzz Face Ge: Cleaned Up (Vol 7)", [120, 64, 72, 70])]),
    drive2(
        2,
        "drive2.fuzz_si",
        "Fuzz Face (Silicon)",
        "Fuzz Face Si",
        "Brighter, harsher silicon fuzz. Bias 42-60% is the sweet spot, lower gates and sputters, higher is rounder.",
        FUZZ,
    )
    .circuit(1)
    .defaults([100, 64, 60, 127])
    .presets(&[preset("Fuzz Face Si: Gilmour Lead", [100, 70, 56, 127]), preset("Fuzz Face Si: Starved Sputter", [127, 12, 64, 127])]),
];

pub(super) const FAMILY: FamilySpec =
    FamilySpec { family: Family::Drive2, name: "Boost / Fuzz", default_sub: 0, mix_param: None, fallback: Fallback::Sub(1), models: &MODELS };
