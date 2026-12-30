//! Extended FX (`FXCAT_EXT = 15`, fw v1.3.61): sub-model 0 is Dynamic EQ (`dyneq.h`,
//! contributed by @ikaridubwarrior-prog, MIT). Sub-model 8 is the IR Reverb (`conv_rev.h`, the Gate model byte 5 in any slot):
//! convolution with an impulse response uploaded to the pedal's RAM (SysEx 0x0F,
//! `fw/ir_reverb_upload.py`); without one loaded it passes audio through.
//!
//!   p0 = Amount     0 .. 100 % of every band's dynamic Range
//!   p1 = Level      -12 .. +12 dB output trim (64 = 0.0 dB)
//!   p2 = Threshold  -12 .. +12 dB global threshold offset added to all 4 bands (64 = 0.0 dB)
//!   p3 = unused

use super::*;
use crate::catalog::{Fallback, Family, ModelSpec, TempoSync};

const PARAMS: [ParamSpec; 4] = [
    knob("Amount", "Amt"),
    p("Level", "Level", num(Curve::CenteredDb { range: 12.0 }, Unit::SignedDb)),
    p("Threshold", "Thr", num(Curve::CenteredDb { range: 12.0 }, Unit::SignedDb)),
    unused(),
];

const fn ext_m(sub: u8, id: &'static str, name: &'static str, short: &'static str, blurb: &'static str, params: [ParamSpec; 4]) -> ModelSpec {
    ModelSpec::new(Family::Ext, sub, id, name, short, blurb, params)
}

const MODELS: [ModelSpec; 9] = [
    ext_m(
        0,
        "ext.dyneq",
        "Dynamic EQ",
        "Dynamic EQ",
        "4-band dynamic EQ: cuts or boosts each band only when its level crosses threshold.",
        PARAMS,
    )
    .defaults([127, 64, 64, 0]),
    ext_m(
        1,
        "ext.aw_galactic",
        "Airwindows Galactic",
        "Galactic",
        "Massive ambient stereo reverb with bright shimmering tails and subtle detuned drift.",
        [knob("Replace", "Decay"), knob("Brightness", "Bright"), knob("Detune", "Detune"), knob("Mix", "Mix")],
    )
    .circuit(1)
    .defaults([76, 82, 48, 56]),
    ext_m(
        2,
        "ext.aw_cybercity",
        "Airwindows kCyberCity",
        "kCyberCity",
        "Lush modulated hall reverb with distance tone shaping and airy ambient voicing.",
        [knob("Regen", "Regen"), knob("Tone", "Tone"), knob("Atmosphere", "Air"), knob("Mix", "Mix")],
    )
    .circuit(2)
    .defaults([72, 76, 44, 52]),
    ext_m(
        3,
        "ext.lofi_delay",
        "Lo-Fi / Glitch Delay",
        "Lo-Fi Delay",
        "Degraded delay line with selectable crush, pitch-shift, or stutter glitch repeats.",
        [
            p("Time", "Time", num(Curve::Poly { lo: 20.0, span: 1480.0, a: 0.0, b: 1.0 }, Unit::Ms)).tempo(TempoSync::Time),
            p("Feedback", "Fdbk", pct(0.0, 95.0)),
            p("Glitch Mode", "Glitch", steps(&["Crush", "Pitch", "Stutter"])),
            knob("Mix", "Mix"),
        ],
    )
    .circuit(3)
    .defaults([54, 58, 48, 52]),
    ext_m(
        4,
        "ext.lofi_reverb",
        "Lo-Fi Reverb",
        "Lo-Fi Reverb",
        "Warped, bit-crushed reverb tank for dusty tape-worn ambient washes.",
        [
            p("Decay", "Decay", num(lin(0.4, 9.6), Unit::Seconds)),
            knob("Warp", "Warp"),
            knob("Crush", "Crush"),
            knob("Mix", "Mix"),
        ],
    )
    .circuit(4)
    .defaults([72, 52, 48, 56]),
    ext_m(
        5,
        "ext.resonator",
        "String Resonator",
        "Resonator",
        "Tuned Karplus-style resonator bank that rings in chordal sympathy with your playing.",
        [
            knob("Decay", "Decay"),
            p(
                "Root Note",
                "Root",
                steps(&[
                    "C2", "C#2", "D2", "D#2", "E2", "F2", "F#2", "G2", "G#2", "A2", "A#2", "B2",
                    "C3", "C#3", "D3", "D#3", "E3", "F3", "F#3", "G3", "G#3", "A3", "A#3", "B3",
                ]),
            ),
            knob("Damping", "Damp"),
            knob("Mix", "Mix"),
        ],
    )
    .circuit(5)
    .defaults([80, 48, 64, 56]),
    ext_m(
        6,
        "ext.fb_looper",
        "FX Feedback Looper",
        "FB Looper",
        "Tunable short feedback loop with drive and polarity modes for self-oscillating textures.",
        [
            knob("Feedback", "Fdbk"),
            p("Loop Time", "Time", num(Curve::Exp2 { base: 2.0, oct: 7.965784, div: 127.0, pow2: Pow2::Fast }, Unit::Ms)),
            knob("Filter / Drive", "Drive"),
            knob("Mix", "Mix"),
        ],
    )
    .circuit(6)
    .defaults([76, 48, 64, 52]),
    ext_m(
        7,
        "ext.doubler",
        "Attack Doubler",
        "Doubler",
        "Transient-retargeted stereo doubler: dry Left untouched, onset-driven delayed Right with crossfaded splices.",
        [
            p("Spread", "Spread", num(lin(3.0, 17.0), Unit::Ms)),
            p("Doubled Lvl", "Dbl Lvl", num(lin(-12.0, 18.0), Unit::SignedDb)),
            p("Detector", "Det", steps(&["Clean In", "Block In"])),
            unused(),
        ],
    )
    .circuit(7)
    .defaults([22, 94, 0, 0])
    .presets(&[preset("Tight Studio Double", [22, 94, 0, 0])]),
    // The ninth type: a Gate model byte no Gate uses (FX_MODEL_IR_REVERB), like the Delay's Twin Echo.
    ext_m(
        8,
        "ext.ir_reverb",
        "IR Reverb (Convolution)",
        "IR Reverb",
        "Convolution reverb that plays the impulse response you load into the pedal (up to 4 s).",
        [
            p("Pre-delay", "Pre", num(lin(0.0, 250.0), Unit::Ms)),
            knob("Tone", "Tone"),
            p("Level", "Level", num(Curve::CenteredDb { range: 12.0 }, Unit::SignedDb)),
            knob("Mix", "Mix"),
        ],
    )
    .circuit(8)
    .defaults([0, 127, 64, 40]),
];

pub(super) const FAMILY: FamilySpec =
    FamilySpec { family: Family::Ext, name: "Extended FX", default_sub: 0, mix_param: None, fallback: Fallback::None, models: &MODELS };
