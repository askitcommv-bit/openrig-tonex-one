//! Noise Gate (`fx_process_gate`).

use super::*;
use crate::catalog::{Extras, Fallback, Family, ModelSpec, UiExtra};

const THRESHOLD: ParamSpec = p("Threshold", "Thresh", num(lin(-80.0, 60.0), Unit::Db));
const UI: &[UiExtra] = &[UiExtra::GateSidechain];
const EXTRAS: Extras = Extras { ui: UI, ..Extras::NONE };

const MODELS: [ModelSpec; 3] = [
    ModelSpec::new(
        Family::Gate,
        0,
        "gate.classic",
        "Classic Gate",
        "Classic Gate",
        "Smooth gate with hold and a floor: closes gently and leaves a little room tone behind.",
        [
            THRESHOLD,
            p("Release", "Release", num(lin(20.0, 480.0), Unit::Ms)),
            // 56 samples a step at 48 kHz.
            p("Hold", "Hold", num(Curve::Lin { lo: 0.0, step: 56.0 / 48.0 }, Unit::Ms)),
            p("Floor", "Floor", db_of(lin(0.0, 0.35), Unit::Db)).special(MUTE),
        ],
    )
    .defaults([38, 32, 24, 0])
    .extras(EXTRAS)
    .presets(&[preset("Classic Rock Gate", [42, 34, 24, 0]), preset("Gentle Clean Damp", [28, 52, 36, 32])]),
    ModelSpec::new(
        Family::Gate,
        1,
        "gate.hard",
        "Hard Metal Gate",
        "Hard Gate",
        "Fast, fully closing gate for tight palm-muted riffs: the silence between chugs is silent.",
        [
            THRESHOLD,
            p("Release", "Release", num(lin(8.0, 180.0), Unit::Ms)),
            // 24 samples a step at 48 kHz.
            p("Hold", "Hold", num(Curve::Lin { lo: 0.0, step: 0.5 }, Unit::Ms)),
            unused(),
        ],
    )
    .defaults([62, 18, 12, 0])
    .extras(EXTRAS)
    .presets(&[preset("Tight Djent Chug", [62, 18, 12, 0])]),
    ModelSpec::new(
        Family::Gate,
        2,
        "gate.expander",
        "Downward Expander (Sentry/Zuul)",
        "Expander",
        "Soft-knee downward expander: turns noise down in proportion instead of switching it off.",
        [
            THRESHOLD,
            p("Ratio", "Ratio", num(Curve::ExpanderRatio, Unit::Ratio)),
            p("Knee", "Knee", num(lin(0.0, 20.0), Unit::Db)),
            p("Release", "Release", num(Curve::Exp2 { base: 1.0, oct: 6.90689, div: 127.0, pow2: Pow2::Fast }, Unit::Ms)),
        ],
    )
    .defaults([58, 92, 24, 18])
    .extras(EXTRAS)
    .presets(&[preset("Sentry/Zuul Tight Expander", [58, 92, 24, 18]), preset("Smooth Natural Expander", [46, 48, 64, 52])]),
];

pub(super) const FAMILY: FamilySpec =
    FamilySpec { family: Family::Gate, name: "Noise Gate", default_sub: 0, mix_param: None, fallback: Fallback::Sub(0), models: &MODELS };
