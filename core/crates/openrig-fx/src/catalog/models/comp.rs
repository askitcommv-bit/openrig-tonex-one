//! Compressor (`fx_process_comp`, comp.c): eight models voiced after classic compressors.

use super::*;
use crate::catalog::format::Special;
use crate::catalog::{Extras, Fallback, Family, ModelSpec, UiExtra};

const EXTRAS: Extras = Extras { ui: &[UiExtra::CompMeters], ..Extras::NONE };

/// Sustain / drive into the detector: 0 .. +`db` dB.
const fn sustain(label: &'static str, short: &'static str, db: f32) -> ParamSpec {
    p(label, short, num(lin(0.0, db), Unit::SignedDb))
}

/// Output trim, 64 = 0 dB, ±`db` dB at the ends (`pedal_out`).
const fn level(label: &'static str, db: f32) -> ParamSpec {
    p(label, "Level", num(Curve::Lin { lo: -64.0 * db / 63.0, step: db / 63.0 }, Unit::SignedDb))
}

/// Tone tilt, 64 = flat, ±`db` dB at the ends (`tilt_knob`).
const fn tilt(db: f32) -> ParamSpec {
    p("Tone", "Tone", num(Curve::Lin { lo: -64.0 * db / 63.0, step: db / 63.0 }, Unit::SignedDb))
}

/// `base * ratio^(v / 127)` (`log_map`).
const fn log_map(base: f32, ratio: f32, unit: Unit) -> Format {
    num(Curve::LogMap { base, ratio }, unit)
}

const fn comp(sub: u8, id: &'static str, name: &'static str, short: &'static str, blurb: &'static str, params: [ParamSpec; 4]) -> ModelSpec {
    ModelSpec::new(Family::Comp, sub, id, name, short, blurb, params).extras(EXTRAS)
}

const MODELS: [ModelSpec; 8] = [
    comp(
        0,
        "comp.opto",
        "Opto",
        "Opto Comp",
        "Demeter Compulator style optical: smooth and transparent, gain comes back fast then slowly.",
        [sustain("Compression", "Comp", 30.0), p("Speed", "Speed", log_map(2000.0, 0.15, Unit::Ms)), knob("Clean Blend", "Blend"), level("Level", 15.0)],
    )
    .defaults([56, 48, 20, 56])
    .presets(&[preset("Always-On Smooth Opto", [52, 48, 20, 64])]),
    comp(
        1,
        "comp.vca",
        "VCA Studio",
        "VCA Studio",
        "Precise studio VCA with automatic makeup gain. Ratio fully right is a limiter with a slow tail.",
        [
            p("Threshold", "Thresh", num(lin(-10.0, -40.0), Unit::Db)),
            p("Ratio", "Ratio", num(Curve::Poly { lo: 1.5, span: 18.5, a: 0.0, b: 1.0 }, Unit::Ratio)).special(&[Special::at(127, "Limiter")]),
            p("Attack", "Attack", log_map(0.3, 200.0, Unit::Ms)),
            level("Level", 12.0),
        ],
    )
    .defaults([56, 40, 77, 64])
    .presets(&[preset("Studio VCA Leveller", [62, 52, 84, 64]), preset("Endless Lead Limiter", [92, 127, 30, 64])]),
    comp(
        2,
        "comp.dyna",
        "Dyna",
        "Dyna Squash",
        "MXR Dyna Comp style OTA squash: the pick pops through, clamps, then the note swells back.",
        [
            sustain("Sensitivity", "Sens", 30.0),
            p("Attack", "Attack", log_map(1.0, 25.0, Unit::Ms)),
            p("Tone", "Tone", log_map(4500.0, 12000.0 / 4500.0, Unit::Hz)),
            level("Output", 15.0),
        ],
    )
    .defaults([64, 64, 0, 64])
    .presets(&[preset("Nashville Chicken Pickin'", [80, 52, 0, 64])]),
    comp(
        3,
        "comp.ross",
        "Ross",
        "Ross Squash",
        "Ross Compressor style: the same OTA loop, smoother and fuller, less treble loss.",
        [
            sustain("Sustain", "Sustain", 30.0),
            p("Attack", "Attack", log_map(1.0, 25.0, Unit::Ms)),
            p("Tone", "Tone", log_map(6000.0, 14000.0 / 6000.0, Unit::Hz)),
            level("Level", 15.0),
        ],
    )
    .defaults([64, 82, 0, 64])
    .presets(&[preset("Gilmour Lead Sustain", [96, 82, 20, 64])]),
    comp(
        4,
        "comp.blend",
        "Blend",
        "Blend Comp",
        "Keeley Compressor Plus / Wampler Ego / Xotic SP style: clean Ross-type squash with a dry Blend.",
        [sustain("Sustain", "Sustain", 30.0), knob("Clean Blend", "Blend"), tilt(8.0), level("Level", 15.0)],
    )
    .defaults([64, 0, 64, 64])
    .presets(&[preset("Funk Parallel Squash", [90, 45, 72, 64])]),
    comp(
        5,
        "comp.cs3",
        "CS-3",
        "CS-3 Comp",
        "Boss CS-3 style VCA pedal: heavy sustain, a fast Attack gives its pick 'tick', treble Tone.",
        [sustain("Sustain", "Sustain", 36.0), p("Attack", "Attack", log_map(0.5, 80.0, Unit::Ms)), tilt(10.0), level("Level", 15.0)],
    )
    .defaults([64, 52, 64, 64])
    .presets(&[preset("CS-3 Country Tick", [72, 20, 76, 64])]),
    comp(
        6,
        "comp.fet",
        "FET",
        "FET Comp",
        "Origin Cali76 style (1176 in a pedal): fast and punchy, grit as it squeezes; All = all buttons in.",
        [
            sustain("Input", "Input", 36.0),
            p(
                "Ratio",
                "Ratio",
                Format::Steps { index: Curve::Index { mul: 5, add: 0, div: 128, max: 4, lo: 0 }, names: &["4:1", "8:1", "12:1", "20:1", "All"] },
            ),
            p("Release", "Release", log_map(50.0, 22.0, Unit::Ms)),
            level("Output", 15.0),
        ],
    )
    .defaults([64, 0, 50, 64])
    .presets(&[preset("Cali76 Punch", [64, 30, 40, 64]), preset("All-Buttons Crush", [84, 127, 30, 64])]),
    comp(
        7,
        "comp.squeezer",
        "Squeezer",
        "Squeezer",
        "Dan Armstrong Orange Squeezer style JFET: gentle, mid-forward, a little warm bloom.",
        [sustain("Squeeze", "Squeeze", 24.0), p("Tone", "Tone", log_map(2500.0, 4.0, Unit::Hz)), knob("Clean Blend", "Blend"), level("Level", 15.0)],
    )
    .defaults([64, 64, 0, 64])
    .presets(&[preset("Orange Squeezer Jangle", [72, 80, 0, 64])]),
];

pub(super) const FAMILY: FamilySpec =
    FamilySpec { family: Family::Comp, name: "Compressor", default_sub: 0, mix_param: None, fallback: Fallback::None, models: &MODELS };
