//! Stereo Delay (`fx_process_delay_trails`). p0 = Time (follows the tempo; 20 .. 2000 ms on the
//! long delay line, Slapback 35 .. 150 ms, Reverse 20 .. 1000 ms), p1 = Feedback, p2 = Mix (the echo's level; the dry
//! guitar stays at full level unless Kill Dry is on), p3 = Tone or modulation depth.

use super::*;
use crate::catalog::{Extras, Fallback, Family, ModelSpec, TempoSync, UiExtra};

/// `20 + 1980 (0.2 t + 0.8 t²)` ms.
const TIME: ParamSpec = p("Time", "Time", num(Curve::Poly { lo: 20.0, span: 1980.0, a: 0.2, b: 0.8 }, Unit::Ms)).tempo(TempoSync::Time);
/// Feedback `p1 * 0.96 / 127`.
const FEEDBACK: ParamSpec = p("Feedback", "Fdbk", pct(0.0, 96.0));
/// Echo level `p2 * 1.00 / 127`.
const MIX: ParamSpec = p("Mix", "Mix", pct(0.0, 100.0));

/// Tone one-pole coefficient `lo + p3 * span / 127` in the feedback loop, shown as its cut-off.
const fn tone(lo: f32, span: f32) -> ParamSpec {
    p("Tone", "Tone", hz_of(lin(lo, span)))
}

/// Delay-time swing `lo + p3 * span / 127` samples, shown in ms.
const fn mod_depth(lo: f32, span: f32) -> ParamSpec {
    p("Mod Depth", "Mod", num(lin(lo / 48.0, span / 48.0), Unit::PlusMinusMs))
}

const EXTRAS: Extras = Extras { kill_dry: true, wet_cuts: true, ..Extras::NONE };

const fn delay(sub: u8, id: &'static str, name: &'static str, short: &'static str, blurb: &'static str, p3: ParamSpec) -> ModelSpec {
    ModelSpec::new(Family::Delay, sub, id, name, short, blurb, [TIME, FEEDBACK, MIX, p3]).extras(EXTRAS)
}

const MODELS: [ModelSpec; 9] = [
    delay(
        0,
        "delay.tape",
        "Tape Stereo",
        "Tape Delay",
        "Warm tape echo: soft saturation in the loop and a little wow that grows as Tone opens.",
        tone(0.14, 0.32),
    )
    .defaults([48, 54, 42, 48])
    .presets(&[preset("Warm Tape Echo", [48, 54, 42, 48])]),
    delay(1, "delay.pingpong", "Ping-Pong", "Ping-Pong Dly", "Echoes bounce between left and right.", tone(0.22, 0.45))
        .defaults([46, 46, 36, 72])
        .presets(&[preset("Dotted-8th Ping-Pong", [46, 58, 48, 74])]),
    delay(2, "delay.digital", "Crisp Digital", "Crisp Digital", "Clean, bright digital repeats that stay clear as they fade.", tone(0.65, 0.34))
        .defaults([48, 42, 34, 96])
        .presets(&[preset("Crisp Lead Digital", [48, 42, 34, 96])]),
    delay(3, "delay.bbd", "Analog BBD", "Analog BBD", "Dark bucket-brigade echoes that saturate and melt away.", tone(0.07, 0.18))
        .defaults([44, 52, 44, 34])
        .presets(&[preset("Dark Analog BBD", [44, 52, 44, 34])]),
    delay(
        4,
        "delay.mod",
        "Modulated Delay",
        "Mod Delay",
        "Chorused repeats for ambient leads; Mod Depth also opens the echoes' tone as it rises.",
        mod_depth(12.0, 42.0),
    )
    .defaults([52, 68, 52, 72])
    .presets(&[preset("Ambient Modulated Echo", [52, 68, 52, 72])]),
    ModelSpec::new(
        Family::Delay,
        5,
        "delay.slapback",
        "Slapback",
        "Slapback Dly",
        "One short, bright echo of rockabilly and country, 35 to 150 ms.",
        [
            p("Time", "Time", num(lin(35.0, 115.0), Unit::Ms)).tempo(TempoSync::Time),
            p("Feedback", "Fdbk", pct(0.0, 50.0)),
            MIX,
            tone(0.22, 0.45),
        ],
    )
    .extras(EXTRAS)
    .defaults([64, 18, 54, 62])
    .presets(&[preset("Rockabilly Slapback", [64, 18, 54, 62])]),
    delay(
        6,
        "delay.four_tap",
        "4-Tap Modulated",
        "4-Tap Mod Dly",
        "Four taps at 1/4, 1/2, 3/4 and the full Time, spread in stereo and gently swirling.",
        mod_depth(0.0, 44.0),
    )
    .extras(Extras { ui: &[UiExtra::FourTap], ..EXTRAS })
    .defaults([48, 40, 40, 64]),
    ModelSpec::new(
        Family::Delay,
        7,
        "delay.reverse",
        "Reverse",
        "Reverse Delay",
        "Each phrase comes back backwards, swelling in behind the guitar: the psychedelic reverse-tape echo.",
        [
            // the line holds a whole chunk to play backwards, twice the Time, so it reaches 1 s
            p("Time", "Time", num(Curve::Poly { lo: 20.0, span: 980.0, a: 0.2, b: 0.8 }, Unit::Ms)).tempo(TempoSync::Time),
            FEEDBACK,
            MIX,
            tone(0.22, 0.45),
        ],
    )
    .extras(EXTRAS)
    .defaults([68, 30, 70, 90])
    .presets(&[preset("Backwards Swell", [68, 30, 70, 90])]),
    delay(
        8,
        "delay.twin",
        "Twin Echo",
        "Twin Echo",
        "Two echoes in a row, the second repeating the first: a few notes bloom into a pattern as dense as a reverb.",
        p("Mod Depth", "Mod", KNOB),
    )
    .extras(Extras { ui: &[UiExtra::TwinEcho], ..EXTRAS })
    .defaults([52, 58, 52, 40])
    .presets(&[preset("Blooming Lead", [52, 64, 58, 48])]),
];

pub(super) const FAMILY: FamilySpec =
    FamilySpec { family: Family::Delay, name: "Stereo Delay", default_sub: 1, mix_param: Some(2), fallback: Fallback::None, models: &MODELS };
