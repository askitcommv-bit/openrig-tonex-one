//! Pitch / Octave (`fx_process_pitch`): grain pitch shifters reading a delay line through a
//! crossfaded window (`Window`: longer is smoother, shorter tracks faster) and a one-pole Tone.

use super::*;
use crate::catalog::{Extras, Fallback, Family, ModelSpec, UiExtra};

/// Level `p * max / 127`, in % of the input.
const fn level(label: &'static str, short: &'static str, max: f32) -> ParamSpec {
    p(label, short, pct(0.0, max))
}

/// Tone one-pole coefficient `lo + p * span / 127`, shown as its cut-off.
const fn tone(lo: f32, span: f32) -> ParamSpec {
    p("Tone", "Tone", hz_of(lin(lo, span)))
}

/// Pitch window `lo + p * span / 127` samples, shown in ms.
const fn window(label: &'static str, lo: f32, span: f32) -> ParamSpec {
    p(label, "Window", num(lin(lo / 48.0, span / 48.0), Unit::Ms))
}

const MIX: ParamSpec = knob("Mix", "Mix");

const fn pitch(sub: u8, id: &'static str, name: &'static str, short: &'static str, blurb: &'static str, params: [ParamSpec; 4]) -> ModelSpec {
    ModelSpec::new(Family::Pitch, sub, id, name, short, blurb, params)
}

const DROP_STEPS: &[&str] = &["Std (0)", "-1 (Eb)", "-2 (D)", "-3 (C#)", "-4 (C)", "-5 (B)", "-6 (Bb)", "-7 (A)", "-8 st", "-9 st", "-10 st", "-11 st", "-12 (Oct)"];
const KEYS: &[&str] = &["C", "C#", "D", "Eb", "E", "F", "F#", "G", "Ab", "A", "Bb", "B"];
const SCALES: &[&str] = &["Major", "Nat Minor", "Harm Min", "Dorian", "Mixolyd", "Pent Min"];
const INTERVALS: &[&str] = &["-6th", "-5th", "-4th", "-3rd", "+3rd", "+4th", "+5th", "+6th"];

/// Pitch Glide's Rise / Fall: `5 + 1995 t²` ms.
const fn glide_time(label: &'static str) -> ParamSpec {
    p(label, label, num(Curve::Poly { lo: 5.0, span: 1995.0, a: 0.0, b: 1.0 }, Unit::Ms))
}

const MODELS: [ModelSpec; 8] = [
    pitch(
        0,
        "pitch.octave_down",
        "Octave Down (-1)",
        "Octave Down",
        "One octave below, blended with the dry guitar: a sub bass under every note.",
        [level("Octave", "Octave", 135.0), level("Dry", "Dry", 115.0), tone(0.10, 0.75), window("Window", 896.0, 1280.0)],
    )
    .defaults([72, 108, 92, 48])
    .presets(&[preset("Thick Sub Bass (-1 Oct)", [86, 110, 76, 52])]),
    pitch(
        1,
        "pitch.octave_up",
        "Octave Up (+1)",
        "Octave Up",
        "One octave above, blended with the dry guitar: a 12-string shimmer.",
        [level("Octave", "Octave", 135.0), level("Dry", "Dry", 115.0), tone(0.10, 0.75), window("Window", 896.0, 1280.0)],
    )
    .defaults([62, 112, 98, 44])
    .presets(&[preset("12-String Shimmer (+1)", [62, 112, 98, 44])]),
    pitch(
        2,
        "pitch.organ",
        "Organ (-1 & +1)",
        "Organ (-1/+1)",
        "An octave below and above at once, mixed like organ drawbars.",
        [level("Sub (-1)", "Sub", 125.0), level("Up (+1)", "Up", 115.0), level("Dry", "Dry", 115.0), tone(0.12, 0.65)],
    )
    .defaults([80, 76, 98, 86])
    .presets(&[preset("Cathedral Organ (-1/+1)", [80, 76, 98, 86])]),
    pitch(
        3,
        "pitch.detune",
        "Detune Doubler",
        "Detune Doubler",
        "Eventide-style stereo doubler: one side tuned down, the other up, by the same few cents.",
        [p("Detune", "Detune", num(lin(5.0, 30.0), Unit::Cents)), MIX, window("Window", 768.0, 1024.0), tone(0.18, 0.75)],
    )
    .defaults([34, 76, 64, 96])
    .presets(&[preset("80s Eventide Doubler", [34, 76, 64, 96])]),
    pitch(
        4,
        "pitch.whammy",
        "Whammy Pitch",
        "Whammy",
        "Whole-semitone pitch shift from an octave down to an octave up, mixed with the dry guitar.",
        [
            p("Pitch", "Pitch", num(Curve::Index { mul: 48, add: 127, div: 254, max: 24, lo: -12 }, Unit::Semitones)),
            MIX,
            tone(0.15, 0.75),
            window("Window", 896.0, 1280.0),
        ],
    )
    .defaults([101, 64, 92, 48])
    .presets(&[preset("5th Harmony (+7 Semi)", [101, 64, 92, 48])]),
    pitch(
        5,
        "pitch.drop",
        "Drop Tune (0..-12 st)",
        "Drop Tune",
        "Virtual drop tuning, 0 to -12 semitones; Std passes the guitar through with no delay.",
        [
            p("Drop", "Drop", steps(DROP_STEPS)),
            window("Tracking", 512.0, 1024.0),
            tone(0.16, 0.82),
            MIX,
        ],
    )
    .defaults([11, 32, 108, 127])
    .extras(Extras { ui: &[UiExtra::DropTuneSteps], ..Extras::NONE })
    .presets(&[
        preset("Drop Eb (-1 Semi)", [11, 32, 108, 127]),
        preset("Drop D Standard (-2 Semi)", [21, 36, 108, 127]),
        preset("Drop C# (-3 Semi)", [32, 42, 104, 127]),
        preset("Drop C (-4 Semi)", [42, 48, 100, 127]),
    ]),
    pitch(
        6,
        "pitch.harmonizer",
        "Intelligent Harmonizer",
        "Harmonizer",
        "Diatonic harmony that follows the key and scale: the interval adapts to each note played.",
        [p("Key", "Key", steps(KEYS)), p("Scale", "Scale", steps(SCALES)), p("Interval", "Interval", steps(INTERVALS)), MIX],
    )
    .defaults([0, 0, 73, 64]),
    pitch(
        7,
        "pitch.glide",
        "Pitch Glide",
        "Pitch Glide",
        "A momentary whammy: switch it on and the pitch glides to the Interval, off and it glides back.",
        [
            p("Interval", "Interval", num(Curve::Index { mul: 96, add: 127, div: 254, max: 48, lo: -24 }, Unit::Semitones)),
            glide_time("Rise"),
            glide_time("Fall"),
            p("Mix", "Mix", pct(0.0, 100.0)),
        ],
    )
    .circuit(1)
    .defaults([95, 34, 49, 127])
    .presets(&[preset("Octave Rise", [95, 34, 49, 127])]),
];

pub(super) const FAMILY: FamilySpec =
    FamilySpec { family: Family::Pitch, name: "Pitch / Octave", default_sub: 0, mix_param: None, fallback: Fallback::Sub(1), models: &MODELS };
