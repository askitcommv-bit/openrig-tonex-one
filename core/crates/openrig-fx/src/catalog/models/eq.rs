//! Equalizer (`fx_process_eq`): four tone stacks on the knobs (subs 0..3) and four multi-band
//! EQs driven by the EQ band settings (subs 4..7, [`crate::catalog::settings::EQ_BAND_FREQ`] ...)
//! that ignore the knobs.

use super::*;
use crate::catalog::{EqPanel, Extras, Fallback, Family, ModelSpec, UiExtra};

const UI: &[UiExtra] = &[UiExtra::EqCuts];

const fn panel(p: EqPanel) -> Extras {
    Extras { eq_panel: Some(p), ui: UI, ..Extras::NONE }
}

/// `eq_curve(v) * mul` (0.25 .. 2.5 before `mul`) shown in dB.
const fn band(label: &'static str, short: &'static str, mul: f32) -> ParamSpec {
    p(label, short, db_of(Curve::EqCurve { mul }, Unit::SignedDb))
}

/// Tone stack knobs, `mid` = the model's mid-band multiplier.
const fn stack(mid: f32) -> [ParamSpec; 4] {
    [band("Bass", "Bass", 1.0), band("Mid", "Mid", mid), band("Treble", "Treble", 1.0), p("Presence", "Pres", db_of(lin(0.5, 1.5), Unit::SignedDb))]
}

const MULTI: [ParamSpec; 4] = [unused(), unused(), unused(), unused()];

const fn eq(sub: u8, id: &'static str, name: &'static str, short: &'static str, blurb: &'static str, params: [ParamSpec; 4], kind: EqPanel) -> ModelSpec {
    let group = if sub < 4 { "Tone stacks" } else { "Multi-band" };
    ModelSpec::new(Family::Eq, sub, id, name, short, blurb, params).group(group).extras(panel(kind))
}

const MODELS: [ModelSpec; 8] = [
    eq(0, "eq.three_band", "3-Band Amp Stack", "3-Band EQ", "Amp-style Bass / Mid / Treble with a Presence shelf on top.", stack(1.0), EqPanel::ToneStack)
        .defaults([64, 64, 64, 64])
        .presets(&[preset("Flat Reference", [64, 64, 64, 64])]),
    eq(
        1,
        "eq.mid_scoop",
        "Modern Mid-Scoop",
        "Mid-Scoop EQ",
        "Modern metal voicing: tighter lows at 120 Hz, a deeper scoop around 750 Hz, crisp top.",
        stack(0.72),
        EqPanel::ToneStack,
    )
    .defaults([78, 38, 82, 78])
    .presets(&[preset("Modern Metal Scoop", [78, 38, 82, 78])]),
    eq(2, "eq.british", "Warm British", "Warm British", "Plexi-style voicing with lower-mid punch between 250 Hz and 2.2 kHz.", stack(1.15), EqPanel::ToneStack)
        .defaults([58, 86, 70, 74])
        .presets(&[preset("Lead Mid-Cut Boost", [58, 86, 70, 74])]),
    eq(3, "eq.tilt", "Studio Tilt", "Studio Tilt", "Wide, gentle lows and sparkling highs for a polished studio tone.", stack(1.0), EqPanel::ToneStack)
        .defaults([60, 62, 84, 88])
        .presets(&[preset("Studio Sparkle", [60, 62, 84, 88])]),
    eq(4, "eq.param3", "3-Band Parametric", "3-Band Param", "Three fully parametric bands: frequency, gain and Q each.", MULTI, EqPanel::Parametric3),
    eq(5, "eq.graphic10", "10-Band Graphic", "10-Band GEQ", "Ten fixed ISO octave bands from 31 Hz to 16 kHz.", MULTI, EqPanel::Graphic10),
    eq(
        6,
        "eq.param10",
        "5 / 10-Band Parametric",
        "Param EQ 5/10",
        "Five or ten fully parametric bands, with optional low and high shelves.",
        MULTI,
        EqPanel::Parametric10,
    ),
    eq(7, "eq.mesa5", "5-Band Mesa Mark GEQ", "Mesa 5-Band", "The Mark-series five-slider graphic: 80, 240, 750, 2200 and 6600 Hz.", MULTI, EqPanel::Graphic5Mesa),
];

pub(super) const FAMILY: FamilySpec =
    FamilySpec { family: Family::Eq, name: "Equalizer (EQ)", default_sub: 0, mix_param: None, fallback: Fallback::None, models: &MODELS };
