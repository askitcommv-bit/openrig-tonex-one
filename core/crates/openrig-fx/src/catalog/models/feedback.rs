//! Feedbacker (`feedback_process`, fw v1.3.46): amp-style feedback that blooms out of a held note.
//!
//! Sub-model bits 0..1 pick the harmonic, bit 2 is Hold (feedback only while the Freeze trigger
//! is held). p0 = Level (`1.6 t²` of the note's level), p1 = Onset (`100 * 2^(5 t)` ms, the
//! firmware's `fast_exp2`), p2 = Sensitivity (how far the string may fade before the feedback lets
//! go, `-12 - 48 t` dB), p3 = Drift (plain %). All eight are one circuit: switching keeps the knobs.

use super::*;
use crate::catalog::{Extras, Fallback, Family, ModelSpec, UiExtra};

const PARAMS: [ParamSpec; 4] = [
    p("Level", "Level", num(Curve::Poly { lo: 0.0, span: 160.0, a: 0.0, b: 1.0 }, Unit::Percent)),
    p("Onset", "Onset", num(Curve::Exp2 { base: 100.0, oct: 5.0, div: 127.0, pow2: Pow2::Fast }, Unit::Ms)),
    p("Sensitivity", "Sens", num(lin(-12.0, -48.0), Unit::Db)),
    knob("Drift", "Drift"),
];

/// The card's trigger button, held (Auto: forces the bloom in; Hold: the only way in).
const TRIGGER: Extras = Extras { ui: &[UiExtra::FreezeTrigger { momentary: true }], ..Extras::NONE };

const AUTO: [u8; 4] = [96, 64, 90, 30];
const HOLD: [u8; 4] = [100, 10, 127, 25];

const fn fb(sub: u8, id: &'static str, name: &'static str, short: &'static str, blurb: &'static str) -> ModelSpec {
    let hold = sub & 4 != 0;
    ModelSpec::new(Family::Feedback, sub, id, name, short, blurb, PARAMS)
        .group(if hold { "Hold" } else { "Auto" })
        .defaults(if hold { HOLD } else { AUTO })
        .extras(TRIGGER)
}

const MODELS: [ModelSpec; 8] = [
    fb(0, "feedback.fundamental", "Fundamental", "Fundamental", "Hold a note and after Onset it swells into amp-style feedback at its own pitch; mute the string to stop it.")
        .presets(&[preset("Cranked Stack Howl (Auto)", [96, 64, 90, 30]), preset("Slow Bloom, Ambient Swell", [80, 110, 120, 70])]),
    fb(1, "feedback.octave", "Octave", "Octave", "Blooms an octave above the held note, the classic singing lead feedback; mute the string to stop it.")
        .presets(&[preset("Octave Scream Lead (Auto)", [90, 50, 100, 40])]),
    fb(2, "feedback.octave_fifth", "Octave + 5th", "Octave + 5th", "Blooms an octave and a fifth above the held note, the harmonic a loud amp likes to jump to.")
        .presets(&[preset("Fifth Harmonic Sustainer", [84, 40, 110, 20])]),
    fb(3, "feedback.two_octaves", "Two Octaves", "Two Octaves", "Blooms two octaves up into a piercing whistle; anything above 2.4 kHz drops an octave."),
    fb(4, "feedback.hold_fundamental", "Fundamental (Hold)", "Fund. (Hold)", "Feedback at the note's pitch only while the trigger is held, following what you play; Onset sets the swell.")
        .presets(&[preset("On-Demand Feedback (Hold)", [100, 10, 127, 25])]),
    fb(5, "feedback.hold_octave", "Octave (Hold)", "Octave (Hold)", "Octave-up feedback only while the trigger is held, gliding between the notes you play like a bend."),
    fb(6, "feedback.hold_octave_fifth", "Octave + 5th (Hold)", "Oct+5th (Hold)", "Octave-and-fifth feedback only while the trigger is held, gliding between the notes you play."),
    fb(7, "feedback.hold_two_octaves", "Two Octaves (Hold)", "2 Oct (Hold)", "A two-octave whistle only while the trigger is held; anything above 2.4 kHz drops an octave.")
        .presets(&[preset("Two-Octave Whistle (Hold)", [70, 20, 127, 50])]),
];

pub(super) const FAMILY: FamilySpec =
    FamilySpec { family: Family::Feedback, name: "Feedbacker", default_sub: 0, mix_param: None, fallback: Fallback::None, models: &MODELS };
